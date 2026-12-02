//! Регистрация MCP-сервера в клиентах (Claude Code, Codex).

pub mod claude;
pub mod codex;

use std::path::Path;

use anyhow::{Context, bail};
use clap::ValueEnum;
use mcp_kit::registrations::{ServerIdentity, serve_args};

use crate::profiles::DEFAULT_PROFILE;

/// Имя бинарника без расширения: по нему `mcp-kit` узнаёт свои регистрации в клиентах и
/// называет сервис одобренных прав в Keychain (`sourcecraft-mcp.access`).
pub const EXE_STEM: &str = "sourcecraft-mcp";

/// Как найти свои записи в конфигурации клиентов (`connect` и `ui`). `serve` профиль из
/// окружения не читает (только `--profile`), поэтому имя переменной пустое и ни с чем не
/// совпадает.
pub const IDENTITY: ServerIdentity<'static> = ServerIdentity {
    exe_stem: EXE_STEM,
    default_profile: DEFAULT_PROFILE,
    profile_env: "",
};

/// Абсолютный путь к бинарнику для тестов. В Windows путь без буквы диска не абсолютный,
/// поэтому `/usr/local/bin/...` там не годится.
#[cfg(test)]
pub(crate) const TEST_EXE: &str = if cfg!(windows) {
    r"C:\tools\sourcecraft-mcp.exe"
} else {
    "/usr/local/bin/sourcecraft-mcp"
};

/// Имя сервера, под которым `connect` регистрирует его в MCP-клиентах.
pub const SERVER_NAME: &str = "sourcecraft";

/// Поддерживаемые MCP-клиенты.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ClientKind {
    /// Claude Code (`claude mcp add`).
    ClaudeCode,
    /// OpenAI Codex (`$CODEX_HOME/config.toml`).
    Codex,
}

impl ClientKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
        }
    }
}

/// Область конфигурации клиента.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum)]
pub enum Scope {
    /// Available in all projects of the current user.
    #[default]
    User,
    /// Shared with the project (Claude Code: `.mcp.json` in the current directory).
    Project,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
        }
    }
}

/// Запись сервера в MCP-клиенте: имя и команда запуска. Токена и настроек в ней нет: `serve`
/// берёт их по имени профиля.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSpec {
    /// Имя записи в конфигурации клиента.
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
}

impl ServerSpec {
    /// `exe` — абсолютный путь к бинарнику, который переживает обновление
    /// ([`mcp_kit::exe::registration_path`]). Здесь он не меняется.
    pub fn new(name: &str, exe: &Path, profile: &str) -> anyhow::Result<Self> {
        if !exe.is_absolute() {
            bail!("executable path `{}` is not absolute", exe.display());
        }
        Ok(Self {
            name: name.to_owned(),
            command: exe
                .to_str()
                .with_context(|| format!("executable path `{}` is not valid UTF-8", exe.display()))?
                .to_owned(),
            args: serve_args(profile),
        })
    }

    /// Команда целиком для показа пользователю.
    pub fn display(&self) -> String {
        shell_join(
            std::iter::once(self.command.as_str()).chain(self.args.iter().map(String::as_str)),
        )
    }
}

/// Запускает ли команда `command` бинарник `sourcecraft-mcp` (по имени файла, с `.exe` или
/// без; разделители — любой ОС).
pub fn is_own_command(command: &str) -> bool {
    let file = command.rsplit(['/', '\\']).next().unwrap_or(command);
    // Имя с `.exe` — путь Windows: регистр там не важен. Без `.exe` имя сравнивается точно.
    match file.len().checked_sub(".exe".len()) {
        Some(split)
            if file.is_char_boundary(split) && file[split..].eq_ignore_ascii_case(".exe") =>
        {
            file[..split].eq_ignore_ascii_case(EXE_STEM)
        }
        _ => file == EXE_STEM,
    }
}

/// Склеивает аргументы в строку для показа, экранируя их как в POSIX shell.
pub fn shell_join<'a>(args: impl IntoIterator<Item = &'a str>) -> String {
    args.into_iter()
        .map(shell_quote)
        .collect::<Vec<_>>()
        .join(" ")
}

fn shell_quote(arg: &str) -> String {
    let safe = !arg.is_empty()
        && arg.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '-' | '_' | '.' | '/' | ',' | ':' | '=' | '@' | '+')
        });
    if safe {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn server_spec_names_only_the_profile() {
        let exe = PathBuf::from(TEST_EXE);
        let spec = ServerSpec::new(SERVER_NAME, &exe, "codex").unwrap();
        assert_eq!(spec.name, "sourcecraft");
        assert_eq!(spec.command, TEST_EXE);
        assert_eq!(spec.args, ["serve", "--profile", "codex"]);
    }

    #[test]
    fn server_spec_requires_absolute_path() {
        assert!(ServerSpec::new(SERVER_NAME, Path::new("sourcecraft-mcp"), "x").is_err());
    }

    #[test]
    fn recognizes_own_command() {
        for own in [
            "sourcecraft-mcp",
            "/opt/homebrew/bin/sourcecraft-mcp",
            r"C:\tools\sourcecraft-mcp.exe",
            "C:/Tools/SOURCECRAFT-MCP.EXE",
        ] {
            assert!(is_own_command(own), "{own}");
        }
        for foreign in [
            "",
            ".exe",
            "сервер.exe",
            "/usr/bin/node",
            "/usr/local/bin/SourceCraft-MCP",
            "/opt/sourcecraft-mcp/index.js",
            r"C:\tools\sourcecraft-mcp-old.exe",
        ] {
            assert!(!is_own_command(foreign), "{foreign}");
        }
    }

    #[test]
    fn shell_join_quotes_unsafe_args() {
        assert_eq!(
            shell_join(["/My Apps/bin", "it's", "plain-arg"]),
            r"'/My Apps/bin' 'it'\''s' plain-arg"
        );
    }
}
