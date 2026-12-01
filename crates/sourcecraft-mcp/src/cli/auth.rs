//! `sourcecraft-mcp auth` — управление токенами профилей.
//!
//! Команды, которая печатает значение токена, нет и быть не должно.

use anyhow::{anyhow, bail};
use clap::Subcommand;
use mcp_kit::approval::{self, ApprovalError, ApprovalStore};
use mcp_kit::{AccessLevel, ProfileAccess};
use sourcecraft_api::auth::{AuthError, KEYRING_SERVICE, KeyringStore, TokenStore};
use sourcecraft_mcp_core::{ALL_TOOLSETS, FilePolicy, ToolRegistry};

use crate::base_url::ProfileUrl;
use crate::browser::{BrowserDecision, BrowserEnv, decide};
use crate::cli::serve::{self, approval_text};
use crate::cli::tools;
use crate::clients::EXE_STEM;
use crate::profiles::{
    KEYCHAIN_SOURCE, ProfileRepo, ProfileSettings, SECRET_VALUES, validate_profile_name,
};
use crate::ui::{TerminalUi, Ui};
use crate::verify::{ApiVerifier, TokenVerifier};

#[derive(Debug, Subcommand)]
pub enum AuthCommand {
    /// Show whether a token is stored for the profile, and the settings the server would
    /// start with.
    ///
    /// The token value is never printed. Exits with an error when the server cannot start
    /// with the settings.
    Status {
        /// Token profile name.
        #[arg(long, default_value = "default")]
        profile: String,
    },
    /// Store a token for the profile (hidden input) without registering any MCP client.
    ///
    /// Replaces the stored token if there is one. Creates the profile (read-only) if it does
    /// not exist and never changes the settings of an existing one. The new token is checked
    /// at the approved API address of the profile, or at the standard one.
    Login {
        /// Token profile name.
        #[arg(long, default_value = "default")]
        profile: String,
        /// Store the token without checking it against the SourceCraft API.
        #[arg(long)]
        skip_check: bool,
        /// Do not open the token creation page in a browser; only print its link.
        #[arg(long)]
        no_browser: bool,
    },
    /// Remove the stored token of the profile from the system keychain.
    Logout {
        /// Token profile name.
        #[arg(long, default_value = "default")]
        profile: String,
        /// Also remove the profile: its settings in profiles.toml and its approved access.
        #[arg(long)]
        forget: bool,
    },
}

pub async fn run(command: AuthCommand) -> anyhow::Result<()> {
    let store = KeyringStore;
    let repo = ProfileRepo::open_default()?;
    let approvals = approval::platform_store(EXE_STEM);
    let mut ui = TerminalUi;
    match command {
        AuthCommand::Status { profile } => {
            status(&store, &repo, approvals.as_deref(), &mut ui, &profile)
        }
        AuthCommand::Login {
            profile,
            skip_check,
            no_browser,
        } => {
            let verifier = (!skip_check)
                .then(|| ApiVerifier::for_profile(&repo, approvals.as_deref(), &profile))
                .transpose()?;
            let browser = decide(no_browser, &BrowserEnv::current());
            login(&store, &repo, verifier.as_ref(), &mut ui, &profile, browser).await
        }
        AuthCommand::Logout { profile, forget } => {
            let approvals = approvals.as_deref();
            logout(&store, &repo, approvals, &mut ui, &profile, forget)
        }
    }
}

fn on_off(value: bool) -> &'static str {
    if value { "on" } else { "off" }
}

/// Состояние профиля: токен (без значения) и настройки, с которыми запустится сервер.
/// Настройки, с которыми он не запустится, — ошибка; отсутствие токена — нет.
pub fn status(
    store: &dyn TokenStore,
    repo: &ProfileRepo,
    approvals: Option<&dyn ApprovalStore>,
    ui: &mut dyn Ui,
    profile: &str,
) -> anyhow::Result<()> {
    validate_profile_name(profile)?;
    let saved = repo.get(profile)?;
    let token = if store.contains(profile)? {
        format!("stored in the system keychain (service `{KEYRING_SERVICE}`)")
    } else {
        "not found".to_owned()
    };
    ui.say(&format!("Profile:   {profile}"));
    ui.say(&format!("Token:     {token}"));
    let found = saved.is_some();
    let settings = saved.unwrap_or_default();
    ui.say(&format!(
        "Client:    {}",
        settings.client.as_deref().unwrap_or("-")
    ));
    if !found {
        ui.say("Settings:  none saved (defaults)");
    }
    let problems = show_settings(repo, approvals, ui, profile, &settings);
    ui.say(&format!("Profiles:  {}", repo.path().display()));
    if !problems.is_empty() {
        bail!(
            "the server cannot start with the settings of profile `{profile}`: {}. Fix them in \
             `{EXE_STEM} ui`",
            problems.join("; ")
        );
    }
    ui.say(&format!("Change the settings in `{EXE_STEM} ui`."));
    Ok(())
}

/// Показывает настройки, с которыми запустится сервер: те же проверки, что при запуске, без
/// токена и сети. Права, разрешения и адрес API — действующие: на macOS только одобренные.
/// Возвращает то, что не даёт серверу запуститься.
fn show_settings(
    repo: &ProfileRepo,
    approvals: Option<&dyn ApprovalStore>,
    ui: &mut dyn Ui,
    profile: &str,
    settings: &ProfileSettings,
) -> Vec<String> {
    let mut config = settings.config();
    let mut problems = Vec::new();
    let address = ProfileUrl::resolve(approvals, profile, &config.access);
    match approval::verify(approvals, profile, &config.access) {
        Ok(verified) => {
            ui.say(&format!(
                "Access:    {}",
                access_text(verified.effective.level)
            ));
            ui.say(&format!("Approval:  {}", approval_text(&verified.state)));
            if let Some(warning) = verified.warning(EXE_STEM, profile) {
                ui.say(&format!("Warning:   {warning}"));
            }
            config.access = verified.effective;
        }
        Err(err) => {
            ui.say(&format!("Access:    invalid ({err})"));
            problems.push(err.to_string());
            config.access = ProfileAccess::read_only();
        }
    }
    match FilePolicy::with_defaults(&config.access.allow_path) {
        Ok(files) => ui.say(&format!("Files:     {}", files.describe_roots())),
        Err(err) => {
            ui.say(&format!("Files:     invalid ({err})"));
            problems.push(err.to_string());
        }
    }
    ui.say(&format!(
        "Secrets:   showing values {}, keychain sources {}",
        on_off(config.access.switch(SECRET_VALUES)),
        on_off(config.access.switch(KEYCHAIN_SOURCE))
    ));
    match address {
        Ok(address) => {
            ui.say(&format!("API:       {}", address.url));
            if let Some(warning) = address.warning {
                ui.say(&format!("Warning:   {warning}"));
            }
        }
        Err(err) => {
            // Корневая причина: совет про `ui` добавит итоговая ошибка.
            let err = err.root_cause().to_string();
            ui.say(&format!("API:       {err}"));
            problems.push(err);
        }
    }
    let limits = &config.limits;
    ui.say(&format!(
        "Limits:    {} s per request, {} bytes per response",
        limits.timeout_secs(),
        limits.response_bytes()
    ));
    ui.say(&format!(
        "Logs:      {}",
        match &limits.log_level {
            Some(level) => level.clone(),
            None => format!(
                "{}, then RUST_LOG, otherwise {}",
                serve::LOG_ENV,
                serve::DEFAULT_LOG_LEVEL
            ),
        }
    ));
    ui.say(&format!(
        "Dynamic:   {}",
        if config.dynamic_toolsets {
            "on (the agent enables toolsets on demand)"
        } else {
            "off"
        }
    ));
    let user_file = tools::user_tools_file(repo);
    let found = if user_file.exists() {
        ""
    } else {
        " (not found)"
    };
    ui.say(&format!("Tools:     {}{found}", user_file.display()));
    for file in &config.tools_file {
        ui.say(&format!("           {}", file.display()));
    }

    let registry = serve::local_options(&config, repo).and_then(|options| {
        let registry = ToolRegistry::new(&options).map_err(|err| anyhow!(err))?;
        Ok((options, registry))
    });
    match registry {
        Ok((options, registry)) => {
            let toolsets = match registry.enabled_toolsets() {
                None => ALL_TOOLSETS.to_owned(),
                Some([]) => "none at start".to_owned(),
                Some(enabled) => enabled.join(","),
            };
            ui.say(&format!("Toolsets:  {toolsets}"));
            let custom = options
                .custom_tools
                .iter()
                .filter(|tool| registry.get(&tool.name).is_some())
                .count();
            ui.say(&format!(
                "Enabled:   {} tools; custom tools: {} defined, {custom} enabled",
                registry.len(),
                options.custom_tools.len()
            ));
        }
        Err(err) => {
            ui.say(&format!("Enabled:   the server cannot start: {err:#}"));
            problems.push(format!("{err:#}"));
        }
    }
    problems
}

fn access_text(level: AccessLevel) -> &'static str {
    match level {
        AccessLevel::Read => "read-only (read tools only)",
        AccessLevel::Write => "write (read and write tools, no delete)",
        AccessLevel::Destructive => "destructive (read, write and delete tools)",
    }
}

pub async fn login<V: TokenVerifier>(
    store: &dyn TokenStore,
    repo: &ProfileRepo,
    verifier: Option<&V>,
    ui: &mut dyn Ui,
    profile: &str,
    browser: BrowserDecision,
) -> anyhow::Result<()> {
    validate_profile_name(profile)?;
    // Роли в подсказке — по уровню доступа уже сохранённого профиля.
    let saved = repo.get(profile)?;
    let allow_write = saved
        .as_ref()
        .is_some_and(|settings| settings.config().access.level != AccessLevel::Read);
    let token = super::connect::prompt_new_token(ui, profile, allow_write, browser)?;
    match verifier {
        Some(verifier) => {
            let user = verifier.verify(&token).await?;
            ui.say(&format!(
                "Token is valid: signed in to SourceCraft as `{user}`."
            ));
        }
        None => ui.say("Skipping the token check (--skip-check)."),
    }
    let replaced = store.contains(profile)?;
    store.set(profile, &token)?;
    if saved.is_none() {
        repo.upsert(profile, ProfileSettings::default())?;
    }
    ui.say(&format!(
        "Token {} in the system keychain (service `{KEYRING_SERVICE}`, account `{profile}`).",
        if replaced { "replaced" } else { "saved" }
    ));
    Ok(())
}

/// Удаляет токен профиля, а с `forget` — профиль целиком: сначала одобренные права, даже
/// если профиля в файле уже нет, затем токен и настройки. Одобрение не удалилось — остаётся
/// всё. Без `forget` настройки и одобрение не меняются.
pub fn logout(
    store: &dyn TokenStore,
    repo: &ProfileRepo,
    approvals: Option<&dyn ApprovalStore>,
    ui: &mut dyn Ui,
    profile: &str,
    forget: bool,
) -> anyhow::Result<()> {
    validate_profile_name(profile)?;
    if !forget {
        return remove_token(store, ui, profile);
    }
    let removed = approval::forget_with(approvals, profile, || -> anyhow::Result<()> {
        remove_token(store, ui, profile)?;
        if repo.remove(profile)? {
            ui.say(&format!(
                "Profile `{profile}` removed from {}. The MCP client config still references it; \
                 remove the `sourcecraft` server there if you no longer need it.",
                repo.path().display()
            ));
        } else {
            ui.say(&format!("Profile `{profile}` has no saved settings."));
        }
        Ok(())
    });
    removed.map_err(|err| {
        if err.is::<ApprovalError>() {
            err.context(format!(
                "cannot remove the approved access of profile `{profile}`; nothing was removed, \
                 run the command again"
            ))
        } else {
            err
        }
    })
}

fn remove_token(store: &dyn TokenStore, ui: &mut dyn Ui, profile: &str) -> anyhow::Result<()> {
    match store.delete(profile) {
        Ok(()) => ui.say(&format!(
            "Token of profile `{profile}` removed from the system keychain. \
             Also revoke it in SourceCraft: Home -> Access -> Personal access tokens \
             (`mcp-{profile}`)."
        )),
        Err(AuthError::NotFound { .. }) => {
            ui.say(&format!("No token stored for profile `{profile}`."));
        }
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use mcp_kit::approval::testing::MemoryStore as MemoryApprovals;
    use sourcecraft_api::ApiToken;
    use sourcecraft_api::auth::MemoryStore;

    use super::*;
    use crate::ui::testing::ScriptedUi;
    use crate::verify::testing::FakeVerifier;

    const NO_BROWSER: BrowserDecision = BrowserDecision::Skip(crate::browser::SkipReason::Flag);

    fn verifier() -> FakeVerifier {
        FakeVerifier {
            valid_token: "good-token".into(),
        }
    }

    #[tokio::test]
    async fn login_status_logout() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path());
        let store = MemoryStore::new();
        let mut ui = ScriptedUi::default();

        status(&store, &repo, None, &mut ui, "ci").unwrap();
        assert!(ui.text().contains("Token:     not found"));

        ui.tokens = ["good-token".to_owned()].into();
        login(&store, &repo, Some(&verifier()), &mut ui, "ci", NO_BROWSER)
            .await
            .unwrap();
        assert_eq!(store.get("ci").unwrap().expose(), "good-token");
        assert_eq!(repo.get("ci").unwrap(), Some(ProfileSettings::default()));

        let mut ui = ScriptedUi::default();
        status(&store, &repo, None, &mut ui, "ci").unwrap();
        let text = ui.text();
        assert!(text.contains("Token:     stored"), "{text}");
        assert!(text.contains("Access:    read-only"), "{text}");
        assert!(!text.contains("none saved"), "{text}");
        assert!(!text.contains("good-token"));

        let mut ui = ScriptedUi::default();
        logout(&store, &repo, None, &mut ui, "ci", false).unwrap();
        assert!(!store.contains("ci").unwrap());
        assert!(repo.get("ci").unwrap().is_some());

        // Повторный logout — не ошибка; --forget удаляет настройки.
        logout(&store, &repo, None, &mut ui, "ci", true).unwrap();
        assert!(ui.text().contains("No token stored"));
        assert_eq!(repo.get("ci").unwrap(), None);
    }

    #[tokio::test]
    async fn login_keeps_existing_settings_and_replaces_token() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path());
        let store = MemoryStore::new();
        let settings = ProfileSettings {
            client: Some("codex".into()),
            allow_write: true,
            allow_path: vec![dir.path().join("files")],
            allow_secret_values: true,
            base_url: Some("https://sc.example.com".into()),
            toolsets: vec!["issues".into()],
            ..Default::default()
        };
        repo.upsert("codex", settings.clone()).unwrap();
        store.set("codex", &ApiToken::new("old")).unwrap();

        let mut ui = ScriptedUi {
            tokens: ["new".to_owned()].into(),
            ..Default::default()
        };
        login::<FakeVerifier>(&store, &repo, None, &mut ui, "codex", NO_BROWSER)
            .await
            .unwrap();
        assert_eq!(store.get("codex").unwrap().expose(), "new");
        assert_eq!(repo.get("codex").unwrap(), Some(settings));
        assert!(ui.text().contains("Token replaced"));
    }

    #[test]
    fn forget_removes_the_approval_first() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path());
        let store = MemoryStore::new();
        let settings = ProfileSettings {
            allow_write: true,
            ..ProfileSettings::default()
        };
        let access = settings.config().access;
        repo.upsert("ci", settings.clone()).unwrap();
        store.set("ci", &ApiToken::new("token")).unwrap();

        // Одобрение не удалить: остаются и токен, и настройки.
        let broken = MemoryApprovals {
            broken: true,
            ..MemoryApprovals::default()
        };
        broken.save("ci", &access).unwrap();
        let mut ui = ScriptedUi::default();
        let err = logout(&store, &repo, Some(&broken), &mut ui, "ci", true).unwrap_err();
        assert!(
            format!("{err:#}").contains("nothing was removed"),
            "{err:#}"
        );
        assert!(store.contains("ci").unwrap());
        assert!(repo.get("ci").unwrap().is_some());
        assert!(ui.output.is_empty(), "{}", ui.text());

        // Обычный logout не трогает ни настройки, ни одобрение.
        let approvals = MemoryApprovals {
            broken: false,
            ..broken
        };
        logout(&store, &repo, Some(&approvals), &mut ui, "ci", false).unwrap();
        assert!(!store.contains("ci").unwrap());
        assert_eq!(repo.get("ci").unwrap(), Some(settings));
        assert_eq!(approvals.load("ci").unwrap(), Some(access.clone()));

        logout(&store, &repo, Some(&approvals), &mut ui, "ci", true).unwrap();
        assert_eq!(approvals.load("ci").unwrap(), None);
        assert_eq!(repo.get("ci").unwrap(), None);

        // Профиля в файле нет, а одобрение осталось.
        approvals.save("ci", &access).unwrap();
        logout(&store, &repo, Some(&approvals), &mut ui, "ci", true).unwrap();
        assert_eq!(approvals.load("ci").unwrap(), None);
        assert!(ui.text().contains("has no saved settings"), "{}", ui.text());
    }

    /// Вывод `auth status` профиля `ci` без токена.
    fn status_text(
        repo: &ProfileRepo,
        approvals: Option<&dyn ApprovalStore>,
    ) -> (String, anyhow::Result<()>) {
        let mut ui = ScriptedUi::default();
        let result = status(&MemoryStore::new(), repo, approvals, &mut ui, "ci");
        (ui.text(), result)
    }

    #[test]
    fn status_shows_the_default_settings() {
        let dir = tempfile::tempdir().unwrap();
        let (text, result) = status_text(&ProfileRepo::in_dir(dir.path()), None);
        result.unwrap();
        for line in [
            "Settings:  none saved (defaults)",
            "Access:    read-only (read tools only)",
            "Approval:  not used on this platform",
            "Secrets:   showing values off, keychain sources off",
            "API:       https://api.sourcecraft.tech/",
            "Limits:    60 s per request, 262144 bytes per response",
            "Logs:      SOURCECRAFT_MCP_LOG, then RUST_LOG, otherwise warn",
            "Dynamic:   off",
            "tools.toml (not found)",
            "Toolsets:  all",
            "custom tools: 0 defined, 0 enabled",
            "Change the settings in `sourcecraft-mcp ui`",
        ] {
            assert!(text.contains(line), "{line}: {text}");
        }
    }

    #[test]
    fn status_shows_the_settings_in_effect() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path().join("config"));
        let files = dir.path().canonicalize().unwrap().join("files");
        std::fs::create_dir(&files).unwrap();
        let project = dir.path().join("project.toml");
        std::fs::write(&project, tools::tests::SAMPLE).unwrap();
        let settings = ProfileSettings {
            allow_path: vec![files.clone()],
            allow_secret_values: true,
            allow_keychain_source: true,
            base_url: Some("https://sc.example.com".into()),
            toolsets: vec!["issues".into()],
            dynamic_toolsets: true,
            tools_file: vec![project],
            timeout: Some(5),
            max_response_bytes: Some(2048),
            log_level: Some("debug".into()),
            ..ProfileSettings::default()
        };
        let access = settings.config().access;
        repo.upsert("ci", settings).unwrap();
        // На Windows canonicalize даёт verbatim-путь (`\\?\C:\…`), а в выводе он без префикса.
        let files = files.display().to_string();
        let files = files.strip_prefix(r"\\?\").unwrap_or(&files);

        // Ничего не одобрено: только чтение, без разрешений, адрес по умолчанию.
        let approvals = MemoryApprovals::default();
        let (text, result) = status_text(&repo, Some(&approvals));
        result.unwrap();
        for line in [
            "Approval:  not approved on this Mac",
            "Warning:   profile `ci`",
            "Secrets:   showing values off, keychain sources off",
            "API:       https://api.sourcecraft.tech/",
            "Warning:   the API address of profile `ci` is not approved",
        ] {
            assert!(text.contains(line), "{line}: {text}");
        }
        assert!(!text.contains(files), "{text}");

        approvals.save("ci", &access).unwrap();
        let (text, result) = status_text(&repo, Some(&approvals));
        result.unwrap();
        for line in [
            files,
            "Approval:  approved on this Mac",
            "Secrets:   showing values on, keychain sources on",
            "API:       https://sc.example.com/",
            "Limits:    5 s per request, 2048 bytes per response",
            "Logs:      debug",
            "Dynamic:   on",
            "project.toml",
            "Toolsets:  issues",
            // `comment_issue` выше уровня профиля.
            "custom tools: 2 defined, 1 enabled",
        ] {
            assert!(text.contains(line), "{line}: {text}");
        }
        assert!(!text.contains("Warning:"), "{text}");
    }

    #[test]
    fn status_shows_why_the_server_cannot_start() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path());
        let cases = [
            ("toolsets = [\"nope\"]", "nope"),
            ("allow_path = [\"relative\"]", "relative"),
            ("timeout = 0", "timeout"),
            ("log_level = \"a=b=c\"", "log_level"),
            ("base_url = \"http://u:hunter2@sc.test\"", "base_url"),
            ("tools_file = [\"/no/such/file.toml\"]", "file.toml"),
        ];
        for (line, expected) in cases {
            std::fs::write(repo.path(), format!("[profiles.ci]\n{line}\n")).unwrap();
            let (text, result) = status_text(&repo, None);
            let err = result.expect_err(line).to_string();
            assert!(err.contains(expected), "{line}: {err}");
            assert!(err.contains("`sourcecraft-mcp ui`"), "{line}: {err}");
            assert!(text.contains(expected), "{line}: {text}");
            assert!(!err.contains("hunter2") && !text.contains("hunter2"));
        }
    }

    #[test]
    fn status_shows_effective_access() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path());
        // Профиль старой версии: удаление без записи сохранено как есть.
        std::fs::write(repo.path(), "[profiles.ci]\nallow_destructive = true\n").unwrap();
        let (text, result) = status_text(&repo, None);
        result.unwrap();
        assert!(text.contains("Access:    destructive ("), "{text}");
        assert!(
            text.contains("Approval:  not used on this platform"),
            "{text}"
        );
    }

    #[test]
    fn status_shows_the_approval_on_macos() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path());
        repo.upsert(
            "ci",
            ProfileSettings {
                allow_destructive: true,
                ..ProfileSettings::default()
            },
        )
        .unwrap();
        let approvals = MemoryApprovals::default();
        let (text, _) = status_text(&repo, Some(&approvals));
        assert!(text.contains("Access:    read-only"), "{text}");
        assert!(
            text.contains("Approval:  not approved on this Mac"),
            "{text}"
        );
        assert!(text.contains("sourcecraft-mcp ui"), "{text}");

        approvals
            .save("ci", &ProfileAccess::new(AccessLevel::Write, vec![]))
            .unwrap();
        let (text, _) = status_text(&repo, Some(&approvals));
        assert!(text.contains("Access:    write"), "{text}");
        assert!(
            text.contains("Approval:  only `write` is approved on this Mac"),
            "{text}"
        );
        assert!(text.contains("Warning:   profile `ci`"), "{text}");
    }

    #[tokio::test]
    async fn login_rejects_invalid_token() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path());
        let store = MemoryStore::new();
        let mut ui = ScriptedUi {
            tokens: ["bad".to_owned()].into(),
            ..Default::default()
        };
        assert!(
            login(&store, &repo, Some(&verifier()), &mut ui, "ci", NO_BROWSER)
                .await
                .is_err()
        );
        assert!(!store.contains("ci").unwrap());
        assert_eq!(repo.get("ci").unwrap(), None);
    }
}
