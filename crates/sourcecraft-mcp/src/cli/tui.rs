//! `sourcecraft-mcp ui` — TUI профилей ([`mcp_kit::tui`]): профили и их настройки, права и
//! одобрение на macOS, регистрации в Claude Code и Codex, проверка токена в SourceCraft и
//! инструменты с вызовом.
//!
//! Настройки сервера через stdio меняются только здесь. В этом модуле — сервисная часть
//! ([`SourceCraftAdapter`]): чтение и запись `profiles.toml`, проверка настроек как при
//! запуске ([`check_config`]), состояние токена (без самого токена), проверка токена и ролей
//! пользователя запросами к API, сборка сервера и повторная регистрация. Сервер собирается
//! так же, как `serve` через stdio ([`Setup`]): действуют только одобренные права, в том
//! числе адрес API; наборы — [`ProfileConfig::console_toolsets`].

use std::path::{Path, PathBuf};

use anyhow::anyhow;
use clap::Args;
use mcp_kit::approval;
use mcp_kit::call::Session;
use mcp_kit::registrations::{self, Registration, ServerIdentity};
use mcp_kit::removed;
use mcp_kit::settings::{GrantKind, GrantSpec, ProfileConfig, SettingsSpec, ToolsetChoice};
use mcp_kit::tui::{self, Field, ProfileView, ServiceAdapter};
use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool};
use serde_json::{Value, json};
use sourcecraft_api::DEFAULT_BASE_URL;
use sourcecraft_api::auth::{KeyringStore, TokenStore};
use sourcecraft_mcp_core::available_toolsets;

use crate::cli::serve::{Caller, Setup, check_config};
use crate::clients::claude::{self, CommandRunner, SystemRunner};
use crate::clients::{EXE_STEM, Scope, ServerSpec, codex};
use crate::profiles::{
    BASE_URL, DEFAULT_PROFILE, KEYCHAIN_SOURCE, ProfileRepo, ProfileSettings, SECRET_VALUES,
};
use crate::ui::CaptureUi;

/// Переменная окружения с профилем для [`ServerIdentity`]. `serve` профиль из окружения не
/// читает (только `--profile`), поэтому имя заведомо не встречается в окружении записей.
const SERVE_PROFILE_ENV: &str = "";

/// Сколько организаций проверять на роли пользователя: на каждую — отдельный запрос.
const MAX_ROLE_ORGS: usize = 5;

const UI_HELP: &str = "\
Tabs of the selected profile:
  1 Profile   the state of the token (never the token), the access and whether it is approved
  2 Settings  access, directories for local files, showing secret values, keychain sources,
              the API address, toolsets, custom tools files, request timeout, response limit
              and logs of the server
  3 Clients   where the server is registered in Claude Code and Codex, and what is wrong there
  4 Account   who the token signs in as and the user's roles in organizations
  5 Tools     the tools the profile gives the agent; with toolsets on demand, the tools of
              every toolset

Settings: the right arrow moves to the rows, Enter or Space changes a row, x removes or resets \
it, r, w and d set the access level, a adds a directory, t adds a custom tools file, * turns on \
all toolsets and 0 the default ones, u undoes the changes, s saves them. The settings take \
effect after the MCP client restarts. On macOS, saving more access than was approved (the \
level, the directories, secret values, keychain sources or the API address) asks for Touch ID \
or the macOS password; access that is not approved does not take effect.

Clients: f registers the selected entry again as `sourcecraft-mcp serve --profile <profile>`.

The HTTP server is not shown here: its settings are in the file of `serve --http-config`.";

#[derive(Debug, Clone, Args)]
#[command(after_help = UI_HELP)]
pub struct UiArgs {}

pub async fn run(_args: UiArgs) -> anyhow::Result<()> {
    let adapter = SourceCraftAdapter {
        repo: ProfileRepo::open_default()?,
        tokens: &KeyringStore,
        exe: std::env::current_exe()
            .map_err(|err| anyhow!("cannot determine the path of {EXE_STEM}: {err}"))?,
        codex_home: codex::default_codex_home().ok(),
    };
    tui::run(&adapter).await.map_err(|err| anyhow!(err))
}

/// Сервисная часть TUI для SourceCraft.
pub struct SourceCraftAdapter<'a> {
    pub repo: ProfileRepo,
    pub tokens: &'a dyn TokenStore,
    /// Путь к бинарнику для повторной регистрации.
    pub exe: PathBuf,
    /// `$CODEX_HOME`; `None` — не определить (тогда Codex не регистрируется заново).
    pub codex_home: Option<PathBuf>,
}

impl SourceCraftAdapter<'_> {
    fn settings_of(&self, profile: &str) -> Result<ProfileSettings, String> {
        self.repo
            .settings(profile)
            .map_err(|err| format!("{err:#}"))
    }

    /// Сервер профиля, как у `serve`, с наборами для консоли.
    fn setup(&self, profile: &str) -> Result<Setup, String> {
        let settings = self.settings_of(profile)?;
        let approvals = approval::platform_store(EXE_STEM);
        Setup::load(
            profile,
            &settings,
            Caller::Console,
            self.tokens,
            &self.repo,
            approvals.as_deref(),
        )
        .map_err(|err| format!("{err:#}"))
    }

    async fn session(&self, profile: &str) -> Result<Session, String> {
        start(self.setup(profile)?).await
    }

    fn profile_fields(&self, name: &str, settings: &ProfileSettings) -> Vec<Field> {
        let token = match self.tokens.contains(name) {
            Ok(true) => "stored in the system keychain".to_owned(),
            Ok(false) => format!("missing: run `{EXE_STEM} auth login --profile {name}`"),
            Err(err) => format!("cannot check the keychain: {err}"),
        };
        vec![
            Field::new("Token", token),
            Field::new(
                "Connected to",
                settings.client.clone().unwrap_or_else(|| "-".into()),
            ),
        ]
    }
}

async fn start(setup: Setup) -> Result<Session, String> {
    let server = setup.server().map_err(|err| format!("{err:#}"))?;
    Session::start(server).await.map_err(|err| err.to_string())
}

impl ServiceAdapter for SourceCraftAdapter<'_> {
    fn bin(&self) -> &str {
        EXE_STEM
    }

    fn service_name(&self) -> &str {
        "SourceCraft"
    }

    fn identity(&self) -> ServerIdentity<'_> {
        ServerIdentity {
            exe_stem: EXE_STEM,
            default_profile: DEFAULT_PROFILE,
            profile_env: SERVE_PROFILE_ENV,
        }
    }

    fn load_profiles(&self) -> Result<Vec<ProfileView>, String> {
        let profiles = self.repo.list().map_err(|err| format!("{err:#}"))?;
        Ok(profiles
            .iter()
            .map(|(name, settings)| ProfileView {
                name: name.clone(),
                config: settings.config(),
                fields: self.profile_fields(name, settings),
            })
            .collect())
    }

    fn settings(&self) -> SettingsSpec {
        let switch = |key, label| GrantSpec {
            key,
            label,
            default: "off",
            kind: GrantKind::Switch,
        };
        SettingsSpec {
            toolsets: available_toolsets()
                .into_iter()
                .map(|toolset| ToolsetChoice {
                    slug: toolset.slug,
                    description: format!("{} ({} tools)", toolset.tag, toolset.operations),
                    // Без выбора включены все наборы.
                    default: true,
                })
                .collect(),
            dynamic_toolsets: true,
            grants: vec![
                switch(SECRET_VALUES, "Secret values"),
                switch(KEYCHAIN_SOURCE, "Keychain source"),
                GrantSpec {
                    key: BASE_URL,
                    label: "Base URL",
                    default: DEFAULT_BASE_URL,
                    kind: GrantKind::Text,
                },
            ],
        }
    }

    fn check_config(&self, config: &ProfileConfig) -> Result<(), String> {
        check_config(config, &self.repo)
            .map(|_| ())
            .map_err(|err| format!("{err:#}"))
    }

    fn save_config(&self, profile: &str, config: &ProfileConfig) -> Result<(), String> {
        let mut settings = self.settings_of(profile)?;
        settings.set_config(config);
        self.repo
            .upsert(profile, settings)
            .map_err(|err| format!("{err:#}"))
    }

    async fn check_account(&self, profile: &str) -> Result<Vec<Field>, String> {
        let setup = self.setup(profile)?;
        // Неодобренный адрес не действует: видно, куда на самом деле ушёл токен.
        let api = Field::new("API", setup.config.base_url.to_string());
        let session = start(setup).await?;
        let mut fields = account_fields(&session, profile).await;
        session.close().await;
        fields.insert(0, api);
        Ok(fields)
    }

    async fn tools(&self, profile: &str) -> Result<Vec<Tool>, String> {
        let session = self.session(profile).await?;
        let tools = session.tools().await.map_err(|err| err.to_string());
        session.close().await;
        tools
    }

    async fn call_tool(
        &self,
        profile: &str,
        tool: &str,
        arguments: JsonObject,
    ) -> Result<CallToolResult, String> {
        let session = self.session(profile).await?;
        let result = session
            .call(tool, arguments)
            .await
            .map_err(|err| err.to_string());
        session.close().await;
        result
    }

    fn reregister(&self, registration: &Registration) -> Result<String, String> {
        reregister(
            registration,
            &self.exe,
            self.codex_home.as_deref(),
            std::env::current_dir().ok().as_deref(),
            &mut SystemRunner,
        )
    }
}

/// Что видно токену: пользователь, организации из его pull request'ов и задач, роли
/// пользователя в них. Роли самого токена SourceCraft не сообщает.
async fn account_fields(session: &Session, profile: &str) -> Vec<Field> {
    let mut fields = Vec::new();
    let token_roles = Field::new(
        "Token roles",
        format!(
            "SourceCraft does not report them; see Home > Access > Personal access tokens \
             (`mcp-{profile}`)"
        ),
    );
    let user = match request(session, "/user", json!({}), "{id, username}").await {
        Ok(user) => user,
        Err(err) => {
            fields.push(Field::new(
                "Token",
                format!("rejected or unreachable: {err}"),
            ));
            fields.push(token_roles);
            return fields;
        }
    };
    let username = user["username"].as_str().unwrap_or("?").to_owned();
    fields.push(Field::new(
        "Token",
        format!("valid: signs in as `{username}`"),
    ));

    let mut orgs = Vec::new();
    for (path, query, filter) in [
        (
            "/me/pulls",
            json!({"role": "any", "page_size": 50}),
            "[.pull_requests[]?.repository.organization.slug // empty]",
        ),
        (
            "/me/issues",
            json!({"page_size": 50}),
            "[.issues[]?.repository.organization.slug // empty]",
        ),
    ] {
        if let Ok(Value::Array(found)) = request(session, path, query, filter).await {
            for org in found.iter().filter_map(Value::as_str) {
                if is_plain_slug(org) && !orgs.iter().any(|known| known == org) {
                    orgs.push(org.to_owned());
                }
            }
        }
    }
    match user["id"].as_str() {
        Some(id) if !orgs.is_empty() => {
            orgs.sort();
            for org in orgs.iter().take(MAX_ROLE_ORGS) {
                fields.push(Field::new(
                    format!("Roles in {org}"),
                    org_roles(session, org, id).await,
                ));
            }
            if orgs.len() > MAX_ROLE_ORGS {
                fields.push(Field::new(
                    "Other organizations",
                    orgs[MAX_ROLE_ORGS..].join(", "),
                ));
            }
        }
        _ => fields.push(Field::new(
            "Roles",
            "no organizations found in the user's pull requests and issues",
        )),
    }
    fields.push(token_roles);
    fields
}

/// Роли пользователя `user_id` в организации: роль в организации и роли в репозиториях,
/// заданные на уровне организации. Роли через команды не показываются.
async fn org_roles(session: &Session, org: &str, user_id: &str) -> String {
    let id = Value::String(user_id.to_owned());
    let filter = format!(
        "[((.org_subject_roles // [])[], (.repo_subject_roles // [])[]) \
         | select(.subject.id == {id}) | .role] | unique"
    );
    let path = format!("/orgs/{org}/roles");
    match request(session, &path, json!({"page_size": 100}), &filter).await {
        Ok(Value::Array(roles)) if !roles.is_empty() => roles
            .iter()
            .map(|role| {
                role.as_str()
                    .map_or_else(|| role.to_string(), str::to_owned)
            })
            .collect::<Vec<_>>()
            .join(", "),
        Ok(_) => "none set directly (roles through teams are not shown)".to_owned(),
        Err(err) => format!("cannot list: {err}"),
    }
}

/// `GET path` через `api_request` с фильтром `jq`: значение или первая строка ошибки.
async fn request(session: &Session, path: &str, query: Value, jq: &str) -> Result<Value, String> {
    let arguments = object(json!({
        "method": "GET",
        "path": path,
        "query": query,
        "jq": jq,
    }));
    let result = session
        .call("api_request", arguments)
        .await
        .map_err(|err| err.to_string())?;
    let text = result_text(&result);
    if result.is_error == Some(true) {
        let first: String = text
            .lines()
            .next()
            .unwrap_or("error")
            .chars()
            .take(160)
            .collect();
        return Err(first);
    }
    // После JSON может идти пояснение сервера (например, о вырезанных значениях).
    serde_json::Deserializer::from_str(&text)
        .into_iter::<Value>()
        .next()
        .and_then(Result::ok)
        .ok_or_else(|| "unexpected response".to_owned())
}

fn result_text(result: &CallToolResult) -> String {
    result
        .content
        .iter()
        .find_map(|content| match content {
            ContentBlock::Text(text) => Some(text.text.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// Slug организации без символов, которые пришлось бы кодировать в пути.
fn is_plain_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && !slug.starts_with('.')
}

fn object(value: Value) -> JsonObject {
    match value {
        Value::Object(map) => map,
        _ => JsonObject::new(),
    }
}

/// Регистрирует запись заново: `serve --profile <профиль>` и путь к текущему бинарнику; имя,
/// область и окружение остаются. Если так записать нельзя, ошибка говорит, что сделать
/// руками. Удалённые флаги записи перечисляются: в профиле этих настроек могло не быть.
fn reregister(
    registration: &Registration,
    exe: &Path,
    codex_home: Option<&Path>,
    cwd: Option<&Path>,
    runner: &mut dyn CommandRunner,
) -> Result<String, String> {
    let name = &registration.name;
    if !registration.is_stdio_serve() {
        return Err(format!(
            "`{name}` does not run `{EXE_STEM} serve` over stdio; change it by hand"
        ));
    }
    // Аргументы новой записи — [`Registration::repaired_args`].
    let spec = ServerSpec::new(name, exe, &registration.serve.profile)
        .map_err(|err| format!("{err:#}"))?;
    let removed = if registration.serve.removed.is_empty() {
        String::new()
    } else {
        format!(
            ". Removed options: {}. Check them on tab 2 (Settings): the profile may not have \
             these settings",
            removed::describe(&registration.serve.removed)
        )
    };
    let by_hand = |reason: &str| {
        format!(
            "`{name}` {reason}; change its command there by hand to `{}`{removed}",
            spec.display()
        )
    };

    let mut ui = CaptureUi::default();
    let done = match registration.client {
        registrations::Client::ClaudeCode => {
            let scope = match &registration.scope {
                registrations::Scope::User => Scope::User,
                registrations::Scope::Project(dir) if Some(dir.as_path()) == cwd => Scope::Project,
                other => return Err(by_hand(&format!("is registered for {other}"))),
            };
            // `claude mcp` заменяет запись целиком, а значения переменных программа не читает
            // и в аргументы не передаёт.
            if !registration.env_names.is_empty() {
                return Err(by_hand(&format!(
                    "has environment variables ({}) that a new registration would lose",
                    registration.env_names.join(", ")
                )));
            }
            claude::register(runner, &mut ui, scope, &spec, true)
        }
        registrations::Client::Codex => {
            let home = codex_home.ok_or("cannot determine $CODEX_HOME")?;
            codex::register(&mut ui, home, &spec, true)
        }
    }
    .map_err(|err| format!("{err:#}"))?;
    if !done {
        return Err(ui
            .lines
            .last()
            .cloned()
            .unwrap_or_else(|| "not changed".into()));
    }
    Ok(format!(
        "{} now runs `{}` as `{name}`; restart the client to pick it up{removed}",
        registration.client.display_name(),
        spec.display(),
    ))
}

#[cfg(test)]
mod tests {
    use mcp_kit::settings::Limits;
    use mcp_kit::{AccessLevel, ProfileAccess};
    use sourcecraft_api::ApiToken;
    use sourcecraft_api::auth::MemoryStore;
    use sourcecraft_mcp_core::JqRunner;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::clients::claude::testing::FakeRunner;
    use crate::clients::{SERVER_NAME, TEST_EXE};

    fn adapter<'a>(dir: &Path, tokens: &'a MemoryStore) -> SourceCraftAdapter<'a> {
        SourceCraftAdapter {
            repo: ProfileRepo::in_dir(dir.join("config")),
            tokens,
            exe: PathBuf::from(TEST_EXE),
            codex_home: Some(dir.join("codex")),
        }
    }

    #[test]
    fn shows_profiles_without_the_token_and_saves_settings() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = MemoryStore::new();
        tokens.set("work", &ApiToken::new("secret-token")).unwrap();
        let adapter = adapter(dir.path(), &tokens);
        adapter
            .repo
            .upsert(
                "work",
                ProfileSettings {
                    client: Some("codex".into()),
                    allow_write: true,
                    toolsets: vec!["issues".into()],
                    ..ProfileSettings::default()
                },
            )
            .unwrap();
        adapter
            .repo
            .upsert("empty", ProfileSettings::default())
            .unwrap();

        let profiles = adapter.load_profiles().unwrap();
        assert_eq!(profiles.len(), 2);
        let work = profiles.iter().find(|p| p.name == "work").unwrap();
        assert_eq!(work.config.access.level, AccessLevel::Write);
        assert_eq!(work.config.toolsets, ["issues"]);
        let text = format!("{:?}", work.fields);
        assert!(text.contains("stored in the system keychain"), "{text}");
        assert!(text.contains("codex"), "{text}");
        assert!(!text.contains("secret-token"), "{text}");
        let empty = profiles.iter().find(|p| p.name == "empty").unwrap();
        assert!(format!("{:?}", empty.fields).contains("auth login --profile empty"));

        let config = ProfileConfig {
            access: ProfileAccess::new(AccessLevel::Destructive, vec![dir.path().join("files")])
                .with_switch(SECRET_VALUES, true)
                .with_switch(KEYCHAIN_SOURCE, true)
                .with_text(BASE_URL, Some("https://sc.example.com")),
            toolsets: vec!["repository".into()],
            dynamic_toolsets: true,
            tools_file: vec![dir.path().join("team.toml")],
            limits: Limits {
                timeout: Some(5),
                max_response_bytes: Some(1000),
                log_level: Some("debug".into()),
            },
        };
        adapter.save_config("work", &config).unwrap();
        let saved = adapter.repo.get("work").unwrap().unwrap();
        assert_eq!(saved.config(), config);
        assert_eq!(saved.client.as_deref(), Some("codex"));
    }

    /// Проверка до сохранения та же, что при запуске, и не требует ни профиля, ни токена.
    #[test]
    fn settings_are_checked_like_at_startup() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let tokens = MemoryStore::new();
        let adapter = adapter(&root, &tokens);
        let config = ProfileConfig {
            access: ProfileAccess::new(AccessLevel::Write, vec![root.clone()])
                .with_text(BASE_URL, Some("https://sc.example.com")),
            toolsets: vec!["all".into()],
            ..ProfileConfig::default()
        };
        adapter.check_config(&config).unwrap();

        let access =
            |url| ProfileAccess::new(AccessLevel::Read, vec![]).with_text(BASE_URL, Some(url));
        for (bad, expected) in [
            (
                ProfileConfig {
                    access: access("http://u:hunter2@sc.example.com"),
                    ..config.clone()
                },
                "`base_url`",
            ),
            (
                ProfileConfig {
                    access: ProfileAccess::new(AccessLevel::Read, vec![root.join("missing")]),
                    ..config.clone()
                },
                "missing",
            ),
            (
                ProfileConfig {
                    toolsets: vec!["nope".into()],
                    ..config.clone()
                },
                "nope",
            ),
            (
                ProfileConfig {
                    tools_file: vec![root.join("absent.toml")],
                    ..config.clone()
                },
                "absent.toml",
            ),
            (
                ProfileConfig {
                    limits: Limits {
                        log_level: Some("sourcecraft=loud".into()),
                        ..Limits::default()
                    },
                    ..config.clone()
                },
                "`log_level`",
            ),
        ] {
            let err = adapter.check_config(&bad).unwrap_err();
            assert!(err.contains(expected), "{expected}: {err}");
            assert!(!err.contains("hunter2"), "{err}");
        }
    }

    #[test]
    fn settings_offer_every_toolset_and_grant() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = MemoryStore::new();
        let spec = adapter(dir.path(), &tokens).settings();
        assert_eq!(spec.toolsets.len(), available_toolsets().len());
        assert!(spec.toolsets.iter().all(|toolset| toolset.default));
        assert!(spec.dynamic_toolsets);
        let keys: Vec<&str> = spec.grants.iter().map(|grant| grant.key).collect();
        assert_eq!(keys, ["secret_values", "keychain_source", "base_url"]);
    }

    /// Сессия с сервером профиля `ci`, который ходит в `api`.
    async fn session(api: &MockServer) -> (tempfile::TempDir, Session) {
        let dir = tempfile::tempdir().unwrap();
        let tokens = MemoryStore::new();
        tokens.set("ci", &ApiToken::new("test-token")).unwrap();
        let adapter = adapter(dir.path(), &tokens);
        adapter
            .repo
            .upsert("ci", ProfileSettings::default())
            .unwrap();
        let mut setup = adapter.setup("ci").unwrap();
        setup.config.base_url = api.uri().parse().unwrap();
        setup.options.jq = JqRunner::in_process();
        let session = Session::start(setup.server().unwrap()).await.unwrap();
        (dir, session)
    }

    #[tokio::test]
    async fn account_shows_the_user_and_roles() {
        let api = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "u1", "username": "test-user"
            })))
            .mount(&api)
            .await;
        Mock::given(method("GET"))
            .and(path("/me/pulls"))
            .and(query_param("role", "any"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "pull_requests": [
                    {"repository": {"slug": "web", "organization": {"slug": "acme"}}},
                    {"repository": {"slug": "x", "organization": {"slug": "bad/slug"}}}
                ]
            })))
            .mount(&api)
            .await;
        Mock::given(method("GET"))
            .and(path("/me/issues"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "issues": [{"repository": {"organization": {"slug": "beta"}}}]
            })))
            .mount(&api)
            .await;
        Mock::given(method("GET"))
            .and(path("/orgs/acme/roles"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "org_subject_roles": [
                    {"role": "org_admin", "subject": {"type": "user", "id": "u1"}},
                    {"role": "org_owner", "subject": {"type": "user", "id": "u2"}}
                ],
                "repo_subject_roles": [
                    {"role": "developer", "subject": {"type": "user", "id": "u1"}}
                ]
            })))
            .mount(&api)
            .await;
        Mock::given(method("GET"))
            .and(path("/orgs/beta/roles"))
            .respond_with(ResponseTemplate::new(403).set_body_json(json!({
                "message": "forbidden"
            })))
            .mount(&api)
            .await;

        let (_dir, session) = session(&api).await;
        let fields = account_fields(&session, "ci").await;
        session.close().await;
        let text = format!("{fields:?}");
        assert!(text.contains("signs in as `test-user`"), "{text}");
        assert!(text.contains("Roles in acme"), "{text}");
        assert!(text.contains("developer, org_admin"), "{text}");
        assert!(!text.contains("org_owner"), "{text}");
        assert!(text.contains("Roles in beta"), "{text}");
        assert!(text.contains("cannot list"), "{text}");
        assert!(!text.contains("bad/slug"), "{text}");
        assert!(text.contains("mcp-ci"), "{text}");
        assert!(!text.contains("test-token"), "{text}");
    }

    #[tokio::test]
    async fn a_rejected_token_is_reported() {
        let api = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .respond_with(ResponseTemplate::new(401).set_body_json(json!({"message": "no"})))
            .mount(&api)
            .await;
        let (_dir, session) = session(&api).await;
        let fields = account_fields(&session, "ci").await;
        session.close().await;
        assert_eq!(fields[0].label, "Token");
        assert!(fields[0].value.contains("rejected"), "{fields:?}");
    }

    fn registration(
        client: registrations::Client,
        scope: registrations::Scope,
        args: &[&str],
    ) -> Registration {
        let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
        Registration {
            client,
            scope,
            name: SERVER_NAME.into(),
            command: PathBuf::from(TEST_EXE),
            serve: registrations::parse_serve(&args, None, DEFAULT_PROFILE),
            args,
            env_names: vec![],
            enabled: true,
        }
    }

    #[test]
    fn reregisters_codex_with_the_profile_only() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("codex");
        std::fs::create_dir_all(&home).unwrap();
        let args = [
            "serve",
            "--profile",
            "work",
            "--allow-write",
            "--toolsets",
            "issues",
            "--allow-secret-values",
            "--base-url",
            "https://sc.example.com",
        ];
        std::fs::write(
            codex::config_path(&home),
            format!(
                "[mcp_servers.sc-work]\ncommand = {TEST_EXE:?}\nargs = {args:?}\n\
                 tool_timeout_sec = 30\n\n[mcp_servers.sc-work.env]\nRUST_LOG = \"info\"\n"
            ),
        )
        .unwrap();
        let mut reg = registration(
            registrations::Client::Codex,
            registrations::Scope::User,
            &args,
        );
        // Имя записи может быть любым.
        reg.name = "sc-work".into();
        reg.env_names = vec!["RUST_LOG".into()];
        let mut runner = FakeRunner::default();
        let mut fix = |reg: &Registration| {
            reregister(reg, Path::new(TEST_EXE), Some(&home), None, &mut runner)
        };
        let message = fix(&reg).unwrap();
        assert!(message.contains("Codex now runs"), "{message}");
        for option in [
            "Removed options: `--allow-write`",
            "`--toolsets issues`",
            "--allow-secret-values",
            "--base-url",
            "tab 2 (Settings)",
        ] {
            assert!(message.contains(option), "{option}: {message}");
        }
        let text = std::fs::read_to_string(codex::config_path(&home)).unwrap();
        assert!(
            text.contains(&format!("args = {:?}\n", reg.repaired_args())),
            "{text}"
        );
        // Остальное в записи осталось.
        assert!(text.contains("tool_timeout_sec = 30"), "{text}");
        assert!(text.contains("RUST_LOG = \"info\""), "{text}");

        let reg = registration(
            registrations::Client::Codex,
            registrations::Scope::User,
            &["serve", "--profile", "work"],
        );
        let message = fix(&reg).unwrap();
        assert!(!message.contains("Removed options"), "{message}");
        assert!(runner.calls.is_empty());
    }

    #[test]
    fn reregisters_claude_code_with_the_profile_only() {
        let here = Path::new(if cfg!(windows) { r"C:\here" } else { "/here" });
        for (scope, name) in [
            (registrations::Scope::User, "user"),
            (registrations::Scope::Project(here.into()), "project"),
        ] {
            let reg = registration(
                registrations::Client::ClaudeCode,
                scope,
                &["serve", "--allow-write"],
            );
            let mut runner = FakeRunner::default();
            let message =
                reregister(&reg, Path::new(TEST_EXE), None, Some(here), &mut runner).unwrap();
            assert!(message.contains("Claude Code now runs"), "{message}");
            assert_eq!(
                runner.calls,
                [[
                    "mcp",
                    "add",
                    "--scope",
                    name,
                    SERVER_NAME,
                    "--",
                    TEST_EXE,
                    "serve",
                    "--profile",
                    "default"
                ]]
            );
        }
    }

    /// Записи, которые программа не меняет: инструкция с новой командой.
    #[test]
    fn other_registrations_are_changed_by_hand() {
        let here = Path::new(if cfg!(windows) { r"C:\here" } else { "/here" });
        let elsewhere = if cfg!(windows) {
            r"C:\elsewhere"
        } else {
            "/elsewhere"
        };
        let claude = |scope| {
            registration(
                registrations::Client::ClaudeCode,
                scope,
                &["serve", "--profile", "work", "--allow-write"],
            )
        };
        let mut runner = FakeRunner::default();
        let mut fix = |reg: &Registration| {
            reregister(reg, Path::new(TEST_EXE), None, Some(here), &mut runner)
        };
        let mut with_env = claude(registrations::Scope::User);
        with_env.env_names = vec!["RUST_LOG".into()];
        for (reg, reason) in [
            (
                claude(registrations::Scope::Project(elsewhere.into())),
                elsewhere,
            ),
            (claude(registrations::Scope::Local(here.into())), "local"),
            (with_env, "RUST_LOG"),
        ] {
            let err = fix(&reg).unwrap_err();
            assert!(err.contains(reason), "{err}");
            assert!(err.contains("serve --profile work`"), "{err}");
            assert!(err.contains("Removed options: `--allow-write`"), "{err}");
            assert!(err.contains("tab 2 (Settings)"), "{err}");
        }

        let reg = registration(
            registrations::Client::Codex,
            registrations::Scope::User,
            &["serve", "--http", "--allow-write"],
        );
        let err = fix(&reg).unwrap_err();
        assert!(err.contains("by hand"), "{err}");
        assert!(runner.calls.is_empty());
    }

    #[test]
    fn identity_matches_own_registrations() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = MemoryStore::new();
        let adapter = adapter(dir.path(), &tokens);
        let found = registrations::codex_toml(
            &format!(
                "[mcp_servers.sourcecraft]\ncommand = {TEST_EXE:?}\nargs = [\"serve\", \
                 \"--allow-write\"]\nenv = {{ SOURCECRAFT_MCP_PROFILE = \"other\" }}\n\n\
                 [mcp_servers.other]\ncommand = \"/usr/bin/node\"\nargs = []\n"
            ),
            &adapter.identity(),
        )
        .unwrap();
        assert_eq!(found.len(), 1);
        // `serve` не берёт профиль из окружения.
        assert_eq!(found[0].serve.profile, DEFAULT_PROFILE);
        assert_eq!(found[0].serve.removed, ["--allow-write"]);
    }

    #[test]
    fn plain_slugs_only() {
        assert!(is_plain_slug("acme-dev_1.x"));
        for bad in ["", "a/b", "a b", "..", ".x", "a?b"] {
            assert!(!is_plain_slug(bad), "{bad}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn approval_service_matches_mcp_kit() {
        // Запись одобрения защищена от `secret copy` по имени сервиса из sourcecraft-api.
        assert_eq!(
            approval::KeychainApprovalStore::new(EXE_STEM).service(),
            sourcecraft_api::keychain::APPROVAL_SERVICE
        );
    }
}
