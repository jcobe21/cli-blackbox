//! End-to-end recording: runs the real `bbx start` inside a PTY, "types"
//! into it like a user would, and checks what ends up on disk.
//!
//! Each test gets its own HOME and data dir, so the developer's own
//! `~/.bashrc` and sessions are never involved.

use std::fs;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use portable_pty::{native_pty_system, Child, CommandBuilder, PtySize};
use serde_json::Value;
use tempfile::TempDir;

const TIMEOUT: Duration = Duration::from_secs(15);

struct Recorded {
    tmp: TempDir,
    child: Box<dyn Child + Send + Sync>,
    input: Box<dyn Write + Send>,
    screen: Arc<Mutex<Vec<u8>>>,
    /// Set once everything bbx printed has been read.
    screen_done: Arc<AtomicBool>,
}

impl Recorded {
    /// Starts `bbx start <title>` with `bashrc` as the user's ~/.bashrc.
    fn start(title: &str, bashrc: &str) -> Self {
        Self::start_with_env(title, bashrc, &[])
    }

    /// Like [`Recorded::start`], with extra environment variables.
    fn start_with_env(title: &str, bashrc: &str, env: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir(&home).unwrap();
        fs::write(home.join(".bashrc"), bashrc).unwrap();

        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                ..PtySize::default()
            })
            .unwrap();
        let mut cmd = CommandBuilder::new(env!("CARGO_BIN_EXE_bbx"));
        cmd.args(["start", title]);
        cmd.cwd(&home);
        cmd.env("HOME", &home);
        cmd.env("BBX_DATA_DIR", tmp.path().join("data"));
        cmd.env("XDG_RUNTIME_DIR", tmp.path());
        cmd.env("SHELL", "/bin/bash");
        cmd.env("HISTFILE", tmp.path().join("history"));
        cmd.env("PS1", "$ ");
        cmd.env_remove("BBX_SESSION_ID");
        cmd.env_remove("PROMPT_COMMAND");
        for (key, value) in env {
            cmd.env(key, value);
        }
        let child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);

        let input = pair.master.take_writer().unwrap();
        let mut reader = pair.master.try_clone_reader().unwrap();
        let screen = Arc::new(Mutex::new(Vec::new()));
        let screen_done = Arc::new(AtomicBool::new(false));
        let (sink, done) = (Arc::clone(&screen), Arc::clone(&screen_done));
        let master = pair.master;
        thread::spawn(move || {
            // Keep the master side open for as long as we read from it.
            let _master = master;
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                sink.lock().unwrap().extend_from_slice(&buf[..n]);
            }
            done.store(true, Ordering::SeqCst);
        });
        Self {
            tmp,
            child,
            input,
            screen,
            screen_done,
        }
    }

    fn session_dir(&self) -> Option<PathBuf> {
        let sessions = self.tmp.path().join("data/sessions");
        fs::read_dir(sessions).ok()?.next()?.ok().map(|e| e.path())
    }

    fn events(&self) -> Vec<Value> {
        let Some(dir) = self.session_dir() else {
            return Vec::new();
        };
        fs::read_to_string(dir.join("events.jsonl"))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    fn type_keys(&mut self, keys: &str) {
        self.input.write_all(keys.as_bytes()).unwrap();
        self.input.flush().unwrap();
    }

    fn type_line(&mut self, line: &str) {
        self.type_keys(&format!("{line}\r"));
    }

    /// Waits until an event satisfies `pred`, failing with the events and
    /// the screen contents if it never does.
    fn wait_for_event(&self, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            if let Some(e) = self.events().into_iter().find(|e| pred(e)) {
                return e;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!(
            "timed out waiting for {what}\nevents: {:#?}\nscreen: {}",
            self.events(),
            String::from_utf8_lossy(&self.screen.lock().unwrap())
        );
    }

    /// Waits until `n` prompts have been drawn. Needed around Ctrl-C: sent
    /// before the first prompt it would interrupt bbx's own startup, and the
    /// terminal discards keys typed after it until the next prompt.
    fn wait_for_prompts(&self, n: usize) {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            if self.screen().matches("$ ").count() >= n {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("fewer than {n} prompts\nscreen: {}", self.screen());
    }

    fn wait_for_command(&self, cmd: &str) -> Value {
        self.wait_for_event(cmd, |e| e["type"] == "command" && e["cmd"] == cmd)
    }

    fn wait_for_exit(&mut self) -> u32 {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            if let Some(status) = self.child.try_wait().unwrap() {
                // Let the reader catch up with bbx's last words, but don't
                // wait forever: a background job may keep the PTY open.
                let flushed = Instant::now() + Duration::from_secs(2);
                while !self.screen_done.load(Ordering::SeqCst) && Instant::now() < flushed {
                    thread::sleep(Duration::from_millis(10));
                }
                return status.exit_code();
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!(
            "bbx did not exit\nscreen: {}",
            String::from_utf8_lossy(&self.screen.lock().unwrap())
        );
    }

    fn output_of(&self, command: &Value) -> String {
        let raw = fs::read(self.session_dir().unwrap().join("output.raw")).unwrap();
        let offset = command["output"]["offset"].as_u64().unwrap() as usize;
        let len = command["output"]["len"].as_u64().unwrap() as usize;
        String::from_utf8_lossy(&raw[offset..offset + len]).into_owned()
    }

    fn screen(&self) -> String {
        String::from_utf8_lossy(&self.screen.lock().unwrap()).into_owned()
    }
}

#[test]
fn records_commands_exit_codes_and_output() {
    let mut s = Recorded::start("e2e basics", "HISTCONTROL=ignorespace\n");

    s.type_line("echo hello");
    let echo = s.wait_for_command("echo hello");
    assert_eq!(echo["exit_code"], 0);
    assert!(s.output_of(&echo).contains("hello"));

    s.type_line("false");
    assert_eq!(s.wait_for_command("false")["exit_code"], 1);

    s.type_line("cd /tmp && ls /does-not-exist; echo 'semi;colon \\ back'");
    let compound = s.wait_for_command("cd /tmp && ls /does-not-exist; echo 'semi;colon \\ back'");
    assert!(s.output_of(&compound).contains("semi;colon \\ back"));

    s.type_line("pwd");
    assert_eq!(s.wait_for_command("pwd")["cwd"], "/tmp");

    // Not saved to history (ignorespace): still recorded, via $BASH_COMMAND.
    s.type_line(" echo hidden");
    s.wait_for_command("echo hidden");

    // Recording inside a recording is refused.
    s.type_line(&format!("{} start nested", env!("CARGO_BIN_EXE_bbx")));
    let nested = s.wait_for_event("nested start", |e| {
        e["type"] == "command" && e["cmd"].as_str().unwrap_or("").ends_with("start nested")
    });
    assert_eq!(nested["exit_code"], 1);
    assert!(s.output_of(&nested).contains("nested recordings"));

    s.type_line("exit 3");
    assert_eq!(s.wait_for_exit(), 3);

    let events = s.events();
    assert_eq!(events[0]["type"], "session_start");
    assert_eq!(events[0]["title"], "e2e basics");
    let last = events.last().unwrap();
    assert_eq!(
        (&last["type"], &last["exit_code"]),
        (&"session_end".into(), &3.into())
    );
    let exit = events
        .iter()
        .find(|e| e["cmd"] == "exit 3" && e["type"] == "command");
    assert_eq!(
        exit.unwrap()["exit_code"],
        3,
        "exit is recorded via the EXIT trap"
    );
    for (i, e) in events.iter().enumerate() {
        assert_eq!(e["seq"], i, "seq has no gaps");
    }
    assert!(
        !events.iter().any(|e| e["type"] == "marker_error"),
        "{events:#?}"
    );

    let dir = s.session_dir().unwrap();
    let raw = fs::read(dir.join("output.raw")).unwrap();
    assert!(
        !raw.windows(6).any(|w| w == b"]6973;"),
        "markers are stripped"
    );
    assert!(
        !s.screen().contains("]6973;"),
        "markers never reach the user"
    );
    let meta: Value =
        serde_json::from_str(&fs::read_to_string(dir.join("meta.json")).unwrap()).unwrap();
    assert_eq!(meta["title"], "e2e basics");
    assert!(meta["ended_at"].is_string());
    assert!(s.screen().contains("session saved to"));
}

#[test]
fn ctrl_c_interrupts_the_command_not_the_recording() {
    let mut s = Recorded::start("e2e ctrl-c", "");
    s.type_line("sleep 30");
    s.wait_for_event("sleep to start", |e| {
        e["type"] == "command_start" && e["cmd"] == "sleep 30"
    });
    thread::sleep(Duration::from_millis(200));
    s.type_keys("\x03");
    assert_eq!(s.wait_for_command("sleep 30")["exit_code"], 130);

    s.type_line("echo still here");
    s.wait_for_command("echo still here");
    s.type_line("exit");
    assert_eq!(s.wait_for_exit(), 0);
}

#[test]
fn keeps_the_users_prompt_command_and_traps() {
    // A string PROMPT_COMMAND ending in ';' and existing DEBUG/EXIT traps,
    // as tools like direnv or starship install them.
    let bashrc = r#"
PROMPT_COMMAND='echo "prompt-ran status=$?" >> ~/log;'
trap 'echo debug-ran >> ~/debug' DEBUG
trap 'echo exit-ran >> ~/log' EXIT
"#;
    let mut s = Recorded::start("e2e user hooks", bashrc);
    s.type_line("false");
    s.wait_for_command("false");
    s.type_line("exit");
    // Like plain bash, a bare `exit` passes on the last command's status.
    assert_eq!(s.wait_for_exit(), 1);

    let home = s.tmp.path().join("home");
    let log = fs::read_to_string(home.join("log")).unwrap();
    // The user's prompt code still sees the real exit status.
    assert!(log.contains("prompt-ran status=1\n"), "{log}");
    assert!(log.ends_with("exit-ran\n"));
    assert!(fs::read_to_string(home.join("debug"))
        .unwrap()
        .contains("debug-ran"));
}

#[test]
fn works_with_an_array_prompt_command() {
    let bashrc = "PROMPT_COMMAND=('echo one >> ~/log' 'echo two >> ~/log')\n";
    let mut s = Recorded::start("e2e array", bashrc);
    s.type_line("echo hi");
    assert_eq!(s.wait_for_command("echo hi")["exit_code"], 0);
    s.type_line("exit");
    assert_eq!(s.wait_for_exit(), 0);
    let log = fs::read_to_string(s.tmp.path().join("home/log")).unwrap();
    assert!(log.contains("one\ntwo\n"));
}

#[test]
fn list_shows_recorded_session() {
    let mut s = Recorded::start("Listed session", "");
    s.type_line("echo a");
    s.wait_for_command("echo a");
    s.type_line("exit");
    s.wait_for_exit();

    let out = assert_cmd::Command::cargo_bin("bbx")
        .unwrap()
        .arg("list")
        .env("BBX_DATA_DIR", s.tmp.path().join("data"))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8(out).unwrap();
    let row = out.lines().nth(1).unwrap();
    assert!(row.contains("-listed-session"), "{out}");
    assert!(row.ends_with("Listed session"), "{out}");
    // `echo a` counts; the `exit` that closed the session doesn't.
    assert!(row.contains("  1  "), "{out}");
}

#[test]
fn being_killed_ends_the_session_cleanly() {
    let mut s = Recorded::start("e2e sigterm", "");
    s.type_line("sleep 60");
    s.wait_for_event("sleep to start", |e| {
        e["type"] == "command_start" && e["cmd"] == "sleep 60"
    });
    let pid = s.child.process_id().unwrap().to_string();
    let killed = std::process::Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .unwrap();
    assert!(killed.success());
    s.wait_for_exit();

    let events = s.events();
    let last = events.last().unwrap();
    assert_eq!(last["type"], "session_end", "{events:#?}");
    // Interrupted by the shutdown: started, never finished (ADR 001), not a
    // made-up exit status.
    assert!(
        !events.iter().any(|e| e["type"] == "command"),
        "{events:#?}"
    );
    let meta = fs::read_to_string(s.session_dir().unwrap().join("meta.json")).unwrap();
    assert!(meta.contains("ended_at"));
}

fn commands(events: &[Value]) -> Vec<(String, Value)> {
    events
        .iter()
        .filter(|e| e["type"] == "command")
        .map(|e| {
            (
                e["cmd"].as_str().unwrap().to_string(),
                e["exit_code"].clone(),
            )
        })
        .collect()
}

#[test]
fn empty_lines_and_cancelled_lines_are_not_commands() {
    let mut s = Recorded::start("e2e no-ops", "");
    s.wait_for_prompts(1);
    s.type_line("");
    s.type_line("");
    s.type_keys("half typed");
    s.wait_for_prompts(3);
    s.type_keys("\x03");
    s.wait_for_prompts(4);
    s.type_line("echo real");
    s.wait_for_command("echo real");
    s.type_line("exit");
    s.wait_for_exit();
    assert_eq!(
        commands(&s.events()),
        [("echo real".into(), 0.into()), ("exit".into(), 0.into())]
    );
}

#[test]
fn lines_without_simple_commands_are_still_recorded() {
    // bash runs no DEBUG trap for these; they are picked up at the next prompt.
    let mut s = Recorded::start("e2e defs", "");
    s.type_line("f() { echo in-f; return 7; }");
    s.wait_for_command("f() { echo in-f; return 7; }");
    s.type_line("f");
    assert_eq!(s.wait_for_command("f")["exit_code"], 7);
    s.type_line("(exit 5)");
    assert_eq!(s.wait_for_command("(exit 5)")["exit_code"], 5);
    s.type_line("exit 0");
    s.wait_for_exit();
}

#[test]
fn multi_line_commands_and_unicode_are_kept_verbatim() {
    let mut s = Recorded::start("e2e multiline", "");
    s.type_line("cat <<EOF\rñandú 🚀\rEOF");
    let heredoc = s.wait_for_command("cat <<EOF\nñandú 🚀\nEOF");
    assert!(s.output_of(&heredoc).contains("ñandú 🚀"));
    s.type_line("exit");
    s.wait_for_exit();
}

#[test]
fn background_jobs_do_not_keep_the_session_open() {
    let mut s = Recorded::start("e2e background", "");
    // The job keeps the PTY open after the shell exits.
    s.type_line("sleep 30 & disown");
    s.wait_for_command("sleep 30 & disown");
    s.type_line("exit");
    let started = Instant::now();
    s.wait_for_exit();
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(s.events().last().unwrap()["type"], "session_end");
}

#[test]
fn a_hard_kill_leaves_a_readable_session() {
    let mut s = Recorded::start("e2e kill -9", "");
    s.type_line("echo before");
    s.wait_for_command("echo before");
    let pid = s.child.process_id().unwrap().to_string();
    let killed = std::process::Command::new("kill")
        .args(["-KILL", &pid])
        .status()
        .unwrap();
    assert!(killed.success());
    s.wait_for_exit();

    let events = s.events();
    assert_eq!(commands(&events), [("echo before".into(), 0.into())]);
    assert_ne!(events.last().unwrap()["type"], "session_end");

    let out = assert_cmd::Command::cargo_bin("bbx")
        .unwrap()
        .arg("list")
        .env("BBX_DATA_DIR", s.tmp.path().join("data"))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    assert!(String::from_utf8(out).unwrap().contains("unfinished"));
}

#[test]
fn shells_other_than_bash_are_refused_without_leaving_a_session() {
    let mut s = Recorded::start_with_env("e2e zsh", "", &[("SHELL", "/bin/zsh")]);
    assert_eq!(s.wait_for_exit(), 1);
    assert!(
        s.screen().contains("only bash is supported"),
        "{}",
        s.screen()
    );
    assert!(s.session_dir().is_none());
}

#[test]
fn nested_recording_is_refused_before_creating_anything() {
    let mut s = Recorded::start_with_env("e2e nested", "", &[("BBX_SESSION_ID", "outer")]);
    assert_eq!(s.wait_for_exit(), 1);
    assert!(s.screen().contains("already recording session outer"));
    assert!(s.session_dir().is_none());
}
