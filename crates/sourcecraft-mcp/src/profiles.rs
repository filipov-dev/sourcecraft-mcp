//! Профили токенов: настройки в `~/.config/sourcecraft-mcp/profiles.toml`, токен — в системном
//! хранилище под именем профиля.
//!
//! В файле профилей нет токенов и других секретов. Настройки меняет `sourcecraft-mcp ui`;
//! `connect` и `auth login` создают профиль с настройками по умолчанию (только чтение) и
//! настройки существующего не трогают.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use mcp_kit::settings::Limits;
use mcp_kit::{ProfileAccess, ProfileConfig};
use serde::{Deserialize, Serialize};
use sourcecraft_api::ApiToken;
use sourcecraft_api::auth::{AuthError, TokenStore};

/// Переменная окружения, которая переопределяет каталог конфигурации (нужна для тестов).
pub const CONFIG_DIR_ENV: &str = "SOURCECRAFT_MCP_CONFIG_DIR";

/// Имя файла профилей в каталоге конфигурации.
pub const PROFILES_FILE: &str = "profiles.toml";

/// Профиль по умолчанию для `serve` (stdio), `call` и `auth`.
pub const DEFAULT_PROFILE: &str = "default";

/// Переменная окружения с профилем для `call` и `secret` (`serve` её не читает).
pub const PROFILE_ENV: &str = "SOURCECRAFT_MCP_PROFILE";

/// Разрешение сервиса: показывать значения секретов по явному запросу.
pub const SECRET_VALUES: &str = "secret_values";
/// Разрешение сервиса: `secret_copy` читает записи системного хранилища (`keychain://`).
pub const KEYCHAIN_SOURCE: &str = "keychain_source";
/// Разрешение сервиса: адрес API, куда уходит токен (см. [`crate::base_url`]).
pub const BASE_URL: &str = "base_url";

/// Максимальная длина имени профиля.
const MAX_PROFILE_LEN: usize = 64;

/// Настройки профиля. Токена здесь нет. Необязательные поля не записываются, пока не заданы:
/// так файл остаётся коротким.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProfileSettings {
    /// MCP-клиент, в котором зарегистрирован профиль (`claude-code`, `codex`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// Разрешены операции записи.
    pub allow_write: bool,
    /// Разрешены удаляющие операции (подразумевает запись).
    pub allow_destructive: bool,
    /// Дополнительные каталоги для локальных файлов инструментов. Абсолютные пути.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub allow_path: Vec<PathBuf>,
    /// Включённые наборы инструментов; пустой список — все.
    pub toolsets: Vec<String>,
    /// Разрешение [`SECRET_VALUES`].
    pub allow_secret_values: bool,
    /// Разрешение [`KEYCHAIN_SOURCE`].
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub allow_keychain_source: bool,
    /// Разрешение [`BASE_URL`]; без него — адрес API по умолчанию.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Наборы инструментов включаются агентом по запросу.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub dynamic_toolsets: bool,
    /// Файлы пользовательских инструментов помимо `tools.toml`. Абсолютные пути.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools_file: Vec<PathBuf>,
    /// Таймаут одного запроса к API, секунды.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout: Option<u64>,
    /// Наибольший размер ответа агенту, байты.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_response_bytes: Option<usize>,
    /// Фильтр логов в stderr.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_level: Option<String>,
}

impl ProfileSettings {
    /// Настройки сервера: права с разрешениями сервиса, наборы, файлы инструментов, пределы.
    /// На macOS права сверяются с одобренными ([`mcp_kit::approval`]).
    pub fn config(&self) -> ProfileConfig {
        let level = mcp_kit::AccessLevel::from_flags(self.allow_write, self.allow_destructive);
        ProfileConfig {
            access: ProfileAccess::new(level, self.allow_path.clone())
                .with_switch(SECRET_VALUES, self.allow_secret_values)
                .with_switch(KEYCHAIN_SOURCE, self.allow_keychain_source)
                .with_text(BASE_URL, self.base_url.as_deref().map(str::trim)),
            toolsets: self.toolsets.clone(),
            dynamic_toolsets: self.dynamic_toolsets,
            tools_file: self.tools_file.clone(),
            limits: Limits {
                timeout: self.timeout,
                max_response_bytes: self.max_response_bytes,
                log_level: self.log_level.clone(),
            },
        }
    }

    /// Записывает настройки сервера. Остальное (`client`) не меняется.
    pub fn set_config(&mut self, config: &ProfileConfig) {
        let access = &config.access;
        (self.allow_write, self.allow_destructive) = access.level.to_flags();
        self.allow_path = access.allow_path.clone();
        self.allow_secret_values = access.switch(SECRET_VALUES);
        self.allow_keychain_source = access.switch(KEYCHAIN_SOURCE);
        self.base_url = access.text(BASE_URL).map(str::to_owned);
        self.toolsets = config.toolsets.clone();
        self.dynamic_toolsets = config.dynamic_toolsets;
        self.tools_file = config.tools_file.clone();
        self.timeout = config.limits.timeout;
        self.max_response_bytes = config.limits.max_response_bytes;
        self.log_level = config.limits.log_level.clone();
    }

    /// Приводит флаги доступа к действующему уровню: `allow_destructive` включает
    /// `allow_write`.
    fn normalized(mut self) -> Self {
        (self.allow_write, self.allow_destructive) =
            mcp_kit::AccessLevel::from_flags(self.allow_write, self.allow_destructive).to_flags();
        self
    }
}

/// Содержимое `profiles.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ProfilesDocument {
    profiles: BTreeMap<String, ProfileSettings>,
}

/// Файл профилей.
#[derive(Debug, Clone)]
pub struct ProfileRepo {
    path: PathBuf,
}

impl ProfileRepo {
    /// Файл профилей в каталоге `dir`.
    pub fn in_dir(dir: impl AsRef<Path>) -> Self {
        Self {
            path: dir.as_ref().join(PROFILES_FILE),
        }
    }

    /// Файл профилей в каталоге конфигурации пользователя.
    pub fn open_default() -> anyhow::Result<Self> {
        Ok(Self::in_dir(config_dir()?))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn load(&self) -> anyhow::Result<ProfilesDocument> {
        let text = match fs::read_to_string(&self.path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ProfilesDocument::default());
            }
            Err(err) => {
                return Err(err).with_context(|| format!("failed to read {}", self.path.display()));
            }
        };
        toml::from_str(&text).with_context(|| format!("failed to parse {}", self.path.display()))
    }

    fn save(&self, document: &ProfilesDocument) -> anyhow::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        let text = toml::to_string_pretty(document).context("failed to serialize profiles")?;
        fs::write(&self.path, text)
            .with_context(|| format!("failed to write {}", self.path.display()))
    }

    /// Настройки профиля, если он есть в файле.
    pub fn get(&self, name: &str) -> anyhow::Result<Option<ProfileSettings>> {
        Ok(self.load()?.profiles.remove(name))
    }

    /// Настройки профиля `name`; профиля нет в файле — настройки по умолчанию.
    pub fn settings(&self, name: &str) -> anyhow::Result<ProfileSettings> {
        validate_profile_name(name)?;
        Ok(self.get(name)?.unwrap_or_default())
    }

    /// Все профили файла по имени.
    pub fn list(&self) -> anyhow::Result<BTreeMap<String, ProfileSettings>> {
        Ok(self.load()?.profiles)
    }

    /// Создаёт или заменяет профиль. Флаги доступа сохраняются нормализованными
    /// (см. [`ProfileSettings::normalized`]).
    pub fn upsert(&self, name: &str, settings: ProfileSettings) -> anyhow::Result<()> {
        validate_profile_name(name)?;
        let mut document = self.load()?;
        document
            .profiles
            .insert(name.to_owned(), settings.normalized());
        self.save(&document)
    }

    /// Удаляет профиль. Возвращает `true`, если профиль был.
    pub fn remove(&self, name: &str) -> anyhow::Result<bool> {
        let mut document = self.load()?;
        let removed = document.profiles.remove(name).is_some();
        if removed {
            self.save(&document)?;
        }
        Ok(removed)
    }
}

/// Каталог конфигурации: `SOURCECRAFT_MCP_CONFIG_DIR`, иначе `~/.config/sourcecraft-mcp`.
///
/// На macOS тоже используется `~/.config`, а не `~/Library/Application Support`: так путь
/// одинаков на macOS и Linux. На Linux учитывается `XDG_CONFIG_HOME`.
pub fn config_dir() -> anyhow::Result<PathBuf> {
    if let Some(dir) = std::env::var_os(CONFIG_DIR_ENV).filter(|dir| !dir.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    let base = if cfg!(target_os = "macos") {
        dirs::home_dir().map(|home| home.join(".config"))
    } else {
        dirs::config_dir()
    };
    base.map(|base| base.join("sourcecraft-mcp"))
        .context("cannot determine the user configuration directory")
}

/// Проверяет имя профиля. Имя попадает в аргументы команд MCP-клиентов, ключи TOML и имя
/// записи в keychain, поэтому допускаются только `[A-Za-z0-9._-]` и имя не начинается с `-`.
pub fn validate_profile_name(name: &str) -> anyhow::Result<()> {
    let valid_chars = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if name.is_empty() || name.len() > MAX_PROFILE_LEN || !valid_chars || name.starts_with('-') {
        bail!(
            "invalid profile name `{name}`: use 1-{MAX_PROFILE_LEN} characters from A-Z, a-z, 0-9, `.`, `_`, `-`, not starting with `-`"
        );
    }
    Ok(())
}

/// Токен профиля из хранилища `store`. Токена нет — ошибка с подсказкой, как его сохранить.
pub fn load_token(store: &dyn TokenStore, name: &str) -> anyhow::Result<ApiToken> {
    store.get(name).map_err(|err| match err {
        AuthError::NotFound { .. } => anyhow::anyhow!(
            "no SourceCraft token is stored for profile `{name}`. Store one with \
             `sourcecraft-mcp auth login --profile {name}` or register a client with \
             `sourcecraft-mcp connect <client> --profile {name}`"
        ),
        err => anyhow::Error::from(err).context(format!("cannot load profile `{name}`")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sourcecraft_api::auth::MemoryStore;

    fn sample() -> ProfileSettings {
        ProfileSettings {
            client: Some("codex".into()),
            allow_write: true,
            toolsets: vec!["repos".into(), "issues".into()],
            allow_secret_values: true,
            dynamic_toolsets: true,
            ..ProfileSettings::default()
        }
    }

    #[test]
    fn config_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path());
        let full = ProfileConfig {
            access: ProfileAccess::new(
                mcp_kit::AccessLevel::Destructive,
                vec![dir.path().join("files")],
            )
            .with_switch(SECRET_VALUES, true)
            .with_switch(KEYCHAIN_SOURCE, true)
            .with_text(BASE_URL, Some("https://sc.example.com")),
            toolsets: vec!["issues".into()],
            dynamic_toolsets: true,
            tools_file: vec![dir.path().join("team.toml")],
            limits: Limits {
                timeout: Some(30),
                max_response_bytes: Some(1024),
                log_level: Some("info".into()),
            },
        };
        let mut settings = ProfileSettings {
            client: Some("codex".into()),
            ..ProfileSettings::default()
        };
        settings.set_config(&full);
        assert!(settings.allow_write && settings.allow_destructive);
        repo.upsert("work", settings.clone()).unwrap();
        let loaded = repo.get("work").unwrap().unwrap();
        assert_eq!(loaded, settings);
        assert_eq!(loaded.config(), full);
        assert_eq!(loaded.client.as_deref(), Some("codex"));
        let text = fs::read_to_string(repo.path()).unwrap();
        for line in [
            "allow_keychain_source = true",
            "base_url = \"https://sc.example.com\"",
            "timeout = 30",
            "max_response_bytes = 1024",
            "log_level = \"info\"",
            "tools_file = [",
            "allow_path = [",
        ] {
            assert!(text.contains(line), "{line}: {text}");
        }

        // Значения по умолчанию в файл не записываются, `client` остаётся.
        settings.set_config(&ProfileConfig::default());
        assert_eq!(
            settings,
            ProfileSettings {
                client: Some("codex".into()),
                ..ProfileSettings::default()
            }
        );
        repo.upsert("work", settings).unwrap();
        let text = fs::read_to_string(repo.path()).unwrap();
        assert_eq!(
            text.trim(),
            "[profiles.work]\nclient = \"codex\"\nallow_write = false\n\
             allow_destructive = false\ntoolsets = []\nallow_secret_values = false"
        );
    }

    /// Файл прежней версии читается как есть; раскрытие значений секретов стало разрешением.
    #[test]
    fn reads_a_file_of_an_older_version() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path());
        let text = "[profiles.codex]\nclient = \"codex\"\nallow_write = true\n\
                    allow_destructive = false\nallow_path = [\"/srv/files\"]\n\
                    toolsets = [\"issues\"]\nallow_secret_values = true\n\
                    dynamic_toolsets = true\n";
        fs::write(repo.path(), text).unwrap();
        let settings = repo.get("codex").unwrap().unwrap();
        let config = settings.config();
        assert_eq!(config.access.level, mcp_kit::AccessLevel::Write);
        assert_eq!(config.access.allow_path, [PathBuf::from("/srv/files")]);
        assert!(config.access.switch(SECRET_VALUES));
        assert!(!config.access.switch(KEYCHAIN_SOURCE));
        assert_eq!(config.access.text(BASE_URL), None);
        assert_eq!(config.toolsets, ["issues"]);
        assert!(config.dynamic_toolsets);
        assert!(config.tools_file.is_empty());
        assert_eq!(config.limits, Limits::default());
        // Сохранение без изменений не меняет файл.
        repo.upsert("codex", settings).unwrap();
        assert_eq!(fs::read_to_string(repo.path()).unwrap(), text);
    }

    #[test]
    fn blank_base_url_is_the_default_address() {
        for (value, expected) in [
            ("", None),
            ("  ", None),
            (" https://sc.example.com ", Some("https://sc.example.com")),
        ] {
            let settings = ProfileSettings {
                base_url: Some(value.into()),
                ..ProfileSettings::default()
            };
            assert_eq!(settings.config().access.text(BASE_URL), expected);
        }
    }

    #[test]
    fn round_trip_in_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path().join("nested"));
        assert_eq!(repo.get("codex").unwrap(), None);

        repo.upsert("codex", sample()).unwrap();
        repo.upsert("claude-code", ProfileSettings::default())
            .unwrap();
        assert_eq!(repo.get("codex").unwrap(), Some(sample()));
        assert_eq!(
            repo.get("claude-code").unwrap(),
            Some(ProfileSettings::default())
        );

        let text = fs::read_to_string(repo.path()).unwrap();
        assert!(text.contains("[profiles.codex]"), "{text}");
        assert!(text.contains("allow_write = true"), "{text}");
        assert!(text.contains("dynamic_toolsets = true"), "{text}");
        // Выключенная настройка не записывается.
        assert_eq!(text.matches("dynamic_toolsets").count(), 1, "{text}");

        assert!(repo.remove("codex").unwrap());
        assert!(!repo.remove("codex").unwrap());
        assert_eq!(repo.get("codex").unwrap(), None);
        assert!(repo.get("claude-code").unwrap().is_some());
    }

    #[test]
    fn parses_hand_written_file() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path());
        fs::write(
            repo.path(),
            "# comment\n[profiles.ci]\nallow_write = true\n\n[profiles.empty]\n",
        )
        .unwrap();
        let ci = repo.get("ci").unwrap().unwrap();
        assert!(ci.allow_write);
        assert!(!ci.allow_destructive);
        assert!(!ci.allow_secret_values);
        assert!(!ci.dynamic_toolsets);
        assert!(ci.toolsets.is_empty());
        assert_eq!(repo.get("empty").unwrap(), Some(ProfileSettings::default()));
    }

    #[test]
    fn destructive_implies_write() {
        use mcp_kit::AccessLevel;

        for (write, destructive, level) in [
            (false, false, AccessLevel::Read),
            (true, false, AccessLevel::Write),
            (false, true, AccessLevel::Destructive),
            (true, true, AccessLevel::Destructive),
        ] {
            let settings = ProfileSettings {
                allow_write: write,
                allow_destructive: destructive,
                ..ProfileSettings::default()
            };
            assert_eq!(settings.config().access.level, level);
            let normalized = settings.normalized();
            assert_eq!(normalized.config().access.level, level);
            assert_eq!(normalized.allow_write, level != AccessLevel::Read);
            assert_eq!(
                normalized.allow_destructive,
                level == AccessLevel::Destructive
            );
        }
    }

    #[test]
    fn upsert_normalizes_and_old_profiles_read_as_destructive() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path());
        // Профиль, сохранённый старой версией: удаление без записи.
        fs::write(repo.path(), "[profiles.old]\nallow_destructive = true\n").unwrap();
        let old = repo.get("old").unwrap().unwrap();
        assert!(!old.allow_write);
        assert_eq!(old.config().access.level, mcp_kit::AccessLevel::Destructive);

        let settings = ProfileSettings {
            allow_destructive: true,
            ..ProfileSettings::default()
        };
        repo.upsert("new", settings).unwrap();
        let saved = repo.get("new").unwrap().unwrap();
        assert!(saved.allow_write);
        assert!(saved.allow_destructive);
    }

    #[test]
    fn rejects_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path());
        fs::write(repo.path(), "[profiles.ci]\ntoken = \"x\"\n").unwrap();
        assert!(repo.get("ci").is_err());
    }

    #[test]
    fn validates_profile_names() {
        for good in ["codex", "claude-code", "ci_1", "a.b"] {
            validate_profile_name(good).unwrap();
        }
        for bad in ["", "-x", "a b", "a/b", "проф", &"x".repeat(65)] {
            assert!(validate_profile_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn missing_profile_has_default_settings_and_a_missing_token_is_explained() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path());
        assert_eq!(repo.settings("bare").unwrap(), ProfileSettings::default());
        let err = repo.settings("a/b").unwrap_err();
        assert!(err.to_string().contains("invalid profile name"), "{err}");

        let store = MemoryStore::new();
        let err = load_token(&store, "codex").unwrap_err();
        assert!(
            err.to_string().contains("auth login --profile codex"),
            "{err}"
        );
        store.set("codex", &ApiToken::new("t")).unwrap();
        assert_eq!(load_token(&store, "codex").unwrap().expose(), "t");
    }
}
