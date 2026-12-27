//! Terminal rendering of recorded sessions.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::Write;

use anyhow::Result;
use time::format_description::BorrowedFormatItem;
use time::macros::format_description;
use time::UtcOffset;

mod show;

pub use show::{list_json, show, show_command, ShowOptions};

use crate::store::{self, Event, EventKind, Meta, SessionDir};

/// One row of `bbx list`.
#[derive(Debug, PartialEq, Eq)]
struct Row {
    id: String,
    started: String,
    duration: String,
    commands: String,
    /// When its share with AI agents ends (local time), if it is shared.
    shared: String,
    title: String,
}

/// Prints one line per session, oldest first. A damaged session is still
/// listed (with `?` where data is missing) so it can be found and inspected.
pub fn list(out: &mut impl Write, sessions: &[SessionDir], local: UtcOffset) -> Result<()> {
    if sessions.is_empty() {
        writeln!(
            out,
            "No sessions yet. Start one with: bbx start \"<title>\""
        )?;
        return Ok(());
    }
    let now = store::Timestamp::now();
    let rows: Vec<Row> = sessions.iter().map(|s| row(s, local, now)).collect();
    let header = Row {
        id: "ID".into(),
        started: "STARTED".into(),
        duration: "DURATION".into(),
        commands: "CMDS".into(),
        shared: "SHARED UNTIL".into(),
        title: "TITLE".into(),
    };
    // Only people who share see the column.
    let any_shared = rows.iter().any(|r| !r.shared.is_empty());
    let width = |f: fn(&Row) -> &str| {
        rows.iter()
            .chain([&header])
            .map(|r| f(r).chars().count())
            .max()
            .unwrap_or(0)
    };
    let (w_id, w_started, w_duration, w_commands, w_shared) = (
        width(|r| &r.id),
        width(|r| &r.started),
        width(|r| &r.duration),
        width(|r| &r.commands),
        width(|r| &r.shared),
    );
    for r in [&header].into_iter().chain(&rows) {
        let shared = if any_shared {
            format!("{:w_shared$}  ", r.shared)
        } else {
            String::new()
        };
        writeln!(
            out,
            "{:w_id$}  {:w_started$}  {:>w_duration$}  {:>w_commands$}  {shared}{}",
            r.id, r.started, r.duration, r.commands, r.title
        )?;
    }
    Ok(())
}

fn row(session: &SessionDir, local: UtcOffset, now: store::Timestamp) -> Row {
    const STARTED_FORMAT: &[BorrowedFormatItem<'static>] =
        format_description!("[year]-[month]-[day] [hour]:[minute]");

    let meta = Meta::read(&session.path).ok();
    let commands = store::read_events(&session.path.join(store::EVENTS_FILE))
        .map(|read| count_commands(&read.events).to_string())
        .unwrap_or_else(|_| "?".into());
    let (started, duration, title) = match &meta {
        Some(meta) => (
            meta.started_at
                .at_offset(local)
                .format(STARTED_FORMAT)
                .unwrap_or_else(|_| "?".into()),
            match meta.ended_at {
                Some(end) => format_duration(end.datetime() - meta.started_at.datetime()),
                // Still recording, or the recorder was killed.
                None => "unfinished".into(),
            },
            escape_controls(&meta.title).into_owned(),
        ),
        None => ("?".into(), "?".into(), "(meta.json unreadable)".into()),
    };
    let shared = match crate::context::share::status(&session.path, now) {
        crate::context::share::Status::Shared(share) => {
            crate::context::share::local_time(share.expires_at, local)
        }
        _ => String::new(),
    };
    Row {
        id: session.id.clone(),
        started,
        duration,
        commands,
        shared,
        title,
    }
}

/// Number of commands in a session on disk; 0 if its log is unreadable.
pub fn command_count(session: &SessionDir) -> usize {
    store::read_events(&session.path.join(store::EVENTS_FILE))
        .map(|read| count_commands(&read.events))
        .unwrap_or(0)
}

/// Commands the user ran. The `exit`/`logout` that closed the session is
/// left out: it is kept in the log (with its status), but counting it would
/// make every finished session look one command longer than it was.
fn count_commands(events: &[Event]) -> usize {
    let starts: Vec<&str> = events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::CommandStart { cmd, .. } => Some(cmd.as_str()),
            _ => None,
        })
        .collect();
    let ended = events
        .iter()
        .any(|e| matches!(e.kind, EventKind::SessionEnd { .. }));
    match starts.last() {
        Some(last) if ended && is_exit(last) => starts.len() - 1,
        _ => starts.len(),
    }
}

/// Same command lines the bash hook treats as ending the shell.
pub(crate) fn is_exit(cmd: &str) -> bool {
    let cmd = cmd.trim();
    ["exit", "logout", "builtin exit"].iter().any(|word| {
        cmd.strip_prefix(word)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
    })
}

/// `text` with its control characters written out (`\e` for ESC, `\n`,
/// `\r`, `\x07` for the other C0 controls and DEL, `\u{9b}` for C1),
/// so a title, note or file name can't move the cursor, ring the bell or
/// change colours when it is printed. Tabs are kept as they are. For one-line
/// fields: a line break is escaped too.
pub(crate) fn escape_controls(text: &str) -> Cow<'_, str> {
    escape(text, false)
}

/// [`escape_controls`] for texts that may span lines (a multi-line command
/// or note): line breaks are kept.
pub(crate) fn escape_controls_keep_lines(text: &str) -> Cow<'_, str> {
    escape(text, true)
}

fn escape(text: &str, keep_lines: bool) -> Cow<'_, str> {
    let unsafe_char = |c: char| c.is_control() && c != '\t' && !(keep_lines && c == '\n');
    if !text.contains(unsafe_char) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            c if !unsafe_char(c) => out.push(c),
            '\u{1b}' => out.push_str("\\e"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if (c as u32) < 0x80 => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            c => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
        }
    }
    Cow::Owned(out)
}

/// Short human duration: `45s`, `12m 05s`, `3h 02m`.
pub(crate) fn format_duration(d: time::Duration) -> String {
    let secs = d.whole_seconds().max(0);
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}h {m:02}m")
    } else if m > 0 {
        format!("{m}m {s:02}s")
    } else {
        format!("{s}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_compact() {
        assert_eq!(format_duration(time::Duration::seconds(45)), "45s");
        assert_eq!(format_duration(time::Duration::seconds(725)), "12m 05s");
        assert_eq!(
            format_duration(time::Duration::seconds(3 * 3600 + 125)),
            "3h 02m"
        );
        assert_eq!(format_duration(time::Duration::seconds(-5)), "0s");
    }

    fn start(cmd: &str) -> EventKind {
        EventKind::CommandStart {
            cmd: cmd.into(),
            cwd: "/".into(),
            started_at: store::Timestamp::now(),
            output_offset: 0,
        }
    }

    fn events(kinds: Vec<EventKind>) -> Vec<Event> {
        kinds
            .into_iter()
            .zip(0..)
            .map(|(kind, seq)| Event {
                schema_version: 1,
                seq,
                ts: store::Timestamp::now(),
                kind,
            })
            .collect()
    }

    #[test]
    fn closing_exit_is_not_counted() {
        let end = || EventKind::SessionEnd { exit_code: Some(0) };
        let count = |kinds| count_commands(&events(kinds));
        assert_eq!(count(vec![start("ls"), start("exit"), end()]), 1);
        assert_eq!(count(vec![start("ls"), start("exit 3 "), end()]), 1);
        assert_eq!(count(vec![start("logout"), end()]), 0);
        // Ctrl-D: nothing to leave out.
        assert_eq!(count(vec![start("ls"), end()]), 1);
        // `exit` refused (stopped jobs) and the user carried on.
        assert_eq!(count(vec![start("exit"), start("ls"), end()]), 2);
        // Still recording or killed: the last `exit` may not have closed it.
        assert_eq!(count(vec![start("ls"), start("exit")]), 2);
        // Only the exact word, not commands that start with it.
        assert_eq!(count(vec![start("exiftool a.jpg"), end()]), 1);
    }

    #[test]
    fn list_escapes_control_characters_in_titles() {
        let dir = tempfile::tempdir().unwrap();
        let start = time::macros::datetime!(2026-10-19 09:05:07 UTC);
        let session = store::create_session_dir(dir.path(), "x", start).unwrap();
        Meta {
            schema_version: store::SCHEMA_VERSION,
            title: "evil \x1b]0;owned\x07\x1b[2J title\nnext".into(),
            host: "h".into(),
            user: "user".into(),
            shell: "/bin/bash".into(),
            cwd: "/home/user".into(),
            started_at: store::Timestamp::from_datetime(start),
            ended_at: None,
            track_files: false,
        }
        .write(&session.path)
        .unwrap();
        let mut out = Vec::new();
        list(&mut out, &[session], UtcOffset::UTC).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(
            out.ends_with("evil \\e]0;owned\\x07\\e[2J title\\nnext\n"),
            "{out:?}"
        );
        assert_eq!(out.lines().count(), 2, "{out:?}");
    }

    /// The SHARED UNTIL column shows only once a session is shared, so the
    /// list looks as it always did to people who never share.
    #[test]
    fn list_shows_until_when_a_session_is_shared() {
        let dir = tempfile::tempdir().unwrap();
        let start = time::macros::datetime!(2026-10-19 09:05:07 UTC);
        let sessions: Vec<SessionDir> = ["one", "two"]
            .iter()
            .map(|title| {
                let s = store::create_session_dir(dir.path(), title, start).unwrap();
                Meta {
                    schema_version: store::SCHEMA_VERSION,
                    title: (*title).into(),
                    host: "h".into(),
                    user: "user".into(),
                    shell: "/bin/bash".into(),
                    cwd: "/home/user".into(),
                    started_at: store::Timestamp::from_datetime(start),
                    ended_at: None,
                    track_files: false,
                }
                .write(&s.path)
                .unwrap();
                s
            })
            .collect();
        let print = || {
            let mut out = Vec::new();
            list(&mut out, &sessions, UtcOffset::UTC).unwrap();
            String::from_utf8(out).unwrap()
        };
        assert!(!print().contains("SHARED"), "{}", print());

        let now = store::Timestamp::now();
        let share = crate::context::share::share(&sessions[1], 7, now).unwrap();
        let out = print();
        let until = crate::context::share::local_time(share.expires_at, UtcOffset::UTC);
        let lines: Vec<&str> = out.lines().collect();
        assert!(lines[0].contains("SHARED UNTIL"), "{out}");
        assert!(lines[2].contains(&format!("{until}  two")), "{out}");
        assert!(!lines[1].contains(&until), "{out}");
    }

    #[test]
    fn empty_list_says_how_to_start() {
        let mut out = Vec::new();
        list(&mut out, &[], UtcOffset::UTC).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("bbx start"));
    }
}
