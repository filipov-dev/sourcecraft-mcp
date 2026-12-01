//! `sourcecraft-mcp` — MCP-сервер и CLI для SourceCraft REST API.

mod base_url;
mod browser;
mod cli;
mod clients;
mod profiles;
mod ui;
mod verify;

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use mcp_kit::removed::{self, Parsed};

#[derive(Debug, Parser)]
#[command(
    name = "sourcecraft-mcp",
    version,
    about = "MCP server and CLI for the SourceCraft REST API"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the MCP server over stdio with the settings of the profile (read-only by default),
    /// or over HTTP with the settings from a file (--http-config).
    Serve(cli::serve::ServeArgs),
    /// Call a tool of the server from the console, with the settings of the profile;
    /// without a tool, list the tools.
    Call(cli::call::CallCommand),
    /// Register the server in an MCP client with its own token profile.
    Connect(cli::connect::ConnectArgs),
    /// Manage stored tokens.
    #[command(subcommand)]
    Auth(cli::auth::AuthCommand),
    /// Use repository secrets in shell commands without exposing their values.
    #[command(subcommand)]
    Secret(cli::secret::SecretCommand),
    /// List the toolsets that the settings can choose.
    Toolsets,
    /// Custom tools defined in tools.toml.
    #[command(subcommand)]
    Tools(cli::tools::ToolsCommand),
    /// Change the settings of the profiles (access, toolsets, limits) in an interactive view;
    /// it also shows registrations in MCP clients, what the token can see, and the tools.
    Ui(cli::tui::UiArgs),
    /// Internal: evaluate one `jq` filter for `serve` (JSON on stdin and stdout).
    #[command(name = "jq-worker", hide = true)]
    JqWorker,
}

#[tokio::main]
async fn main() -> anyhow::Result<ExitCode> {
    let command = match removed::parse::<Cli>(clients::EXE_STEM) {
        Parsed::Cli(cli) => cli.command,
        Parsed::Removed(removed) => return Ok(removed.report().await),
    };
    match &command {
        // Служебный процесс: запускает его сам сервер, предупреждение уже было.
        Command::JqWorker => {}
        // `serve` и `call` включают логи сами, с фильтром из настроек. В `ui` логов нет:
        // терминал занят интерфейсом, и строка в stderr испортила бы экран.
        Command::Serve(_) | Command::Call(_) | Command::Ui(_) => warn_about_environment(),
        _ => {
            warn_about_environment();
            cli::serve::init_logging(None)?;
        }
    }

    // `secret exec` возвращает код завершения дочерней команды, `call` — 1, если инструмент
    // вернул ошибку; остальные — успех или ошибку.
    match command {
        Command::Serve(args) => cli::serve::run(args).await.map(|()| ExitCode::SUCCESS),
        Command::Call(args) => cli::call::run(args).await,
        Command::Connect(args) => cli::connect::run(args).await.map(|()| ExitCode::SUCCESS),
        Command::Auth(command) => cli::auth::run(command).await.map(|()| ExitCode::SUCCESS),
        Command::Secret(command) => cli::secret::run(command).await,
        Command::Toolsets => cli::toolsets::run().map(|()| ExitCode::SUCCESS),
        Command::Tools(command) => cli::tools::run(command).map(|()| ExitCode::SUCCESS),
        Command::Ui(args) => cli::tui::run(args).await.map(|()| ExitCode::SUCCESS),
        Command::JqWorker => cli::jq_worker::run().map(|()| ExitCode::SUCCESS),
    }
}

/// Предупреждает о переменной, которая больше не действует. stdout не трогаем: он может быть
/// занят протоколом MCP.
fn warn_about_environment() {
    if let Some(warning) = base_url::ignored_env_warning() {
        eprintln!("{}: {warning}", clients::EXE_STEM);
    }
}
