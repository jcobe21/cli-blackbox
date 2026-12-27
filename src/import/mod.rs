//! `bbx import`: adds the shell commands an AI assistant ran to a recorded
//! session, so one report covers what both the user and the assistant did
//! (ADR 009).
//!
//! The commands become `assistant_command` events, appended to a finished
//! session like a late `bbx note --session`. Their output is copied into
//! the event as text (capped), because it never went through the recorded
//! terminal. Like `output.raw`, it is stored as it was and redacted only
//! when a report is made.

pub mod claude_code;

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use crate::annotate;
use crate::store::{self, AssistantCommand, EventKind, EventLog, Meta, Timestamp, EVENTS_FILE};
use claude_code::{Call, Outcome};

/// Largest output kept per imported command. Claude Code already shortens
/// what it shows the assistant; this only bounds a hand-made transcript.
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;
/// Of a capped output, how much comes from the start (the rest from the
/// end, where errors usually are).
const OUTPUT_HEAD_BYTES: usize = 16 * 1024;

/// `source` of the events made from Claude Code transcripts.
pub const CLAUDE_CODE: &str = "claude-code";

/// Environment variable Claude Code reads for its own folder.
const CLAUDE_CONFIG_DIR_ENV: &str = "CLAUDE_CONFIG_DIR";

/// Which transcript `bbx import claude-code` reads, and where it goes.
#[derive(Debug)]
pub struct Options {
    /// A transcript file, or `None` for the most recent one.
    pub transcript: Option<PathBuf>,
    /// Session id, prefix or `last`.
    pub session: String,
    /// Also import commands from outside the session's time.
    pub all: bool,
}

/// `bbx import claude-code`.
pub fn claude_code(options: &Options) -> Result<()> {
    let transcript = match &options.transcript {
        Some(path) => path.clone(),
        None => {
            let path = latest_transcript(&projects_dir()?)?;
            say!("bbx: reading {}", path.display());
            path
        }
    };
    // Only the recorder writes to a live session (ADR 005), and the
    // transcript is complete only afterwards anyway.
    let session =
        annotate::finished_session(&options.session, "end it (`exit`) and import afterwards")?;
    let window = if options.all {
        None
    } else {
        let meta = Meta::read(&session.path).context(
            "the session's start and end time are needed to pick the commands \
             (`--all` imports them all)",
        )?;
        Some(window(&meta, &session.path)?)
    };

    let mut calls = Vec::new();
    for file in with_subagents(&transcript)? {
        let reader = File::open(&file).with_context(|| format!("reading {}", file.display()))?;
        let parsed = claude_code::parse(BufReader::new(reader))
            .with_context(|| format!("reading {}", file.display()))?;
        if let Some(warning) = bad_lines_warning(&file, &parsed.bad_lines) {
            say!("bbx: warning: {warning}");
        }
        calls.extend(parsed.calls);
    }

    // Locked from here to the last append, so nothing else writes between
    // the check for earlier imports and the new events.
    let events_path = session.path.join(EVENTS_FILE);
    let mut log = EventLog::open_existing(&events_path)?;
    let done = imported_ids(&events_path)?;
    let plan = plan(calls, window, &done);
    for kind in &plan.events {
        log.append(kind.clone())?;
    }
    say!("bbx: {}", plan.summary(&session.id));
    Ok(())
}

/// What an import will add, and what it leaves out and why.
#[derive(Debug, Default)]
pub struct Plan {
    pub events: Vec<EventKind>,
    /// Already in the session from an earlier import.
    pub already: usize,
    /// Asked for before the session started or after it ended.
    pub outside: usize,
    /// Refused or blocked: they never ran.
    pub not_run: usize,
}

impl Plan {
    fn summary(&self, session: &str) -> String {
        let n = self.events.len();
        let mut line = format!(
            "imported {n} {} run by Claude Code into session {session}",
            if n == 1 { "command" } else { "commands" }
        );
        let mut left_out = Vec::new();
        if self.already > 0 {
            left_out.push(format!("{} already there", self.already));
        }
        if self.outside > 0 {
            left_out.push(format!(
                "{} from outside the session's time (`--all` adds them)",
                self.outside
            ));
        }
        if self.not_run > 0 {
            left_out.push(format!("{} that were refused and never ran", self.not_run));
        }
        if !left_out.is_empty() {
            line.push_str(&format!("; left out: {}", left_out.join(", ")));
        }
        line
    }
}

/// Picks the calls to import, in the order they were asked for, and makes
/// their events. `window` is the session's start and end; `None` takes all.
/// `done` holds the ids imported before.
pub fn plan(
    mut calls: Vec<Call>,
    window: Option<(Timestamp, Timestamp)>,
    done: &HashSet<String>,
) -> Plan {
    calls.sort_by_key(|c| c.asked_at);
    let mut plan = Plan::default();
    let mut seen = HashSet::new();
    for call in calls {
        if done.contains(&call.id) || !seen.insert(call.id.clone()) {
            plan.already += 1;
            continue;
        }
        if let Some((start, end)) = window {
            if call.asked_at < start || call.asked_at > end {
                plan.outside += 1;
                continue;
            }
        }
        match event(&call) {
            Some(kind) => plan.events.push(kind),
            None => plan.not_run += 1,
        }
    }
    plan
}

/// The event for a call; `None` if it never ran.
fn event(call: &Call) -> Option<EventKind> {
    let ended_at = call.result.as_ref().map(|r| r.at);
    let (exit_code, background, output) = match call.outcome() {
        Outcome::Exited { code, output } => (Some(code), false, output),
        Outcome::Unknown { output, background } => (None, background, output),
        Outcome::NoResult => (None, call.background, String::new()),
        Outcome::NotRun => return None,
    };
    Some(EventKind::AssistantCommand(Box::new(AssistantCommand {
        source: CLAUDE_CODE.to_string(),
        source_session: call.session.clone(),
        source_id: call.id.clone(),
        cmd: call.cmd.clone(),
        description: call.description.clone(),
        cwd: call.cwd.clone().unwrap_or_else(|| "?".to_string()),
        started_at: call.asked_at,
        ended_at,
        exit_code,
        background,
        output_text: cap_output(&output),
    })))
}

/// `text` if it fits in [`MAX_OUTPUT_BYTES`]; else its first and last
/// lines with a marker between. Cut at line breaks, so a secret on a line
/// is never cut in two (half a token is no longer recognised by redaction).
pub fn cap_output(text: &str) -> String {
    if text.len() <= MAX_OUTPUT_BYTES {
        return text.to_string();
    }
    let tail_bytes = MAX_OUTPUT_BYTES - OUTPUT_HEAD_BYTES;
    // Byte positions of `\n` are always character boundaries.
    let head_end = text.as_bytes()[..OUTPUT_HEAD_BYTES]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |i| i + 1);
    let tail_from = text.len() - tail_bytes;
    let tail_start = text.as_bytes()[tail_from..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(text.len(), |i| tail_from + i + 1);
    let skipped = tail_start - head_end;
    format!(
        "{}[… {} KiB of output not imported …]\n{}",
        &text[..head_end],
        skipped.div_ceil(1024),
        &text[tail_start..]
    )
}

/// The ids of the calls already imported into a session.
fn imported_ids(events: &Path) -> Result<HashSet<String>> {
    Ok(store::read_events(events)?
        .events
        .into_iter()
        .filter_map(|e| match e.kind {
            EventKind::AssistantCommand(a) => Some(a.source_id),
            _ => None,
        })
        .collect())
}

/// The session's start and end. A session that never ended (killed) ends
/// at its last recorded event. Events an earlier import added are stamped
/// with the time of that import, so they don't count.
fn window(meta: &Meta, session: &Path) -> Result<(Timestamp, Timestamp)> {
    let end = match meta.ended_at {
        Some(end) => end,
        None => store::read_events(&session.join(EVENTS_FILE))?
            .events
            .iter()
            .filter(|e| !matches!(e.kind, EventKind::AssistantCommand(_)))
            .map(|e| e.ts)
            .max()
            .unwrap_or(meta.started_at),
    };
    Ok((meta.started_at, end))
}

/// Where Claude Code keeps transcripts: `$CLAUDE_CONFIG_DIR/projects`, or
/// `~/.claude/projects`.
fn projects_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os(CLAUDE_CONFIG_DIR_ENV).filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir).join("projects"));
    }
    let dirs = directories::BaseDirs::new()
        .context("cannot determine the home directory to look for transcripts in")?;
    Ok(dirs.home_dir().join(".claude").join("projects"))
}

/// The most recently changed `<folder>/<session>.jsonl` under `projects`.
pub fn latest_transcript(projects: &Path) -> Result<PathBuf> {
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    let folders = match fs::read_dir(projects) {
        Ok(folders) => folders,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            bail!(
                "no Claude Code transcripts: {} does not exist; give the transcript file instead",
                projects.display()
            )
        }
        Err(err) => return Err(err).with_context(|| format!("reading {}", projects.display())),
    };
    for folder in folders.flatten() {
        let Ok(files) = fs::read_dir(folder.path()) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().is_none_or(|e| e != "jsonl") {
                continue;
            }
            let Ok(meta) = file.metadata() else { continue };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            if meta.is_file() && newest.as_ref().is_none_or(|(t, _)| modified > *t) {
                newest = Some((modified, path));
            }
        }
    }
    newest
        .map(|(_, path)| path)
        .with_context(|| format!("no Claude Code transcripts in {}", projects.display()))
}

/// The transcript and those of the subagents it started, which Claude Code
/// keeps in `<session>/subagents/*.jsonl` next to it.
pub fn with_subagents(transcript: &Path) -> Result<Vec<PathBuf>> {
    if !transcript.is_file() {
        bail!("{} is not a transcript file", transcript.display());
    }
    let mut files = vec![transcript.to_path_buf()];
    let subagents = transcript.with_extension("").join("subagents");
    if let Ok(entries) = fs::read_dir(&subagents) {
        let mut more: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "jsonl") && p.is_file())
            .collect();
        more.sort();
        files.extend(more);
    }
    Ok(files)
}

/// One sentence about the lines of a transcript that were skipped.
fn bad_lines_warning(file: &Path, lines: &[usize]) -> Option<String> {
    const SHOWN: usize = 5;
    let n = lines.len();
    if n == 0 {
        return None;
    }
    let mut numbers: Vec<String> = lines.iter().take(SHOWN).map(ToString::to_string).collect();
    if n > SHOWN {
        numbers.push(format!("and {} more", n - SHOWN));
    }
    let (what, were) = if n == 1 {
        ("line", "was")
    } else {
        ("lines", "were")
    };
    Some(format!(
        "{n} {what} of {} could not be read and {were} skipped ({what} {})",
        file.display(),
        numbers.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn at(dt: time::OffsetDateTime) -> Timestamp {
        Timestamp::from_datetime(dt)
    }

    fn sample_calls() -> Vec<Call> {
        claude_code::parse(claude_code::tests::SAMPLE.as_bytes())
            .unwrap()
            .calls
    }

    #[test]
    fn plan_keeps_what_ran_inside_the_session() {
        let window = (
            at(datetime!(2026-10-21 13:50:00 UTC)),
            at(datetime!(2026-10-21 13:53:30 UTC)),
        );
        let plan = plan(sample_calls(), Some(window), &HashSet::new());
        let cmds: Vec<(&str, Option<i32>, bool)> = plan
            .events
            .iter()
            .map(|e| match e {
                EventKind::AssistantCommand(a) => (a.cmd.as_str(), a.exit_code, a.background),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            cmds,
            [
                ("make test", Some(2), false),
                ("make test", Some(0), false),
                ("make sim-long", None, true),
            ]
        );
        assert_eq!((plan.already, plan.outside, plan.not_run), (0, 1, 1));
        assert_eq!(
            plan.summary("s"),
            "imported 3 commands run by Claude Code into session s; left out: \
             1 from outside the session's time (`--all` adds them), \
             1 that were refused and never ran"
        );
    }

    /// A killed session ends at its last recorded event, not at the time an
    /// earlier import appended its commands.
    #[test]
    fn a_killed_session_ends_at_its_last_recorded_event() {
        let dir = tempfile::tempdir().unwrap();
        let start = at(datetime!(2026-10-21 13:50:00 UTC));
        let last = at(datetime!(2026-10-21 13:53:30 UTC));
        let meta = Meta {
            schema_version: store::SCHEMA_VERSION,
            title: "killed".into(),
            host: "lab-pc".into(),
            user: "user".into(),
            shell: "/bin/bash".into(),
            cwd: "/home/user".into(),
            started_at: start,
            ended_at: None,
            track_files: false,
        };
        let mut log = EventLog::create(&dir.path().join(EVENTS_FILE)).unwrap();
        log.append_at(
            last,
            EventKind::Note {
                text: "last thing recorded".into(),
                by: None,
            },
        )
        .unwrap();
        let first_import = plan(sample_calls(), None, &HashSet::new());
        for kind in first_import.events {
            log.append_at(at(datetime!(2026-10-21 18:00:00 UTC)), kind)
                .unwrap();
        }
        assert_eq!(window(&meta, dir.path()).unwrap(), (start, last));
    }

    #[test]
    fn a_second_import_adds_nothing() {
        let done: HashSet<String> = ["toolu_01", "toolu_04", "toolu_05", "toolu_06"]
            .map(String::from)
            .into();
        let plan = plan(sample_calls(), None, &done);
        assert!(plan.events.is_empty());
        assert_eq!((plan.already, plan.not_run), (4, 1));
    }

    #[test]
    fn events_keep_what_the_schema_says() {
        let plan = plan(sample_calls(), None, &HashSet::new());
        let json: Vec<String> = plan
            .events
            .iter()
            .map(|kind| serde_json::to_string(kind).unwrap())
            .collect();
        insta::assert_snapshot!(json.join("\n"));
    }

    #[test]
    fn long_output_is_capped_at_line_breaks() {
        let line = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\n";
        let text = line.repeat(4096); // 256 KiB
        let capped = cap_output(&text);
        assert!(capped.len() <= MAX_OUTPUT_BYTES + 64, "{}", capped.len());
        assert!(capped.contains("KiB of output not imported"));
        for kept in capped.lines().filter(|l| !l.starts_with("[…")) {
            assert_eq!(format!("{kept}\n"), line);
        }
        assert_eq!(cap_output("short"), "short");
        // One huge line has no break to cut at: it is left out, not cut.
        let one = "é".repeat(MAX_OUTPUT_BYTES);
        assert!(cap_output(&one).starts_with("[… "));
    }

    #[test]
    fn latest_transcript_is_the_newest_file() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("-w-a");
        let b = dir.path().join("-w-b");
        fs::create_dir_all(a.join("old-session/subagents")).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("old-session.jsonl"), "{}\n").unwrap();
        fs::write(a.join("old-session/subagents/agent-1.jsonl"), "{}\n").unwrap();
        fs::write(b.join("notes.txt"), "x").unwrap();
        let newer = b.join("new-session.jsonl");
        fs::write(&newer, "{}\n").unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        File::options()
            .write(true)
            .open(a.join("old-session.jsonl"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(latest_transcript(dir.path()).unwrap(), newer);
        assert_eq!(
            with_subagents(&a.join("old-session.jsonl")).unwrap(),
            [
                a.join("old-session.jsonl"),
                a.join("old-session/subagents/agent-1.jsonl")
            ]
        );
        let none = latest_transcript(&dir.path().join("missing")).unwrap_err();
        assert!(none.to_string().contains("does not exist"), "{none}");
    }

    #[test]
    fn bad_line_warning_lists_a_few() {
        let file = Path::new("t.jsonl");
        assert_eq!(bad_lines_warning(file, &[]), None);
        assert_eq!(
            bad_lines_warning(file, &[3]).unwrap(),
            "1 line of t.jsonl could not be read and was skipped (line 3)"
        );
        assert_eq!(
            bad_lines_warning(file, &[1, 2, 3, 4, 5, 6, 7]).unwrap(),
            "7 lines of t.jsonl could not be read and were skipped (lines 1, 2, 3, 4, 5, and 2 more)"
        );
    }
}
