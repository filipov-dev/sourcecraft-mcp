//! Адрес SourceCraft API: куда уходит токен профиля.
//!
//! Адрес по умолчанию меняет только настройка профиля `base_url`. Это разрешение: на macOS
//! оно действует после одобрения владельцем ([`mcp_kit::approval`]), иначе правка
//! `profiles.toml` отправила бы токен на чужой сервер. Поэтому каждый, кто обращается к API с
//! токеном профиля (`serve`, `call`, `ui`, `auth`, `connect`, `secret`), берёт адрес только из
//! [`ProfileUrl::resolve`]. Переменная `SOURCECRAFT_BASE_URL` больше не действует.
//!
//! В HTTP-режиме адрес задаёт файл настроек сервера, а токен присылает клиент.

use std::ffi::OsStr;

use anyhow::{Context, anyhow};
use mcp_kit::ProfileAccess;
use mcp_kit::approval::{self, ApprovalState, ApprovalStore};
use sourcecraft_api::DEFAULT_BASE_URL;
use sourcecraft_api::executor::check_base_url;
use url::Url;

use crate::clients::EXE_STEM;
use crate::profiles::BASE_URL;

/// Прежняя переменная с адресом API.
const IGNORED_ENV: &str = "SOURCECRAFT_BASE_URL";

/// Адрес API из настроек: `None` — по умолчанию. Самого значения в ошибке нет: в нём могут
/// быть логин и пароль.
pub fn parse(value: Option<&str>) -> anyhow::Result<Url> {
    let url = Url::parse(value.unwrap_or(DEFAULT_BASE_URL))
        .context("invalid SourceCraft API address `base_url`")?;
    check_base_url(&url)
        .map_err(|err| anyhow!("invalid SourceCraft API address `base_url`: {err}"))?;
    Ok(url)
}

/// Адрес API профиля.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileUrl {
    /// Адрес, на который можно отправить токен.
    pub url: Url,
    /// Предупреждение для stderr: адрес из профиля не одобрен и не действует.
    pub warning: Option<String>,
}

impl ProfileUrl {
    /// Адрес из прав `access` профиля `profile`, если он одобрен, иначе адрес по умолчанию.
    /// Неверный адрес в профиле — ошибка, даже если он не одобрен.
    ///
    /// Проверяется только адрес: уровень и каталоги на него не влияют, а без адреса в
    /// профиле хранилище одобрений не читается.
    pub fn resolve(
        approvals: Option<&dyn ApprovalStore>,
        profile: &str,
        access: &ProfileAccess,
    ) -> anyhow::Result<Self> {
        let wanted = ProfileAccess::read_only().with_text(BASE_URL, access.text(BASE_URL));
        let verified = parse(wanted.text(BASE_URL))
            .and_then(|_| Ok(approval::verify(approvals, profile, &wanted)?))
            .with_context(|| {
                format!("check the settings of profile `{profile}` in `{EXE_STEM} ui`")
            })?;
        let url = parse(verified.effective.text(BASE_URL))?;
        let warning = match &verified.state {
            ApprovalState::NotRequired | ApprovalState::ReadOnly | ApprovalState::Approved => None,
            ApprovalState::Missing | ApprovalState::Exceeds { .. } => {
                Some("is not approved on this Mac".to_owned())
            }
            ApprovalState::Unavailable(reason) => Some(format!(
                "cannot be checked: the approved access is not readable ({reason})"
            )),
        }
        .map(|problem| {
            format!(
                "the API address of profile `{profile}` {problem}; using {DEFAULT_BASE_URL}. To \
                 use the address, approve it with `{EXE_STEM} ui` (Touch ID or your macOS \
                 password)"
            )
        });
        Ok(Self { url, warning })
    }
}

/// Предупреждение о переменной `SOURCECRAFT_BASE_URL`, если она задана. Значения в нём нет.
pub fn ignored_env_warning() -> Option<String> {
    warn_about(std::env::var_os(IGNORED_ENV).as_deref())
}

fn warn_about(value: Option<&OsStr>) -> Option<String> {
    value.filter(|value| !value.is_empty()).map(|_| {
        format!(
            "the environment variable {IGNORED_ENV} has no effect. Set the API address of the \
             profile in `{EXE_STEM} ui`, or `base_url` in the HTTP config file"
        )
    })
}

#[cfg(test)]
mod tests {
    use mcp_kit::AccessLevel;
    use mcp_kit::approval::testing::MemoryStore;

    use super::*;

    const CUSTOM: &str = "https://sc.example.com";

    fn access(url: Option<&str>) -> ProfileAccess {
        ProfileAccess::new(AccessLevel::Write, vec![]).with_text(BASE_URL, url)
    }

    #[test]
    fn parses_and_checks_the_address() {
        assert_eq!(
            parse(None).unwrap().as_str(),
            "https://api.sourcecraft.tech/"
        );
        for good in [CUSTOM, "http://127.0.0.1:9/api", "http://localhost:8080"] {
            parse(Some(good)).unwrap();
        }
        for bad in [
            "not a url",
            "http://sc.example.com",
            "https://user:hunter2@sc.example.com",
            "https://sc.example.com/?token=hunter2",
            "ftp://sc.example.com",
            "mailto:hunter2@sc.example.com",
        ] {
            let text = format!("{:#}", parse(Some(bad)).unwrap_err());
            assert!(text.contains("`base_url`"), "{bad}: {text}");
            assert!(!text.contains("hunter2"), "{bad}: {text}");
        }
    }

    #[test]
    fn only_an_approved_address_is_used() {
        let approvals = MemoryStore::default();
        let resolve = |url| ProfileUrl::resolve(Some(&approvals), "ci", &access(url)).unwrap();
        let default = parse(None).unwrap();

        // Без адреса в профиле одобрение не нужно.
        let plain = resolve(None);
        assert_eq!((plain.url, plain.warning), (default.clone(), None));

        // Ничего не одобрено.
        let missing = resolve(Some(CUSTOM));
        assert_eq!(missing.url, default);
        let warning = missing.warning.unwrap();
        assert!(warning.contains("not approved on this Mac"), "{warning}");
        assert!(warning.contains("sourcecraft-mcp ui"), "{warning}");

        // Одобрены права без адреса, затем с другим адресом.
        for approved in [None, Some("https://other.example.com")] {
            approvals.save("ci", &access(approved)).unwrap();
            let exceeds = resolve(Some(CUSTOM));
            assert_eq!(exceeds.url, default, "{approved:?}");
            assert!(exceeds.warning.is_some());
        }

        approvals.save("ci", &access(Some(CUSTOM))).unwrap();
        let approved = resolve(Some(CUSTOM));
        assert_eq!(approved.url, parse(Some(CUSTOM)).unwrap());
        assert_eq!(approved.warning, None);
    }

    #[test]
    fn an_unreadable_approval_means_the_default_address() {
        let approvals = MemoryStore {
            broken: true,
            ..MemoryStore::default()
        };
        let resolved = ProfileUrl::resolve(Some(&approvals), "ci", &access(Some(CUSTOM))).unwrap();
        assert_eq!(resolved.url, parse(None).unwrap());
        assert!(resolved.warning.unwrap().contains("cannot be checked"));
    }

    #[test]
    fn platforms_without_approval_use_the_address_of_the_profile() {
        let resolved = ProfileUrl::resolve(None, "ci", &access(Some(CUSTOM))).unwrap();
        assert_eq!(resolved.url, parse(Some(CUSTOM)).unwrap());
        assert_eq!(resolved.warning, None);

        let err = ProfileUrl::resolve(None, "ci", &access(Some("http://x.test"))).unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("`sourcecraft-mcp ui`"), "{text}");
        assert!(text.contains("use https"), "{text}");
    }

    #[test]
    fn the_old_variable_only_warns() {
        assert_eq!(warn_about(None), None);
        assert_eq!(warn_about(Some(OsStr::new(""))), None);
        let warning = warn_about(Some(OsStr::new("https://secret.test"))).unwrap();
        assert!(warning.contains("SOURCECRAFT_BASE_URL"), "{warning}");
        assert!(!warning.contains("secret.test"), "{warning}");
    }
}
