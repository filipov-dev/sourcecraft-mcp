//! `sourcecraft-mcp serve` — запуск MCP-сервера через stdio или HTTP (`--http-config`).
//!
//! stdio: stdout занят протоколом MCP, всё остальное (логи, ошибки запуска) — только в stderr.
//! Параметр один — профиль. Токен берётся из системного хранилища по профилю, остальное —
//! настройки профиля, которые меняет `sourcecraft-mcp ui`. Права, раскрытие значений
//! секретов, источник `keychain://` и адрес API на macOS действуют, только если их одобрил
//! владелец ([`mcp_kit::approval`]). Сборка сервера ([`Setup`]) общая со `call` и `ui`,
//! проверка настроек ([`check_config`]) — с `ui` и `auth status`.
//!
//! HTTP ([`http_server`]): все настройки — в одном файле ([`mcp_kit::http`]). Профилей и
//! хранилища нет, токен приходит в заголовке `Authorization` каждого запроса агента и нигде
//! не сохраняется, локальные файлы выключены. Одобрения здесь тоже нет: оно защищает токен
//! из хранилища этой машины от агента, который правит `profiles.toml`, а у HTTP-сервера
//! своего токена нет — токен приносит сам клиент, и с ним можно обратиться к API и в обход
//! сервера.

mod http_server;

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, anyhow};
use clap::Args;
use mcp_kit::ProfileConfig;
use mcp_kit::approval::{self, ApprovalState, ApprovalStore};
use mcp_kit::http::{HttpConfig, HttpSpec};
use mcp_kit::settings::Limits;
use rmcp::ServiceExt;
use rmcp::transport::stdio;
use serde::Deserialize;
use sourcecraft_api::auth::{KeyringStore, TokenStore};
use sourcecraft_api::executor::{ApiClient, ClientConfig};
use sourcecraft_api::keychain::{Keychain, SystemKeychain};
use sourcecraft_api::{AccessLevel, ApiToken};
use sourcecraft_mcp_core::{
    FilePolicy, JqRunner, ServerOptions, SourceCraftServer, ToolRegistry, normalize_toolsets,
};
use tracing_subscriber::EnvFilter;
use url::Url;

use crate::base_url::{self, ProfileUrl};
use crate::cli::{jq_worker, tools};
use crate::clients::EXE_STEM;
use crate::profiles::{
    BASE_URL, DEFAULT_PROFILE, KEYCHAIN_SOURCE, ProfileRepo, ProfileSettings, SECRET_VALUES,
    load_token,
};

/// Переменная с фильтром логов; действует, если он не задан в настройках.
pub const LOG_ENV: &str = "SOURCECRAFT_MCP_LOG";
/// Фильтр логов, если его не задают ни настройки, ни [`LOG_ENV`], ни `RUST_LOG`.
pub const DEFAULT_LOG_LEVEL: &str = "warn";

#[derive(Debug, Args)]
#[command(after_help = "\
Over stdio (the default) the server takes the token of the profile from the system keychain \
(store it with `sourcecraft-mcp auth login` or `sourcecraft-mcp connect`) and the settings of \
the profile from profiles.toml. The settings are changed only in `sourcecraft-mcp ui` and take \
effect after the MCP client restarts; `sourcecraft-mcp auth status` shows them.

Access: a new profile is read-only. The access level, the extra directories for local files, \
showing secret values, keychain sources and the API address are protected: on macOS they take \
effect only after the owner approved them on this Mac (`ui` asks for Touch ID or the macOS \
password). Without the approval the server runs read-only, talks to the standard API address \
and says so in stderr. Tools above the access level are not registered.

Toolsets: without a choice in the profile all toolsets are enabled (see `sourcecraft-mcp \
toolsets`). With toolsets on demand the server starts with only `api_search`, `api_request`, \
`list_toolsets`, `enable_toolset` and `disable_toolset`, plus the toolsets chosen in the profile \
and the custom tools; the agent enables toolsets and the client is notified that the tool list \
changed. Use it with clients that load all tool descriptions up front.

Secrets: repository secret values and fields that look like credentials are replaced with \
\"[redacted]\" in every tool response. If the profile allows it, a call can ask for secret \
values explicitly.

Keychain: `secret_copy` copies repository secrets. If the profile allows it, it can also read \
items of this machine's system keychain (`keychain://<service>/<account>`) and upload them to a \
repository; items with sourcecraft-mcp tokens are never readable.

Custom tools: tools defined in ~/.config/sourcecraft-mcp/tools.toml are registered when the \
file exists; files from other places (for example, a project repository) only when they are \
added to the profile. Check them with `sourcecraft-mcp tools check`.

Local files: file arguments of tools must be inside the server's working directory (unless it is \
the filesystem root or the home directory), the system temp directory, or an extra directory of \
the profile.

Logs go to stderr (stdout carries the MCP protocol). The filter comes from the settings, \
otherwise from SOURCECRAFT_MCP_LOG, otherwise from RUST_LOG, otherwise it is `warn`.

Over HTTP (--http-config) all the settings are in one TOML file. Every field is optional:
  listen = \"127.0.0.1:8765\"            # MCP is at /mcp, the health check at /health
  allowed_hosts = [\"mcp.example.com\"]  # Host values besides loopback and the listen address
  allowed_origins = []                 # browser Origins; requests without Origin are allowed
  access = \"read\"                      # read, write or destructive
  toolsets = [\"issues\", \"repository-pullrequest\"]  # or [\"all\"], the default
  tools_file = [\"/etc/sourcecraft-mcp/tools.toml\"]  # custom tools
  allow_secret_values = false
  base_url = \"https://api.sourcecraft.tech\"
  timeout = 60                         # seconds per API request
  max_response_bytes = 262144
  max_request_bytes = 4194304
  log_level = \"warn\"
There are no profiles, no stored tokens and no approval: every request must carry the agent's \
SourceCraft token in `Authorization: Bearer <token>`, which the server forwards only to the API \
address; the roles of the token limit the access. Local files, keychain sources and toolsets on \
demand are not available. Outside loopback, put the server behind a TLS reverse proxy.")]
pub struct ServeArgs {
    /// Profile with the token and the settings of the server [default: default].
    #[arg(long, conflicts_with = "http_config")]
    pub profile: Option<String>,
    /// Serve MCP over HTTP instead of stdio, with the settings from this TOML file.
    #[arg(long, value_name = "FILE")]
    pub http_config: Option<PathBuf>,
}

pub async fn run(args: ServeArgs) -> anyhow::Result<()> {
    match &args.http_config {
        Some(path) => run_http(path).await,
        None => run_stdio(args.profile.as_deref().unwrap_or(DEFAULT_PROFILE)).await,
    }
}

async fn run_stdio(profile: &str) -> anyhow::Result<()> {
    let setup = Setup::start(profile, Caller::Agent)?;
    tracing::info!(
        profile,
        access = ?setup.options.max_access,
        toolsets = ?setup.options.toolsets,
        dynamic_toolsets = setup.options.dynamic_toolsets,
        allow_secret_values = setup.options.allow_secret_values,
        allow_keychain_source = setup.options.keychain_source.is_some(),
        base_url = %setup.config.base_url,
        roots = %setup.files.describe_roots(),
        custom_tools = setup.options.custom_tools.len(),
        "запуск MCP-сервера SourceCraft"
    );
    let running = setup
        .server()?
        .serve(stdio())
        .await
        .context("MCP initialization over stdio failed")?;
    running.waiting().await.context("MCP server task failed")?;
    Ok(())
}

async fn run_http(path: &Path) -> anyhow::Result<()> {
    let config = HttpConfig::load(path, &HTTP_SPEC)?;
    init_logging(config.config.limits.log_level.as_deref())?;
    let setup = HttpSetup::new(config)?;
    tracing::info!(
        access = ?setup.options.max_access,
        toolsets = ?setup.options.toolsets,
        allow_secret_values = setup.options.allow_secret_values,
        base_url = %setup.config.base_url,
        custom_tools = setup.options.custom_tools.len(),
        "настройки MCP-сервера SourceCraft (HTTP)"
    );
    let listen = setup.listen;
    let (server, http) = setup.server()?;
    http_server::run(server, listen, http).await
}

/// Фильтр логов: из настроек, иначе [`LOG_ENV`], иначе `RUST_LOG`, иначе
/// [`DEFAULT_LOG_LEVEL`].
fn log_filter(level: Option<&str>) -> anyhow::Result<EnvFilter> {
    match level {
        Some(level) => {
            EnvFilter::try_new(level).map_err(|err| anyhow!("invalid `log_level` `{level}`: {err}"))
        }
        None => Ok(EnvFilter::try_from_env(LOG_ENV)
            .or_else(|_| EnvFilter::try_from_default_env())
            .unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOG_LEVEL))),
    }
}

/// Логи — только в stderr: stdout занят протоколом MCP. `level` — фильтр из настроек.
pub fn init_logging(level: Option<&str>) -> anyhow::Result<()> {
    // Повторная инициализация (тесты) не ошибка: остаётся первый подписчик.
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(log_filter(level)?)
        .try_init();
    Ok(())
}

/// Настройки ядра, общие для stdio и HTTP. `user_tools` — файл пользователя `tools.toml`
/// (только stdio).
fn server_options(
    config: &ProfileConfig,
    user_tools: Option<&Path>,
) -> anyhow::Result<ServerOptions> {
    Ok(ServerOptions {
        max_access: api_level(config.access.level),
        toolsets: selected_toolsets(&config.toolsets)?,
        dynamic_toolsets: config.dynamic_toolsets,
        allow_secret_values: config.access.switch(SECRET_VALUES),
        custom_tools: tools::load(user_tools, &config.tools_file)?,
        ..ServerOptions::default()
    })
}

/// Выбранные наборы; ничего не выбрано — все (`None`).
fn selected_toolsets(toolsets: &[String]) -> anyhow::Result<Option<Vec<String>>> {
    let toolsets = normalize_toolsets(toolsets).map_err(|err| anyhow!(err))?;
    Ok((!toolsets.is_empty()).then_some(toolsets))
}

/// Настройки ядра stdio-сервера. Здесь все проверки, от которых зависит запуск, кроме прав,
/// адреса API и токена: файл профилей могли изменить руками.
pub fn local_options(config: &ProfileConfig, repo: &ProfileRepo) -> anyhow::Result<ServerOptions> {
    config.validate().map_err(|err| anyhow!(err))?;
    log_filter(config.limits.log_level.as_deref())?;
    server_options(config, Some(&tools::user_tools_file(repo)))
}

/// Проверяет настройки профиля так же, как запуск сервера. Без токена, сети и одобрения.
/// Возвращает настройки ядра (без jq, профиля и хранилища).
pub fn check_config(config: &ProfileConfig, repo: &ProfileRepo) -> anyhow::Result<ServerOptions> {
    base_url::parse(config.access.text(BASE_URL))?;
    let access = config.access.canonicalized()?;
    FilePolicy::new(&access.allow_path).map_err(|err| anyhow!(err))?;
    let options = local_options(config, repo)?;
    ToolRegistry::new(&options).map_err(|err| anyhow!(err))?;
    Ok(options)
}

/// Настройки клиента API.
fn client_config(base_url: Url, token: Option<ApiToken>, limits: &Limits) -> ClientConfig {
    ClientConfig {
        base_url,
        token,
        timeout: Duration::from_secs(limits.timeout_secs()),
        max_response_bytes: limits.response_bytes(),
    }
}

fn api_client(config: ClientConfig) -> anyhow::Result<ApiClient> {
    ApiClient::new(config).map_err(|err| anyhow!("cannot create the SourceCraft API client: {err}"))
}

/// Кто вызывает инструменты: от этого зависят наборы.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Caller {
    /// MCP-клиент (`serve`): наборы как в профиле, в том числе по запросу.
    Agent,
    /// Человек (`call`, `ui`): включать наборы по запросу некому
    /// ([`ProfileConfig::console_toolsets`]).
    Console,
}

/// Всё, из чего собирается stdio-сервер профиля: настройки ядра, политика файлов, клиент API
/// с токеном. Общая сборка для `serve`, `call` и `ui`.
pub struct Setup {
    pub options: ServerOptions,
    pub files: FilePolicy,
    pub config: ClientConfig,
    /// Предупреждения для stderr: права профиля урезаны до одобренных, адрес API не
    /// действует (macOS).
    pub warnings: Vec<String>,
}

impl Setup {
    /// Начало `serve` и `call`: настройки профиля, логи по ним, сборка сервера и
    /// предупреждения в stderr.
    pub fn start(profile: &str, caller: Caller) -> anyhow::Result<Self> {
        let repo = ProfileRepo::open_default()?;
        let settings = repo.settings(profile)?;
        init_logging(settings.log_level.as_deref()).with_context(|| settings_error(profile))?;
        let approvals = approval::platform_store(EXE_STEM);
        let setup = Self::load(
            profile,
            &settings,
            caller,
            &KeyringStore,
            &repo,
            approvals.as_deref(),
        )?;
        for warning in &setup.warnings {
            eprintln!("{EXE_STEM}: {warning}");
        }
        Ok(setup)
    }

    /// Собирает сервер профиля `profile` с настройками `settings`: одобренные права — из
    /// `approvals` (`None` — платформа без одобрения), токен — из `store`. Токен читается
    /// последним: при ошибке в настройках хранилище не трогается.
    pub fn load(
        profile: &str,
        settings: &ProfileSettings,
        caller: Caller,
        store: &dyn TokenStore,
        repo: &ProfileRepo,
        approvals: Option<&dyn ApprovalStore>,
    ) -> anyhow::Result<Self> {
        let invalid = || settings_error(profile);
        let mut config = settings.config();
        let address = ProfileUrl::resolve(approvals, profile, &config.access)?;
        let verified =
            approval::verify(approvals, profile, &config.access).with_context(invalid)?;
        let warnings = verified
            .warning(EXE_STEM, profile)
            .into_iter()
            .chain(address.warning)
            .collect();
        // Дальше действуют только одобренные права, в том числе разрешения сервиса.
        config.access = verified.effective;
        let files = FilePolicy::with_defaults(&config.access.allow_path)
            .map_err(|err| anyhow!(err))
            .with_context(invalid)?;
        let mut options = local_options(&config, repo).with_context(invalid)?;
        if caller == Caller::Console {
            options.toolsets = selected_toolsets(&config.console_toolsets())?;
            options.dynamic_toolsets = false;
        }
        // Профиль и путь к бинарнику попадают в примеры `sourcecraft-mcp secret …`
        // в инструкциях: агент вызывает CLI с тем же профилем, что и сервер. Путь работает и
        // после обновления, а фильтры `jq` запускает та же версия бинарника, что и сервер.
        options.profile = Some(profile.to_owned());
        options.executable = mcp_kit::exe::registration_path()
            .ok()
            .map(|path| path.display().to_string());
        options.jq = jq_runner(std::env::current_exe().ok().as_deref());
        // Только с одобренным разрешением и только здесь, в локальном stdio-сервере: агент
        // получает путь от записей хранилища этой машины к удалённому репозиторию.
        options.keychain_source = config
            .access
            .switch(KEYCHAIN_SOURCE)
            .then(|| Arc::new(SystemKeychain) as Arc<dyn Keychain>);
        let token = load_token(store, profile)?;
        Ok(Self {
            options,
            files,
            config: client_config(address.url, Some(token), &config.limits),
            warnings,
        })
    }

    /// Сервер MCP с этими настройками.
    pub fn server(self) -> anyhow::Result<SourceCraftServer> {
        SourceCraftServer::new(api_client(self.config)?, self.options, self.files)
            .map_err(|err| anyhow!(err))
    }
}

/// Что делать, если сервер не запускается из-за настроек профиля.
fn settings_error(profile: &str) -> String {
    format!(
        "the server cannot start with the settings of profile `{profile}`; check them in \
         `{EXE_STEM} ui`"
    )
}

/// Уровень доступа ядра по уровню из `mcp-kit`.
pub fn api_level(level: mcp_kit::AccessLevel) -> AccessLevel {
    match level {
        mcp_kit::AccessLevel::Read => AccessLevel::Read,
        mcp_kit::AccessLevel::Write => AccessLevel::Write,
        mcp_kit::AccessLevel::Destructive => AccessLevel::Destructive,
    }
}

/// Состояние одобрения прав для `auth status`.
pub fn approval_text(state: &ApprovalState) -> String {
    match state {
        ApprovalState::NotRequired => {
            "not used on this platform (the token's roles limit the access)".to_owned()
        }
        ApprovalState::ReadOnly => "not needed (read-only)".to_owned(),
        ApprovalState::Approved => "approved on this Mac".to_owned(),
        ApprovalState::Missing => "not approved on this Mac".to_owned(),
        ApprovalState::Exceeds { approved } => {
            format!("only `{}` is approved on this Mac", approved.summary())
        }
        ApprovalState::Unavailable(reason) => format!("cannot read the keychain: {reason}"),
    }
}

/// Что есть в файле HTTP-сервера кроме общего: своих токенов доступа нет (клиент присылает
/// токен SourceCraft), локальные файлы недоступны.
const HTTP_SPEC: HttpSpec = HttpSpec {
    tokens: false,
    token_options: &[],
    files: false,
};

/// Поля SourceCraft в файле HTTP-сервера.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HttpFields {
    /// Адрес API: сюда уходят токены из запросов.
    base_url: Option<String>,
    /// Разрешить раскрывать значения секретов по явному запросу.
    allow_secret_values: bool,
}

/// Всё, что нужно для HTTP-режима: только из файла, без профиля и хранилища.
pub struct HttpSetup {
    pub options: ServerOptions,
    /// Настройки общего клиента API — без токена: на каждый вызов ядро делает копию клиента
    /// с токеном запроса агента.
    pub config: ClientConfig,
    pub listen: SocketAddr,
    pub http: http_server::HttpOptions,
}

impl HttpSetup {
    pub fn new(config: HttpConfig<HttpFields>) -> anyhow::Result<Self> {
        let options = ServerOptions {
            // Сервер не на машине агента: без локальных файлов, хранилища (`keychain://`) и
            // CLI в инструкциях.
            local_machine: false,
            allow_secret_values: config.service.allow_secret_values,
            // Фильтры `jq` и здесь выполняются в отдельном процессе: это не локальные файлы
            // агента, а защита сервера от зависших фильтров.
            jq: jq_runner(std::env::current_exe().ok().as_deref()),
            // Файл пользователя `tools.toml` здесь не читается.
            ..server_options(&config.config, None)?
        };
        let listen = match config.listen {
            Some(listen) => listen,
            None => http_server::DEFAULT_LISTEN
                .parse()
                .context("invalid default listen address")?,
        };
        let base_url = config.service.base_url.as_deref().map(str::trim);
        Ok(Self {
            options,
            config: client_config(
                base_url::parse(base_url.filter(|url| !url.is_empty()))?,
                None,
                &config.config.limits,
            ),
            listen,
            http: http_server::HttpOptions {
                allowed_hosts: http_server::allowed_hosts(listen, &config.allowed_hosts),
                allowed_origins: config.allowed_origins,
                max_request_bytes: config
                    .max_request_bytes
                    .unwrap_or(http_server::DEFAULT_MAX_REQUEST_BYTES),
            },
        })
    }

    pub fn server(self) -> anyhow::Result<(SourceCraftServer, http_server::HttpOptions)> {
        let server = SourceCraftServer::with_token_source(
            api_client(self.config)?,
            self.options,
            FilePolicy::disabled(),
            http_server::token_source(),
        )
        .map_err(|err| anyhow!(err))?;
        Ok((server, self.http))
    }
}

/// Фильтры `jq` выполняются в дочернем процессе этого же бинарника: зависший или
/// переполнивший стек фильтр не роняет сервер. Без пути к бинарнику — в потоке сервера.
fn jq_runner(executable: Option<&Path>) -> JqRunner {
    match executable {
        Some(path) => JqRunner::subprocess(path, [jq_worker::SUBCOMMAND]),
        None => {
            tracing::warn!(
                "не удалось определить путь к бинарнику: фильтры jq выполняются в процессе сервера"
            );
            JqRunner::in_process()
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use mcp_kit::approval::testing::MemoryStore as MemoryApprovals;
    use sourcecraft_api::auth::MemoryStore;
    use sourcecraft_mcp_core::available_toolsets;

    use super::*;

    #[derive(Debug, Parser)]
    struct Wrapper {
        #[command(flatten)]
        serve: ServeArgs,
    }

    fn parse(args: &[&str]) -> Result<ServeArgs, clap::Error> {
        Wrapper::try_parse_from([&["serve"], args].concat()).map(|w| w.serve)
    }

    #[test]
    fn only_profile_or_http_config() {
        let args = parse(&[]).unwrap();
        assert_eq!((args.profile, args.http_config), (None, None));
        let args = parse(&["--profile", "ci"]).unwrap();
        assert_eq!(args.profile.as_deref(), Some("ci"));
        let args = parse(&["--http-config", "/etc/sourcecraft-mcp/http.toml"]).unwrap();
        assert_eq!(
            args.http_config.as_deref(),
            Some(Path::new("/etc/sourcecraft-mcp/http.toml"))
        );
        let err = parse(&["--http-config", "http.toml", "--profile", "ci"]).unwrap_err();
        assert_eq!(
            err.kind(),
            clap::error::ErrorKind::ArgumentConflict,
            "{err}"
        );
    }

    fn http(text: &str) -> anyhow::Result<HttpSetup> {
        HttpSetup::new(HttpConfig::parse(text, &HTTP_SPEC)?)
    }

    fn http_error(text: &str) -> String {
        format!("{:#}", http(text).err().unwrap())
    }

    #[test]
    fn http_settings_come_from_the_file() {
        let setup = http(
            r#"
listen = "0.0.0.0:9000"
allowed_hosts = ["mcp.example.com"]
allowed_origins = ["http://localhost:6274"]
access = "write"
toolsets = ["issues"]
allow_secret_values = true
base_url = "https://sc.example.com"
max_request_bytes = 4096
timeout = 5
max_response_bytes = 1000
"#,
        )
        .unwrap();
        assert_eq!(setup.options.max_access, AccessLevel::Write);
        assert_eq!(setup.options.toolsets, Some(vec!["issues".to_owned()]));
        assert!(setup.options.allow_secret_values);
        assert!(!setup.options.local_machine);
        assert!(!setup.options.dynamic_toolsets);
        assert!(setup.options.keychain_source.is_none());
        assert_eq!(setup.options.profile, None);
        assert_eq!(setup.options.executable, None);
        assert_eq!(setup.listen, "0.0.0.0:9000".parse().unwrap());
        assert_eq!(
            setup.http.allowed_hosts,
            ["localhost", "127.0.0.1", "::1", "mcp.example.com"]
        );
        assert_eq!(setup.http.allowed_origins, ["http://localhost:6274"]);
        assert_eq!(setup.http.max_request_bytes, 4096);
        assert_eq!(setup.config.base_url.as_str(), "https://sc.example.com/");
        assert_eq!(setup.config.timeout, Duration::from_secs(5));
        assert_eq!(setup.config.max_response_bytes, 1000);
        // У общего клиента токена нет: он приходит с каждым запросом.
        assert!(setup.config.token.is_none());
        let (server, _) = setup.server().unwrap();
        assert!(server.instructions().contains("HTTP mode"));
    }

    #[test]
    fn http_defaults() {
        let setup = http("").unwrap();
        assert_eq!(setup.listen, "127.0.0.1:8765".parse().unwrap());
        assert_eq!(setup.options.max_access, AccessLevel::Read);
        assert_eq!(setup.options.toolsets, None);
        assert!(!setup.options.allow_secret_values);
        assert!(setup.options.custom_tools.is_empty());
        assert!(setup.http.allowed_origins.is_empty());
        assert_eq!(setup.http.max_request_bytes, 4 * 1024 * 1024);
        assert_eq!(
            setup.config.base_url.as_str(),
            "https://api.sourcecraft.tech/"
        );
        assert_eq!(setup.config.timeout, Duration::from_secs(60));
        assert_eq!(setup.config.max_response_bytes, 256 * 1024);
    }

    #[test]
    fn http_file_is_checked() {
        let err = http_error("base_url = \"http://sc.example.com\"");
        assert!(err.contains("`base_url`: http is allowed only"), "{err}");
        let err = http_error("toolsets = [\"repos\"]");
        assert!(err.contains("unknown toolset `repos`"), "{err}");
        assert!(http_error("max_request_bytes = 0").contains("max_request_bytes"));
        assert!(http_error("timeout = 0").contains("timeout"));
        // Того, что есть только у stdio, в файле нет: профиль, каталоги, наборы по запросу,
        // хранилище, токены доступа сервера.
        for text in [
            "profile = \"ci\"",
            "allow_path = [\"/tmp\"]",
            "dynamic_toolsets = true",
            "allow_keychain_source = true",
            "keychain_source = true",
            "[[tokens]]\nname = \"a\"\nsha256 = \"b\"",
            "listen = \"localhost:80\"",
        ] {
            http_error(text);
        }
    }

    /// Пример для `compose.yaml` и файл образа по умолчанию разбираются и дают только чтение.
    #[test]
    fn shipped_http_files_are_valid() {
        let example = http(include_str!("../../../../http.example.toml")).unwrap();
        assert_eq!(example.options.max_access, AccessLevel::Read);
        assert_eq!(example.listen, "0.0.0.0:8765".parse().unwrap());
        assert!(
            example
                .http
                .allowed_hosts
                .contains(&"sourcecraft-mcp".into())
        );

        let image = http(include_str!("../../../../docker/http.toml")).unwrap();
        assert_eq!(image.listen, "0.0.0.0:8765".parse().unwrap());
        assert_eq!(image.options.max_access, AccessLevel::Read);
        assert!(!image.options.allow_secret_values);
    }

    #[test]
    fn log_filter_is_checked() {
        assert!(log_filter(None).is_ok());
        assert!(log_filter(Some("sourcecraft_mcp_core=debug,info")).is_ok());
        let err = log_filter(Some("sourcecraft=loud"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("`log_level` `sourcecraft=loud`"), "{err}");
    }

    fn profile(write: bool, destructive: bool, toolsets: &[&str]) -> ProfileSettings {
        ProfileSettings {
            allow_write: write,
            allow_destructive: destructive,
            toolsets: toolsets.iter().map(|s| s.to_string()).collect(),
            ..ProfileSettings::default()
        }
    }

    /// Профили во временном каталоге и токен профиля `ci` в памяти: системный keychain не
    /// трогаем.
    struct Fixture {
        dir: tempfile::TempDir,
        repo: ProfileRepo,
        store: MemoryStore,
    }

    impl Fixture {
        fn new() -> Self {
            let fixture = Self::without_token();
            fixture
                .store
                .set("ci", &ApiToken::new("test-token"))
                .unwrap();
            fixture
        }

        fn without_token() -> Self {
            let dir = tempfile::tempdir().unwrap();
            Self {
                repo: ProfileRepo::in_dir(dir.path().join("config")),
                dir,
                store: MemoryStore::new(),
            }
        }

        fn root(&self) -> PathBuf {
            self.dir.path().canonicalize().unwrap()
        }

        fn load_with(
            &self,
            settings: &ProfileSettings,
            caller: Caller,
            approvals: Option<&dyn ApprovalStore>,
        ) -> anyhow::Result<Setup> {
            Setup::load("ci", settings, caller, &self.store, &self.repo, approvals)
        }

        fn load(&self, settings: &ProfileSettings) -> anyhow::Result<Setup> {
            self.load_with(settings, Caller::Agent, None)
        }

        fn console(&self, settings: &ProfileSettings) -> Setup {
            self.load_with(settings, Caller::Console, None).unwrap()
        }

        fn error(&self, settings: &ProfileSettings) -> String {
            format!("{:#}", self.load(settings).err().unwrap())
        }

        fn write(&self, name: &str, text: &str) -> PathBuf {
            let path = self.repo.path().with_file_name(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        }
    }

    #[test]
    fn defaults() {
        let setup = Fixture::new().load(&ProfileSettings::default()).unwrap();
        assert_eq!(setup.options.max_access, AccessLevel::Read);
        assert_eq!(setup.options.toolsets, None);
        assert!(!setup.options.dynamic_toolsets);
        assert!(!setup.options.allow_secret_values);
        assert!(setup.options.keychain_source.is_none());
        assert!(setup.options.custom_tools.is_empty());
        assert_eq!(setup.options.profile.as_deref(), Some("ci"));
        assert!(setup.options.executable.is_some());
        assert!(setup.options.local_machine);
        assert_eq!(
            setup.config.base_url.as_str(),
            "https://api.sourcecraft.tech/"
        );
        assert_eq!(setup.config.token.as_ref().unwrap().expose(), "test-token");
        assert_eq!(setup.config.timeout, Duration::from_secs(60));
        assert_eq!(setup.config.max_response_bytes, 256 * 1024);
        assert!(setup.warnings.is_empty());
        assert!(setup.server().is_ok());
    }

    #[test]
    fn everything_comes_from_the_profile() {
        let fixture = Fixture::new();
        let root = fixture.root();
        let saved = ProfileSettings {
            allow_path: vec![root.clone()],
            allow_secret_values: true,
            allow_keychain_source: true,
            base_url: Some("https://sc.example.com".into()),
            timeout: Some(5),
            max_response_bytes: Some(1000),
            log_level: Some("debug".into()),
            ..profile(true, false, &["issues", "ci-cd"])
        };
        let setup = fixture.load(&saved).unwrap();
        assert_eq!(setup.options.max_access, AccessLevel::Write);
        assert_eq!(
            setup.options.toolsets,
            Some(vec!["issues".to_owned(), "ci-cd".to_owned()])
        );
        assert!(setup.options.allow_secret_values);
        assert!(setup.options.keychain_source.is_some());
        assert_eq!(setup.config.base_url.as_str(), "https://sc.example.com/");
        assert_eq!(setup.config.timeout, Duration::from_secs(5));
        assert_eq!(setup.config.max_response_bytes, 1000);
        // На Windows `canonicalize` даёт verbatim-путь (`\\?\C:\…`), а в описании
        // корней он показывается без префикса.
        let shown = root.display().to_string();
        let shown = shown.strip_prefix(r"\\?\").unwrap_or(&shown);
        let roots = setup.files.describe_roots();
        assert!(roots.contains(shown), "{roots}");
    }

    #[test]
    fn toolsets_depend_on_the_caller() {
        let fixture = Fixture::new();
        let chosen = profile(false, false, &["issues"]);
        let only_issues = Some(vec!["issues".to_owned()]);
        assert_eq!(fixture.load(&chosen).unwrap().options.toolsets, only_issues);
        assert_eq!(fixture.console(&chosen).options.toolsets, only_issues);

        let dynamic = ProfileSettings {
            dynamic_toolsets: true,
            ..chosen
        };
        let options = fixture.load(&dynamic).unwrap().options;
        assert!(options.dynamic_toolsets);
        assert_eq!(options.toolsets, only_issues);
        // В консоли включать наборы по запросу некому: сразу доступны все.
        let options = fixture.console(&dynamic).options;
        assert!(!options.dynamic_toolsets);
        assert_eq!(options.toolsets.unwrap().len(), available_toolsets().len());

        let all = fixture.load(&profile(false, false, &["all"])).unwrap();
        let plain = fixture.load(&ProfileSettings::default()).unwrap();
        assert_eq!(
            all.server().unwrap().instructions(),
            plain.server().unwrap().instructions()
        );
    }

    #[test]
    fn unapproved_access_runs_read_only_with_a_warning() {
        let fixture = Fixture::new();
        let saved = ProfileSettings {
            allow_path: vec![fixture.root()],
            ..profile(true, true, &[])
        };
        let approvals = MemoryApprovals::default();
        let load = |caller| fixture.load_with(&saved, caller, Some(&approvals)).unwrap();
        // `call` и `ui` ограничены так же, как `serve`.
        for caller in [Caller::Agent, Caller::Console] {
            let setup = load(caller);
            assert_eq!(setup.options.max_access, AccessLevel::Read);
            let defaults = FilePolicy::with_defaults(&[]).unwrap().describe_roots();
            assert_eq!(setup.files.describe_roots(), defaults);
            let [warning] = setup.warnings.as_slice() else {
                panic!("{:?}", setup.warnings);
            };
            assert!(warning.contains("not approved on this Mac"), "{warning}");
            assert!(warning.contains("sourcecraft-mcp ui"), "{warning}");
        }

        let mut approved = saved.config().access;
        approved.level = mcp_kit::AccessLevel::Write;
        approvals.save("ci", &approved).unwrap();
        let setup = load(Caller::Agent);
        assert_eq!(setup.options.max_access, AccessLevel::Write);
        assert!(setup.warnings[0].contains("is approved on this Mac"));

        approvals.save("ci", &saved.config().access).unwrap();
        let setup = load(Caller::Agent);
        assert_eq!(setup.options.max_access, AccessLevel::Destructive);
        assert!(setup.warnings.is_empty());
    }

    /// Одобрение прежней версии не содержит разрешений: уровень действует, а раскрытие
    /// значений секретов, `keychain://` и адрес API — нет, пока владелец их не одобрит.
    #[test]
    fn unapproved_permissions_do_not_work() {
        let fixture = Fixture::new();
        let saved = ProfileSettings {
            allow_secret_values: true,
            allow_keychain_source: true,
            base_url: Some("https://sc.example.com".into()),
            ..profile(true, false, &[])
        };
        let approvals = MemoryApprovals::default();
        approvals
            .save("ci", &profile(true, false, &[]).config().access)
            .unwrap();
        let load = || {
            fixture
                .load_with(&saved, Caller::Agent, Some(&approvals))
                .unwrap()
        };
        let setup = load();
        assert_eq!(setup.options.max_access, AccessLevel::Write);
        assert!(!setup.options.allow_secret_values);
        assert!(setup.options.keychain_source.is_none());
        assert_eq!(
            setup.config.base_url.as_str(),
            "https://api.sourcecraft.tech/"
        );
        let warnings = setup.warnings.join("\n");
        assert!(warnings.contains("secret values"), "{warnings}");
        assert!(warnings.contains("the API address"), "{warnings}");

        approvals.save("ci", &saved.config().access).unwrap();
        let setup = load();
        assert!(setup.options.allow_secret_values);
        assert!(setup.options.keychain_source.is_some());
        assert_eq!(setup.config.base_url.as_str(), "https://sc.example.com/");
        assert!(setup.warnings.is_empty());
    }

    /// Файл профилей могли изменить руками, поэтому запуск проверяет настройки сам — так же,
    /// как `ui` перед сохранением, и до чтения токена.
    #[test]
    fn invalid_settings_are_reported() {
        let fixture = Fixture::without_token();
        let missing = fixture.root().join("missing");
        for (settings, expected) in [
            (profile(false, false, &["repos"]), "unknown toolset `repos`"),
            (
                ProfileSettings {
                    timeout: Some(0),
                    ..ProfileSettings::default()
                },
                "`timeout` must be greater than 0",
            ),
            (
                ProfileSettings {
                    log_level: Some("sourcecraft=loud".into()),
                    ..ProfileSettings::default()
                },
                "`log_level` `sourcecraft=loud`",
            ),
            (
                ProfileSettings {
                    tools_file: vec!["tools.toml".into()],
                    ..ProfileSettings::default()
                },
                "must be an absolute path",
            ),
            (
                ProfileSettings {
                    tools_file: vec![missing.clone()],
                    ..ProfileSettings::default()
                },
                "cannot read the custom tools file",
            ),
            (
                ProfileSettings {
                    allow_path: vec![missing.clone()],
                    ..ProfileSettings::default()
                },
                "missing",
            ),
            (
                ProfileSettings {
                    base_url: Some("http://sc.example.com".into()),
                    ..ProfileSettings::default()
                },
                "http is allowed only for localhost",
            ),
        ] {
            let err = fixture.error(&settings);
            assert!(err.contains(expected), "{expected}: {err}");
            assert!(err.contains("`sourcecraft-mcp ui`"), "{err}");
            let err = check_config(&settings.config(), &fixture.repo).unwrap_err();
            let err = format!("{err:#}");
            assert!(err.contains(expected), "{expected}: {err}");
        }
        check_config(&ProfileConfig::default(), &fixture.repo).unwrap();

        // Настройки верны, а токена нет.
        let err = fixture.error(&ProfileSettings::default());
        assert!(err.contains("auth login --profile ci"), "{err}");
    }

    #[test]
    fn approval_texts() {
        assert!(approval_text(&ApprovalState::NotRequired).contains("token's roles"));
        assert_eq!(
            approval_text(&ApprovalState::Exceeds {
                approved: profile(true, false, &[]).config().access
            }),
            "only `write` is approved on this Mac"
        );
    }

    #[test]
    fn profile_access_combinations() {
        let fixture = Fixture::new();
        for (write, destructive, level) in [
            (false, false, AccessLevel::Read),
            (true, false, AccessLevel::Write),
            // Старый профиль без allow_write: удаление всё равно подразумевает запись.
            (false, true, AccessLevel::Destructive),
            (true, true, AccessLevel::Destructive),
        ] {
            let setup = fixture.load(&profile(write, destructive, &[])).unwrap();
            assert_eq!(
                setup.options.max_access, level,
                "write={write} destructive={destructive}"
            );
        }
    }

    const TOOLS_TOML: &str = "[[tools]]\nname = \"my_profile\"\ndescription = \"Me\"\n\
                              method = \"GET\"\npath = \"/user\"\n";

    #[test]
    fn profile_adds_tools_files_to_the_user_file() {
        let fixture = Fixture::new();
        let team = fixture.write("team.toml", TOOLS_TOML);
        let saved = ProfileSettings {
            tools_file: vec![team],
            ..ProfileSettings::default()
        };
        let setup = fixture.load(&saved).unwrap();
        assert_eq!(setup.options.custom_tools.len(), 1);
        // Имена проверяются вместе с `tools.toml`.
        fixture.write(tools::TOOLS_FILE, TOOLS_TOML);
        let setup = fixture.load(&ProfileSettings::default()).unwrap();
        assert_eq!(setup.options.custom_tools.len(), 1);
        let err = fixture.error(&saved);
        assert!(err.contains("defined more than once"), "{err}");
        let err = check_config(&saved.config(), &fixture.repo).unwrap_err();
        assert!(format!("{err:#}").contains("defined more than once"));
    }

    #[test]
    fn http_reads_only_its_tools_files() {
        let fixture = Fixture::without_token();
        let team = fixture.write("team.toml", TOOLS_TOML);
        let setup = http(&format!("tools_file = [{team:?}]")).unwrap();
        assert_eq!(setup.options.custom_tools.len(), 1);

        let bad = fixture.write("bad.toml", "[[tools]]\nname = \"x\"\n");
        let err = http_error(&format!("tools_file = [{bad:?}]"));
        assert!(err.contains("bad.toml"), "{err}");
    }
}
