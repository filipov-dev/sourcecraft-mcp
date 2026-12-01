//! Аргументы и окружение настоящим бинарником: удалённые флаги, конфликт параметров `serve`
//! и переменная, которая больше не действует. Системное хранилище здесь не читается.

use std::process::{Command, Output, Stdio};

/// Бинарник с пустым каталогом настроек и закрытым stdin.
fn run_with(args: &[&str], base_url: Option<&str>) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_sourcecraft-mcp"));
    command
        .args(args)
        .env("SOURCECRAFT_MCP_CONFIG_DIR", dir.path())
        .env_remove("SOURCECRAFT_MCP_PROFILE")
        .env_remove("SOURCECRAFT_BASE_URL")
        .stdin(Stdio::null());
    if let Some(base_url) = base_url {
        command.env("SOURCECRAFT_BASE_URL", base_url);
    }
    command.output().unwrap()
}

fn run(args: &[&str]) -> Output {
    run_with(args, None)
}

#[test]
fn removed_options_are_explained() {
    for (args, hint) in [
        // Прежняя регистрация клиента.
        (
            &["serve", "--profile", "codex", "--allow-write"][..],
            "sourcecraft-mcp ui",
        ),
        // Прежний запуск HTTP-сервера.
        (
            &["serve", "--http", "--listen", "127.0.0.1:0"][..],
            "--http-config",
        ),
        (&["call", "--toolsets", "issues"][..], "sourcecraft-mcp ui"),
        (
            &["connect", "codex", "--allow-secret-values"][..],
            "sourcecraft-mcp ui",
        ),
        (
            &["tools", "check", "--tools-file", "tools.toml"][..],
            "sourcecraft-mcp ui",
        ),
        (
            &[
                "secret",
                "list",
                "--repo",
                "acme/web",
                "--base-url",
                "https://sc.example.com",
            ][..],
            "sourcecraft-mcp ui",
        ),
    ] {
        let output = run(args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {stderr}");
        assert!(stderr.contains(hint), "{args:?}: {stderr}");
        assert!(output.stdout.is_empty(), "{args:?}");
    }
}

/// Флаги запускаемой команды (после `--`) — не флаги `secret exec`.
#[test]
fn options_of_the_executed_command_are_kept() {
    let output = run(&["secret", "exec", "--repo", "a/b", "--", "sh", "--base-url"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("nothing to inject"), "{stderr}");
}

#[test]
fn http_config_excludes_the_profile() {
    let output = run(&["serve", "--http-config", "http.toml", "--profile", "ci"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("cannot be used with"), "{stderr}");
}

#[test]
fn the_old_address_variable_only_warns() {
    let plain = run(&["toolsets"]);
    let stderr = String::from_utf8_lossy(&plain.stderr);
    assert!(!stderr.contains("SOURCECRAFT_BASE_URL"), "{stderr}");
    // Пустая переменная — то же, что никакой.
    assert_eq!(run_with(&["toolsets"], Some("")).stderr, plain.stderr);

    let output = run_with(&["toolsets"], Some("https://secret.example.com"));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(
        stderr.contains("SOURCECRAFT_BASE_URL has no effect"),
        "{stderr}"
    );
    assert!(!stderr.contains("secret.example.com"), "{stderr}");
    assert_eq!(output.stdout, plain.stdout);
}
