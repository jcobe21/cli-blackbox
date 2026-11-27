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
pub mod template;

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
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
    },
    Attachment {
        at: Timestamp,
        original_path: String,
        stored_as: String,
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
}

impl Command {
    pub fn finished(&self) -> bool {
        self.ended_at.is_some()
    }

    /// Ended with a status other than success or Ctrl-C.
    pub fn failed(&self) -> bool {
        self.finished() && !matches!(self.exit_code, Some(0) | Some(130))
    }

    /// Stopped with Ctrl-C (bash reports 128 + SIGINT).
    pub fn interrupted(&self) -> bool {
        self.exit_code == Some(130)
    }
}

/// Builds `report.md` for a session and returns its path and what was
/// redacted. `redactor` is `None` only on the user's explicit `--no-redact`.
/// Rewritten on every run; written atomically so a reader never sees half a
/// report. The session's own files are only read, never redacted: the
/// recorder must not lose data (ADR 006).
pub fn write(
    session: &SessionDir,
    local: UtcOffset,
    redactor: Option<Redactor>,
) -> Result<(PathBuf, Redaction)> {
    let mut loaded = load(session)?;
    if let Some(redactor) = redactor {
        redact(&mut loaded, redactor);
    }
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
        .open(&tmp)
        .with_context(|| format!("creating {}", tmp.display()))?;
    file.write_all(markdown.as_bytes())?;
    file.sync_all()?;
    fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))?;
    Ok((path, loaded.redaction))
}

/// Replaces secrets in every text of a loaded session that the report
/// shows: title, folders, commands (also what "How to reproduce" repeats),
/// whole outputs, notes, attachment and file paths and whole diffs. Done before rendering,
/// because rendering shortens and trims, and a cut could leave part of a
/// secret that no rule recognises any more.
pub fn redact(session: &mut Session, redactor: Redactor) {
    let mut found = Findings::default();
    let mut clean = |text: &mut String| *text = redactor.redact_into(text, &mut found);
    clean(&mut session.meta.title);
    clean(&mut session.meta.cwd);
    for entry in &mut session.entries {
        match entry {
            Entry::Command(c) => {
                clean(&mut c.cmd);
                clean(&mut c.cwd);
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
    if read.truncated {
        warnings.push(
            "The last line of `events.jsonl` was cut off: the recorder stopped while writing it."
                .to_string(),
        );
    }
    if read.unknown > 0 {
        warnings.push(format!(
            "{} event(s) written by a newer bbx were skipped.",
            read.unknown
        ));
    }
    let ended = read
        .events
        .iter()
        .any(|e| matches!(e.kind, EventKind::SessionEnd { .. }));
    if !ended {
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
                }));
            }
            EventKind::Note { text } => entries.push(Entry::Note {
                at: event.ts,
                text: text.clone(),
            }),
            EventKind::Attachment {
                original_path,
                stored_as,
                ..
            } => entries.push(Entry::Attachment {
                at: event.ts,
                original_path: original_path.clone(),
                stored_as: stored_as.clone(),
            }),
            _ => {}
        }
    }
    drop_closing_exit(&mut entries, ended);

    Ok(Session {
        id: session.id.clone(),
        dir: session.path.clone(),
        meta,
        entries,
        warnings,
        redaction: Redaction::Off,
    })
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
    use std::os::unix::fs::OpenOptionsExt;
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
            rustix::fs::mkfifoat(
                rustix::fs::CWD,
                diffs.join("fifo.diff"),
                rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
            )
            .unwrap();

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
        write(&session, UtcOffset::UTC, None).unwrap();
        assert!(!temp_report.exists());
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
}
