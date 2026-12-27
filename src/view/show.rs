//! `bbx show`: the session timeline in the terminal, and `bbx list --json`.

use std::io::Write;

use anyhow::Result;
use time::format_description::BorrowedFormatItem;
use time::macros::format_description;
use time::UtcOffset;

use super::{count_commands, escape_controls, escape_controls_keep_lines, format_duration};
use crate::report::compact;
use crate::report::{Command, Entry, Session};
use crate::store::{self, Change, FileChange, Meta, SessionDir, Skip, Timestamp};

/// What `bbx show` prints besides the command lines.
#[derive(Debug, Clone, Copy, Default)]
pub struct ShowOptions {
    /// Print each command's cleaned (and trimmed) output.
    pub output: bool,
    /// Only failed, interrupted and unfinished commands, with their output.
    pub failed: bool,
    /// Use ANSI colour.
    pub color: bool,
}

/// Plain ANSI styling that turns itself off, so rendering code stays the
/// same whether or not the output is a terminal.
#[derive(Clone, Copy)]
struct Paint(bool);

impl Paint {
    fn wrap(self, code: &str, text: &str) -> String {
        if self.0 && !text.is_empty() {
            format!("\x1b[{code}m{text}\x1b[0m")
        } else {
            text.to_string()
        }
    }
    fn dim(self, t: &str) -> String {
        self.wrap("2", t)
    }
    fn bold(self, t: &str) -> String {
        self.wrap("1", t)
    }
    fn green(self, t: &str) -> String {
        self.wrap("32", t)
    }
    fn red(self, t: &str) -> String {
        self.wrap("31", t)
    }
    fn yellow(self, t: &str) -> String {
        self.wrap("33", t)
    }
}

/// `+00:12`, or `+1:02:03` past an hour: time since the session started.
fn relative(at: Timestamp, start: Timestamp) -> String {
    let secs = (at.datetime() - start.datetime()).whole_seconds().max(0);
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("+{h}:{m:02}:{s:02}")
    } else {
        format!("+{m:02}:{s:02}")
    }
}

fn stamp(p: Paint, at: Timestamp, start: Timestamp) -> String {
    p.dim(&format!("{:>6}", relative(at, start)))
}

/// Status text and the colour to draw it in.
/// `AI (Claude Code) ` before a note or attachment an AI agent added, so it
/// never reads as the user's; nothing for the user's own.
fn agent_mark(p: Paint, by: Option<&str>) -> String {
    match by {
        Some(name) => format!("{}({}) ", p.bold("AI "), escape_controls(name)),
        None => String::new(),
    }
}

fn status(c: &Command) -> (String, fn(Paint, &str) -> String) {
    if c.background() {
        ("bg".into(), Paint::yellow)
    } else if !c.finished() {
        ("…".into(), Paint::yellow)
    } else if c.interrupted() {
        ("⚡".into(), Paint::yellow)
    } else if c.failed() {
        let code = c.exit_code.map_or("?".to_string(), |n| n.to_string());
        (format!("✗ {code}"), Paint::red)
    } else {
        ("✓".into(), Paint::green)
    }
}

/// What `--failed` keeps. A command that never finished is included: in a
/// killed session it is usually the one that mattered.
fn is_bad(c: &Command) -> bool {
    !c.finished() || c.failed() || c.interrupted()
}

/// File shown relative to the command's folder when it is inside it.
fn short_path(path: &str, cwd: &str) -> String {
    std::path::Path::new(path)
        .strip_prefix(cwd)
        .ok()
        .and_then(|p| p.to_str())
        .filter(|p| !p.is_empty())
        .unwrap_or(path)
        .to_string()
}

fn file_line(f: &FileChange, cwd: &str) -> String {
    let name = escape_controls(&short_path(&f.path, cwd)).into_owned();
    let verb = match f.change {
        Change::Created => "created",
        Change::Modified => "modified",
        Change::Deleted => "deleted",
    };
    match (f.lines_added, f.lines_removed) {
        (Some(a), Some(r)) => format!("{verb} {name} +{a} −{r}"),
        _ => match f.skipped {
            Some(Skip::Deleted) | None => format!("{verb} {name}"),
            Some(why) => format!("{verb} {name} (no diff: {})", skip_text(why)),
        },
    }
}

fn skip_text(s: Skip) -> &'static str {
    match s {
        Skip::Binary => "binary",
        Skip::TooLarge => "too large",
        Skip::Unreadable => "unreadable",
        Skip::Sensitive => "sensitive",
        Skip::Deleted => "deleted",
        Skip::NotAFile => "not a file",
    }
}

/// Output lines to print for a command: trimmed like the report does (unless
/// `full`), with a note for full-screen programs. Also says if lines were cut.
fn output_lines(c: &Command, full: bool) -> (Vec<String>, bool) {
    let mut lines = if full {
        c.output.lines.clone()
    } else {
        compact::compact(&c.output.lines, is_bad(c))
    };
    let trimmed = !full && lines.len() < c.output.lines.len();
    if c.output.full_screen {
        lines.push("[full-screen program: what it drew is not shown]".into());
    }
    (lines, trimmed)
}

fn duration_text(c: &Command) -> String {
    match c.ended_at {
        Some(end) => format_duration(end.datetime() - c.started_at.datetime()),
        None => String::new(),
    }
}

/// Prints the session timeline: one line per command, with notes,
/// attachments and file changes in order. Works on unfinished sessions (the
/// running command gets `…`).
pub fn show(
    out: &mut impl Write,
    session: &Session,
    opts: ShowOptions,
    local: UtcOffset,
) -> Result<()> {
    const STARTED_FORMAT: &[BorrowedFormatItem<'static>] =
        format_description!("[year]-[month]-[day] [hour]:[minute]");
    let p = Paint(opts.color);
    let start = session.meta.started_at;
    let commands: Vec<&Command> = session
        .entries
        .iter()
        .filter_map(|e| match e {
            Entry::Command(c) => Some(c),
            _ => None,
        })
        .collect();
    let failed = commands.iter().filter(|c| c.failed()).count();
    let duration = match session.meta.ended_at {
        Some(end) => format_duration(end.datetime() - start.datetime()),
        None => "unfinished".into(),
    };
    let started = start
        .at_offset(local)
        .format(STARTED_FORMAT)
        .unwrap_or_else(|_| "?".into());
    // Titles, notes and names are the user's text: escape their control
    // characters so printing them can't drive the terminal.
    writeln!(out, "{}", p.bold(&escape_controls(&session.meta.title)))?;
    writeln!(
        out,
        "{}",
        p.dim(&format!(
            "{} · {started} · {duration} · {} commands, {failed} failed",
            escape_controls(&session.meta.host),
            commands.len(),
        ))
    )?;
    for w in &session.warnings {
        let w = escape_controls_keep_lines(w);
        writeln!(out, "{}", p.yellow(&format!("warning: {w}")))?;
    }
    writeln!(out)?;

    let width = commands
        .iter()
        .map(|c| duration_text(c).chars().count())
        .max()
        .unwrap_or(0);
    let mut cwd: Option<&str> = None;
    let mut any_trimmed = false;
    let mut shown = 0;
    for entry in &session.entries {
        match entry {
            Entry::Command(c) => {
                if opts.failed && !is_bad(c) {
                    continue;
                }
                shown += 1;
                if cwd != Some(c.cwd.as_str()) {
                    let dir = escape_controls(&c.cwd);
                    writeln!(out, "{}", p.dim(&format!("       in {dir}")))?;
                    cwd = Some(&c.cwd);
                }
                let (text, paint) = status(c);
                // Commands an AI assistant ran (`bbx import`) are marked.
                let by = if c.assistant().is_some() {
                    p.bold("AI ")
                } else {
                    String::new()
                };
                writeln!(
                    out,
                    "{}  {}  {}  {by}{}",
                    stamp(p, c.started_at, start),
                    p.dim(&format!("{:>width$}", duration_text(c))),
                    paint(p, &format!("{text:<3}")),
                    escape_controls_keep_lines(&c.cmd),
                )?;
                for f in &c.files {
                    writeln!(out, "         {}", p.dim(&file_line(f, &c.cwd)))?;
                }
                if opts.output || opts.failed {
                    let (lines, trimmed) = output_lines(c, false);
                    any_trimmed |= trimmed;
                    for line in lines {
                        writeln!(out, "         {} {line}", p.dim("│"))?;
                    }
                }
            }
            Entry::Note { at, text, by } if !opts.failed => {
                let text = escape_controls_keep_lines(text);
                let by = agent_mark(p, by.as_deref());
                writeln!(out, "{}  📝 {by}{text}", stamp(p, *at, start))?;
            }
            Entry::Attachment {
                at, stored_as, by, ..
            } if !opts.failed => {
                let name = escape_controls(stored_as);
                let by = agent_mark(p, by.as_deref());
                writeln!(out, "{}  📎 {by}{name}", stamp(p, *at, start))?;
            }
            _ => {}
        }
    }
    if opts.failed && shown == 0 {
        writeln!(out, "No failed commands.")?;
    }
    writeln!(out)?;
    if any_trimmed {
        writeln!(
            out,
            "{}",
            p.dim(
                "Long output was trimmed; `bbx show <id> --cmd <N>` prints all of one command's."
            )
        )?;
    }
    writeln!(
        out,
        "{}",
        p.dim(&format!("Full account: bbx report {}", session.id))
    )?;
    Ok(())
}

/// Prints the whole cleaned output of command `number` (1-based, as numbered
/// in the report), untrimmed, so it can be piped.
pub fn show_command(out: &mut impl Write, session: &Session, number: usize) -> Result<()> {
    let command = session.entries.iter().find_map(|e| match e {
        Entry::Command(c) if c.number == number => Some(c),
        _ => None,
    });
    let Some(c) = command else {
        let total = session
            .entries
            .iter()
            .filter(|e| matches!(e, Entry::Command(_)))
            .count();
        anyhow::bail!("no command {number} in this session (it has {total})");
    };
    for line in output_lines(c, true).0 {
        writeln!(out, "{line}")?;
    }
    Ok(())
}

/// `bbx list --json`: one JSON array with stable field names, for scripts.
/// Fields that can't be read from a damaged session are `null`.
pub fn list_json(out: &mut impl Write, sessions: &[SessionDir]) -> Result<()> {
    let now = Timestamp::now();
    let items: Vec<serde_json::Value> = sessions
        .iter()
        .map(|s| {
            let meta = Meta::read(&s.path).ok();
            let commands = store::read_events(&s.path.join(store::EVENTS_FILE))
                .ok()
                .map(|r| count_commands(&r.events));
            let ts = |t: Option<Timestamp>| {
                t.and_then(|t| serde_json::to_value(t).ok())
                    .unwrap_or(serde_json::Value::Null)
            };
            serde_json::json!({
                "id": s.id,
                // `json!` unwraps serialisation, and a PathBuf that isn't
                // UTF-8 (e.g. in BBX_DATA_DIR) fails it: go through a string.
                "path": s.path.to_string_lossy(),
                "title": meta.as_ref().map(|m| m.title.clone()),
                "host": meta.as_ref().map(|m| m.host.clone()),
                "started_at": ts(meta.as_ref().map(|m| m.started_at)),
                "ended_at": ts(meta.as_ref().and_then(|m| m.ended_at)),
                "duration_secs": meta.as_ref().and_then(|m| {
                    m.ended_at
                        .map(|e| (e.datetime() - m.started_at.datetime()).whole_seconds())
                }),
                "commands": commands,
                // When its share with AI agents ends (`bbx share`), or null.
                "shared_until": match crate::context::share::status(&s.path, now) {
                    crate::context::share::Status::Shared(share) => ts(Some(share.expires_at)),
                    _ => serde_json::Value::Null,
                },
            })
        })
        .collect();
    // Serialised to a string first so a failed write stays an `io::Error`
    // (main ignores a closed pipe by looking for one).
    let text = serde_json::to_string_pretty(&items)?;
    writeln!(out, "{text}")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::report::clean::{self, CleanOutput};
    use time::macros::datetime;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_datetime(datetime!(2026-10-21 13:48:40 UTC) + time::Duration::seconds(secs))
    }

    fn command(number: usize, cmd: &str, cwd: &str, start: i64, end: Option<i64>) -> Command {
        Command {
            number,
            cmd: cmd.into(),
            cwd: cwd.into(),
            started_at: at(start),
            ended_at: end.map(at),
            exit_code: end.map(|_| 0),
            output: CleanOutput::default(),
            files: Vec::new(),
            diff: None,
            by: crate::report::By::User,
        }
    }

    fn session(entries: Vec<Entry>, ended: bool) -> Session {
        Session {
            id: "20261021-134840-checkout-api-test-fails".into(),
            dir: PathBuf::from("/nonexistent"),
            meta: Meta {
                schema_version: 1,
                title: "Checkout API test fails".into(),
                host: "lab-pc".into(),
                user: "user".into(),
                shell: "/bin/bash".into(),
                cwd: "/home/user/fpga".into(),
                started_at: at(0),
                ended_at: ended.then(|| at(3754)),
                track_files: true,
            },
            entries,
            warnings: Vec::new(),
            skipped_lines: Vec::new(),
            redaction: crate::report::Redaction::Off,
        }
    }

    fn render(s: &Session, opts: ShowOptions) -> String {
        let mut out = Vec::new();
        show(&mut out, s, opts, UtcOffset::UTC).unwrap();
        String::from_utf8(out).unwrap()
    }

    /// Commands with every status, a note, an attachment and file changes.
    fn sample(ended: bool) -> Session {
        let cwd = "/home/user/fpga";
        let mut ls = command(1, "ls", cwd, 8, Some(8));
        ls.output = clean::clean(b"\x1b[01;34mbuild\x1b[0m  top.vhd\r\n");
        let mut make = command(2, "make sim", cwd, 20, Some(95));
        make.exit_code = Some(2);
        let mut raw = String::new();
        for i in 1..=60 {
            raw.push_str(&format!("compiling unit_{i}.vhd\r\n"));
        }
        raw.push_str("tb.vhd:42: error: 'clk' is not declared\r\n");
        make.output = clean::clean(raw.as_bytes());
        let mut nano = command(3, "nano tb.vhd", cwd, 100, Some(160));
        nano.output = clean::clean(b"\x1b[?1049hdrawing\x1b[?1049l");
        nano.files = vec![
            FileChange {
                path: format!("{cwd}/tb.vhd"),
                change: Change::Modified,
                size_before: Some(900),
                size_after: Some(931),
                lines_added: Some(1),
                lines_removed: Some(1),
                diff: Some("diffs/4.diff".into()),
                skipped: None,
            },
            FileChange {
                path: "/etc/secret.key".into(),
                change: Change::Created,
                size_before: None,
                size_after: Some(3),
                lines_added: None,
                lines_removed: None,
                diff: None,
                skipped: Some(Skip::Sensitive),
            },
        ];
        let mut sleep = command(4, "sleep 100", "/tmp", 200, Some(230));
        sleep.exit_code = Some(130);
        let mut entries = vec![
            Entry::Command(ls),
            Entry::Command(make),
            Entry::Note {
                at: at(97),
                text: "clk was renamed in the new top".into(),
                by: None,
            },
            Entry::Command(nano),
            Entry::Attachment {
                at: at(170),
                original_path: "/home/user/scope.png".into(),
                stored_as: "attachments/scope.png".into(),
                by: None,
            },
            Entry::Command(sleep),
        ];
        if !ended {
            entries.push(Entry::Command(command(5, "make flash", "/tmp", 3700, None)));
        }
        session(entries, ended)
    }

    #[test]
    fn timeline_with_notes_attachments_and_file_changes() {
        insta::assert_snapshot!(render(&sample(true), ShowOptions::default()));
    }

    #[test]
    fn timeline_with_output() {
        let opts = ShowOptions {
            output: true,
            ..Default::default()
        };
        insta::assert_snapshot!(render(&sample(true), opts));
    }

    #[test]
    fn failed_only_shows_output_and_hides_notes() {
        let opts = ShowOptions {
            failed: true,
            ..Default::default()
        };
        insta::assert_snapshot!(render(&sample(true), opts));
    }

    #[test]
    fn unfinished_session_marks_the_running_command() {
        insta::assert_snapshot!(render(&sample(false), ShowOptions::default()));
    }

    /// Imported commands are marked AI; one left in the background or
    /// interrupted (no exit status in the transcript) has not failed.
    #[test]
    fn assistant_commands_and_their_statuses() {
        let cwd = "/home/user/fpga";
        let ai = |number, cmd: &str, start, end: Option<i64>, code, background| {
            let mut c = command(number, cmd, cwd, start, end);
            c.exit_code = code;
            c.by = crate::report::By::Assistant(crate::report::Assistant {
                name: "Claude Code".into(),
                description: None,
                background,
            });
            Entry::Command(c)
        };
        let entries = vec![
            Entry::Command(command(1, "make sim", cwd, 8, Some(9))),
            ai(2, "make test", 20, Some(25), Some(2), false),
            ai(3, "make sim-long", 30, Some(31), None, true),
            ai(4, "ping -c 100 lab-board", 40, Some(50), None, false),
            ai(5, "ls build", 60, None, None, false),
        ];
        let out = render(&session(entries, true), ShowOptions::default());
        insta::assert_snapshot!(out);
        assert!(out.contains("5 commands, 1 failed"), "{out}");
    }

    #[test]
    fn color_is_off_unless_asked() {
        let plain = render(&sample(true), ShowOptions::default());
        assert!(!plain.contains('\x1b'));
        let opts = ShowOptions {
            color: true,
            ..Default::default()
        };
        assert!(render(&sample(true), opts).contains("\x1b[31m"));
    }

    /// Titles, notes, names and commands are the user's text and may hold
    /// control characters (typed with Ctrl-V, or a crafted session): they
    /// are written out, so `bbx show` can't clear the screen or ring a bell.
    #[test]
    fn control_characters_are_written_out() {
        let mut s = session(
            vec![
                Entry::Command(command(1, "printf '\x1b[2J'\tx", "/tmp/\x07", 1, Some(2))),
                Entry::Note {
                    at: at(3),
                    text: "ring\x07 the\r\x1b]0;title\x1b\\ bell\nsecond line".into(),
                    by: None,
                },
                Entry::Attachment {
                    at: at(4),
                    original_path: "/home/user/a\x1bb.png".into(),
                    stored_as: "attachments/a\x1bb\u{9b}.png".into(),
                    by: None,
                },
            ],
            true,
        );
        s.meta.title = "title \x1b[31mred\x1b[0m\x7f".into();
        s.meta.host = "lab\x08pc".into();
        let out = render(&s, ShowOptions::default());
        assert!(
            !out.chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\t')),
            "{out:?}"
        );
        insta::assert_snapshot!(out);
    }

    #[test]
    fn escaping_control_characters() {
        use super::super::{escape_controls, escape_controls_keep_lines};
        assert_eq!(escape_controls("plain\ttext ñ"), "plain\ttext ñ");
        assert!(matches!(
            escape_controls("plain"),
            std::borrow::Cow::Borrowed(_)
        ));
        assert_eq!(
            escape_controls("\x1b[1m\x07\x00\x7f\r\n\u{9b}"),
            r"\e[1m\x07\x00\x7f\r\n\u{9b}"
        );
        assert_eq!(escape_controls_keep_lines("a\nb\x1b"), "a\nb\\e");
    }

    #[test]
    fn list_json_survives_a_path_that_is_not_utf8() {
        use std::os::unix::ffi::OsStrExt;
        let dir = std::ffi::OsStr::from_bytes(b"/nonexistent/bad\xff/20261022-140000-x");
        let sessions = [SessionDir {
            id: "20261022-140000-x".into(),
            path: PathBuf::from(dir),
        }];
        let mut out = Vec::new();
        list_json(&mut out, &sessions).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(json[0]["id"], "20261022-140000-x");
        assert!(json[0]["path"]
            .as_str()
            .unwrap()
            .ends_with("20261022-140000-x"));
        assert!(json[0]["title"].is_null());
    }

    #[test]
    fn single_command_output_is_complete() {
        let s = sample(true);
        let mut out = Vec::new();
        show_command(&mut out, &s, 2).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 61);
        assert!(show_command(&mut Vec::new(), &s, 9).is_err());
    }
}
