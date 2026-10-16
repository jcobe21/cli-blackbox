//! End-to-end checks of the `bb` binary's argument surface.

use assert_cmd::Command;
use predicates::prelude::*;

fn bb() -> Command {
    Command::cargo_bin("bb").unwrap()
}

#[test]
fn help_lists_all_subcommands() {
    for sub in ["start", "note", "attach", "list", "show", "report"] {
        bb().arg("--help")
            .assert()
            .success()
            .stdout(predicate::str::contains(sub));
    }
}

#[test]
fn version_flag_works() {
    bb().arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::starts_with("bb "));
}

#[test]
fn missing_subcommand_is_an_error() {
    bb().assert().failure();
}

#[test]
fn stubbed_subcommand_fails_clearly() {
    bb().arg("list")
        .assert()
        .failure()
        .stderr(predicate::str::contains("not implemented yet"));
}

#[test]
fn unknown_llm_provider_is_rejected() {
    bb().args(["report", "x", "--llm", "openai"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("invalid value"));
}
