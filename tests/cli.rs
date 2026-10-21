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
