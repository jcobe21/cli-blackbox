//! End-to-end checks of the `bbx` binary's argument surface.

use assert_cmd::Command;
use predicates::prelude::*;

fn bbx() -> Command {
    Command::cargo_bin("bbx").unwrap()
}

#[test]
fn help_lists_all_subcommands() {
    for sub in [
        "start",
        "note",
        "attach",
        "list",
        "show",
        "rm",
        "completions",
        "report",
    ] {
        bbx()
            .arg("--help")
            .assert()
            .success()
            .stdout(predicate::str::contains(sub));
    }
}

#[test]
fn help_guides_the_user() {
    bbx()
        .arg("-h")
        .assert()
        .success()
        .stdout(predicate::str::contains("bbx --help"));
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
fn note_outside_a_session_says_where_to_go() {
    bbx()
        .args(["note", "x"])
        .env_remove("BBX_SESSION_SOCKET")
        .env_remove("BBX_SESSION_ID")
        .assert()
        .failure()
        .stderr(predicate::str::contains("not inside a recorded session"))
        .stderr(predicate::str::contains("--session last"));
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

/// Writes a small finished session (`ls` ok, `false` failed) into the
/// sessions dir under `data` and returns its directory.
fn fixture(data: &std::path::Path, id: &str, title: &str) -> std::path::PathBuf {
    let dir = data.join("sessions").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("meta.json"),
        format!(
            r#"{{"schema_version":1,"title":"{title}","host":"h","user":"u","shell":"/bin/bash","cwd":"/w","started_at":"2026-10-22T14:00:00.000000Z","ended_at":"2026-10-22T14:01:00.000000Z"}}"#
        ),
    )
    .unwrap();
    let ev = |seq: u64, ts: &str, rest: &str| {
        format!(r#"{{"schema_version":1,"seq":{seq},"ts":"2026-10-22T14:00:{ts}.000000Z",{rest}}}"#)
    };
    let lines = [
        ev(
            0,
            "00",
            r#""type":"session_start","title":"t","shell":"/bin/bash","cwd":"/w","bbx_version":"0.1.0""#,
        ),
        ev(
            1,
            "05",
            r#""type":"command_start","cmd":"ls","cwd":"/w","started_at":"2026-10-22T14:00:05.000000Z","output_offset":0"#,
        ),
        ev(
            2,
            "06",
            r#""type":"command","start_seq":1,"cmd":"ls","cwd":"/w","started_at":"2026-10-22T14:00:05.000000Z","ended_at":"2026-10-22T14:00:06.000000Z","exit_code":0,"output":{"offset":0,"len":6}"#,
        ),
        ev(
            3,
            "10",
            r#""type":"command_start","cmd":"false","cwd":"/w","started_at":"2026-10-22T14:00:10.000000Z","output_offset":6"#,
        ),
        ev(
            4,
            "11",
            r#""type":"command","start_seq":3,"cmd":"false","cwd":"/w","started_at":"2026-10-22T14:00:10.000000Z","ended_at":"2026-10-22T14:00:11.000000Z","exit_code":1,"output":{"offset":6,"len":10}"#,
        ),
        ev(5, "59", r#""type":"session_end","exit_code":0"#),
    ];
    std::fs::write(dir.join("events.jsonl"), lines.join("\n") + "\n").unwrap();
    std::fs::write(dir.join("output.raw"), "a.txt\nboom: bad\n").unwrap();
    dir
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
fn show_prints_the_timeline_without_colour_when_piped() {
    let data = tempfile::tempdir().unwrap();
    fixture(data.path(), "20261022-140000-demo", "Demo");
    bbx()
        .args(["show", "20261022-14"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("Demo"))
        .stdout(predicate::str::contains("✗ 1"))
        .stdout(predicate::str::contains("bbx report 20261022-140000-demo"))
        .stdout(predicate::str::contains("\x1b[").not());
    bbx()
        .args(["show", "last", "--failed", "--color", "always"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("boom: bad"))
        .stdout(predicate::str::contains("\x1b["));
}

#[test]
fn show_cmd_prints_one_commands_output() {
    let data = tempfile::tempdir().unwrap();
    fixture(data.path(), "20261022-140000-demo", "Demo");
    bbx()
        .args(["show", "last", "--cmd", "2"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .success()
        .stdout("boom: bad\n");
    bbx()
        .args(["show", "last", "--cmd", "7"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("no command 7"));
}

#[test]
fn show_survives_a_session_without_meta_or_end() {
    let data = tempfile::tempdir().unwrap();
    let dir = fixture(data.path(), "20261022-140000-demo", "Demo");
    std::fs::remove_file(dir.join("meta.json")).unwrap();
    let events = std::fs::read_to_string(dir.join("events.jsonl")).unwrap();
    let cut = events.lines().take(3).collect::<Vec<_>>().join("\n");
    std::fs::write(dir.join("events.jsonl"), cut + "\n{\"schema_ver").unwrap();
    bbx()
        .args(["show", "last"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("meta.json"))
        .stdout(predicate::str::contains("ls"));
}

/// QA-07: the fixture with garbage on line 3 and a field of the wrong type
/// on line 5, as a disk error or a hand edit might leave it.
fn damaged_fixture(data: &std::path::Path) -> std::path::PathBuf {
    let dir = fixture(data, "20261022-140000-demo", "Demo");
    let events = std::fs::read_to_string(dir.join("events.jsonl")).unwrap();
    let mut lines: Vec<String> = events.lines().map(String::from).collect();
    lines[2] = "garbage".into();
    lines[4] = lines[4].replace(r#""exit_code":1"#, r#""exit_code":"zero""#);
    std::fs::write(dir.join("events.jsonl"), lines.join("\n") + "\n").unwrap();
    dir
}

const SKIPPED_WARNING: &str =
    "bbx: warning: 2 damaged lines of `events.jsonl` were skipped (lines 3, 5).";

#[test]
fn show_skips_damaged_lines_in_the_middle_with_a_warning() {
    let data = tempfile::tempdir().unwrap();
    damaged_fixture(data.path());
    bbx()
        .args(["show", "last", "--color", "never"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .success()
        .stderr(predicate::str::contains(SKIPPED_WARNING))
        .stdout(predicate::str::contains("Demo"))
        .stdout(predicate::str::contains("ls"))
        .stdout(predicate::str::contains("false"));
    // One command's output, too.
    bbx()
        .args(["show", "last", "--cmd", "2"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .success()
        .stderr(predicate::str::contains(SKIPPED_WARNING))
        .stdout(predicate::str::contains("boom: bad"));
}

#[test]
fn report_skips_damaged_lines_in_the_middle_with_a_warning() {
    let data = tempfile::tempdir().unwrap();
    let dir = damaged_fixture(data.path());
    bbx()
        .args(["report", "last"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .success()
        .stderr(predicate::str::contains(SKIPPED_WARNING))
        .stderr(predicate::str::contains("report written to"));
    let report = std::fs::read_to_string(dir.join("report.md")).unwrap();
    assert!(report.contains("`ls`"), "{report}");
    assert!(report.contains("`false`"), "{report}");
    assert!(
        report.contains("2 damaged lines of `events.jsonl` were skipped (lines 3, 5)."),
        "{report}"
    );
    // An intact session warns about nothing.
    let clean = tempfile::tempdir().unwrap();
    fixture(clean.path(), "20261022-140000-demo", "Demo");
    bbx()
        .args(["report", "last"])
        .env("BBX_DATA_DIR", clean.path())
        .assert()
        .success()
        .stderr(predicate::str::contains("warning").not());
}

#[test]
fn prefix_lookup_and_ambiguity() {
    let data = tempfile::tempdir().unwrap();
    fixture(data.path(), "20261022-140000-a", "A");
    fixture(data.path(), "20261022-150000-b", "B");
    bbx()
        .args(["show", "20261022-15"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("bbx report 20261022-150000-b"));
    bbx()
        .args(["show", "20261022"])
        .env("BBX_DATA_DIR", data.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("matches 2 sessions"));
}

/// bbx's messages on stderr are for the user; when they can't be written
/// (a closed or full stderr) the work must still be done and the exit
/// status must stay meaningful, not 101 from a panic (QA-04).
#[test]
fn an_unwritable_stderr_is_not_a_panic() {
    let data = tempfile::tempdir().unwrap();
    let dir = fixture(data.path(), "20261022-140000-demo", "Demo");
    let full = || {
        std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .unwrap()
    };
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_bbx"))
            .args(args)
            .env("BBX_DATA_DIR", data.path())
            .env_remove("BBX_SESSION_ID")
            .stdout(std::process::Stdio::null())
            .stderr(full())
            .status()
            .unwrap()
    };
    assert_eq!(run(&["report", "last"]).code(), Some(0));
    assert!(dir.join("report.md").exists());
    assert_eq!(run(&["rm", "--yes", "last"]).code(), Some(0));
    assert!(!dir.exists());
}

/// `report`, `show`, `rm` and `note --session` read an id the same way:
/// `last`, an exact id (even when it is a prefix of a `-2` id), or a
/// unique prefix. An ambiguous one changes nothing anywhere.
#[test]
fn session_ids_mean_the_same_to_every_command() {
    let data = tempfile::tempdir().unwrap();
    let runtime = tempfile::tempdir().unwrap();
    let demo = fixture(data.path(), "20261022-140000-demo", "Demo");
    let demo2 = fixture(data.path(), "20261022-140000-demo-2", "Demo again");
    let other = fixture(data.path(), "20261023-090000-other", "Other");
    let run = |args: &[&str]| {
        let mut cmd = bbx();
        cmd.args(args)
            .env("BBX_DATA_DIR", data.path())
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env_remove("BBX_SESSION_ID")
            .env_remove("BBX_SESSION_SOCKET");
        cmd.assert()
    };
    let report = |dir: &std::path::Path| dir.join("report.md").exists();

    run(&["report", "20261022-140000-demo"]).success();
    assert!(report(&demo) && !report(&demo2) && !report(&other));
    run(&["report", "20261022-140000-demo-"]).success();
    assert!(report(&demo2) && !report(&other));
    run(&["report", "last"]).success();
    assert!(report(&other));
    run(&["show", "20261023"])
        .success()
        .stdout(predicate::str::contains("bbx report 20261023-090000-other"));

    let events = std::fs::read_to_string(demo.join("events.jsonl")).unwrap();
    for args in [
        &["report", "20261022"][..],
        &["show", "20261022-1"],
        &["note", "--session", "20261022", "x"],
        // Checked before anything is deleted, so the good id survives too.
        &["rm", "--yes", "20261023", "20261022"],
    ] {
        run(args)
            .failure()
            .stderr(predicate::str::contains("matches 2 sessions"))
            .stderr(predicate::str::contains("give more of the id"));
    }
    assert!(demo.exists() && demo2.exists() && other.exists());
    assert_eq!(
        std::fs::read_to_string(demo.join("events.jsonl")).unwrap(),
        events
    );

    run(&["note", "--session", "20261022-140000-demo", "exact wins"]).success();
    let events = std::fs::read_to_string(demo.join("events.jsonl")).unwrap();
    assert!(events.contains("exact wins"));
    run(&["rm", "--yes", "last"]).success();
    assert!(!other.exists() && demo.exists() && demo2.exists());
}

#[test]
fn rm_yes_deletes_the_session() {
    let data = tempfile::tempdir().unwrap();
    let dir = fixture(data.path(), "20261022-140000-demo", "Demo");
    bbx()
        .args(["rm", "--yes", "20261022-14"])
        .env("BBX_DATA_DIR", data.path())
        .env_remove("BBX_SESSION_ID")
        .assert()
        .success();
    assert!(!dir.exists());
    assert!(data.path().join("sessions").exists());
}

#[test]
fn rm_without_yes_and_without_a_terminal_refuses() {
    let data = tempfile::tempdir().unwrap();
    let dir = fixture(data.path(), "20261022-140000-demo", "Demo");
    bbx()
        .args(["rm", "last"])
        .env("BBX_DATA_DIR", data.path())
        .write_stdin("y\n")
        .assert()
        .failure()
        .stderr(predicate::str::contains("--yes"));
    assert!(dir.exists());
}

#[test]
fn rm_refuses_paths_outside_the_sessions_dir() {
    let data = tempfile::tempdir().unwrap();
    fixture(data.path(), "20261022-140000-demo", "Demo");
    let outside = tempfile::tempdir().unwrap();
    for target in [
        outside.path().to_str().unwrap(),
        "../..",
        "..",
        "/",
        "20261022-140000-demo/../..",
    ] {
        bbx()
            .args(["rm", "--yes", target])
            .env("BBX_DATA_DIR", data.path())
            .assert()
            .failure();
    }
    assert!(outside.path().exists());
    assert!(data.path().join("sessions/20261022-140000-demo").exists());
}

#[test]
fn rm_refuses_the_session_being_recorded() {
    let data = tempfile::tempdir().unwrap();
    let dir = fixture(data.path(), "20261022-140000-demo", "Demo");
    bbx()
        .args(["rm", "--yes", "last"])
        .env("BBX_DATA_DIR", data.path())
        .env("BBX_SESSION_ID", "20261022-140000-demo")
        .assert()
        .failure()
        .stderr(predicate::str::contains("recording"));
    assert!(dir.exists());
}

#[test]
fn completions_are_printed_for_every_shell() {
    for shell in ["bash", "zsh", "fish", "elvish", "powershell"] {
        bbx()
            .args(["completions", shell])
            .assert()
            .success()
            .stdout(predicate::str::contains("bbx"));
    }
    bbx().args(["completions", "tcsh"]).assert().failure();
}

#[test]
fn completions_report_a_write_error_instead_of_panicking() {
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_bbx"))
        .args(["completions", "bash"])
        .stdout(full)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

#[test]
fn list_json_has_stable_fields() {
    let data = tempfile::tempdir().unwrap();
    fixture(data.path(), "20261022-140000-demo", "Demo");
    let out = bbx()
        .args(["list", "--json"])
        .env("BBX_DATA_DIR", data.path())
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let first = &json[0];
    assert_eq!(first["id"], "20261022-140000-demo");
    assert_eq!(first["title"], "Demo");
    assert_eq!(first["commands"], 2);
    assert_eq!(first["duration_secs"], 60);
    assert_eq!(first["started_at"], "2026-10-22T14:00:00.000000Z");
}

#[test]
fn a_reader_that_stops_early_is_not_an_error() {
    use std::io::Read;
    use std::process::Stdio;
    let data = tempfile::tempdir().unwrap();
    let dir = fixture(data.path(), "20261022-140000-demo", "Demo");
    // Far more than a pipe buffer, so `show --cmd 1` is still writing when
    // we hang up. (`list --json` is small: that half only catches it if bbx
    // is mid-write, but it can't fail spuriously.) Lines end in `\r\n` as
    // a tty writes them; a bare `\n` keeps the column, and 20 000 of those
    // make lines so long that cleaning takes minutes.
    let big = "x".repeat(78) + "\r\n";
    std::fs::write(dir.join("output.raw"), big.repeat(20_000)).unwrap();
    let events = std::fs::read_to_string(dir.join("events.jsonl")).unwrap();
    let events = events.replace(r#""len":6"#, r#""len":1600000"#);
    std::fs::write(dir.join("events.jsonl"), events).unwrap();
    for args in [&["show", "last", "--cmd", "1"][..], &["list", "--json"][..]] {
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_bbx"))
            .args(args)
            .env("BBX_DATA_DIR", data.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut first = [0u8; 1];
        let mut stdout = child.stdout.take().unwrap();
        let _ = stdout.read(&mut first);
        drop(stdout);
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{args:?}: {stderr}");
        assert!(!stderr.contains("Broken pipe"), "{args:?}: {stderr}");
    }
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
