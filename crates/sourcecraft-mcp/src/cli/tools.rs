//! Пользовательские инструменты: загрузка `tools.toml` для `serve` и `sourcecraft-mcp tools check`.
//!
//! Файл пользователя `~/.config/sourcecraft-mcp/tools.toml` читается всегда, если он есть.
//! Другие файлы (например, из репозитория проекта) — только из настройки профиля
//! `tools_file`, а в HTTP-режиме — из поля `tools_file` файла настроек: файл из
//! клонированного репозитория — недоверенный ввод и не должен молча добавлять инструменты.
//! Проверку определений и имён выполняет ядро (`sourcecraft_mcp_core::custom_tools`).

use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow};
use clap::{Args, Subcommand};
use sourcecraft_api::AccessLevel;
use sourcecraft_mcp_core::custom_tools::check_names;
use sourcecraft_mcp_core::{CustomTool, CustomToolsFile};

use crate::clients::EXE_STEM;
use crate::profiles::{DEFAULT_PROFILE, PROFILE_ENV, ProfileRepo};

/// Имя файла пользовательских инструментов в каталоге конфигурации.
pub const TOOLS_FILE: &str = "tools.toml";

#[derive(Debug, Subcommand)]
pub enum ToolsCommand {
    /// Validate the custom tools of a profile and list them.
    Check(CheckArgs),
}

#[derive(Debug, Args)]
#[command(after_help = "\
Custom tools come from the user file tools.toml next to profiles.toml \
(~/.config/sourcecraft-mcp/tools.toml), when it exists, and from the custom tools files of the \
profile, which are set in `sourcecraft-mcp ui`.")]
pub struct CheckArgs {
    /// Profile with the custom tools files.
    #[arg(long, env = PROFILE_ENV, default_value = DEFAULT_PROFILE)]
    pub profile: String,
}

pub fn run(command: ToolsCommand) -> anyhow::Result<()> {
    match command {
        ToolsCommand::Check(args) => {
            print!("{}", check(&ProfileRepo::open_default()?, &args.profile)?);
            Ok(())
        }
    }
}

/// Загружает инструменты профиля так же, как `serve`, и возвращает их таблицу.
fn check(repo: &ProfileRepo, profile: &str) -> anyhow::Result<String> {
    let config = repo.settings(profile)?.config();
    config.validate().map_err(|err| {
        anyhow!("invalid settings of profile `{profile}`: {err}. Fix them in `{EXE_STEM} ui`")
    })?;
    let user = user_tools_file(repo);
    Ok(render(&load(Some(&user), &config.tools_file)?, &user))
}

/// Файл пользователя: рядом с файлом профилей `repo`.
pub fn user_tools_file(repo: &ProfileRepo) -> PathBuf {
    repo.path()
        .parent()
        .map(|dir| dir.join(TOOLS_FILE))
        .unwrap_or_else(|| PathBuf::from(TOOLS_FILE))
}

/// Загружает инструменты из файла пользователя `user` (если он есть) и из `extra`
/// (обязательны). Один и тот же файл, указанный дважды, читается один раз.
pub fn load(user: Option<&Path>, extra: &[PathBuf]) -> anyhow::Result<Vec<CustomTool>> {
    let mut tools = Vec::new();
    let mut seen = Vec::new();
    for path in user
        .filter(|path| path.exists())
        .into_iter()
        .chain(extra.iter().map(PathBuf::as_path))
    {
        let key = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        tools.extend(load_file(path)?);
    }
    check_names(&tools).map_err(|err| anyhow!(err))?;
    Ok(tools)
}

fn load_file(path: &Path) -> anyhow::Result<Vec<CustomTool>> {
    let source = path.display().to_string();
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("cannot read the custom tools file {source}"))?;
    let file: CustomToolsFile =
        toml::from_str(&text).map_err(|err| anyhow!("{source}: invalid tools file: {err}"))?;
    file.tools
        .into_iter()
        .map(|def| CustomTool::compile(def, &source).map_err(|err| anyhow!(err)))
        .collect()
}

/// Таблица инструментов для `tools check`; `user` — путь к файлу пользователя.
fn render(tools: &[CustomTool], user: &Path) -> String {
    if tools.is_empty() {
        return format!("No custom tools defined (user file: {}).\n", user.display());
    }
    let width = tools
        .iter()
        .map(|t| t.name.len())
        .max()
        .unwrap_or(0)
        .max("TOOL".len());
    let mut out = format!("{:<width$}  {:<11}  REQUEST\n", "TOOL", "ACCESS");
    for tool in tools {
        let access = match tool.access {
            AccessLevel::Read => "read",
            AccessLevel::Write => "write",
            AccessLevel::Destructive => "destructive",
        };
        out.push_str(&format!(
            "{:<width$}  {:<11}  {} {}  ({})\n",
            tool.name,
            access,
            tool.method.as_str(),
            tool.path,
            tool.source
        ));
    }
    out.push_str(
        "\nTools above the access of the server's profile (`sourcecraft-mcp ui`) are not \
         registered.\n",
    );
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::profiles::ProfileSettings;

    pub const SAMPLE: &str = r#"
[[tools]]
name = "my_open_prs"
description = "My open pull requests in the acme organization"
method = "GET"
path = "/orgs/acme/pulls"
query = { state = "open", page_size = "{limit}" }
jq = ".pull_requests[] | {id, title}"

[[tools.arguments]]
name = "limit"
type = "integer"
description = "How many pull requests to return"

[[tools]]
name = "comment_issue"
description = "Comment on an issue"
method = "POST"
path = "/repos/{org}/{repo}/issues/{issue}/comments"
body = { text = "{text}" }
arguments = [
  { name = "org", required = true },
  { name = "repo", required = true },
  { name = "issue", required = true },
  { name = "text", required = true },
]
"#;

    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn loads_and_renders() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "tools.toml", SAMPLE);
        let tools = load(Some(&path), &[]).unwrap();
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].access, AccessLevel::Read);
        assert_eq!(tools[1].access, AccessLevel::Write);
        let table = render(&tools, &path);
        assert!(table.contains("my_open_prs"), "{table}");
        assert!(table.contains("write"), "{table}");
        assert!(table.contains("POST /repos/{org}/{repo}/issues/{issue}/comments"));
        let empty = render(&[], Path::new("/conf/tools.toml"));
        assert!(
            empty.contains("No custom tools defined (user file: /conf/tools.toml)"),
            "{empty}"
        );
        // Файла пользователя может не быть.
        let absent = dir.path().join("absent.toml");
        assert!(load(Some(&absent), &[]).unwrap().is_empty());
    }

    #[test]
    fn check_reads_the_files_of_the_profile() {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path().join("config"));
        let project = write(dir.path(), "project.toml", SAMPLE);
        let save = |tools_file| {
            let settings = ProfileSettings {
                tools_file,
                ..ProfileSettings::default()
            };
            repo.upsert("ci", settings).unwrap();
        };

        save(vec![project]);
        let table = check(&repo, "ci").unwrap();
        assert!(table.contains("my_open_prs"), "{table}");
        assert!(table.contains("project.toml"), "{table}");
        // Файлы другого профиля не читаются.
        let empty = check(&repo, "default").unwrap();
        assert!(empty.contains("No custom tools"), "{empty}");

        // Относительный путь сервер не примет: он зависел бы от рабочего каталога клиента.
        save(vec!["project.toml".into()]);
        let err = check(&repo, "ci").unwrap_err().to_string();
        assert!(err.contains("profile `ci`"), "{err}");
        assert!(err.contains("sourcecraft-mcp ui"), "{err}");
    }

    #[test]
    fn reports_errors_with_file_name() {
        let dir = tempfile::tempdir().unwrap();
        let bad_toml = write(dir.path(), "a.toml", "[[tools]\nname = 1");
        let err = load(None, &[bad_toml]).unwrap_err().to_string();
        assert!(err.contains("a.toml: invalid tools file"), "{err}");

        let unknown = write(
            dir.path(),
            "b.toml",
            "[[tools]]\nname = \"x\"\ndescription = \"d\"\nmethod = \"GET\"\npath = \"/user\"\n\
             headers = { Authorization = \"x\" }\n",
        );
        let err = load(None, &[unknown]).unwrap_err().to_string();
        assert!(err.contains("unknown field `headers`"), "{err}");

        let missing = dir.path().join("missing.toml");
        let err = load(None, &[missing]).unwrap_err().to_string();
        assert!(err.contains("cannot read"), "{err}");

        let user = write(dir.path(), "tools.toml", SAMPLE);
        assert_eq!(
            load(Some(&user), std::slice::from_ref(&user))
                .unwrap()
                .len(),
            2
        );
        let project = write(dir.path(), "project.toml", SAMPLE);
        let err = load(Some(&user), &[project]).unwrap_err().to_string();
        assert!(err.contains("defined more than once"), "{err}");
    }
}
