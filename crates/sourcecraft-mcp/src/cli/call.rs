//! `sourcecraft-mcp call` — вызов инструментов сервера из консоли.
//!
//! Сервер собирается так же, как в `serve` через stdio ([`Setup`]: настройки профиля,
//! одобрение на macOS), и вызывается MCP-клиентом в этом же процессе ([`mcp_kit::call`]):
//! проверка аргументов, уровни доступа и вырезание секретов те же, что у агента. Если в
//! профиле включены наборы по запросу, доступны все наборы.

use std::process::ExitCode;

use anyhow::anyhow;
use clap::Args;
use mcp_kit::call::{self, CallArgs, Session, TerminalIo};

use crate::cli::serve::{Caller, Setup};
use crate::profiles::{DEFAULT_PROFILE, PROFILE_ENV};

const CALL_HELP: &str = "\
Without TOOL, lists the tools the profile can use, with their access level. With TOOL and \
--schema, prints the input schema of the tool. Otherwise calls the tool and prints its result; \
the exit code is 1 when the tool returns an error.

Arguments: `name=value` takes the type from the tool's schema (numbers, booleans, JSON arrays \
and objects; a comma-separated list for an array of strings), `name:=JSON` is always JSON, and \
--args takes all arguments as one JSON object (`-` reads it from stdin). Examples:
  sourcecraft-mcp call get_my_profile
  sourcecraft-mcp call list_repository_issues org_slug=acme repo_slug=web page_size=5
  sourcecraft-mcp call api_request method=GET path=/user jq=.username

Options (--profile, --args, --schema, --yes, --raw) go before the first tool argument: \
everything after it is passed to the tool.

The settings are those of the profile, as in `serve`; they are changed only in \
`sourcecraft-mcp ui`. On macOS the access must be approved there. If the profile loads toolsets \
on demand, every toolset is available here. Destructive tools ask for confirmation unless --yes \
is given. Secret values stay hidden unless the profile allows them.";

#[derive(Debug, Clone, Args)]
#[command(after_help = CALL_HELP)]
pub struct CallCommand {
    /// Profile with the token and the settings of the server.
    #[arg(long, env = PROFILE_ENV, default_value = DEFAULT_PROFILE)]
    pub profile: String,
    #[command(flatten)]
    pub call: CallArgs,
}

pub async fn run(args: CallCommand) -> anyhow::Result<ExitCode> {
    let setup = Setup::start(&args.profile, Caller::Console)?;
    let outcome = call_with(setup, &args.call, &mut TerminalIo::default()).await?;
    Ok(ExitCode::from(outcome.exit_code()))
}

/// Собирает сервер из `setup` и выполняет `call`. Отдельно от [`run`] для тестов.
pub async fn call_with(
    setup: Setup,
    args: &CallArgs,
    io: &mut dyn call::CallIo,
) -> anyhow::Result<call::CallOutcome> {
    let session = Session::start(setup.server()?)
        .await
        .map_err(|err| anyhow!(err))?;
    let outcome = call::run(&session, args, io).await;
    session.close().await;
    outcome.map_err(|err| anyhow!(err))
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};

    use clap::Parser;
    use serde_json::json;
    use sourcecraft_api::ApiToken;
    use sourcecraft_api::auth::{MemoryStore, TokenStore};
    use sourcecraft_mcp_core::JqRunner;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;
    use crate::profiles::{ProfileRepo, ProfileSettings};

    #[derive(Debug, Parser)]
    struct Wrapper {
        #[command(flatten)]
        call: CallCommand,
    }

    fn parse(args: &[&str]) -> CallCommand {
        let mut argv = vec!["call"];
        argv.extend_from_slice(args);
        Wrapper::try_parse_from(argv).unwrap().call
    }

    #[derive(Default)]
    struct BufferIo {
        out: Vec<u8>,
        confirm: bool,
        asked: Vec<String>,
    }

    impl call::CallIo for BufferIo {
        fn out(&mut self) -> &mut dyn Write {
            &mut self.out
        }
        fn read_stdin(&mut self) -> io::Result<String> {
            Ok(String::new())
        }
        fn confirm(&mut self, question: &str) -> io::Result<bool> {
            self.asked.push(question.to_owned());
            Ok(self.confirm)
        }
    }

    /// Профиль `ci` во временном каталоге, токен в памяти, API — `api`.
    fn load_setup(
        args: &CallCommand,
        settings: ProfileSettings,
        api: &MockServer,
    ) -> (tempfile::TempDir, Setup) {
        let dir = tempfile::tempdir().unwrap();
        let repo = ProfileRepo::in_dir(dir.path().join("config"));
        repo.upsert("ci", settings).unwrap();
        let store = MemoryStore::new();
        store.set("ci", &ApiToken::new("test-token")).unwrap();
        let settings = repo.settings(&args.profile).unwrap();
        let mut setup = Setup::load(
            &args.profile,
            &settings,
            Caller::Console,
            &store,
            &repo,
            None,
        )
        .unwrap();
        setup.config.base_url = api.uri().parse().unwrap();
        // Фильтры — в потоке: бинарник тестов не умеет `jq-worker`.
        setup.options.jq = JqRunner::in_process();
        (dir, setup)
    }

    fn settings(write: bool, destructive: bool) -> ProfileSettings {
        ProfileSettings {
            allow_write: write,
            allow_destructive: destructive,
            // С наборами по запросу в консоли доступны все наборы.
            toolsets: vec!["user".into()],
            dynamic_toolsets: true,
            ..ProfileSettings::default()
        }
    }

    #[test]
    fn parses_the_profile_and_tool_arguments() {
        let args = parse(&[
            "--profile",
            "ci",
            "list_repository_issues",
            "org_slug=acme",
            "page_size=5",
        ]);
        assert_eq!(args.call.tool.as_deref(), Some("list_repository_issues"));
        assert_eq!(args.call.params, ["org_slug=acme", "page_size=5"]);
        assert_eq!(args.profile, "ci");
        for removed in ["--allow-write", "--toolsets=user", "--base-url=http://x"] {
            assert!(
                Wrapper::try_parse_from(["call", removed]).is_err(),
                "{removed}"
            );
        }
    }

    #[tokio::test]
    async fn toolsets_chosen_for_the_agent_apply_to_the_console() {
        let api = MockServer::start().await;
        let args = parse(&["--profile", "ci"]);
        let fixed = ProfileSettings {
            dynamic_toolsets: false,
            ..settings(false, false)
        };
        let (_dir, setup) = load_setup(&args, fixed, &api);
        let mut io = BufferIo::default();
        call_with(setup, &args.call, &mut io).await.unwrap();
        let list = String::from_utf8(io.out).unwrap();
        assert!(list.contains("get_my_profile"), "{list}");
        assert!(!list.contains("list_repository_issues"), "{list}");
    }

    #[tokio::test]
    async fn lists_and_calls_tools_within_the_profile_access() {
        let api = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"username": "test-user"})),
            )
            .expect(1)
            .mount(&api)
            .await;

        let args = parse(&["--profile", "ci"]);
        let (_dir, setup) = load_setup(&args, settings(false, false), &api);
        assert!(!setup.options.dynamic_toolsets);
        let mut io = BufferIo::default();
        let outcome = call_with(setup, &args.call, &mut io).await.unwrap();
        assert_eq!(outcome.exit_code(), 0);
        let list = String::from_utf8(io.out).unwrap();
        // Все наборы, но только чтение: инструментов записи и наборов по запросу нет.
        assert!(list.contains("get_my_profile"), "{list}");
        assert!(list.contains("list_repository_issues"), "{list}");
        assert!(!list.contains("create_issue"), "{list}");
        assert!(!list.contains("enable_toolset"), "{list}");

        let args = parse(&[
            "--profile",
            "ci",
            "api_request",
            "method=GET",
            "path=/user",
            "jq=.username",
        ]);
        let (_dir, setup) = load_setup(&args, settings(false, false), &api);
        let mut io = BufferIo::default();
        call_with(setup, &args.call, &mut io).await.unwrap();
        let out = String::from_utf8(io.out).unwrap();
        assert!(out.contains("test-user"), "{out}");
        assert!(!out.contains("test-token"), "{out}");
    }

    #[tokio::test]
    async fn destructive_tools_ask_first() {
        let api = MockServer::start().await;
        let args = parse(&["--profile", "ci", "delete_label", "label_id=1"]);
        let (_dir, setup) = load_setup(&args, settings(true, true), &api);
        let mut io = BufferIo::default();
        let err = call_with(setup, &args.call, &mut io).await.unwrap_err();
        assert!(err.to_string().contains("delete_label"), "{err}");
        assert_eq!(io.asked.len(), 1);
        assert!(api.received_requests().await.unwrap().is_empty());
    }
}
