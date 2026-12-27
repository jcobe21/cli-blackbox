//! `bbx report`: a readable Markdown account of a session (ADR 004).
//!
//! Loading (this file) is kept apart from rendering (`template.rs`) so the
//! Markdown can be snapshot-tested from data built in memory.
//!
//! The pipeline is load → [`redact`] → render. Redaction runs on the loaded
//! [`Session`], so on cleaned text (no escape code can hide a token) and on
//! whole texts, before the template shortens commands or trims output:
//! nothing the template cuts can split a secret in two (ADR 006).

pub mod clean;
pub mod compact;
pub mod llm;
pub mod providers;
pub mod template;

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use time::UtcOffset;

use crate::redact::{Findings, Redactor, Scope};
use crate::store::{self, EventKind, FileChange, Meta, SessionDir, Timestamp};
use clean::CleanOutput;

pub const REPORT_FILE: &str = "report.md";

/// Output longer than this is cleaned only in part (its start and end), so a
/// command that printed gigabytes can't exhaust memory.
const MAX_CLEAN_BYTES: u64 = 8 * 1024 * 1024;
/// Of a part-cleaned output, how much comes from the start.
const PART_HEAD_BYTES: u64 = 1024 * 1024;

/// Everything the report shows, loaded from the session directory.
#[derive(Debug)]
pub struct Session {
    pub id: String,
    pub dir: PathBuf,
    pub meta: Meta,
    pub entries: Vec<Entry>,
    /// Problems with the recording itself, in plain words.
    pub warnings: Vec<String>,
    /// Damaged lines of `events.jsonl` that were left out (also among the
    /// warnings), so `show` and `report` can say so on stderr too.
    pub skipped_lines: Vec<usize>,
    /// Whether [`redact`] ran, so the report can say so.
    pub redaction: Redaction,
}

/// What was done to hide secrets in a [`Session`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Redaction {
    /// Shown as recorded (`--no-redact`).
    Off,
    /// [`redact`] ran with this scope and replaced `findings`.
    On { scope: Scope, findings: Findings },
}

impl Redaction {
    /// The one line `bbx report` prints to stderr, so the user sees what was
    /// hidden without opening the report.
    pub fn summary(&self) -> String {
        match self {
            Redaction::Off => {
                "bbx: not redacted (--no-redact): check the report before sharing".to_string()
            }
            Redaction::On { findings, .. } if findings.is_empty() => {
                "bbx: no secrets found to redact".to_string()
            }
            Redaction::On { findings, .. } => format!("bbx: redacted {findings}"),
        }
    }
}

/// One row of the timeline.
#[derive(Debug)]
pub enum Entry {
    Command(Command),
    Note {
        at: Timestamp,
        text: String,
        /// Display name of the AI agent that wrote it; `None`: the user.
        by: Option<String>,
    },
    Attachment {
        at: Timestamp,
        original_path: String,
        stored_as: String,
        /// Display name of the AI agent that added it; `None`: the user.
        by: Option<String>,
    },
}

#[derive(Debug)]
pub struct Command {
    /// 1-based position among the session's commands.
    pub number: usize,
    pub cmd: String,
    pub cwd: String,
    pub started_at: Timestamp,
    /// `None` if the command never finished (ADR 001).
    pub ended_at: Option<Timestamp>,
    pub exit_code: Option<i32>,
    pub output: CleanOutput,
    pub files: Vec<FileChange>,
    /// Session-relative path and text of the command's diff file.
    pub diff: Option<(String, String)>,
    /// Who ran it: the user in the recorded shell, or an AI assistant.
    pub by: By,
}

/// Who ran a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum By {
    /// The user, in the recorded shell.
    User,
    /// An AI assistant, imported from its transcript (`bbx import`, ADR 009).
    Assistant(Assistant),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assistant {
    /// Name to show, e.g. `Claude Code`.
    pub name: String,
    /// What the assistant said the command was for.
    pub description: Option<String>,
    /// Left running in the background: its exit status is unknown.
    pub background: bool,
}

impl Assistant {
    /// The name to show for an `assistant_command`'s `source`.
    pub fn name_of(source: &str) -> String {
        crate::agent::display_name(source)
    }
}

impl Command {
    pub fn finished(&self) -> bool {
        self.ended_at.is_some()
    }

    /// Ended with a status other than success or Ctrl-C. A command left in
    /// the background has no status yet, and one the user interrupted was
    /// stopped, so neither has failed.
    pub fn failed(&self) -> bool {
        self.finished() && self.exit_code != Some(0) && !self.interrupted() && !self.background()
    }

    /// The assistant that ran it, if it wasn't the user.
    pub fn assistant(&self) -> Option<&Assistant> {
        match &self.by {
            By::Assistant(a) => Some(a),
            By::User => None,
        }
    }

    /// An assistant's command left running in the background.
    pub fn background(&self) -> bool {
        self.assistant().is_some_and(|a| a.background)
    }

    /// Stopped with Ctrl-C (bash reports 128 + SIGINT), or an assistant's
    /// command that was interrupted.
    pub fn interrupted(&self) -> bool {
        self.exit_code == Some(130) || self.interrupted_without_status()
    }

    /// An assistant's command that ended without an exit status and wasn't
    /// left in the background: `bbx import` stores an interrupted command
    /// that way, as its transcript gives no status (ADR 009).
    pub fn interrupted_without_status(&self) -> bool {
        self.assistant().is_some()
            && self.finished()
            && self.exit_code.is_none()
            && !self.background()
    }
}

/// Builds `report.md` for a session and returns its path and the session as
/// reported (with what was redacted, and the damaged lines that were
/// skipped). `redactor` is `None` only on the user's explicit `--no-redact`.
/// Rewritten on every run; written atomically so a reader never sees half a
/// report. The session's own files are only read, never redacted: the
/// recorder must not lose data (ADR 006).
pub fn write(
    session: &SessionDir,
    local: UtcOffset,
    redactor: Option<Redactor>,
) -> Result<(PathBuf, Session)> {
    let mut loaded = load(session)?;
    if let Some(redactor) = redactor {
        redact(&mut loaded, redactor);
    }
    escape_controls(&mut loaded);
    let markdown = template::render(&loaded, local);
    let path = session.path.join(REPORT_FILE);
    let tmp = session.path.join(format!("{REPORT_FILE}.tmp"));
    // One left by a crash is removed first, and the new one must not exist
    // yet: a symlink in its place would be followed and its target
    // overwritten.
    match fs::remove_file(&tmp) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err).with_context(|| format!("removing {}", tmp.display())),
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(store::PRIVATE_FILE_MODE)
        .open(&tmp)
        .with_context(|| format!("creating {}", tmp.display()))?;
    file.write_all(markdown.as_bytes())?;
    file.sync_all()?;
    fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))?;
    Ok((path, loaded))
}

/// Replaces secrets in every text of a loaded session that the report
/// shows: title, folders, commands (also what "How to reproduce" repeats),
/// whole outputs, notes, attachment and file paths and whole diffs. Done before rendering,
/// because rendering shortens and trims, and a cut could leave part of a
/// secret that no rule recognises any more. Invisible characters go first
/// ([`clean::strip_invisible`]): one inside a token would split it past the
/// rules.
pub fn redact(session: &mut Session, redactor: Redactor) {
    let mut found = Findings::default();
    let mut clean = |text: &mut String| {
        *text = redactor.redact_into(&clean::strip_invisible(text), &mut found);
    };
    clean(&mut session.meta.title);
    clean(&mut session.meta.cwd);
    for entry in &mut session.entries {
        match entry {
            Entry::Command(c) => {
                clean(&mut c.cmd);
                clean(&mut c.cwd);
                if let By::Assistant(a) = &mut c.by {
                    if let Some(description) = &mut a.description {
                        clean(description);
                    }
                }
                // As one text: a key block spans lines.
                let mut output = c.output.lines.join("\n");
                clean(&mut output);
                c.output.lines = if output.is_empty() {
                    Vec::new()
                } else {
                    output.split('\n').map(str::to_string).collect()
                };
                for f in &mut c.files {
                    clean(&mut f.path);
                }
                if let Some((_, text)) = &mut c.diff {
                    clean(text);
                }
            }
            Entry::Note { text, .. } => clean(text),
            // The stored name is made from the file's own name.
            Entry::Attachment {
                original_path,
                stored_as,
                ..
            } => {
                clean(original_path);
                clean(stored_as);
            }
        }
    }
    session.redaction = Redaction::On {
        scope: redactor.scope(),
        findings: found,
    };
}

/// Writes out the control characters in every text of a loaded session
/// that isn't command output (already cleaned): title, host, user, shell,
/// folders, commands, what an assistant said a command was for, notes,
/// attachment and file paths, diffs and warnings.
/// A raw ESC or BEL in `report.md` would drive the terminal of whoever
/// `cat`s it. Run after [`redact`], which must see the text as recorded.
/// Line breaks are kept where a text may span lines (commands, notes,
/// diffs), tabs everywhere.
pub fn escape_controls(session: &mut Session) {
    use crate::view::{escape_controls as one_line, escape_controls_keep_lines as lines};
    use std::borrow::Cow;
    fn set(text: &mut String, f: fn(&str) -> Cow<'_, str>) {
        let escaped = match f(text) {
            Cow::Owned(escaped) => Some(escaped),
            Cow::Borrowed(_) => None,
        };
        if let Some(escaped) = escaped {
            *text = escaped;
        }
    }
    let meta = &mut session.meta;
    for field in [
        &mut meta.title,
        &mut meta.host,
        &mut meta.user,
        &mut meta.shell,
        &mut meta.cwd,
    ] {
        set(field, one_line);
    }
    for warning in &mut session.warnings {
        set(warning, lines);
    }
    for entry in &mut session.entries {
        match entry {
            Entry::Command(c) => {
                set(&mut c.cmd, lines);
                set(&mut c.cwd, one_line);
                if let By::Assistant(a) = &mut c.by {
                    set(&mut a.name, one_line);
                    if let Some(description) = &mut a.description {
                        set(description, one_line);
                    }
                }
                for f in &mut c.files {
                    set(&mut f.path, one_line);
                }
                if let Some((path, text)) = &mut c.diff {
                    set(path, one_line);
                    set(text, lines);
                }
            }
            Entry::Note { text, .. } => set(text, lines),
            Entry::Attachment {
                original_path,
                stored_as,
                ..
            } => {
                set(original_path, one_line);
                set(stored_as, one_line);
            }
        }
    }
}

/// Reads a session directory into a [`Session`].
pub fn load(session: &SessionDir) -> Result<Session> {
    load_with(session, false)
}

/// Like [`load`], but with `lenient` an unreadable `meta.json` is replaced by
/// a placeholder (and a warning) instead of failing, so `bbx show` can still
/// display what `events.jsonl` holds of a damaged session.
pub fn load_with(session: &SessionDir, lenient: bool) -> Result<Session> {
    let read = store::read_events(&session.path.join(store::EVENTS_FILE))?;
    let mut warnings = Vec::new();
    let meta = match Meta::read(&session.path) {
        Ok(meta) => meta,
        Err(err) if lenient => {
            warnings.push(format!("`meta.json` could not be read ({err:#})."));
            let first = read
                .events
                .first()
                .map(|e| e.ts)
                .unwrap_or_else(Timestamp::now);
            Meta {
                schema_version: store::SCHEMA_VERSION,
                title: "(meta.json unreadable)".into(),
                host: "?".into(),
                user: "?".into(),
                shell: "?".into(),
                cwd: "?".into(),
                started_at: first,
                ended_at: None,
                track_files: false,
            }
        }
        Err(err) => return Err(err),
    };
    let ended = read
        .events
        .iter()
        .any(|e| matches!(e.kind, EventKind::SessionEnd { .. }));
    // Still being recorded: no end yet and a last line half written are
    // normal, not signs of a crash.
    let live = !ended && store::is_locked(session);
    if read.truncated && !live {
        warnings.push(
            "The last line of `events.jsonl` was cut off: the recorder stopped while writing it."
                .to_string(),
        );
    }
    if let Some(summary) = store::bad_lines_summary(&read.bad_lines) {
        warnings.push(summary);
    }
    if read.unknown > 0 {
        warnings.push(format!(
            "{} event(s) written by a newer bbx were skipped.",
            read.unknown
        ));
    }
    if !ended && !live {
        warnings.push(
            "The recording didn't finish normally (crash, kill or lost connection): \
             the last command may be incomplete."
                .to_string(),
        );
    }
    let marker_errors = read
        .events
        .iter()
        .filter(|e| matches!(e.kind, EventKind::MarkerError { .. }))
        .count();
    if marker_errors > 0 {
        warnings.push(format!(
            "{marker_errors} shell-integration marker(s) could not be read; \
             details are in `events.jsonl` (`marker_error`)."
        ));
    }

    let mut output = OutputFile::open(&session.path.join(store::OUTPUT_FILE))?;
    let starts: Vec<u64> = read
        .events
        .iter()
        .filter_map(|e| match e.kind {
            EventKind::CommandStart { output_offset, .. } => Some(output_offset),
            _ => None,
        })
        .collect();

    // Finished commands, by the seq of their `command_start`.
    let ends: HashMap<u64, &EventKind> = read
        .events
        .iter()
        .filter_map(|e| match &e.kind {
            kind @ EventKind::Command { start_seq, .. } => Some((*start_seq, kind)),
            _ => None,
        })
        .collect();

    let mut entries = Vec::new();
    // Imported from an assistant's transcript; merged in by time below.
    let mut assistant = Vec::new();
    let mut number = 0;
    for event in &read.events {
        match &event.kind {
            EventKind::CommandStart {
                cmd,
                cwd,
                started_at,
                output_offset,
            } => {
                number += 1;
                let end = match ends.get(&event.seq) {
                    Some(EventKind::Command {
                        ended_at,
                        exit_code,
                        output,
                        files,
                        ..
                    }) => Some((*ended_at, *exit_code, *output, files)),
                    _ => None,
                };
                let (ended_at, exit_code, range, files) = match end {
                    Some((ended_at, exit_code, range, files)) => (
                        Some(ended_at),
                        exit_code,
                        (range.offset, range.len),
                        files.clone(),
                    ),
                    // Never finished: its output runs to the next command or
                    // the end of the file (ADR 001).
                    // A damaged log can put the offset past the end of
                    // `output.raw`, hence the saturating subtraction.
                    None => {
                        let next = starts.iter().copied().find(|&s| s > *output_offset);
                        let end = next.unwrap_or(output.len);
                        (
                            None,
                            None,
                            (*output_offset, end.saturating_sub(*output_offset)),
                            Vec::new(),
                        )
                    }
                };
                let diff = read_diff(&session.path, &files, &mut warnings);
                entries.push(Entry::Command(Command {
                    number,
                    cmd: cmd.clone(),
                    cwd: cwd.clone(),
                    started_at: *started_at,
                    ended_at,
                    exit_code,
                    output: output.clean(range.0, range.1)?,
                    files,
                    diff,
                    by: By::User,
                }));
            }
            EventKind::Note { text, by } => entries.push(Entry::Note {
                at: event.ts,
                text: text.clone(),
                by: by.as_deref().map(crate::agent::display_name),
            }),
            EventKind::Attachment {
                original_path,
                stored_as,
                by,
                ..
            } => entries.push(Entry::Attachment {
                at: event.ts,
                original_path: original_path.clone(),
                stored_as: stored_as.clone(),
                by: by.as_deref().map(crate::agent::display_name),
            }),
            EventKind::AssistantCommand(a) => assistant.push(Command {
                number: 0,
                cmd: a.cmd.clone(),
                cwd: a.cwd.clone(),
                started_at: a.started_at,
                ended_at: a.ended_at,
                exit_code: a.exit_code,
                // A transcript has bare line breaks; the cleaner reads
                // terminal bytes, where a line ends with CR LF and a bare LF
                // only moves down.
                output: clean::clean(a.output_text.replace('\n', "\r\n").as_bytes()),
                files: Vec::new(),
                diff: None,
                by: By::Assistant(Assistant {
                    name: Assistant::name_of(&a.source),
                    description: a.description.clone(),
                    background: a.background,
                }),
            }),
            _ => {}
        }
    }
    drop_closing_exit(&mut entries, ended);
    let entries = merge_by_time(entries, assistant);

    Ok(Session {
        id: session.id.clone(),
        dir: session.path.clone(),
        meta,
        entries,
        warnings,
        skipped_lines: read.bad_lines,
        redaction: Redaction::Off,
    })
}

/// Puts the assistant's commands among the session's entries by start time,
/// without reordering the recorded ones, then numbers all commands in that
/// order, so `show --cmd N` and the report agree.
fn merge_by_time(entries: Vec<Entry>, mut assistant: Vec<Command>) -> Vec<Entry> {
    fn at(entry: &Entry) -> Timestamp {
        match entry {
            Entry::Command(c) => c.started_at,
            Entry::Note { at, .. } | Entry::Attachment { at, .. } => *at,
        }
    }
    assistant.sort_by_key(|c| c.started_at);
    let mut assistant = assistant.into_iter().peekable();
    let mut merged = Vec::with_capacity(entries.len() + assistant.len());
    for entry in entries {
        while let Some(c) = assistant.next_if(|c| c.started_at < at(&entry)) {
            merged.push(Entry::Command(c));
        }
        merged.push(entry);
    }
    merged.extend(assistant.map(Entry::Command));
    let mut number = 0;
    for entry in &mut merged {
        if let Entry::Command(c) = entry {
            number += 1;
            c.number = number;
        }
    }
    merged
}

/// The `exit` that closed the session is not part of the work (same rule as
/// `bbx list`, see `view::is_exit`).
fn drop_closing_exit(entries: &mut Vec<Entry>, ended: bool) {
    let last_command = entries.iter().rposition(|e| matches!(e, Entry::Command(_)));
    if let Some(i) = last_command {
        if let Entry::Command(c) = &entries[i] {
            if ended && crate::view::is_exit(&c.cmd) {
                entries.remove(i);
            }
        }
    }
}

/// The diff file of a command, if it has one. All files a command changed
/// share one diff file (ADR 003).
fn read_diff(
    session: &Path,
    files: &[FileChange],
    warnings: &mut Vec<String>,
) -> Option<(String, String)> {
    let rel = files.iter().find_map(|f| f.diff.clone())?;
    match read_diff_file(session, &rel) {
        Ok(text) => Some((rel, text)),
        Err(err) => {
            warnings.push(format!("`{rel}` could not be read: {err:#}."));
            None
        }
    }
}

/// Reads `<session>/diffs/<name>`. The name comes from `events.jsonl`,
/// which may be damaged or made by hand, so nothing else is read: no `..`,
/// no absolute path, no symlink, no pipe or device (opening a pipe would
/// wait forever for a writer).
fn read_diff_file(session: &Path, rel: &str) -> Result<String> {
    use std::path::Component;
    let parts: Vec<Component> = Path::new(rel).components().collect();
    let inside = matches!(
        parts.as_slice(),
        [Component::Normal(dir), Component::Normal(_)] if *dir == store::DIFFS_DIR
    );
    if !inside {
        anyhow::bail!("not a file in `{}/`", store::DIFFS_DIR);
    }
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(session.join(rel))?;
    if !file.metadata()?.is_file() {
        anyhow::bail!("not a regular file");
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

/// `output.raw`, read one command at a time.
struct OutputFile {
    file: Option<File>,
    len: u64,
}

impl OutputFile {
    /// A missing `output.raw` (recorder killed at once) gives empty outputs.
    fn open(path: &Path) -> Result<Self> {
        match File::open(path) {
            Ok(file) => {
                let len = file.metadata()?.len();
                Ok(Self {
                    file: Some(file),
                    len,
                })
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Ok(Self { file: None, len: 0 })
            }
            Err(err) => Err(err).with_context(|| format!("reading {}", path.display())),
        }
    }

    /// Cleans the output at `offset..offset + len`, clipped to the file.
    fn clean(&mut self, offset: u64, len: u64) -> Result<CleanOutput> {
        let offset = offset.min(self.len);
        let len = len.min(self.len - offset);
        if len <= MAX_CLEAN_BYTES {
            return Ok(clean::clean(&self.read(offset, len)?));
        }
        let tail_len = MAX_CLEAN_BYTES - PART_HEAD_BYTES;
        // Both parts are cut at line breaks, so no token is cut in two at
        // the gap: half a token is no longer recognised by redaction.
        let head_raw = self.read(offset, PART_HEAD_BYTES)?;
        let head_raw = whole_lines_from_start(&head_raw);
        let tail_raw = self.read(offset + len - tail_len, tail_len)?;
        let tail_raw = whole_lines_to_end(&tail_raw);
        let skipped = len - (head_raw.len() + tail_raw.len()) as u64;
        let head = clean::clean(head_raw);
        let tail = clean::clean(tail_raw);
        let mut lines = head.lines;
        lines.push(format!(
            "[… {} MiB of output not read for the report …]",
            skipped.div_ceil(1024 * 1024)
        ));
        lines.extend(tail.lines);
        Ok(CleanOutput {
            lines,
            full_screen: head.full_screen || tail.full_screen,
        })
    }

    fn read(&mut self, offset: u64, len: u64) -> Result<Vec<u8>> {
        let Some(file) = self.file.as_mut() else {
            return Ok(Vec::new());
        };
        file.seek(SeekFrom::Start(offset))?;
        let mut buf = Vec::new();
        Read::by_ref(file)
            .take(len)
            .read_to_end(&mut buf)
            .context("reading output.raw")?;
        Ok(buf)
    }
}

/// The start of `bytes` up to and including its last line break; nothing if
/// it has none (one huge line is left out rather than cut).
fn whole_lines_from_start(bytes: &[u8]) -> &[u8] {
    match bytes.iter().rposition(|&b| b == b'\n') {
        Some(i) => &bytes[..=i],
        None => &[],
    }
}

/// The end of `bytes` after its first line break; nothing if it has none.
fn whole_lines_to_end(bytes: &[u8]) -> &[u8] {
    match bytes.iter().position(|&b| b == b'\n') {
        Some(i) => &bytes[i + 1..],
        None => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session dir holding `events` (JSONL lines) and `output`, no meta.
    fn session_with(events: &[&str], output: &str) -> (tempfile::TempDir, SessionDir) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("20261022-140000-d");
        fs::create_dir(&path).unwrap();
        fs::write(path.join(store::EVENTS_FILE), events.join("\n") + "\n").unwrap();
        fs::write(path.join(store::OUTPUT_FILE), output).unwrap();
        let session = SessionDir {
            id: "20261022-140000-d".into(),
            path,
        };
        (tmp, session)
    }

    #[test]
    fn output_offsets_past_the_end_of_output_raw_do_not_panic() {
        let (_tmp, session) = session_with(
            &[
                r#"{"schema_version":1,"seq":1,"ts":"2026-10-22T14:00:05Z","type":"command_start","cmd":"ls","cwd":"/w","started_at":"2026-10-22T14:00:05Z","output_offset":0}"#,
                r#"{"schema_version":1,"seq":2,"ts":"2026-10-22T14:00:06Z","type":"command","start_seq":1,"cmd":"ls","cwd":"/w","started_at":"2026-10-22T14:00:05Z","ended_at":"2026-10-22T14:00:06Z","exit_code":0,"output":{"offset":99999,"len":18446744073709551615}}"#,
                r#"{"schema_version":1,"seq":3,"ts":"2026-10-22T14:00:10Z","type":"command_start","cmd":"make","cwd":"/w","started_at":"2026-10-22T14:00:10Z","output_offset":5000}"#,
            ],
            "abc\n",
        );
        let loaded = load_with(&session, true).unwrap();
        assert_eq!(loaded.entries.len(), 2);
        for entry in &loaded.entries {
            if let Entry::Command(c) = entry {
                assert!(c.output.lines.is_empty(), "{c:?}");
            }
        }
    }

    /// A session still being recorded has no end yet and may have a half
    /// written last line: neither is reported as a crash until the recorder
    /// lets go of its lock.
    #[test]
    fn a_live_session_is_not_called_crashed() {
        use rustix::fs::{flock, FlockOperation};
        let (_tmp, session) = session_with(
            &[
                r#"{"schema_version":1,"seq":1,"ts":"2026-10-22T14:00:05Z","type":"command_start","cmd":"ls","cwd":"/w","started_at":"2026-10-22T14:00:05Z","output_offset":0}"#,
            ],
            "",
        );
        let events = session.path.join(store::EVENTS_FILE);
        let mut file = fs::OpenOptions::new().append(true).open(&events).unwrap();
        file.write_all(br#"{"schema_version":1,"seq":2,"#).unwrap();
        flock(&file, FlockOperation::NonBlockingLockExclusive).unwrap();
        let loaded = load_with(&session, true).unwrap();
        let warnings = loaded.warnings.join("\n");
        assert!(!warnings.contains("didn't finish"), "{warnings}");
        assert!(!warnings.contains("cut off"), "{warnings}");

        drop(file);
        let loaded = load_with(&session, true).unwrap();
        let warnings = loaded.warnings.join("\n");
        assert!(warnings.contains("didn't finish normally"), "{warnings}");
        assert!(warnings.contains("was cut off"), "{warnings}");
    }

    /// A command event naming `diff` as its diff file.
    fn command_with_diff(diff: &str) -> String {
        format!(
            r#"{{"schema_version":1,"seq":2,"ts":"2026-10-22T14:00:06Z","type":"command","start_seq":1,"cmd":"nano a","cwd":"/w","started_at":"2026-10-22T14:00:05Z","ended_at":"2026-10-22T14:00:06Z","exit_code":0,"output":{{"offset":0,"len":0}},"files":[{{"path":"/w/a","change":"modified","size_before":1,"size_after":2,"lines_added":1,"lines_removed":0,"diff":{},"skipped":null}}]}}"#,
            serde_json::to_string(diff).unwrap()
        )
    }

    /// The diff path comes from `events.jsonl`. Only files in `diffs/` are
    /// read: a damaged or hand-made log must not put another file into the
    /// report, or hang it on a pipe.
    #[test]
    fn diffs_are_only_read_from_the_diffs_folder() {
        let start = r#"{"schema_version":1,"seq":1,"ts":"2026-10-22T14:00:05Z","type":"command_start","cmd":"nano a","cwd":"/w","started_at":"2026-10-22T14:00:05Z","output_offset":0}"#;
        for rel in [
            "../private.txt",
            "ABSOLUTE",
            "diffs/../../private.txt",
            "diffs/link.diff",
            "diffs/fifo.diff",
        ] {
            let (tmp, session) = session_with(&[start], "");
            // Next to the session folder, so `../private.txt` reaches it.
            let private = tmp.path().join("private.txt");
            fs::write(&private, "PRIVATE CONTENT\n").unwrap();
            let rel = rel.replace("ABSOLUTE", &private.to_string_lossy());
            let events = format!("{start}\n{}\n", command_with_diff(&rel));
            fs::write(session.path.join(store::EVENTS_FILE), events).unwrap();
            let diffs = session.path.join("diffs");
            fs::create_dir(&diffs).unwrap();
            std::os::unix::fs::symlink(&private, diffs.join("link.diff")).unwrap();
            crate::sys::make_fifo(&diffs.join("fifo.diff")).unwrap();

            let loaded = load_with(&session, true).unwrap();
            let Entry::Command(c) = &loaded.entries[0] else {
                panic!("{:?}", loaded.entries);
            };
            assert!(c.diff.is_none(), "{rel}: {:?}", c.diff);
            assert!(
                loaded
                    .warnings
                    .iter()
                    .any(|w| w.starts_with(&format!("`{rel}`"))),
                "{rel}: {:?}",
                loaded.warnings
            );
        }
        // A real one still works.
        let (_tmp, session) = session_with(&[start, &command_with_diff("diffs/2.diff")], "");
        fs::create_dir(session.path.join("diffs")).unwrap();
        fs::write(session.path.join("diffs/2.diff"), "+x\n").unwrap();
        let loaded = load_with(&session, true).unwrap();
        let Entry::Command(c) = &loaded.entries[0] else {
            panic!("{:?}", loaded.entries);
        };
        assert_eq!(c.diff, Some(("diffs/2.diff".into(), "+x\n".into())));
    }

    /// A `report.md.tmp` left in the folder, even a symlink, is replaced:
    /// writing through it would overwrite whatever it points to.
    #[test]
    fn the_temporary_report_never_follows_a_symlink() {
        let (tmp, session) = session_with(&[], "");
        Meta {
            schema_version: store::SCHEMA_VERSION,
            title: "t".into(),
            host: "h".into(),
            user: "user".into(),
            shell: "/bin/bash".into(),
            cwd: "/home/user".into(),
            started_at: Timestamp::now(),
            ended_at: None,
            track_files: false,
        }
        .write(&session.path)
        .unwrap();
        let victim = tmp.path().join("victim.txt");
        fs::write(&victim, "keep me").unwrap();
        let temp_report = session.path.join(format!("{REPORT_FILE}.tmp"));
        std::os::unix::fs::symlink(&victim, &temp_report).unwrap();

        let (path, _) = write(&session, UtcOffset::UTC, Some(Redactor::default())).unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me");
        assert!(fs::read_to_string(path).unwrap().starts_with("# t"));
        assert!(!temp_report.exists());

        // A stale regular one (a crash mid-write) is fine too.
        fs::write(&temp_report, "half").unwrap();
        let (path, _) = write(&session, UtcOffset::UTC, None).unwrap();
        assert!(!temp_report.exists());
        // Private like the raw files: this one is not redacted.
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    /// Control characters in a title, note, attachment name or command
    /// (a crafted or hand-edited session) end up written out in
    /// `report.md`, never raw: `cat report.md` must not drive the terminal.
    #[test]
    fn control_characters_never_reach_the_report_raw() {
        let (_tmp, session) = session_with(
            &[
                r#"{"schema_version":1,"seq":1,"ts":"2026-10-22T14:00:05Z","type":"command_start","cmd":"echo \u001b[2J\tdone","cwd":"/w\u0007","started_at":"2026-10-22T14:00:05Z","output_offset":0}"#,
                r#"{"schema_version":1,"seq":2,"ts":"2026-10-22T14:00:06Z","type":"note","text":"bell\u0007 here\r\nand \u009b31m there"}"#,
                r#"{"schema_version":1,"seq":3,"ts":"2026-10-22T14:00:07Z","type":"attachment","original_path":"/home/user/a\u001b]0;pwned\u0007.png","stored_as":"attachments/a\u001b.png","size_bytes":1}"#,
                r#"{"schema_version":1,"seq":4,"ts":"2026-10-22T14:00:08Z","type":"session_end","exit_code":0}"#,
            ],
            "",
        );
        Meta {
            schema_version: store::SCHEMA_VERSION,
            title: "deploy \u{1b}[31mred\u{7}\nnext".into(),
            host: "h\u{1b}".into(),
            user: "user".into(),
            shell: "/bin/bash".into(),
            cwd: "/home/user".into(),
            started_at: Timestamp::now(),
            ended_at: None,
            track_files: false,
        }
        .write(&session.path)
        .unwrap();
        for redactor in [Some(Redactor::default()), None] {
            let (path, _) = write(&session, UtcOffset::UTC, redactor).unwrap();
            let md = fs::read_to_string(path).unwrap();
            let raw: Vec<char> = md
                .chars()
                .filter(|c| c.is_control() && !matches!(c, '\n' | '\t'))
                .collect();
            assert!(raw.is_empty(), "raw controls {raw:?} in:\n{md}");
            assert!(md.starts_with(r"# deploy \e[31mred\x07\nnext"), "{md}");
            assert!(md.contains(r"echo \e[2J"), "{md}");
            assert!(md.contains(r"bell\x07 here\r"), "{md}");
            assert!(md.contains(r"\e]0;pwned\x07.png"), "{md}");
            assert!(md.contains(r"`/w\x07`"), "{md}");
            assert!(md.contains("\tdone"), "tabs are kept: {md}");
        }
    }

    /// The bounded read through [`load`]: a command's output over 8 MiB is
    /// its own range's start and end with the gap marked, at an offset
    /// inside `output.raw`, without the neighbours' output. Exactly 8 MiB
    /// is still read whole, and one huge line with no break is left out.
    #[test]
    fn huge_outputs_are_read_as_head_and_tail_of_their_range() {
        const MIB: usize = 1024 * 1024;
        // `len` bytes: a named first line (padded to fit), 100-byte lines,
        // a named last line.
        let block = |first: &str, last: &str, len: usize| {
            let room = len - first.len() - last.len() - 4;
            let mut s = format!("{first}{}\r\n", "y".repeat(room % 100));
            s.push_str(&format!("{}\r\n", "x".repeat(98)).repeat(room / 100));
            s.push_str(last);
            s.push_str("\r\n");
            assert_eq!(s.len(), len);
            s
        };
        let exact = block("exact-first", "exact-last", MAX_CLEAN_BYTES as usize);
        let huge = block("huge-first", "huge-last", 12 * MIB);
        let one_line = "z".repeat(9 * MIB);
        let before = "before\r\n";

        let ev = |seq: u64, offset: usize, len: usize| {
            [
                format!(
                    r#"{{"schema_version":1,"seq":{},"ts":"2026-10-22T14:00:05Z","type":"command_start","cmd":"c{seq}","cwd":"/w","started_at":"2026-10-22T14:00:05Z","output_offset":{offset}}}"#,
                    2 * seq
                ),
                format!(
                    r#"{{"schema_version":1,"seq":{},"ts":"2026-10-22T14:00:06Z","type":"command","start_seq":{},"cmd":"c{seq}","cwd":"/w","started_at":"2026-10-22T14:00:05Z","ended_at":"2026-10-22T14:00:06Z","exit_code":0,"output":{{"offset":{offset},"len":{len}}}}}"#,
                    2 * seq + 1,
                    2 * seq
                ),
            ]
        };
        let mut at = before.len();
        let mut events = Vec::new();
        for (seq, len) in [(1, exact.len()), (2, huge.len()), (3, one_line.len())] {
            events.extend(ev(seq, at, len));
            at += len;
        }
        // The last one never finished: its output runs to the end of the file.
        events.push(format!(
            r#"{{"schema_version":1,"seq":8,"ts":"2026-10-22T14:00:07Z","type":"command_start","cmd":"c4","cwd":"/w","started_at":"2026-10-22T14:00:07Z","output_offset":{at}}}"#
        ));
        let events: Vec<&str> = events.iter().map(String::as_str).collect();
        let (_tmp, session) = session_with(&events, "");
        // Written in parts, so the test holds each output only once.
        let mut raw = File::create(session.path.join(store::OUTPUT_FILE)).unwrap();
        for part in [before, &exact, &huge, &one_line, "after\r\n"] {
            raw.write_all(part.as_bytes()).unwrap();
        }
        drop((raw, exact, huge, one_line));

        let loaded = load_with(&session, true).unwrap();
        let outputs: Vec<&Vec<String>> = loaded
            .entries
            .iter()
            .filter_map(|e| match e {
                Entry::Command(c) => Some(&c.output.lines),
                _ => None,
            })
            .collect();
        assert_eq!(outputs.len(), 4);
        let gap = |lines: &[String]| {
            lines
                .iter()
                .filter(|l| l.contains("of output not read for the report"))
                .cloned()
                .collect::<Vec<_>>()
        };

        let exact = outputs[0];
        assert!(exact[0].starts_with("exact-first"));
        assert_eq!(exact.last().unwrap(), "exact-last");
        assert!(gap(exact).is_empty());
        assert_eq!(exact.len(), (MAX_CLEAN_BYTES as usize - 25) / 100 + 2);

        let huge = outputs[1];
        assert!(huge[0].starts_with("huge-first"));
        assert_eq!(huge.last().unwrap(), "huge-last");
        // 12 MiB less a 1 MiB head and a 7 MiB tail, a little more since
        // both are cut back to whole lines: rounded up, 5 MiB.
        assert_eq!(gap(huge), ["[… 5 MiB of output not read for the report …]"]);
        let read_lines = huge.len() - 1;
        assert!(
            (8 * MIB / 100 - 2..=8 * MIB / 100 + 2).contains(&read_lines),
            "{read_lines} lines"
        );
        assert!(!huge.iter().any(|l| l == "before" || l == "exact-last"));

        // No line break at all: nothing to cut at, so nothing is shown.
        assert_eq!(
            outputs[2],
            &["[… 9 MiB of output not read for the report …]"]
        );
        assert_eq!(outputs[3], &["after"]);
    }

    #[test]
    fn part_reads_keep_whole_lines() {
        assert_eq!(whole_lines_from_start(b"a\nb\npart"), b"a\nb\n");
        assert_eq!(whole_lines_from_start(b"no break"), b"");
        assert_eq!(whole_lines_to_end(b"part\nb\nc"), b"b\nc");
        assert_eq!(whole_lines_to_end(b"no break"), b"");
    }

    /// An output too big to clean whole is read as a head and a tail. A
    /// token lying across either cut must not come out in part, where no
    /// rule would recognise it.
    #[test]
    fn huge_output_cut_never_splits_a_secret() {
        let token = format!("ghp_{}", "aB3dE6".repeat(6));
        let len = MAX_CLEAN_BYTES + 3 * 1024 * 1024;
        let tail_start = len - (MAX_CLEAN_BYTES - PART_HEAD_BYTES);
        let mut raw = vec![b'x'; len as usize];
        // A line break every 100 bytes, as a terminal sends them (`\r\n`).
        for i in (99..raw.len()).step_by(100) {
            raw[i - 1] = b'\r';
            raw[i] = b'\n';
        }
        for cut in [PART_HEAD_BYTES, tail_start] {
            let at = cut as usize - token.len() / 2;
            // Its own line, with the cut in the middle of the token.
            raw[at - 2..at].copy_from_slice(b"\r\n");
            raw[at..at + token.len()].copy_from_slice(token.as_bytes());
            raw[at + token.len()..at + token.len() + 2].copy_from_slice(b"\r\n");
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("output.raw");
        fs::write(&path, &raw).unwrap();
        drop(raw);

        let out = OutputFile::open(&path).unwrap().clean(0, len).unwrap();
        let text = out.lines.join("\n");
        assert!(text.contains("MiB of output not read for the report"));
        for start in 0..=token.len() - 8 {
            assert!(
                !text.contains(&token[start..start + 8]),
                "part of the token survived the cut"
            );
        }
        // Also a speed check: with Unicode word boundaries this took ~1 min
        // (the `…` of the gap line is non-ASCII), now about 2 s unoptimised.
        let red = Redactor::default().redact(&text);
        assert!(red.findings.is_empty(), "{}", red.findings);
    }

    /// A fake token, in two pieces so no scanner takes it for a real one.
    fn fake_token() -> String {
        format!("{}{}", "ghp_", "aB3dE6".repeat(6))
    }

    /// A finished session in which the user ran `make test` (failed), wrote
    /// a note and ran `git diff`, with seven commands of an AI assistant
    /// imported after it ended, as `bbx import` adds them: a failed retry,
    /// one with a token and a password, a fix, a passing run, one left in
    /// the background, one with no result and one that was interrupted.
    fn session_with_assistant() -> (tempfile::TempDir, SessionDir) {
        use time::macros::datetime;
        let at = |minute: i64, second: i64| {
            Timestamp::from_datetime(
                datetime!(2026-10-21 14:00:00 UTC)
                    + time::Duration::minutes(minute)
                    + time::Duration::seconds(second),
            )
        };
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("20261021-140000-ci-fails");
        fs::create_dir(&path).unwrap();
        Meta {
            schema_version: store::SCHEMA_VERSION,
            title: "CI fails".into(),
            host: "lab-pc".into(),
            user: "user".into(),
            shell: "/bin/bash".into(),
            cwd: "/home/user/fpga".into(),
            started_at: at(0, 0),
            ended_at: Some(at(7, 1)),
            track_files: false,
        }
        .write(&path)
        .unwrap();
        let first = "tb.vhd:42: error: 'clk' is not declared\r\nmake: *** [test] Error 2\r\n";
        let second = "+  signal clk : std_logic;\r\n";
        fs::write(path.join(store::OUTPUT_FILE), format!("{first}{second}")).unwrap();

        let mut log = store::EventLog::create(&path.join(store::EVENTS_FILE)).unwrap();
        let fpga = "/home/user/fpga".to_string();
        let user = |log: &mut store::EventLog, cmd: &str, start, end, code, offset, len| {
            let start_seq = log
                .append_at(
                    start,
                    EventKind::CommandStart {
                        cmd: cmd.into(),
                        cwd: fpga.clone(),
                        started_at: start,
                        output_offset: offset,
                    },
                )
                .unwrap();
            log.append_at(
                end,
                EventKind::Command {
                    start_seq,
                    cmd: cmd.into(),
                    cwd: fpga.clone(),
                    started_at: start,
                    ended_at: end,
                    exit_code: Some(code),
                    output: store::OutputRange { offset, len },
                    files: Vec::new(),
                },
            )
            .unwrap();
        };
        log.append_at(
            at(0, 0),
            EventKind::SessionStart {
                title: "CI fails".into(),
                shell: "/bin/bash".into(),
                cwd: "/home/user/fpga".into(),
                bbx_version: "0.1.0".into(),
            },
        )
        .unwrap();
        user(
            &mut log,
            "make test",
            at(1, 0),
            at(1, 5),
            2,
            0,
            first.len() as u64,
        );
        log.append_at(
            at(2, 0),
            EventKind::Note {
                text: "asked the assistant to look at the testbench".into(),
                by: None,
            },
        )
        .unwrap();
        let diff_at = first.len() as u64;
        user(
            &mut log,
            "git diff",
            at(6, 0),
            at(6, 1),
            0,
            diff_at,
            second.len() as u64,
        );
        user(
            &mut log,
            "exit",
            at(7, 0),
            at(7, 0),
            0,
            diff_at + second.len() as u64,
            0,
        );
        log.append_at(at(7, 1), EventKind::SessionEnd { exit_code: Some(0) })
            .unwrap();

        let token = fake_token();
        let assistant = [
            (
                "t1",
                "make test 2>&1 | tail -2",
                Some("Reproduce the failure"),
                at(2, 30),
                Some(at(2, 40)),
                Some(2),
                false,
                first.replace('\r', ""),
            ),
            (
                "t2",
                &*format!("export GH_TOKEN={token} && gh run list"),
                Some("Check the CI runs"),
                at(3, 0),
                Some(at(3, 2)),
                Some(1),
                false,
                "DB_PASSWORD=hunter2-Xq9\nerror: HTTP 401\n".to_string(),
            ),
            (
                "t3",
                "sed -i '41a\\  signal clk : std_logic;' tb.vhd",
                Some("Declare clk in the testbench"),
                at(4, 0),
                Some(at(4, 1)),
                Some(0),
                false,
                String::new(),
            ),
            (
                "t4",
                "make test",
                Some("Run the tests again"),
                at(5, 0),
                Some(at(5, 30)),
                Some(0),
                false,
                "all 12 tests passed\n".to_string(),
            ),
            (
                "t5",
                "make sim-long",
                None,
                at(5, 40),
                Some(at(5, 41)),
                None,
                true,
                "Command running in background with ID: b1".to_string(),
            ),
            (
                "t6",
                "ls build",
                None,
                at(6, 30),
                None,
                None,
                false,
                String::new(),
            ),
            (
                "t7",
                "ping -c 100 lab-board",
                Some("Check the board answers"),
                at(6, 45),
                Some(at(6, 50)),
                None,
                false,
                "64 bytes from lab-board: icmp_seq=1\n".to_string(),
            ),
        ];
        for (id, cmd, description, start, end, code, background, output) in assistant {
            log.append_at(
                at(9, 0),
                EventKind::AssistantCommand(Box::new(store::AssistantCommand {
                    source: crate::import::CLAUDE_CODE.into(),
                    source_session: "sess-1".into(),
                    source_id: id.into(),
                    cmd: cmd.into(),
                    description: description.map(Into::into),
                    cwd: fpga.clone(),
                    started_at: start,
                    ended_at: end,
                    exit_code: code,
                    background,
                    output_text: output,
                })),
            )
            .unwrap();
        }
        let session = SessionDir {
            id: "20261021-140000-ci-fails".into(),
            path,
        };
        (tmp, session)
    }

    #[test]
    fn assistant_commands_are_merged_by_time_and_numbered_with_the_users() {
        let (_tmp, session) = session_with_assistant();
        let loaded = load(&session).unwrap();
        let rows: Vec<String> = loaded
            .entries
            .iter()
            .map(|e| match e {
                Entry::Command(c) => format!(
                    "{} {}{}",
                    c.number,
                    if c.assistant().is_some() { "AI " } else { "" },
                    c.cmd
                        .split_whitespace()
                        .take(2)
                        .collect::<Vec<_>>()
                        .join(" ")
                ),
                Entry::Note { .. } => "note".into(),
                Entry::Attachment { .. } => "attachment".into(),
            })
            .collect();
        assert_eq!(
            rows,
            [
                "1 make test",
                "note",
                "2 AI make test",
                "3 AI export GH_TOKEN=[fake]",
                "4 AI sed -i",
                "5 AI make test",
                "6 AI make sim-long",
                "7 git diff",
                "8 AI ls build",
                "9 AI ping -c",
            ]
            .map(|r| r.replace("[fake]", &fake_token()))
        );
        // The closing `exit` is still left out, though it is no longer last
        // in the log.
        assert!(loaded.warnings.is_empty(), "{:?}", loaded.warnings);
    }

    #[test]
    fn report_with_assistant_commands() {
        let (_tmp, session) = session_with_assistant();
        let (path, reported) = write(&session, UtcOffset::UTC, Some(Redactor::default())).unwrap();
        let report = fs::read_to_string(path).unwrap();
        // Redaction covers what the assistant ran and got back.
        assert!(!report.contains(&fake_token()), "{report}");
        assert!(!report.contains("hunter2"), "{report}");
        assert_eq!(
            reported.redaction.summary(),
            "bbx: redacted 2 secrets (1 github-token, 1 password-assignment)"
        );
        insta::assert_snapshot!(report);
    }
}

#[cfg(test)]
mod prop_tests {
    //! Property tests, see docs/testing-properties.md: whatever a session
    //! folder holds, reading it, `bbx show`, `bbx list` and `bbx report`
    //! give an answer or an error, never a panic.
    use super::*;
    use crate::view::{self, ShowOptions};
    use proptest::prelude::*;
    use serde_json::{json, Map, Value};

    fn timestamp() -> impl Strategy<Value = Value> {
        prop_oneof![
            12 => (0i64..4_000_000_000, 0u32..1_000_000_000).prop_map(|(s, n)| {
                let dt = time::OffsetDateTime::from_unix_timestamp(s).unwrap();
                let dt = dt.replace_nanosecond(n).unwrap();
                Value::from(dt.format(&time::format_description::well_known::Rfc3339).unwrap())
            }),
            1 => prop::sample::select(vec![
                // The edges of the calendar (bad dates are in `wrong`).
                "9999-12-31T23:59:59.999999Z",
                "9999-12-31T23:59:59+23:59",
                "0000-01-01T00:00:00+23:59",
                "0000-01-01T00:00:00Z",
                "1970-01-01T00:00:00Z",
                "2026-10-22T14:00:00+02:00",
            ])
            .prop_map(Value::from),
        ]
    }

    /// A `u64`: mostly small (so offsets and `start_seq` point at things),
    /// sometimes huge, so sums like `offset + len` would overflow.
    fn number() -> impl Strategy<Value = Value> {
        prop_oneof![
            4 => (0u64..16).prop_map(Value::from),
            2 => (0u64..2048).prop_map(Value::from),
            1 => prop::sample::select(vec![
                u64::MAX,
                u64::MAX - 1,
                i64::MAX as u64,
                u32::MAX as u64,
                9_007_199_254_740_993,
                MAX_CLEAN_BYTES + 1,
            ])
            .prop_map(Value::from),
            1 => any::<u64>().prop_map(Value::from),
        ]
    }

    /// An exit code: the usual ones, or any `i32`.
    fn code() -> impl Strategy<Value = Value> {
        prop_oneof![
            3 => prop::sample::select(vec![0, 1, 2, 127, 130, 137]).prop_map(Value::from),
            1 => any::<i32>().prop_map(Value::from),
            1 => Just(Value::Null),
        ]
    }

    fn text() -> impl Strategy<Value = Value> {
        prop_oneof![
            ".{0,12}",
            prop::sample::select(vec![
                "exit",
                "exit 3",
                "ls",
                "cd /tmp && rm -r x",
                "echo \"a; rm b\"",
                "nano a.txt",
                "sudo",
                "",
                "/home/user",
            ])
            .prop_map(String::from),
        ]
        .prop_map(Value::from)
    }

    /// A value of the wrong type or out of range for whatever field it
    /// replaces; `None` removes the field.
    fn wrong() -> impl Strategy<Value = Option<Value>> {
        prop_oneof![
            Just(None),
            prop::sample::select(vec![
                Value::Null,
                json!(true),
                json!("1"),
                json!([1, "a"]),
                json!({"offset": 0}),
                json!(-1),
                json!(i64::MIN),
                json!(u64::MAX),
                json!(1e300),
                json!(0.5),
                json!("not a date"),
                json!("9999-12-31T23:59:59-01:00"),
            ])
            .prop_map(Some),
            number().prop_map(Some),
        ]
    }

    fn file_change() -> impl Strategy<Value = Value> {
        (
            text(),
            prop::sample::select(vec!["created", "modified", "deleted", "renamed"]),
            (number(), number()),
            // Never a real file outside the session: the report reads it.
            prop::sample::select(vec![
                Value::Null,
                json!("diffs/1.diff"),
                json!("diffs/missing.diff"),
                json!(""),
                json!("../no-such-bbx-file"),
            ]),
            prop::sample::select(vec![Value::Null, json!("binary"), json!("sensitive")]),
        )
            .prop_map(|(path, change, (before, after), diff, skipped)| {
                json!({
                    "path": path, "change": change, "size_before": before,
                    "size_after": after, "lines_added": before, "lines_removed": after,
                    "diff": diff, "skipped": skipped,
                })
            })
    }

    /// One event of any type with well-typed fields; with `damaged`, one
    /// to three fields are then replaced by wrong values or removed.
    fn event(damaged: bool) -> impl Strategy<Value = Value> {
        let common = (Just(json!(1)), number(), timestamp());
        let fields = (
            (text(), text(), timestamp(), timestamp()),
            (number(), number(), number(), number()),
            code(),
            prop::collection::vec(file_change(), 0..3),
        );
        let kind = prop::sample::select(vec![
            "session_start",
            "command_start",
            "command_start",
            "command",
            "command",
            "note",
            "attachment",
            "session_end",
            "marker_error",
            "assistant_command",
            "from_the_future",
        ]);
        let names = prop::sample::select(vec![
            "seq",
            "ts",
            "type",
            "schema_version",
            "cmd",
            "output_offset",
            "start_seq",
            "exit_code",
            "output",
            "files",
            "text",
            "ended_at",
            "output_text",
            "background",
        ]);
        (
            common,
            kind,
            fields,
            prop::collection::vec((names, wrong()), if damaged { 1..4 } else { 0..1 }),
        )
            .prop_map(|((version, seq, ts), kind, fields, damage)| {
                let ((a, b, t1, t2), (n1, n2, n3, n4), code, files) = fields;
                let mut e = Map::new();
                e.insert("schema_version".into(), version);
                e.insert("seq".into(), seq);
                e.insert("ts".into(), ts);
                e.insert("type".into(), json!(kind));
                let body = match kind {
                    "session_start" => {
                        json!({"title": a, "shell": b, "cwd": "/w", "bbx_version": "0.1.0"})
                    }
                    "command_start" => {
                        json!({"cmd": a, "cwd": b, "started_at": t1, "output_offset": n1})
                    }
                    "command" => json!({
                        "start_seq": n2, "cmd": a, "cwd": b, "started_at": t1, "ended_at": t2,
                        "exit_code": code, "output": {"offset": n3, "len": n4}, "files": files,
                    }),
                    "note" => json!({"text": a}),
                    "attachment" => json!({"original_path": a, "stored_as": b, "size_bytes": n1}),
                    "session_end" => json!({"exit_code": code}),
                    "marker_error" => json!({"detail": a, "raw": b}),
                    "assistant_command" => json!({
                        "source": "claude-code", "source_session": "s", "source_id": b,
                        "cmd": a, "description": b, "cwd": "/w", "started_at": t1,
                        "ended_at": t2, "exit_code": code, "background": n2 == json!(0),
                        "output_text": b,
                    }),
                    _ => json!({"anything": a}),
                };
                if let Value::Object(body) = body {
                    e.extend(body);
                }
                for (name, value) in damage {
                    match value {
                        Some(v) => e.insert(name.into(), v),
                        None => e.remove(name),
                    };
                }
                Value::Object(e)
            })
    }

    /// A bad line of `events.jsonl`: an event with damaged fields, one cut
    /// short anywhere, or junk.
    fn bad_line() -> impl Strategy<Value = Vec<u8>> {
        prop_oneof![
            3 => event(true).prop_map(|e| e.to_string().into_bytes()),
            2 => (event(false), any::<prop::sample::Index>()).prop_map(|(e, cut)| {
                let bytes = e.to_string().into_bytes();
                let at = cut.index(bytes.len() + 1);
                bytes[..at].to_vec()
            }),
            1 => prop::collection::vec(any::<u8>(), 0..40),
            1 => prop::sample::select(vec!["{}", "[]", "null", "1", "\"x\"", "{\"type\":1}"])
                .prop_map(|s| s.as_bytes().to_vec()),
        ]
    }

    /// Good events with 0 to 2 bad lines put in anywhere: a log with many
    /// bad lines is refused before anything interesting happens.
    fn lines() -> impl Strategy<Value = Vec<Vec<u8>>> {
        (
            prop::collection::vec(event(false), 0..14),
            prop::collection::vec((bad_line(), any::<prop::sample::Index>()), 0..3),
        )
            .prop_map(|(good, bad)| {
                let mut lines: Vec<Vec<u8>> =
                    good.iter().map(|e| e.to_string().into_bytes()).collect();
                for (line, at) in bad {
                    let at = at.index(lines.len() + 1);
                    lines.insert(at, line);
                }
                lines
            })
    }

    fn meta() -> impl Strategy<Value = Option<Vec<u8>>> {
        prop_oneof![
            Just(None),
            Just(Some(b"{not json".to_vec())),
            (timestamp(), prop::option::of(timestamp()), any::<bool>()).prop_map(
                |(start, end, track)| {
                    let mut m = json!({
                        "schema_version": 1, "title": "t", "host": "h", "user": "user",
                        "shell": "/bin/bash", "cwd": "/home/user", "started_at": start,
                        "track_files": track,
                    });
                    if let Some(end) = end {
                        m["ended_at"] = end;
                    }
                    Some(m.to_string().into_bytes())
                }
            ),
        ]
    }

    fn output() -> impl Strategy<Value = Vec<u8>> {
        prop_oneof![
            prop::collection::vec(any::<u8>(), 0..600),
            "[ -~\r\n\x1b]{0,600}".prop_map(String::into_bytes),
        ]
    }

    fn local() -> impl Strategy<Value = UtcOffset> {
        prop::sample::select(vec![(0, 0, 0), (2, 0, 0), (23, 59, 59), (-23, -59, -59)])
            .prop_map(|(h, m, s)| UtcOffset::from_hms(h, m, s).unwrap())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn any_session_folder_reads_shows_and_reports_without_panicking(
            lines in lines(),
            newline_at_end in any::<bool>(),
            meta in meta(),
            output in prop::option::of(output()),
            local in local(),
        ) {
            let tmp = tempfile::tempdir().unwrap();
            let sessions = tmp.path().join("sessions");
            let path = sessions.join("20261022-140000-p");
            fs::create_dir_all(path.join("diffs")).unwrap();
            fs::write(path.join("diffs/1.diff"), "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b\n").unwrap();
            let mut events = lines.join(&b'\n');
            if newline_at_end {
                events.push(b'\n');
            }
            fs::write(path.join(store::EVENTS_FILE), &events).unwrap();
            if let Some(meta) = meta {
                fs::write(path.join(store::META_FILE), meta).unwrap();
            }
            if let Some(output) = output {
                fs::write(path.join(store::OUTPUT_FILE), output).unwrap();
            }
            let session = SessionDir { id: "20261022-140000-p".into(), path };

            let _ = store::read_events(&session.path.join(store::EVENTS_FILE));
            let _ = store::has_ended(&session);
            let mut out = Vec::new();
            let listed = store::list_sessions(&sessions).unwrap();
            view::list(&mut out, &listed, local).unwrap();
            let _ = view::list_json(&mut out, &listed);
            for lenient in [false, true] {
                let Ok(mut loaded) = load_with(&session, lenient) else {
                    continue;
                };
                for (output, failed) in [(false, false), (true, false), (false, true)] {
                    let opts = ShowOptions { output, failed, color: true };
                    view::show(&mut out, &loaded, opts, local).unwrap();
                }
                for n in 0..3 {
                    let _ = view::show_command(&mut out, &loaded, n);
                }
                let plain = template::render(&loaded, local);
                redact(&mut loaded, Redactor::new(Scope::SecretsAndPii));
                let redacted = template::render(&loaded, local);
                prop_assert!(!plain.is_empty() && !redacted.is_empty());
            }
        }
    }
}
