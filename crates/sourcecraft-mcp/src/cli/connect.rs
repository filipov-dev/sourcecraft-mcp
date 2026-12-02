//! `sourcecraft-mcp connect` — подключение сервера к MCP-клиенту.
//!
//! Сценарий: инструкция по созданию токена и форма создания в браузере → скрытый ввод →
//! проверка `GET /user` → токен в системное хранилище, профиль в `profiles.toml` → регистрация
//! `serve --profile <имя>` в клиенте после подтверждения. Новый профиль — только чтение;
//! настройки существующего не меняются (их меняет `sourcecraft-mcp ui`). Токен не попадает ни
//! в аргументы, ни в конфигурацию клиента.

use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::Args;
use mcp_kit::AccessLevel;
use mcp_kit::approval;
use mcp_kit::registrations::ConfigPaths;
use sourcecraft_api::ApiToken;
use sourcecraft_api::auth::{KEYRING_SERVICE, KeyringStore, TokenStore};

use crate::browser::{BrowserDecision, BrowserEnv, SkipReason, TOKEN_FORM_URL, decide};
use crate::clients::claude::{self, CommandRunner, SystemRunner};
use crate::clients::{ClientKind, EXE_STEM, SERVER_NAME, Scope, ServerSpec, codex};
use crate::profiles::{ProfileRepo, validate_profile_name};
use crate::ui::{TerminalUi, Ui};
use crate::verify::{ApiVerifier, TokenVerifier};

/// Документация SourceCraft о персональных токенах.
pub const PAT_DOCS_URL: &str = "https://sourcecraft.dev/portal/docs/en/sourcecraft/security/pat";

#[derive(Debug, Args)]
#[command(after_help = "\
The token is read with hidden input and stored only in the system keychain \
(macOS Keychain, Windows Credential Manager or Secret Service on Linux) under the profile name. \
The client config gets only the command `sourcecraft-mcp serve --profile <profile>`.

A new profile is read-only; an existing profile keeps its settings. Change the access and the \
other settings in `sourcecraft-mcp ui`.

The token is checked at the approved API address of the profile, or at the standard one. For \
another server, connect with --skip-check, then set the address in `sourcecraft-mcp ui`.

If the client already has a `sourcecraft` entry that runs sourcecraft-mcp, Codex gets the new \
command and keeps the rest of the entry. Claude Code can only replace the whole entry, so connect \
first reads the entry: if it already has this command, it stays as it is; if it sets environment \
variables, connect changes nothing (even with --yes) and says what to do.

When a new token is needed, the token creation page opens in the default browser; over SSH, \
without a graphical session or with --no-browser only its link is printed.

Use a separate token and profile for every client, so each can be revoked on its own.")]
pub struct ConnectArgs {
    /// MCP client to register the server in.
    #[arg(value_enum)]
    pub client: ClientKind,
    /// Token profile name. Defaults to the client name.
    #[arg(long)]
    pub profile: Option<String>,
    /// Where to register the server in the client. Codex supports only `user`.
    #[arg(long, value_enum, default_value_t = Scope::User)]
    pub scope: Scope,
    /// Do not ask for confirmation before changing the client config.
    #[arg(long, short = 'y')]
    pub yes: bool,
    /// Store the token without checking it against the SourceCraft API.
    #[arg(long)]
    pub skip_check: bool,
    /// Do not open the token creation page in a browser; only print its link.
    #[arg(long)]
    pub no_browser: bool,
}

impl ConnectArgs {
    /// Имя профиля: явное или по имени клиента.
    fn profile(&self) -> &str {
        self.profile
            .as_deref()
            .unwrap_or_else(|| self.client.name())
    }
}

pub async fn run(args: ConnectArgs) -> anyhow::Result<()> {
    let exe = mcp_kit::exe::registration_path()
        .context("cannot determine the path of sourcecraft-mcp")?;
    let codex_home = match args.client {
        ClientKind::Codex => codex::default_codex_home()?,
        ClientKind::ClaudeCode => PathBuf::new(),
    };
    let repo = ProfileRepo::open_default()?;
    let verifier = if args.skip_check {
        None
    } else {
        let approvals = approval::platform_store(EXE_STEM);
        Some(ApiVerifier::for_profile(
            &repo,
            approvals.as_deref(),
            args.profile(),
        )?)
    };
    let mut env = ConnectEnv {
        store: &KeyringStore,
        repo: &repo,
        verifier: verifier.as_ref(),
        runner: &mut SystemRunner,
        ui: &mut TerminalUi,
        exe,
        paths: ConfigPaths::discover(std::env::current_dir().ok().as_deref()),
        codex_home,
        browser: decide(args.no_browser, &BrowserEnv::current()),
    };
    connect(&mut env, &args).await
}

/// Зависимости `connect`; в тестах подменяются хранилищем в памяти и временными каталогами.
pub struct ConnectEnv<'a, V> {
    pub store: &'a dyn TokenStore,
    pub repo: &'a ProfileRepo,
    /// Проверка токена; `None` — без проверки (`--skip-check`).
    pub verifier: Option<&'a V>,
    pub runner: &'a mut dyn CommandRunner,
    pub ui: &'a mut dyn Ui,
    pub exe: PathBuf,
    /// Файлы, в которых ищется готовая запись Claude Code.
    pub paths: ConfigPaths,
    pub codex_home: PathBuf,
    /// Открывать ли форму создания токена в браузере (решается в `run` по флагу и окружению).
    pub browser: BrowserDecision,
}

/// Инструкция по заполнению формы создания токена.
///
/// Форма не принимает параметров URL, а по умолчанию предлагает пустое имя, срок 1 день,
/// доступ ко всем репозиториям и роль по умолчанию — поэтому подсказываем, что поменять.
pub fn token_instructions(profile: &str, allow_write: bool) -> String {
    let roles = if allow_write {
        "the repository roles this agent needs to read and change data"
    } else {
        "read-only repository roles (the server runs read-only)"
    };
    format!(
        "Create a personal access token for profile `{profile}` in SourceCraft:\n\
         \x20 {TOKEN_FORM_URL}\n\
         \x20 - Name: mcp-{profile}\n\
         \x20 - Expiration: longer than the default 1 day (up to 1 year)\n\
         \x20 - Roles: {roles}\n\
         \x20 - Repositories: optionally limit access to the ones the agent needs\n\
         \x20 Click \"Generate token\" and copy the value: SourceCraft shows it only once.\n\
         \x20 Roles reference: {PAT_DOCS_URL}"
    )
}

/// Запрашивает новый токен: инструкция, форма создания в браузере (если `browser` разрешает),
/// скрытый ввод. Общий шаг `connect` и `auth login`.
pub fn prompt_new_token(
    ui: &mut dyn Ui,
    profile: &str,
    allow_write: bool,
    browser: BrowserDecision,
) -> anyhow::Result<ApiToken> {
    // Ссылка печатается всегда, чтобы её можно было скопировать.
    ui.say(&token_instructions(profile, allow_write));
    match browser {
        BrowserDecision::Open => match ui.open_url(TOKEN_FORM_URL) {
            Ok(()) => ui.say("Opened the token creation page in your browser."),
            Err(err) => ui.say(&format!(
                "Could not open a browser ({err}); open the link above yourself."
            )),
        },
        BrowserDecision::Skip(SkipReason::Ssh) => {
            ui.say("SSH session: open the link above in a browser on your computer.");
        }
        BrowserDecision::Skip(SkipReason::NoDisplay) => {
            ui.say("No graphical session: open the link above in a browser.");
        }
        BrowserDecision::Skip(SkipReason::Flag) => {}
    }
    let token = ui
        .read_token(&format!(
            "Paste the token for profile `{profile}` (input is hidden): "
        ))
        .context("failed to read the token")?;
    if token.expose().is_empty() {
        bail!("empty token; nothing was stored");
    }
    Ok(token)
}

pub async fn connect<V: TokenVerifier>(
    env: &mut ConnectEnv<'_, V>,
    args: &ConnectArgs,
) -> anyhow::Result<()> {
    let client = args.client;
    let profile = args.profile();
    validate_profile_name(profile)?;
    let spec = ServerSpec::new(SERVER_NAME, &env.exe, profile)?;

    // Проверки клиента — до ввода токена, чтобы не просить токен зря.
    let up_to_date = match client {
        ClientKind::ClaudeCode => claude::is_up_to_date(&env.paths, args.scope, &spec)?,
        ClientKind::Codex => {
            codex::ensure_scope(args.scope)?;
            false
        }
    };
    if client == ClientKind::ClaudeCode && !up_to_date {
        claude::ensure_available(env.runner)?;
    }
    let mut settings = env.repo.settings(profile)?;

    let stored = env.store.contains(profile)?;
    let token = if stored {
        env.ui.say(&format!(
            "Using the token already stored for profile `{profile}`. \
             To replace it run `sourcecraft-mcp auth login --profile {profile}`."
        ));
        env.store.get(profile)?
    } else {
        // Роли в подсказке — по уровню доступа профиля.
        let allow_write = settings.config().access.level != AccessLevel::Read;
        prompt_new_token(env.ui, profile, allow_write, env.browser)?
    };

    match env.verifier {
        Some(verifier) => {
            let user = verifier.verify(&token).await?;
            env.ui.say(&format!(
                "Token is valid: signed in to SourceCraft as `{user}`."
            ));
        }
        None => env.ui.say("Skipping the token check (--skip-check)."),
    }

    if !stored {
        env.store.set(profile, &token)?;
        env.ui.say(&format!(
            "Token saved in the system keychain (service `{KEYRING_SERVICE}`, account `{profile}`)."
        ));
    }
    settings.client = Some(client.name().to_owned());
    env.repo.upsert(profile, settings)?;
    env.ui.say(&format!(
        "Profile `{profile}` saved to {}.",
        env.repo.path().display()
    ));

    let registered = match client {
        ClientKind::ClaudeCode if up_to_date => {
            env.ui.say("Claude Code config already up to date.");
            true
        }
        ClientKind::ClaudeCode => {
            claude::register(env.runner, env.ui, args.scope, &spec, args.yes)?
        }
        ClientKind::Codex => codex::register(env.ui, &env.codex_home, &spec, args.yes)?,
    };
    if registered {
        env.ui.say(&format!(
            "Done: {} now runs `{}`. Restart the client to pick it up.",
            client.display_name(),
            spec.display()
        ));
    } else {
        env.ui.say(&format!(
            "{} config was not changed. The token and profile are kept; re-run \
             `sourcecraft-mcp connect {}` to register later.",
            client.display_name(),
            client.name()
        ));
    }
    env.ui.say(&format!(
        "Change the access and the other settings of the profile in `{EXE_STEM} ui`."
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use sourcecraft_api::ApiToken;
    use sourcecraft_api::auth::MemoryStore;

    use super::*;
    use crate::clients::TEST_EXE;
    use crate::clients::claude::testing::FakeRunner;
    use crate::profiles::ProfileSettings;
    use crate::ui::testing::ScriptedUi;
    use crate::verify::testing::FakeVerifier;

    struct Fixture {
        _dir: tempfile::TempDir,
        store: MemoryStore,
        repo: ProfileRepo,
        verifier: FakeVerifier,
        runner: FakeRunner,
        ui: ScriptedUi,
        paths: ConfigPaths,
        codex_home: PathBuf,
        browser: BrowserDecision,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            Self {
                store: MemoryStore::new(),
                repo: ProfileRepo::in_dir(dir.path().join("config")),
                verifier: FakeVerifier {
                    valid_token: "good-token".into(),
                },
                runner: FakeRunner::default(),
                ui: ScriptedUi::default(),
                paths: ConfigPaths {
                    claude_json: Some(dir.path().join(".claude.json")),
                    project_mcp_json: Some(dir.path().join(".mcp.json")),
                    codex_config: None,
                },
                codex_home: dir.path().join("codex"),
                browser: BrowserDecision::Skip(SkipReason::Flag),
                _dir: dir,
            }
        }

        async fn connect(&mut self, args: &ConnectArgs) -> anyhow::Result<()> {
            let mut env = ConnectEnv {
                store: &self.store,
                repo: &self.repo,
                verifier: (!args.skip_check).then_some(&self.verifier),
                runner: &mut self.runner,
                ui: &mut self.ui,
                exe: PathBuf::from(TEST_EXE),
                paths: self.paths.clone(),
                codex_home: self.codex_home.clone(),
                browser: self.browser,
            };
            connect(&mut env, args).await
        }

        /// Записывает запись `sourcecraft` в конфигурацию Claude Code (`.claude.json` или
        /// `.mcp.json`).
        fn claude_entry(&self, scope: Scope, command: &str, env: serde_json::Value) {
            let path = match scope {
                Scope::User => &self.paths.claude_json,
                Scope::Project => &self.paths.project_mcp_json,
            };
            let config = serde_json::json!({"mcpServers": {"sourcecraft": {
                "command": command, "args": ["serve", "--profile", "claude-code"], "env": env
            }}});
            fs::write(path.as_ref().unwrap(), config.to_string()).unwrap();
        }
    }

    fn claude_spec() -> ServerSpec {
        ServerSpec::new(SERVER_NAME, TEST_EXE.as_ref(), "claude-code").unwrap()
    }

    fn args(client: ClientKind) -> ConnectArgs {
        ConnectArgs {
            client,
            profile: None,
            scope: Scope::User,
            yes: false,
            skip_check: false,
            no_browser: false,
        }
    }

    #[tokio::test]
    async fn codex_flow_stores_token_profile_and_config() {
        let mut fx = Fixture::new();
        fx.ui.tokens = [" good-token \n".to_owned()].into();
        fx.ui.answers = [true].into();
        fx.connect(&args(ClientKind::Codex)).await.unwrap();

        assert_eq!(fx.store.get("codex").unwrap().expose(), "good-token");
        // Новый профиль — с настройками по умолчанию: только чтение.
        assert_eq!(
            fx.repo.get("codex").unwrap(),
            Some(ProfileSettings {
                client: Some("codex".into()),
                ..ProfileSettings::default()
            })
        );

        let config = fs::read_to_string(codex::config_path(&fx.codex_home)).unwrap();
        assert!(
            config.contains(r#"args = ["serve", "--profile", "codex"]"#),
            "{config}"
        );
        let output = fx.ui.text();
        assert!(output.contains("in `sourcecraft-mcp ui`"), "{output}");
        assert!(output.contains("mcp-codex"));
        assert!(output.contains("test-user"));
        // Токен не выводится и не попадает в конфигурацию клиента.
        assert!(!output.contains("good-token"));
        assert!(!config.contains("good-token"));
        assert!(fx.runner.calls.is_empty());
    }

    #[tokio::test]
    async fn an_existing_profile_keeps_its_settings() {
        let mut fx = Fixture::new();
        fx.store.set("codex", &ApiToken::new("good-token")).unwrap();
        let settings = ProfileSettings {
            client: None,
            allow_write: true,
            allow_destructive: true,
            allow_path: vec![fx._dir.path().join("files")],
            toolsets: vec!["issues".into()],
            allow_secret_values: true,
            allow_keychain_source: true,
            base_url: Some("https://sc.example.com".into()),
            dynamic_toolsets: true,
            tools_file: vec![fx._dir.path().join("tools.toml")],
            timeout: Some(5),
            max_response_bytes: Some(2048),
            log_level: Some("debug".into()),
        };
        fx.repo.upsert("codex", settings.clone()).unwrap();
        let mut args = args(ClientKind::Codex);
        args.yes = true;
        fx.connect(&args).await.unwrap();
        assert_eq!(
            fx.repo.get("codex").unwrap(),
            Some(ProfileSettings {
                client: Some("codex".into()),
                ..settings
            })
        );
        // Настройки профиля в регистрацию не попадают.
        let config = fs::read_to_string(codex::config_path(&fx.codex_home)).unwrap();
        assert!(
            config.contains(r#"args = ["serve", "--profile", "codex"]"#),
            "{config}"
        );
    }

    #[tokio::test]
    async fn an_entry_with_removed_flags_is_updated() {
        let mut fx = Fixture::new();
        fx.store.set("codex", &ApiToken::new("good-token")).unwrap();
        fs::create_dir_all(&fx.codex_home).unwrap();
        fs::write(
            codex::config_path(&fx.codex_home),
            format!(
                "[mcp_servers.sourcecraft]\ncommand = {:?}\nargs = [\"serve\", \
                 \"--allow-write\"]\nstartup_timeout_sec = 30\n",
                TEST_EXE
            ),
        )
        .unwrap();
        let mut args = args(ClientKind::Codex);
        args.yes = true;
        fx.connect(&args).await.unwrap();
        let config = fs::read_to_string(codex::config_path(&fx.codex_home)).unwrap();
        assert!(
            config.contains(r#"args = ["serve", "--profile", "codex"]"#),
            "{config}"
        );
        assert!(config.contains("startup_timeout_sec = 30"), "{config}");
        assert!(!config.contains("--allow-write"), "{config}");
        assert!(!fx.repo.get("codex").unwrap().unwrap().allow_write);
    }

    #[tokio::test]
    async fn opens_token_form_in_browser() {
        let mut fx = Fixture::new();
        fx.browser = BrowserDecision::Open;
        fx.ui.tokens = ["good-token".to_owned()].into();
        let mut args = args(ClientKind::Codex);
        args.yes = true;
        fx.connect(&args).await.unwrap();
        assert_eq!(fx.ui.opened, [TOKEN_FORM_URL]);
        let text = fx.ui.text();
        assert!(text.contains(TOKEN_FORM_URL), "{text}");
        assert!(text.contains("Name: mcp-codex"), "{text}");
        assert!(text.contains("Opened the token creation page"), "{text}");
    }

    #[tokio::test]
    async fn browser_failure_or_ssh_only_prints_link() {
        let mut fx = Fixture::new();
        fx.browser = BrowserDecision::Open;
        fx.ui.open_fails = true;
        fx.ui.tokens = ["good-token".to_owned()].into();
        let mut args = args(ClientKind::Codex);
        args.yes = true;
        fx.connect(&args).await.unwrap();
        let text = fx.ui.text();
        assert!(text.contains(TOKEN_FORM_URL), "{text}");
        assert!(text.contains("Could not open a browser"), "{text}");
        assert!(fx.store.contains("codex").unwrap());

        let mut fx = Fixture::new();
        fx.browser = BrowserDecision::Skip(SkipReason::Ssh);
        fx.ui.tokens = ["good-token".to_owned()].into();
        fx.connect(&args).await.unwrap();
        assert!(fx.ui.opened.is_empty());
        let text = fx.ui.text();
        assert!(text.contains(TOKEN_FORM_URL), "{text}");
        assert!(text.contains("SSH session"), "{text}");
    }

    #[tokio::test]
    async fn stored_token_does_not_open_browser() {
        let mut fx = Fixture::new();
        fx.browser = BrowserDecision::Open;
        fx.store.set("codex", &ApiToken::new("good-token")).unwrap();
        let mut args = args(ClientKind::Codex);
        args.yes = true;
        fx.connect(&args).await.unwrap();
        assert!(fx.ui.opened.is_empty());
    }

    #[test]
    fn instructions_name_roles_and_expiry() {
        let read = token_instructions("codex", false);
        assert!(read.contains("mcp-codex"));
        assert!(read.contains("read-only repository roles"));
        assert!(read.contains("1 day"));
        assert!(read.contains(PAT_DOCS_URL));
        let write = token_instructions("codex", true);
        assert!(write.contains("read and change data"));
    }

    #[tokio::test]
    async fn invalid_token_is_not_stored() {
        let mut fx = Fixture::new();
        fx.ui.tokens = ["bad-token".to_owned()].into();
        let err = fx.connect(&args(ClientKind::Codex)).await.unwrap_err();
        assert!(err.to_string().contains("rejected the token"));
        assert!(!fx.store.contains("codex").unwrap());
        assert_eq!(fx.repo.get("codex").unwrap(), None);
        assert!(!codex::config_path(&fx.codex_home).exists());
    }

    #[tokio::test]
    async fn skip_check_stores_unverified_token() {
        let mut fx = Fixture::new();
        fx.ui.tokens = ["bad-token".to_owned()].into();
        let mut args = args(ClientKind::Codex);
        args.skip_check = true;
        args.yes = true;
        args.profile = Some("codex-ci".into());
        fx.connect(&args).await.unwrap();
        assert!(fx.store.contains("codex-ci").unwrap());
        assert!(fx.ui.questions.is_empty());
        let config = fs::read_to_string(codex::config_path(&fx.codex_home)).unwrap();
        assert!(config.contains(r#"args = ["serve", "--profile", "codex-ci"]"#));
    }

    #[tokio::test]
    async fn empty_token_is_rejected() {
        let mut fx = Fixture::new();
        fx.ui.tokens = ["  ".to_owned()].into();
        let err = fx.connect(&args(ClientKind::Codex)).await.unwrap_err();
        assert!(err.to_string().contains("empty token"));
        assert!(!fx.store.contains("codex").unwrap());
    }

    #[tokio::test]
    async fn claude_flow_reuses_stored_token() {
        let mut fx = Fixture::new();
        fx.store
            .set("claude-code", &ApiToken::new("good-token"))
            .unwrap();
        fx.ui.answers = [true].into();
        let mut args = args(ClientKind::ClaudeCode);
        args.scope = Scope::Project;
        fx.connect(&args).await.unwrap();

        // Токен не запрашивался повторно.
        assert!(fx.ui.tokens.is_empty());
        assert_eq!(
            fx.runner.calls,
            [
                vec!["--version".to_owned()],
                claude::add_args(
                    Scope::Project,
                    &ServerSpec {
                        name: SERVER_NAME.into(),
                        command: TEST_EXE.into(),
                        args: vec!["serve".into(), "--profile".into(), "claude-code".into()],
                    }
                )
            ]
        );
        assert!(fx.repo.get("claude-code").unwrap().is_some());
    }

    #[tokio::test]
    async fn claude_entry_with_environment_is_not_replaced() {
        for (scope, yes) in [
            (Scope::User, false),
            (Scope::User, true),
            (Scope::Project, true),
        ] {
            let mut fx = Fixture::new();
            let env = serde_json::json!({"HTTPS_PROXY": "s3cr3t", "RUST_LOG": "s3cr3t"});
            fx.claude_entry(scope, "/old/sourcecraft-mcp", env);
            fx.ui.tokens = ["good-token".to_owned()].into();
            let mut args = args(ClientKind::ClaudeCode);
            args.scope = scope;
            args.yes = yes;
            let err = format!("{:#}", fx.connect(&args).await.unwrap_err());
            for expected in [
                "`sourcecraft`",
                "(HTTPS_PROXY, RUST_LOG)",
                &format!("`{}`", claude_spec().display()),
                &format!("`claude mcp remove --scope {} sourcecraft`", scope.as_str()),
            ] {
                assert!(err.contains(expected), "{expected}\n{err}");
            }
            assert!(!err.contains("s3cr3t"), "{err}");
            // Ни токен, ни профиль, ни Claude Code не тронуты.
            assert!(fx.runner.calls.is_empty());
            assert!(fx.ui.output.is_empty() && fx.ui.questions.is_empty());
            assert!(!fx.store.contains("claude-code").unwrap());
            assert_eq!(fx.repo.get("claude-code").unwrap(), None);
        }

        // Переменные записи в другой области не мешают.
        let mut fx = Fixture::new();
        let env = serde_json::json!({"RUST_LOG": "info"});
        fx.claude_entry(Scope::Project, "/old/sourcecraft-mcp", env);
        fx.store
            .set("claude-code", &ApiToken::new("good-token"))
            .unwrap();
        let mut args = args(ClientKind::ClaudeCode);
        args.yes = true;
        fx.connect(&args).await.unwrap();
        assert_eq!(fx.runner.calls.len(), 2);
    }

    #[tokio::test]
    async fn claude_entry_with_the_same_command_stays() {
        let mut fx = Fixture::new();
        let env = serde_json::json!({"RUST_LOG": "info"});
        fx.claude_entry(Scope::User, TEST_EXE, env);
        fx.store
            .set("claude-code", &ApiToken::new("good-token"))
            .unwrap();
        let mut args = args(ClientKind::ClaudeCode);
        args.yes = true;
        fx.connect(&args).await.unwrap();
        assert!(fx.runner.calls.is_empty());
        let text = fx.ui.text();
        assert!(text.contains("already up to date"), "{text}");
        assert!(fx.repo.get("claude-code").unwrap().is_some());
    }

    #[tokio::test]
    async fn claude_entry_without_environment_is_replaced() {
        let mut fx = Fixture::new();
        fx.claude_entry(Scope::User, "/old/sourcecraft-mcp", serde_json::json!({}));
        fx.store
            .set("claude-code", &ApiToken::new("good-token"))
            .unwrap();
        fx.runner.results = [
            claude::CommandOutput {
                success: true,
                ..Default::default()
            },
            claude::CommandOutput {
                stderr: "MCP server sourcecraft already exists in user config".into(),
                ..Default::default()
            },
        ]
        .into();
        let mut args = args(ClientKind::ClaudeCode);
        args.yes = true;
        fx.connect(&args).await.unwrap();
        let spec = claude_spec();
        assert_eq!(
            fx.runner.calls[1..],
            [
                claude::add_args(Scope::User, &spec),
                claude::remove_args(Scope::User, &spec),
                claude::add_args(Scope::User, &spec),
            ]
        );
    }

    #[tokio::test]
    async fn unreadable_claude_config_stops_connect() {
        let mut fx = Fixture::new();
        fs::write(fx.paths.claude_json.as_ref().unwrap(), "{broken").unwrap();
        let mut args = args(ClientKind::ClaudeCode);
        args.yes = true;
        let err = fx.connect(&args).await.unwrap_err().to_string();
        assert!(err.contains("nothing was changed"), "{err}");
        assert!(fx.runner.calls.is_empty());

        // Файл другой области не мешает.
        fx.store
            .set("claude-code", &ApiToken::new("good-token"))
            .unwrap();
        args.scope = Scope::Project;
        fx.connect(&args).await.unwrap();
        assert_eq!(fx.runner.calls.len(), 2);
    }

    #[tokio::test]
    async fn codex_rejects_project_scope_before_token_input() {
        let mut fx = Fixture::new();
        let mut args = args(ClientKind::Codex);
        args.scope = Scope::Project;
        assert!(fx.connect(&args).await.is_err());
        assert!(fx.ui.output.is_empty());
    }

    #[tokio::test]
    async fn invalid_profile_name_is_rejected() {
        let mut fx = Fixture::new();
        let mut args = args(ClientKind::Codex);
        args.profile = Some("--evil".into());
        assert!(fx.connect(&args).await.is_err());
    }
}
