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
fn unknown_llm_provider_is_rejected() {
    bbx()
        .args(["report", "x", "--llm", "openai"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid value"));
}
