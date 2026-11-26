//! End-to-end checks of the `bbx` binary's argument surface.

use assert_cmd::Command;
use predicates::prelude::*;

fn bbx() -> Command {
    Command::cargo_bin("bbx").unwrap()
}

#[test]
fn help_lists_all_subcommands() {
    for sub in ["start", "note", "attach", "list", "show", "report"] {
        bbx()
            .arg("--help")
            .assert()
            .success()
            .stdout(predicate::str::contains(sub));
    }
}

#[test]
fn help_guides_the_user() {
    bbx().arg("-h").assert().success().stdout(
        predicate::str::contains("bbx --help").and(predicate::str::contains("not implemented yet")),
    );
    bbx()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("Quick start:"));
    bbx().args(["start", "--help"]).assert().success().stdout(
        predicate::str::contains("--track-files").and(predicate::str::contains("Never read")),
    );
    bbx()
        .args(["help", "start"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--track-files"));
}

#[test]
fn version_flag_works() {
    bbx()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::starts_with("bbx "));
}

#[test]
fn missing_subcommand_is_an_error() {
    bbx().assert().failure();
}

#[test]
fn stubbed_subcommand_fails_clearly() {
    bbx()
        .args(["show", "x"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not implemented yet"));
}

#[test]
fn report_llm_pass_is_not_implemented_yet() {
    bbx()
        .args(["report", "x", "--llm", "ollama"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("`--llm` is not implemented yet"));
}

#[test]
fn report_for_an_unknown_session_says_where_to_look() {
    let data = tempfile::tempdir().unwrap();
    bbx()
        .args(["report", "20261021-000000-nope"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("bbx list"));
}

#[test]
fn report_last_without_sessions_says_how_to_record_one() {
    let data = tempfile::tempdir().unwrap();
    bbx()
        .args(["report", "last"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("bbx start"));
}

#[test]
fn unknown_llm_provider_is_rejected() {
    bbx()
        .args(["report", "x", "--llm", "openai"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid value"));
}

#[test]
fn start_refuses_without_a_terminal_and_creates_nothing() {
    let data = tempfile::tempdir().unwrap();
    bbx()
        .args(["start", "no tty"])
        .env("BBX_DATA_DIR", data.path())
        .env_remove("BBX_SESSION_ID")
        .assert()
        .failure()
        .stderr(predicate::str::contains("needs an interactive terminal"));
    assert!(std::fs::read_dir(data.path()).unwrap().next().is_none());
}

#[test]
fn list_with_no_sessions_explains_how_to_start() {
    let data = tempfile::tempdir().unwrap();
    bbx()
        .arg("list")
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("No sessions yet"));
}

#[test]
fn list_still_shows_a_damaged_session() {
    let data = tempfile::tempdir().unwrap();
    let dir = data.path().join("sessions/20261019-100000-broken");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("meta.json"), "{ not json").unwrap();
    bbx()
        .arg("list")
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("20261019-100000-broken"))
        .stdout(predicate::str::contains("meta.json unreadable"));
}

/// A recorded session on disk with a token in a command and a password in
/// its output, as the recorder would have written it.
fn session_with_secrets(data: &std::path::Path, token: &str) -> std::path::PathBuf {
    let dir = data.join("sessions/20261126-120000-leaky");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("meta.json"),
        r#"{"schema_version":1,"title":"leaky","host":"h","user":"u","shell":"/bin/bash","cwd":"/tmp","started_at":"2026-11-26T12:00:00.000000Z","ended_at":"2026-11-26T12:01:00.000000Z"}"#,
    )
    .unwrap();
    let output = "DB_PASSWORD=hunter2-Xq9\r\nuser user@example.com\r\n";
    std::fs::write(dir.join("output.raw"), output).unwrap();
    let cmd = format!("export GITHUB_TOKEN={token}; env | grep PASS");
    let events = format!(
        concat!(
            r#"{{"schema_version":1,"seq":0,"ts":"2026-11-26T12:00:01.000000Z","type":"command_start","cmd":"{cmd}","cwd":"/tmp","started_at":"2026-11-26T12:00:01.000000Z","output_offset":0}}"#,
            "\n",
            r#"{{"schema_version":1,"seq":1,"ts":"2026-11-26T12:00:02.000000Z","type":"command","start_seq":0,"cmd":"{cmd}","cwd":"/tmp","started_at":"2026-11-26T12:00:01.000000Z","ended_at":"2026-11-26T12:00:02.000000Z","exit_code":0,"output":{{"offset":0,"len":{len}}}}}"#,
            "\n",
            r#"{{"schema_version":1,"seq":2,"ts":"2026-11-26T12:01:00.000000Z","type":"session_end","exit_code":0}}"#,
            "\n"
        ),
        cmd = cmd,
        len = output.len()
    );
    std::fs::write(dir.join("events.jsonl"), events).unwrap();
    dir
}

#[test]
fn report_redacts_by_default_and_leaves_the_raw_files_alone() {
    let data = tempfile::tempdir().unwrap();
    let token = format!("ghp_{}", "aB3dE6".repeat(6));
    let dir = session_with_secrets(data.path(), &token);
    let events_before = std::fs::read(dir.join("events.jsonl")).unwrap();
    let output_before = std::fs::read(dir.join("output.raw")).unwrap();

    bbx()
        .args(["report", "last"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "bbx: redacted 2 secrets (1 github-token, 1 password-assignment)\n",
        ));
    let report = std::fs::read_to_string(dir.join("report.md")).unwrap();
    assert!(
        !report.contains(&token) && !report.contains("hunter2"),
        "{report}"
    );
    assert!(
        report.contains("GITHUB_TOKEN=[REDACTED:github-token]"),
        "{report}"
    );
    assert!(report.contains("> **Redacted:** 2 secrets"), "{report}");
    assert!(
        report.contains("user@example.com"),
        "emails are kept: {report}"
    );
    // The recording itself is never changed.
    assert_eq!(
        std::fs::read(dir.join("events.jsonl")).unwrap(),
        events_before
    );
    assert_eq!(
        std::fs::read(dir.join("output.raw")).unwrap(),
        output_before
    );

    bbx()
        .args(["report", "last", "--redact-pii"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .success()
        .stderr(predicate::str::contains("bbx: redacted 3 items"));
    let report = std::fs::read_to_string(dir.join("report.md")).unwrap();
    assert!(report.contains("user [REDACTED:email]"), "{report}");
}

#[test]
fn report_no_redact_keeps_everything_and_says_so() {
    let data = tempfile::tempdir().unwrap();
    let token = format!("ghp_{}", "aB3dE6".repeat(6));
    let dir = session_with_secrets(data.path(), &token);
    bbx()
        .args(["report", "last", "--no-redact"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .success()
        .stderr(predicate::str::contains("bbx: not redacted (--no-redact)"));
    let report = std::fs::read_to_string(dir.join("report.md")).unwrap();
    assert!(
        report.contains(&token) && report.contains("hunter2"),
        "{report}"
    );
    assert!(report.contains("> **Not redacted**"), "{report}");
}

#[test]
fn report_no_redact_and_redact_pii_conflict() {
    bbx()
        .args(["report", "x", "--no-redact", "--redact-pii"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot be used with"));
}
