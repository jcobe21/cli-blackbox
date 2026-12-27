//! Session storage: one directory per session, holding `meta.json`, the
//! append-only `events.jsonl` and the raw terminal stream `output.raw`.
//!
//! The formats are documented in `docs/event-schema.md` and
//! `docs/session-layout.md`; both are public contracts.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use time::format_description::well_known::Rfc3339;
use time::format_description::BorrowedFormatItem;
use time::macros::format_description;
use time::{OffsetDateTime, UtcOffset};

use crate::redact::{Redactor, Scope};

/// Version written into every event and into `meta.json`.
pub const SCHEMA_VERSION: u32 = 1;

pub const META_FILE: &str = "meta.json";
pub const EVENTS_FILE: &str = "events.jsonl";
pub const OUTPUT_FILE: &str = "output.raw";
/// Folder for the diffs of `bbx start --track-files` (ADR 003).
pub const DIFFS_DIR: &str = "diffs";
/// Folder for the files added with `bbx attach` (ADR 005).
pub const ATTACHMENTS_DIR: &str = "attachments";

/// Mode of the folders bbx creates for sessions: they hold everything that
/// was on screen, unredacted, so only their owner may enter them.
pub const PRIVATE_DIR_MODE: u32 = 0o700;
/// Mode of every file bbx writes in a session (`events.jsonl`, `output.raw`,
/// `meta.json`, diffs, attachments, `shared.json`, the reports). The folder
/// is already private; this also keeps a copy made with `cp` private, and
/// older sessions' folders aren't. Reports too: `--no-redact` writes them
/// unredacted, and sharing one means sending it, not opening it to others.
pub const PRIVATE_FILE_MODE: u32 = 0o600;

/// Environment variable that overrides the data directory. Mainly for tests,
/// but also handy for keeping sessions on another disk.
pub const DATA_DIR_ENV: &str = "BBX_DATA_DIR";

/// A UTC instant that always serializes with exactly microsecond precision,
/// as the schema requires (`2026-10-16T18:02:11.120384Z`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Timestamp(OffsetDateTime);

const TS_FORMAT: &[BorrowedFormatItem<'static>] =
    format_description!("[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]Z");

impl Timestamp {
    pub fn now() -> Self {
        Self::from_datetime(OffsetDateTime::now_utc())
    }

    /// Converts to UTC and drops sub-microsecond digits, so a value read
    /// back from disk equals the one that was written.
    pub fn from_datetime(dt: OffsetDateTime) -> Self {
        let dt = dt.to_offset(UtcOffset::UTC);
        let micros_only = dt.nanosecond() / 1_000 * 1_000;
        // Can't fail: the value is below the original nanosecond.
        Self(dt.replace_nanosecond(micros_only).unwrap_or(dt))
    }

    pub fn datetime(self) -> OffsetDateTime {
        self.0
    }

    /// This instant in the `local` offset, for display. One so close to
    /// year 0 or 9999 that `local` would leave the calendar (only a damaged
    /// log holds such a date) is shown in UTC instead of panicking.
    pub fn at_offset(self, local: UtcOffset) -> OffsetDateTime {
        self.0.checked_to_offset(local).unwrap_or(self.0)
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let text = self
            .0
            .format(TS_FORMAT)
            .map_err(serde::ser::Error::custom)?;
        serializer.serialize_str(&text)
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    // Accepts any RFC 3339 instant, so files written by other tools (or with
    // different precision) still load.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let dt = OffsetDateTime::parse(&text, &Rfc3339).map_err(serde::de::Error::custom)?;
        // `9999-12-31T23:59:59-01:00` is a valid text but year 10000 in UTC.
        let utc = dt
            .checked_to_offset(UtcOffset::UTC)
            .ok_or_else(|| serde::de::Error::custom("timestamp outside years 0 to 9999 in UTC"))?;
        Ok(Self::from_datetime(utc))
    }
}

/// One line of `events.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub schema_version: u32,
    pub seq: u64,
    pub ts: Timestamp,
    #[serde(flatten)]
    pub kind: EventKind,
}

/// Byte range of a command's output inside `output.raw`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputRange {
    pub offset: u64,
    pub len: u64,
}

/// The event types of schema v1. Field meanings are in `docs/event-schema.md`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventKind {
    SessionStart {
        title: String,
        shell: String,
        cwd: String,
        bbx_version: String,
    },
    CommandStart {
        cmd: String,
        cwd: String,
        started_at: Timestamp,
        output_offset: u64,
    },
    Command {
        start_seq: u64,
        cmd: String,
        cwd: String,
        started_at: Timestamp,
        ended_at: Timestamp,
        exit_code: Option<i32>,
        output: OutputRange,
        /// Files named in the command that it changed (ADR 003). Only with
        /// `--track-files`, and omitted when nothing changed.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<FileChange>,
    },
    Note {
        text: String,
        /// The AI agent that wrote it (`claude-code`); missing when the user
        /// did ([`crate::agent`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    Attachment {
        original_path: String,
        stored_as: String,
        size_bytes: u64,
        /// The AI agent that added it; missing when the user did.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    SessionEnd {
        exit_code: Option<i32>,
    },
    MarkerError {
        detail: String,
        raw: String,
    },
    /// A shell command an AI assistant ran, imported from its transcript
    /// with `bbx import` (ADR 009). Boxed: it is rare, and its many fields
    /// would make every event bigger.
    AssistantCommand(Box<AssistantCommand>),
}

/// The fields of an `assistant_command` event. It never went through bbx's
/// terminal, so its output is kept here instead of in `output.raw`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssistantCommand {
    /// Which assistant's transcript it came from (`claude-code`).
    pub source: String,
    /// The assistant's own session id.
    pub source_session: String,
    /// The assistant's id for this call; importing it again skips it.
    pub source_id: String,
    pub cmd: String,
    /// What the assistant said the command was for, if it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub cwd: String,
    pub started_at: Timestamp,
    /// `None` if the transcript holds no result for it.
    pub ended_at: Option<Timestamp>,
    /// `None` if the transcript doesn't say (background, interrupted,
    /// no result).
    pub exit_code: Option<i32>,
    /// Left running in the background, so its exit status is unknown.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub background: bool,
    /// What the assistant got back, capped at
    /// `import::MAX_OUTPUT_BYTES`.
    pub output_text: String,
}

/// A file that a command changed. Nothing from the file is stored here; its
/// content is only in the referenced diff, if there is one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub change: Change,
    pub size_before: Option<u64>,
    pub size_after: Option<u64>,
    pub lines_added: Option<u64>,
    pub lines_removed: Option<u64>,
    /// Session-relative path of the unified diff that includes this file.
    pub diff: Option<String>,
    /// Why there is no diff, when there isn't one.
    pub skipped: Option<Skip>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Created,
    Modified,
    Deleted,
}

/// Reasons a changed file has no diff. Recorded so a report can say what is
/// missing instead of being silently incomplete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Skip {
    /// Contains a NUL byte or isn't UTF-8 text.
    Binary,
    TooLarge,
    Unreadable,
    /// Matches the list of files bbx never reads.
    Sensitive,
    /// Old contents are never kept.
    Deleted,
    /// A directory or other non-regular file: only its creation or removal
    /// is noted.
    NotAFile,
}

const KNOWN_TYPES: &[&str] = &[
    "session_start",
    "command_start",
    "command",
    "note",
    "attachment",
    "session_end",
    "marker_error",
    "assistant_command",
];

/// Writer for `events.jsonl`. Each event is written with a single `write`
/// call straight to the file (no user-space buffer), so a crash or `kill -9`
/// loses at most the event being written, never earlier ones.
#[derive(Debug)]
pub struct EventLog {
    file: File,
    next_seq: u64,
}

impl EventLog {
    /// Creates a new, empty log. Fails if the file already exists, so an
    /// existing session can never be overwritten.
    ///
    /// The file stays locked (`flock`) while the log is open, i.e. for the
    /// whole recording, so [`EventLog::open_existing`] can tell a live
    /// session from a finished one even when the recorder has no socket.
    /// The kernel drops the lock when the process dies, `kill -9` included.
    pub fn create(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .append(true)
            .create_new(true)
            .mode(PRIVATE_FILE_MODE)
            .open(path)
            .with_context(|| format!("creating {}", path.display()))?;
        // A file system without locks only loses that extra check.
        let _ = rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive);
        Ok(Self { file, next_seq: 0 })
    }

    /// Opens the log of a session that is no longer being recorded, to add
    /// a note or attachment after the fact (`bbx note --session`, ADR 005).
    ///
    /// The file is locked (`flock`) until the log is dropped, so two of
    /// these running at once can't hand out the same `seq`; a log still
    /// locked after [`LOCK_WAIT`] belongs to a recording that is still
    /// running (see [`EventLog::create`]) and is refused. The next `seq`
    /// comes from the raw lines, including event types this version doesn't
    /// know. A cut-off last line (the recorder died mid-write) is refused:
    /// appending after it would glue the new event onto the broken line, and
    /// readers would skip both.
    pub fn open_existing(path: &Path) -> Result<Self> {
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .open(path)
            .with_context(|| format!("opening {}", path.display()))?;
        lock_for_append(&file, path)?;
        let mut text = String::new();
        file.read_to_string(&mut text)
            .with_context(|| format!("reading {}", path.display()))?;
        if !text.is_empty() && !text.ends_with('\n') {
            bail!(
                "the last line of {} is incomplete (bbx was stopped while writing it), \
                 so nothing can be added safely",
                path.display()
            );
        }
        let last_seq = text
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter_map(|event| event.get("seq").and_then(serde_json::Value::as_u64))
            .max();
        Ok(Self {
            file,
            next_seq: last_seq.map_or(0, |seq| seq + 1),
        })
    }

    /// Appends an event stamped with the current time; returns its `seq`.
    pub fn append(&mut self, kind: EventKind) -> Result<u64> {
        self.append_at(Timestamp::now(), kind)
    }

    /// Like [`EventLog::append`] with an explicit timestamp, so tests can
    /// produce byte-for-byte stable logs.
    pub fn append_at(&mut self, ts: Timestamp, kind: EventKind) -> Result<u64> {
        let seq = self.next_seq;
        let event = Event {
            schema_version: SCHEMA_VERSION,
            seq,
            ts,
            kind,
        };
        let mut line = serde_json::to_string(&event).context("serializing event")?;
        line.push('\n');
        self.file
            .write_all(line.as_bytes())
            .context("writing to events.jsonl")?;
        self.next_seq += 1;
        Ok(seq)
    }
}

/// Result of reading an `events.jsonl` file.
#[derive(Debug, Default)]
pub struct EventsRead {
    pub events: Vec<Event>,
    /// Lines skipped because their `type` is unknown (written by a newer bbx).
    pub unknown: usize,
    /// True if the last line was cut off, i.e. the recorder died mid-write.
    pub truncated: bool,
    /// Line numbers (from 1) of complete lines that are not a valid event:
    /// damage from a disk error or a hand edit. They are skipped so the
    /// rest of the session can still be shown (QA-07).
    pub bad_lines: Vec<usize>,
}

/// One sentence about damaged lines of `events.jsonl` that were skipped
/// ([`EventsRead::bad_lines`]), for a warning; `None` if there were none.
/// Lists at most a few line numbers.
pub fn bad_lines_summary(bad_lines: &[usize]) -> Option<String> {
    const SHOWN: usize = 5;
    let n = bad_lines.len();
    if n == 0 {
        return None;
    }
    let mut numbers: Vec<String> = bad_lines
        .iter()
        .take(SHOWN)
        .map(ToString::to_string)
        .collect();
    if n > SHOWN {
        numbers.push(format!("and {} more", n - SHOWN));
    }
    let (lines, were) = if n == 1 {
        ("line", "was")
    } else {
        ("lines", "were")
    };
    Some(format!(
        "{n} damaged {lines} of `{EVENTS_FILE}` {were} skipped ({lines} {}).",
        numbers.join(", ")
    ))
}

/// Reads a session's events following the compatibility rules of the schema:
/// unknown event types are skipped and an incomplete last line is tolerated.
/// A damaged line elsewhere is skipped too and listed in
/// [`EventsRead::bad_lines`]: one bad line must not hide a whole session
/// ("never lose data"). Only an unreadable file is an error.
pub fn read_events(path: &Path) -> Result<EventsRead> {
    let bytes = fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let mut read = EventsRead::default();
    let mut lines = bytes.split(|&b| b == b'\n').enumerate().peekable();
    while let Some((index, line)) = lines.next() {
        if line.is_empty() {
            continue;
        }
        let is_last = lines.peek().is_none();
        match serde_json::from_slice::<Event>(line) {
            Ok(event) => read.events.push(event),
            Err(_) if is_unknown_type(line) => read.unknown += 1,
            // No trailing newline: the writer died before finishing this line.
            Err(_) if is_last => read.truncated = true,
            Err(_) => read.bad_lines.push(index + 1),
        }
    }
    Ok(read)
}

fn is_unknown_type(line: &[u8]) -> bool {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
        return false;
    };
    match value.get("type").and_then(|t| t.as_str()) {
        Some(kind) => !KNOWN_TYPES.contains(&kind),
        None => false,
    }
}

/// Contents of `meta.json`: facts about the session as a whole.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Meta {
    pub schema_version: u32,
    pub title: String,
    pub host: String,
    pub user: String,
    pub shell: String,
    pub cwd: String,
    pub started_at: Timestamp,
    /// Missing while recording, or if the recorder never got to finish.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<Timestamp>,
    /// Recorded with `--track-files`, so a command without `files` really
    /// changed none of the files it named.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub track_files: bool,
}

impl Meta {
    /// Writes `meta.json` atomically (temp file + rename), so readers never
    /// see a half-written file. Unlike the event log it is rewritten once,
    /// when the session ends.
    pub fn write(&self, session_dir: &Path) -> Result<()> {
        let path = session_dir.join(META_FILE);
        let tmp = session_dir.join(format!("{META_FILE}.tmp"));
        let mut json = serde_json::to_string_pretty(self).context("serializing meta.json")?;
        json.push('\n');
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(PRIVATE_FILE_MODE)
            .open(&tmp)
            .with_context(|| format!("creating {}", tmp.display()))?;
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    }

    pub fn read(session_dir: &Path) -> Result<Self> {
        let path = session_dir.join(META_FILE);
        let text =
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }
}

/// Root of bbx's data: `$BBX_DATA_DIR`, or the XDG data dir
/// (`~/.local/share/cli-blackbox`).
pub fn data_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os(DATA_DIR_ENV).filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    let dirs = directories::ProjectDirs::from("", "", "cli-blackbox")
        .context("cannot determine the home directory to store sessions in")?;
    Ok(dirs.data_dir().to_path_buf())
}

pub fn sessions_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("sessions")
}

/// How long [`EventLog::open_existing`] waits for another `bbx` adding to
/// the same finished session before giving up.
const LOCK_WAIT: Duration = Duration::from_secs(1);

/// Takes the exclusive lock on a log, waiting up to [`LOCK_WAIT`].
fn lock_for_append(file: &File, path: &Path) -> Result<()> {
    use rustix::fs::{flock, FlockOperation};
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match flock(file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(()),
            Err(rustix::io::Errno::WOULDBLOCK) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(rustix::io::Errno::WOULDBLOCK) => bail!(
                "{} is in use: the session is still being recorded \
                 (or another bbx is adding to it right now)",
                path.display()
            ),
            // No locks on this file system: the socket check still applies.
            Err(_) => return Ok(()),
        }
    }
}

/// A session directory on disk. Its name is the session id.
#[derive(Debug, Clone)]
pub struct SessionDir {
    pub id: String,
    pub path: PathBuf,
}

/// Creates a fresh `<YYYYMMDD-HHMMSS>-<slug>` directory. `local_start` is
/// the start time in the user's local time zone, because the id is meant to
/// be read by humans; exact UTC times live in `meta.json`. The slug is made
/// from the title with its secrets redacted (ADR 006): the id is shown,
/// pasted and put in the report, so a token typed in the title must not
/// end up in it. `meta.json` keeps the title as typed.
pub fn create_session_dir(
    sessions_dir: &Path,
    title: &str,
    local_start: OffsetDateTime,
) -> Result<SessionDir> {
    const ID_FORMAT: &[BorrowedFormatItem<'static>] =
        format_description!("[year][month][day]-[hour][minute][second]");

    // Only folders that don't exist yet get the private mode: a data folder
    // the user set up (`BBX_DATA_DIR` on a team share, say) is left as is.
    DirBuilder::new()
        .recursive(true)
        .mode(PRIVATE_DIR_MODE)
        .create(sessions_dir)
        .with_context(|| format!("creating {}", sessions_dir.display()))?;
    // Invisible characters first: one inside a token would split it past
    // the rules, and the slug would keep both halves.
    let visible = crate::report::clean::strip_invisible(title);
    let safe_title = Redactor::new(Scope::Secrets).redact(&visible).text;
    let base = format!("{}-{}", local_start.format(ID_FORMAT)?, slug(&safe_title));
    // Two sessions started in the same second with the same title get -2, -3…
    for n in 1..=100 {
        let id = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        let path = sessions_dir.join(&id);
        match DirBuilder::new().mode(PRIVATE_DIR_MODE).create(&path) {
            Ok(()) => return Ok(SessionDir { id, path }),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| format!("creating {}", path.display()));
            }
        }
    }
    bail!(
        "too many sessions named {base} in {}",
        sessions_dir.display()
    )
}

/// Turns a title into a short, filesystem- and shell-friendly id part.
fn slug(title: &str) -> String {
    const MAX_LEN: usize = 40;
    let mut slug = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() >= MAX_LEN {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    if slug.is_empty() {
        "session".to_string()
    } else {
        slug.to_string()
    }
}

/// All session directories, oldest first by start time (see [`SortKey`]),
/// so `last` is the session started last.
pub fn list_sessions(sessions_dir: &Path) -> Result<Vec<SessionDir>> {
    let entries = match fs::read_dir(sessions_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => {
            return Err(err).with_context(|| format!("reading {}", sessions_dir.display()));
        }
    };
    let mut sessions = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        // Ids are ASCII by construction; anything else wasn't made by bbx.
        if let Ok(id) = entry.file_name().into_string() {
            sessions.push(SessionDir {
                id,
                path: entry.path(),
            });
        }
    }
    // Ids are in local time; a session without a readable `meta.json` is
    // placed by its id in today's offset (an hour off across DST at most).
    let local = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
    sessions.sort_by_cached_key(|s| SortKey::of(s, local));
    Ok(sessions)
}

/// Where a session goes in [`list_sessions`]. Sorting ids as text is not
/// enough: in one second the slug decides between titles, and `-10` comes
/// before `-9` for the same title.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SortKey {
    /// `started_at` from `meta.json` (microseconds), else the second the id
    /// starts with. `None` (neither readable: not made by bbx) sorts first,
    /// so such a folder is never taken for `last`.
    start: Option<OffsetDateTime>,
    /// The id without its `-N` suffix, then N (1 without one), so the
    /// sessions of one second keep the order they were created in.
    base: String,
    n: u32,
    /// Last resort, so the order never depends on the directory listing.
    id: String,
}

impl SortKey {
    fn of(session: &SessionDir, local: UtcOffset) -> Self {
        let start = Meta::read(&session.path)
            .map(|meta| meta.started_at.datetime())
            .ok()
            .or_else(|| id_start(&session.id, local));
        let (base, n) = split_suffix(&session.id);
        Self {
            start,
            base: base.to_string(),
            n,
            id: session.id.clone(),
        }
    }
}

/// The start time written at the front of an id (`20261019-090507-…`), in
/// the local time zone it was written in.
fn id_start(id: &str, local: UtcOffset) -> Option<OffsetDateTime> {
    const ID_TIME: &[BorrowedFormatItem<'static>] =
        format_description!("[year][month][day]-[hour][minute][second]");
    let stamp = id.get(..15)?;
    let wall = time::PrimitiveDateTime::parse(stamp, ID_TIME).ok()?;
    Some(wall.assume_offset(local))
}

/// `name-10` → (`name`, 10); `name` → (`name`, 1). [`create_session_dir`]
/// adds `-2`, `-3`… to an id that is taken.
fn split_suffix(id: &str) -> (&str, u32) {
    if let Some((base, digits)) = id.rsplit_once('-') {
        let plain = !digits.starts_with('0') && digits.bytes().all(|b| b.is_ascii_digit());
        if let (true, Ok(n @ 2..)) = (plain, digits.parse::<u32>()) {
            return (base, n);
        }
    }
    (id, 1)
}

/// Picks the session a user meant by `query`: `last`, an exact id, or a
/// unique id prefix (ids start with the date, so `20261022-14` is enough).
/// An exact id wins over longer ids that merely start with it, which matters
/// because `-2`, `-3` suffixes make some ids prefixes of others.
///
/// One shared rule for `report`, `show` and `rm`, so they can't disagree
/// about what an id means. `sessions` must be sorted oldest first, as
/// [`list_sessions`] returns it.
pub fn resolve_session(sessions: &[SessionDir], query: &str) -> Result<SessionDir> {
    // Ids start with a date, so `last` can't be one.
    if query == "last" {
        return sessions
            .last()
            .cloned()
            .context("no sessions yet; `bbx start \"<title>\"` records one");
    }
    if let Some(exact) = sessions.iter().find(|s| s.id == query) {
        return Ok(exact.clone());
    }
    let matches: Vec<&SessionDir> = if query.is_empty() {
        Vec::new()
    } else {
        sessions
            .iter()
            .filter(|s| s.id.starts_with(query))
            .collect()
    };
    match matches.as_slice() {
        [] => bail!("no session `{query}`; `bbx list` shows the ids"),
        [one] => Ok((*one).clone()),
        many => {
            const SHOWN: usize = 5;
            let mut ids: Vec<&str> = many.iter().take(SHOWN).map(|s| s.id.as_str()).collect();
            if many.len() > SHOWN {
                ids.push("...");
            }
            bail!(
                "`{query}` matches {} sessions ({}); give more of the id",
                many.len(),
                ids.join(", ")
            )
        }
    }
}

/// Deletes a session directory. Refuses anything that isn't a real
/// (non-symlink) directory directly inside `sessions_dir`, so a wrong path
/// can never take other files with it.
pub fn delete_session(sessions_dir: &Path, session: &SessionDir) -> Result<()> {
    let root = fs::canonicalize(sessions_dir)
        .with_context(|| format!("resolving {}", sessions_dir.display()))?;
    let meta = fs::symlink_metadata(&session.path)
        .with_context(|| format!("looking at {}", session.path.display()))?;
    let inside = session.path.parent().and_then(|p| fs::canonicalize(p).ok()) == Some(root)
        && session
            .path
            .file_name()
            .is_some_and(|n| n == session.id.as_str());
    if !meta.is_dir() || !inside {
        bail!(
            "refusing to delete {}: it is not a session directory inside {}",
            session.path.display(),
            sessions_dir.display()
        );
    }
    fs::remove_dir_all(&session.path)
        .with_context(|| format!("deleting {}", session.path.display()))
}

/// True if the session has a `session_end` event. Without one it is still
/// recording or was killed; the log doesn't say which (it holds no pid).
pub fn has_ended(session: &SessionDir) -> bool {
    read_events(&session.path.join(EVENTS_FILE))
        .map(|r| {
            r.events
                .iter()
                .any(|e| matches!(e.kind, EventKind::SessionEnd { .. }))
        })
        .unwrap_or(false)
}

/// True while someone holds the lock on the session's `events.jsonl`: its
/// recorder, for the whole recording (see [`EventLog::create`]), or a
/// `bbx note --session` adding to it right now. Unlike [`has_ended`], this
/// tells a live recording from a killed one.
pub fn is_locked(session: &SessionDir) -> bool {
    use rustix::fs::{flock, FlockOperation};
    let Ok(file) = File::open(session.path.join(EVENTS_FILE)) else {
        return false;
    };
    // A shared lock is enough to see an exclusive one; it goes with `file`.
    matches!(
        flock(&file, FlockOperation::NonBlockingLockShared),
        Err(rustix::io::Errno::WOULDBLOCK)
    )
}

/// The session `id` names in `sessions_dir`: a full id, `last` or a unique
/// prefix, by the same rule as everywhere else ([`resolve_session`]).
pub fn find_session(sessions_dir: &Path, id: &str) -> Result<SessionDir> {
    resolve_session(&list_sessions(sessions_dir)?, id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn ts(dt: OffsetDateTime) -> Timestamp {
        Timestamp::from_datetime(dt)
    }

    #[test]
    fn timestamp_has_fixed_microsecond_precision() {
        let json = serde_json::to_string(&ts(datetime!(2026-10-16 18:02:11.12 UTC))).unwrap();
        assert_eq!(json, r#""2026-10-16T18:02:11.120000Z""#);
    }

    #[test]
    fn timestamp_is_written_in_utc() {
        let json = serde_json::to_string(&ts(datetime!(2026-10-16 20:00:00 +2))).unwrap();
        assert_eq!(json, r#""2026-10-16T18:00:00.000000Z""#);
    }

    #[test]
    fn timestamps_outside_the_calendar_are_an_error_not_a_panic() {
        // Found by proptest: `9999-12-31T23:59:59-01:00` is year 10000 in
        // UTC, and converting it panicked inside `read_events`.
        // (Year -1 exists for `time`, so the other end can't overflow.)
        let late = r#""9999-12-31T23:59:59-01:00""#;
        assert!(serde_json::from_str::<Timestamp>(late).is_err());
        assert!(serde_json::from_str::<Timestamp>(r#""0000-01-01T00:00:00+23:59""#).is_ok());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        let line = |seq: u64, ts: &str| {
            format!(r#"{{"schema_version":1,"seq":{seq},"ts":"{ts}","type":"note","text":"n"}}"#)
        };
        let bad = line(1, "9999-12-31T23:59:59-01:00");
        fs::write(
            &path,
            [
                line(0, "2026-10-16T18:00:00Z"),
                bad,
                line(2, "2026-10-16T18:00:01Z"),
            ]
            .join("\n")
                + "\n",
        )
        .unwrap();
        // A damaged line like any other: skipped, not a panic.
        let read = read_events(&path).unwrap();
        assert_eq!(read.bad_lines, [2]);
        assert_eq!(read.events.len(), 2);
        // The last instants there are are fine, and shown in UTC where the
        // local time would leave the calendar.
        let edge: Timestamp = serde_json::from_str(r#""9999-12-31T23:59:59Z""#).unwrap();
        let east = UtcOffset::from_hms(2, 0, 0).unwrap();
        assert_eq!(edge.at_offset(east), edge.datetime());
        let now = Timestamp::now();
        assert_eq!(now.at_offset(east), now.datetime().to_offset(east));
    }

    #[test]
    fn event_log_matches_schema_example() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        let mut log = EventLog::create(&path).unwrap();
        let seq = log
            .append_at(
                ts(datetime!(2026-10-16 18:03:40.551870 UTC)),
                EventKind::Note {
                    text: "restarted the db, now tests pass".into(),
                    by: None,
                },
            )
            .unwrap();
        assert_eq!(seq, 0);
        log.append_at(
            ts(datetime!(2026-10-16 18:09:02.000110 UTC)),
            EventKind::SessionEnd { exit_code: Some(0) },
        )
        .unwrap();

        insta::assert_snapshot!(fs::read_to_string(&path).unwrap());
    }

    #[test]
    fn event_log_refuses_to_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        fs::write(&path, "existing\n").unwrap();
        assert!(EventLog::create(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "existing\n");
    }

    #[test]
    fn read_events_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        let mut log = EventLog::create(&path).unwrap();
        let kinds = vec![
            EventKind::CommandStart {
                cmd: "make".into(),
                cwd: "/src".into(),
                started_at: Timestamp::now(),
                output_offset: 10,
            },
            EventKind::SessionEnd { exit_code: None },
        ];
        for kind in kinds.clone() {
            log.append(kind).unwrap();
        }

        let read = read_events(&path).unwrap();
        assert_eq!(
            read.events
                .iter()
                .map(|e| e.kind.clone())
                .collect::<Vec<_>>(),
            kinds
        );
        assert_eq!(read.events[1].seq, 1);
        assert_eq!((read.unknown, read.truncated), (0, false));
    }

    #[test]
    fn read_events_tolerates_unknown_types_and_truncated_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        fs::write(
            &path,
            concat!(
                r#"{"schema_version":1,"seq":0,"ts":"2026-10-16T18:00:00.000000Z","type":"note","text":"a","future_field":1}"#,
                "\n",
                r#"{"schema_version":1,"seq":1,"ts":"2026-10-16T18:00:01.000000Z","type":"from_the_future"}"#,
                "\n",
                r#"{"schema_version":1,"seq":2,"ts":"2026-10-16T18:00:"#,
            ),
        )
        .unwrap();

        let read = read_events(&path).unwrap();
        assert_eq!(read.events.len(), 1);
        assert_eq!(read.unknown, 1);
        assert!(read.truncated);
    }

    /// QA-07: garbage, a known type with a field of the wrong type, or `{}`
    /// in the middle are skipped and their line numbers kept; the events
    /// around them are still read.
    #[test]
    fn read_events_skips_damaged_lines_in_the_middle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        let note = |seq: u32| {
            format!(
                r#"{{"schema_version":1,"seq":{seq},"ts":"2026-10-16T18:00:00.000000Z","type":"note","text":"n{seq}"}}"#
            )
        };
        let lines = [
            "not json".to_string(),
            note(1),
            "{}".into(),
            String::new(),
            r#"{"schema_version":1,"seq":"two","ts":"2026-10-16T18:00:00.000000Z","type":"note","text":"x"}"#.into(),
            note(3),
        ];
        fs::write(&path, lines.join("\n") + "\n").unwrap();
        let read = read_events(&path).unwrap();
        let seqs: Vec<u64> = read.events.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, [1, 3]);
        assert_eq!(read.bad_lines, [1, 3, 5], "the empty line 4 is not damage");
        assert_eq!((read.unknown, read.truncated), (0, false));
        assert_eq!(
            bad_lines_summary(&read.bad_lines).unwrap(),
            "3 damaged lines of `events.jsonl` were skipped (lines 1, 3, 5)."
        );
    }

    #[test]
    fn bad_lines_summary_is_one_short_sentence() {
        assert_eq!(bad_lines_summary(&[]), None);
        assert_eq!(
            bad_lines_summary(&[3]).unwrap(),
            "1 damaged line of `events.jsonl` was skipped (line 3)."
        );
        let many: Vec<usize> = (10..30).collect();
        assert_eq!(
            bad_lines_summary(&many).unwrap(),
            "20 damaged lines of `events.jsonl` were skipped \
             (lines 10, 11, 12, 13, 14, and 15 more)."
        );
    }

    #[test]
    fn meta_round_trips_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let meta = Meta {
            schema_version: SCHEMA_VERSION,
            title: "t".into(),
            host: "h".into(),
            user: "u".into(),
            shell: "/bin/bash".into(),
            cwd: "/".into(),
            started_at: ts(datetime!(2026-10-16 18:00:00 UTC)),
            ended_at: None,
            track_files: false,
        };
        meta.write(dir.path()).unwrap();
        assert_eq!(Meta::read(dir.path()).unwrap(), meta);
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [META_FILE]);
    }

    #[test]
    fn slug_is_short_and_safe() {
        assert_eq!(slug("Checkout API test fails"), "checkout-api-test-fails");
        assert_eq!(slug("  ¿Qué pasa?  "), "qu-pasa");
        assert_eq!(slug("../../etc"), "etc");
        assert_eq!(slug("¡¡!!"), "session");
        assert_eq!(slug(&"x".repeat(100)).len(), 40);
    }

    /// A token typed in the title stays out of the id and folder name; the
    /// id is still a valid slug, and the same title always gives the same id.
    #[test]
    fn secrets_in_the_title_stay_out_of_the_session_id() {
        let dir = tempfile::tempdir().unwrap();
        let start = datetime!(2026-10-19 09:05:07 +2);
        let token = format!("ghp_{}", "aB3dE6".repeat(6));
        let title = format!("deploy with {token} now");
        let a = create_session_dir(dir.path(), &title, start).unwrap();
        assert_eq!(
            a.id,
            "20261019-090507-deploy-with-redacted-github-token-now"
        );
        assert!(!a.id.contains(&token[4..12].to_lowercase()), "{}", a.id);
        assert!(a.path.ends_with(&a.id));
        let b = create_session_dir(dir.path(), &title, start).unwrap();
        assert_eq!(b.id, format!("{}-2", a.id));
        // An invisible character inside the token doesn't split it past
        // the rules (the slug would keep both halves).
        let split = format!("deploy with {}\u{200B}{} now", &token[..16], &token[16..]);
        let e = create_session_dir(dir.path(), &split, start).unwrap();
        assert_eq!(e.id, format!("{}-3", a.id));
        // Only secrets are redacted: emails and hosts in a title stay.
        let c = create_session_dir(dir.path(), "mail user@example.com", start).unwrap();
        assert_eq!(c.id, "20261019-090507-mail-user-example-com");
        let d = create_session_dir(dir.path(), "login password=hunter2", start).unwrap();
        assert_eq!(
            d.id,
            "20261019-090507-login-password-redacted-password-assignm"
        );
    }

    #[test]
    fn session_ids_are_unique_within_a_second() {
        let dir = tempfile::tempdir().unwrap();
        let start = datetime!(2026-10-19 09:05:07 +2);
        let a = create_session_dir(dir.path(), "Board bring-up", start).unwrap();
        let b = create_session_dir(dir.path(), "Board bring-up", start).unwrap();
        assert_eq!(a.id, "20261019-090507-board-bring-up");
        assert_eq!(b.id, "20261019-090507-board-bring-up-2");

        let listed: Vec<_> = list_sessions(dir.path())
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(listed, [a.id, b.id]);
    }

    #[test]
    fn session_folders_and_raw_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let dir = tempfile::tempdir().unwrap();
        let sessions = dir.path().join("new/sessions");
        let start = datetime!(2026-10-19 09:05:07 +2);
        let s = create_session_dir(&sessions, "x", start).unwrap();
        assert_eq!(mode(&s.path), 0o700);
        assert_eq!(mode(&sessions), 0o700, "a folder bbx creates is private");
        assert_eq!(mode(&dir.path().join("new")), 0o700);

        EventLog::create(&s.path.join(EVENTS_FILE)).unwrap();
        assert_eq!(mode(&s.path.join(EVENTS_FILE)), 0o600);
        let meta = Meta {
            schema_version: SCHEMA_VERSION,
            title: "x".into(),
            host: "h".into(),
            user: "u".into(),
            shell: "/bin/bash".into(),
            cwd: "/".into(),
            started_at: Timestamp::from_datetime(start),
            ended_at: None,
            track_files: false,
        };
        meta.write(&s.path).unwrap();
        assert_eq!(mode(&s.path.join(META_FILE)), 0o600);
    }

    #[test]
    fn an_existing_data_folder_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
        create_session_dir(dir.path(), "x", datetime!(2026-10-19 09:05:07 +2)).unwrap();
        let mode = fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
    }

    fn dirs(ids: &[&str]) -> Vec<SessionDir> {
        ids.iter()
            .map(|id| SessionDir {
                id: id.to_string(),
                path: PathBuf::from(id),
            })
            .collect()
    }

    #[test]
    fn resolve_accepts_last_exact_and_unique_prefix() {
        let s = dirs(&[
            "20261021-100000-a",
            "20261022-140000-b",
            "20261022-150000-c",
        ]);
        assert_eq!(resolve_session(&s, "last").unwrap().id, "20261022-150000-c");
        assert_eq!(
            resolve_session(&s, "20261021-100000-a").unwrap().id,
            "20261021-100000-a"
        );
        assert_eq!(
            resolve_session(&s, "20261022-14").unwrap().id,
            "20261022-140000-b"
        );
        assert!(resolve_session(&[], "last").is_err());
        assert!(resolve_session(&s, "nope").is_err());
        assert!(resolve_session(&s, "").is_err());
    }

    #[test]
    fn resolve_reports_ambiguity_and_prefers_exact() {
        let s = dirs(&[
            "20261022-140000-b",
            "20261022-140000-b-2",
            "20261022-150000-c",
        ]);
        let err = resolve_session(&s, "20261022-1").unwrap_err().to_string();
        assert!(err.contains("matches 3 sessions"), "{err}");
        assert!(err.contains("20261022-150000-c"), "{err}");
        assert_eq!(
            resolve_session(&s, "20261022-140000-b").unwrap().id,
            "20261022-140000-b"
        );
        assert!(resolve_session(&s, "20261022-14").is_err());
    }

    /// `last` is the session started last, also among ids of one second.
    #[test]
    fn last_is_the_latest_of_many_in_one_second() {
        let dir = tempfile::tempdir().unwrap();
        let start = datetime!(2026-10-19 09:05:07 +2);
        let ids: Vec<String> = (0..10)
            .map(|_| create_session_dir(dir.path(), "same", start).unwrap().id)
            .collect();
        assert_eq!(ids[9], "20261019-090507-same-10");
        assert_eq!(find_session(dir.path(), "last").unwrap().id, ids[9]);
        let listed: Vec<String> = list_sessions(dir.path())
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(listed, ids, "oldest first");
    }

    fn write_meta(dir: &Path, started_at: OffsetDateTime) {
        Meta {
            schema_version: SCHEMA_VERSION,
            title: "t".into(),
            host: "h".into(),
            user: "user".into(),
            shell: "/bin/bash".into(),
            cwd: "/home/user".into(),
            started_at: ts(started_at),
            ended_at: None,
            track_files: false,
        }
        .write(dir)
        .unwrap();
    }

    /// Sessions are ordered by `started_at` in `meta.json`, not by id: in
    /// one second the slug would decide, and a clock or time zone change
    /// can make an id look older than it is.
    #[test]
    fn sessions_are_ordered_by_their_start_time() {
        let dir = tempfile::tempdir().unwrap();
        let second = datetime!(2026-10-19 09:05:07 UTC);
        let zebra = create_session_dir(dir.path(), "zebra", second).unwrap();
        let apple = create_session_dir(dir.path(), "apple", second).unwrap();
        write_meta(&zebra.path, second + time::Duration::milliseconds(100));
        write_meta(&apple.path, second + time::Duration::milliseconds(900));
        // Its id says 08:00, but it started after the others (the clock or
        // the time zone changed in between).
        let early_id =
            create_session_dir(dir.path(), "moved", datetime!(2026-10-19 08:00 UTC)).unwrap();
        write_meta(&early_id.path, second + time::Duration::SECOND);

        let ids = |dir: &Path| -> Vec<String> {
            list_sessions(dir)
                .unwrap()
                .into_iter()
                .map(|s| s.id)
                .collect()
        };
        assert_eq!(
            ids(dir.path()),
            [zebra.id.as_str(), &apple.id, &early_id.id]
        );
        assert_eq!(find_session(dir.path(), "last").unwrap().id, early_id.id);

        // Without a readable `meta.json`, the time in the id is used; a
        // folder with neither goes first, so it is never `last`.
        fs::create_dir(dir.path().join("not-a-session")).unwrap();
        let no_meta = dir.path().join("20261019-120000-no-meta");
        fs::create_dir(&no_meta).unwrap();
        fs::write(no_meta.join(META_FILE), "{ damaged").unwrap();
        assert_eq!(
            ids(dir.path()),
            [
                "not-a-session",
                zebra.id.as_str(),
                &apple.id,
                &early_id.id,
                "20261019-120000-no-meta"
            ]
        );
    }

    #[test]
    fn id_suffixes_compare_as_numbers() {
        assert_eq!(
            split_suffix("20261019-090507-same"),
            ("20261019-090507-same", 1)
        );
        assert_eq!(
            split_suffix("20261019-090507-same-2"),
            ("20261019-090507-same", 2)
        );
        assert_eq!(
            split_suffix("20261019-090507-same-10"),
            ("20261019-090507-same", 10)
        );
        // Not a suffix bbx adds.
        assert_eq!(split_suffix("a-1"), ("a-1", 1));
        assert_eq!(split_suffix("a-02"), ("a-02", 1));
        assert_eq!(split_suffix("a-+3"), ("a-+3", 1));
        assert_eq!(split_suffix("a-99999999999"), ("a-99999999999", 1));
        assert_eq!(split_suffix("plain"), ("plain", 1));
    }

    #[test]
    fn delete_removes_only_real_session_dirs() {
        let root = tempfile::tempdir().unwrap();
        let sessions = root.path().join("sessions");
        let a = create_session_dir(&sessions, "a", datetime!(2026-10-19 09:05:07 UTC)).unwrap();
        fs::write(a.path.join("meta.json"), "{}").unwrap();
        delete_session(&sessions, &a).unwrap();
        assert!(!a.path.exists());

        // A directory elsewhere, or the sessions dir itself, is refused.
        let outside = root.path().join("precious");
        fs::create_dir(&outside).unwrap();
        for path in [outside.clone(), sessions.clone(), sessions.join("..")] {
            let fake = SessionDir {
                id: "precious".into(),
                path,
            };
            assert!(delete_session(&sessions, &fake).is_err());
        }
        assert!(outside.exists() && sessions.exists());

        // A symlink named like a session is refused and its target survives.
        std::os::unix::fs::symlink(&outside, sessions.join("link")).unwrap();
        let link = SessionDir {
            id: "link".into(),
            path: sessions.join("link"),
        };
        assert!(delete_session(&sessions, &link).is_err());
        assert!(outside.exists());
    }

    #[test]
    fn listing_a_missing_dir_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert!(list_sessions(&dir.path().join("nope")).unwrap().is_empty());
    }

    #[test]
    fn open_existing_continues_after_the_highest_seq() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        fs::write(
            &path,
            concat!(
                r#"{"schema_version":1,"seq":0,"ts":"2026-10-16T18:00:00.000000Z","type":"note","text":"a"}"#,
                "\n",
                r#"{"schema_version":1,"seq":1,"ts":"2026-10-16T18:00:01.000000Z","type":"from_the_future"}"#,
                "\n",
            ),
        )
        .unwrap();
        let mut log = EventLog::open_existing(&path).unwrap();
        let seq = log
            .append(EventKind::Note {
                text: "b".into(),
                by: None,
            })
            .unwrap();
        assert_eq!(seq, 2, "unknown event types still use up a seq");
        drop(log);
        let read = read_events(&path).unwrap();
        assert_eq!(read.events.last().unwrap().seq, 2);
        assert_eq!((read.unknown, read.truncated), (1, false));
    }

    #[test]
    fn open_existing_refuses_a_log_that_is_still_being_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        let mut live = EventLog::create(&path).unwrap();
        live.append(EventKind::Note {
            text: "a".into(),
            by: None,
        })
        .unwrap();
        let err = EventLog::open_existing(&path).unwrap_err().to_string();
        assert!(err.contains("still being recorded"), "{err}");
        drop(live);
        let mut later = EventLog::open_existing(&path).unwrap();
        assert_eq!(
            later
                .append(EventKind::Note {
                    text: "b".into(),
                    by: None
                })
                .unwrap(),
            1
        );
    }

    #[test]
    fn open_existing_starts_an_empty_log_at_zero() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        fs::write(&path, "").unwrap();
        let mut log = EventLog::open_existing(&path).unwrap();
        assert_eq!(
            log.append(EventKind::Note {
                text: "a".into(),
                by: None
            })
            .unwrap(),
            0
        );
    }

    #[test]
    fn open_existing_refuses_a_cut_off_last_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        let before = concat!(
            r#"{"schema_version":1,"seq":0,"ts":"2026-10-16T18:00:00.000000Z","type":"note","text":"a"}"#,
            "\n",
            r#"{"schema_version":1,"seq":1,"ts":"2026-10-16T18:00:"#,
        );
        fs::write(&path, before).unwrap();
        let err = EventLog::open_existing(&path).unwrap_err().to_string();
        assert!(err.contains("incomplete"), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn find_session_by_id_or_last() {
        let dir = tempfile::tempdir().unwrap();
        let start = datetime!(2026-10-19 09:05:07 +2);
        let a = create_session_dir(dir.path(), "first", start).unwrap();
        let b = create_session_dir(dir.path(), "second", start + time::Duration::SECOND).unwrap();
        assert_eq!(find_session(dir.path(), &a.id).unwrap().id, a.id);
        assert_eq!(find_session(dir.path(), "last").unwrap().id, b.id);
        let err = find_session(dir.path(), "nope").unwrap_err().to_string();
        assert!(err.contains("bbx list"), "{err}");
        let empty = tempfile::tempdir().unwrap();
        let err = find_session(empty.path(), "last").unwrap_err().to_string();
        assert!(err.contains("bbx start"), "{err}");
    }
}

#[cfg(test)]
mod prop_tests {
    //! Property tests, see docs/testing-properties.md.
    use super::*;
    use proptest::prelude::*;

    fn timestamp() -> impl Strategy<Value = Timestamp> {
        // 1970 .. ~2096, with sub-second digits finer than microseconds.
        (0i128..4_000_000_000_000_000_000).prop_map(|nanos| {
            Timestamp::from_datetime(
                OffsetDateTime::from_unix_timestamp_nanos(nanos)
                    .unwrap_or(OffsetDateTime::UNIX_EPOCH),
            )
        })
    }

    fn text() -> impl Strategy<Value = String> {
        prop_oneof![".{0,16}", "[a-zñé€😀 \\\\\"\n\t;]{0,12}"]
    }

    fn file_change() -> impl Strategy<Value = FileChange> {
        (
            text(),
            prop::sample::select(vec![Change::Created, Change::Modified, Change::Deleted]),
            prop::option::of(any::<u64>()),
            prop::option::of(any::<u64>()),
            prop::option::of(text()),
            prop::option::of(prop::sample::select(vec![
                Skip::Binary,
                Skip::TooLarge,
                Skip::Unreadable,
                Skip::Sensitive,
                Skip::Deleted,
                Skip::NotAFile,
            ])),
        )
            .prop_map(|(path, change, sb, sa, diff, skipped)| FileChange {
                path,
                change,
                size_before: sb,
                size_after: sa,
                lines_added: sb,
                lines_removed: sa,
                diff,
                skipped,
            })
    }

    fn kind() -> impl Strategy<Value = EventKind> {
        prop_oneof![
            (text(), text(), text(), text()).prop_map(|(title, shell, cwd, bbx_version)| {
                EventKind::SessionStart {
                    title,
                    shell,
                    cwd,
                    bbx_version,
                }
            }),
            (text(), text(), timestamp(), any::<u64>()).prop_map(
                |(cmd, cwd, started_at, output_offset)| EventKind::CommandStart {
                    cmd,
                    cwd,
                    started_at,
                    output_offset
                }
            ),
            (
                (any::<u64>(), text(), text(), timestamp(), timestamp()),
                prop::option::of(any::<i32>()),
                (any::<u64>(), any::<u64>()),
                prop::collection::vec(file_change(), 0..3),
            )
                .prop_map(
                    |(
                        (start_seq, cmd, cwd, started_at, ended_at),
                        exit_code,
                        (offset, len),
                        files,
                    )| {
                        EventKind::Command {
                            start_seq,
                            cmd,
                            cwd,
                            started_at,
                            ended_at,
                            exit_code,
                            output: OutputRange { offset, len },
                            files,
                        }
                    }
                ),
            text().prop_map(|text| EventKind::Note { text, by: None }),
            (text(), text(), any::<u64>()).prop_map(|(original_path, stored_as, size_bytes)| {
                EventKind::Attachment {
                    original_path,
                    stored_as,
                    size_bytes,
                    by: None,
                }
            }),
            prop::option::of(any::<i32>())
                .prop_map(|exit_code| EventKind::SessionEnd { exit_code }),
            (text(), text()).prop_map(|(detail, raw)| EventKind::MarkerError { detail, raw }),
            (
                (text(), text(), text(), text(), prop::option::of(text())),
                (text(), timestamp(), prop::option::of(timestamp())),
                (prop::option::of(any::<i32>()), any::<bool>(), text()),
            )
                .prop_map(
                    |(
                        (source, source_session, source_id, cmd, description),
                        (cwd, started_at, ended_at),
                        (exit_code, background, output_text),
                    )| EventKind::AssistantCommand(Box::new(
                        AssistantCommand {
                            source,
                            source_session,
                            source_id,
                            cmd,
                            description,
                            cwd,
                            started_at,
                            ended_at,
                            exit_code,
                            background,
                            output_text,
                        }
                    ))
                ),
        ]
    }

    /// Writes `kinds` through the real EventLog and returns the file's bytes.
    fn write_log(kinds: &[(Timestamp, EventKind)]) -> Vec<u8> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        let mut log = EventLog::create(&path).unwrap();
        for (ts, kind) in kinds {
            log.append_at(*ts, kind.clone()).unwrap();
        }
        fs::read(path).unwrap()
    }

    #[test]
    fn cut_inside_a_multibyte_character_is_a_truncated_last_line() {
        // Found by proptest: read_to_string failed on the invalid UTF-8 that
        // a crash in the middle of "¡" leaves, instead of tolerating the line.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        let mut log = EventLog::create(&path).unwrap();
        log.append(EventKind::Note {
            text: "ok".into(),
            by: None,
        })
        .unwrap();
        log.append(EventKind::Note {
            text: "¡".into(),
            by: None,
        })
        .unwrap();
        let mut bytes = fs::read(&path).unwrap();
        let cut = bytes.iter().rposition(|&b| b == 0xc2).unwrap() + 1;
        bytes.truncate(cut);
        fs::write(&path, bytes).unwrap();
        let read = read_events(&path).unwrap();
        assert_eq!(read.events.len(), 1);
        assert!(read.truncated);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn events_round_trip_through_serde(ts in timestamp(), kind in kind(), seq in any::<u64>()) {
            let event = Event { schema_version: SCHEMA_VERSION, seq, ts, kind };
            let json = serde_json::to_string(&event).unwrap();
            prop_assert!(!json.contains('\n'));
            let back: Event = serde_json::from_str(&json).unwrap();
            prop_assert_eq!(back, event);
        }

        #[test]
        fn timestamps_keep_microsecond_precision(ts in timestamp()) {
            let json = serde_json::to_string(&ts).unwrap();
            let back: Timestamp = serde_json::from_str(&json).unwrap();
            prop_assert_eq!(back, ts);
            prop_assert_eq!(ts.datetime().nanosecond() % 1000, 0);
        }

    }

    /// Ids from a small alphabet, so prefixes, `-2` suffixes and ties with
    /// other ids are common. Sorted and unique, as `list_sessions` gives them.
    fn session_ids() -> impl Strategy<Value = Vec<SessionDir>> {
        let id = (
            prop::sample::select(vec!["20261021", "20261022"]),
            prop::sample::select(vec!["140000", "140001", "150000"]),
            prop::sample::select(vec!["a", "ab", "b"]),
            prop::sample::select(vec!["", "-2", "-3"]),
        )
            .prop_map(|(d, t, slug, n)| format!("{d}-{t}-{slug}{n}"));
        prop::collection::btree_set(id, 0..12).prop_map(|ids| {
            ids.into_iter()
                .map(|id| SessionDir {
                    path: PathBuf::from(&id),
                    id,
                })
                .collect()
        })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn session_queries_resolve_by_one_rule(
            sessions in session_ids(),
            pick in any::<prop::sample::Index>(),
            cut in 0usize..30,
        ) {
            let ids: Vec<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
            // `last` is the newest; an empty list is an error.
            match resolve_session(&sessions, "last") {
                Ok(s) => prop_assert_eq!(Some(s.id.as_str()), ids.last().copied()),
                Err(_) => prop_assert!(ids.is_empty()),
            }
            // Every full id names itself, even when it starts other ids.
            for id in &ids {
                prop_assert_eq!(&resolve_session(&sessions, id).unwrap().id, id);
            }
            // Any start of an id: the exact one, else the only one starting
            // with it, else an error that says how many matched.
            if ids.is_empty() {
                return Ok(());
            }
            let id = ids[pick.index(ids.len())];
            let query = &id[..cut.min(id.len())];
            let starting: Vec<&&str> = ids.iter().filter(|i| i.starts_with(query)).collect();
            match resolve_session(&sessions, query) {
                Ok(s) => {
                    prop_assert!(!query.is_empty());
                    prop_assert!(
                        s.id == query || (starting.len() == 1 && s.id == *starting[0]),
                        "{query:?} gave {}", s.id
                    );
                }
                Err(err) => {
                    let err = err.to_string();
                    prop_assert!(!ids.contains(&query));
                    if query.is_empty() {
                        prop_assert!(err.contains("no session"), "{err}");
                    } else {
                        prop_assert!(starting.len() > 1, "{query:?}: {err}");
                        let count = format!("matches {} sessions", starting.len());
                        prop_assert!(err.contains(&count), "{err}");
                    }
                }
            }
        }
    }

    proptest! {
        // Every cut of every case rewrites a file, so fewer cases.
        #![proptest_config(ProptestConfig::with_cases(24))]

        #[test]
        fn truncation_at_every_byte_keeps_complete_events(
            items in prop::collection::vec((timestamp(), kind()), 1..5),
        ) {
            let bytes = write_log(&items);
            let all = {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join(EVENTS_FILE);
                fs::write(&path, &bytes).unwrap();
                read_events(&path).unwrap().events
            };
            prop_assert_eq!(all.len(), items.len());
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(EVENTS_FILE);
            for cut in 0..=bytes.len() {
                fs::write(&path, &bytes[..cut]).unwrap();
                let read = read_events(&path);
                prop_assert!(read.is_ok(), "cut at {}: {:?}", cut, read.err());
                let read = read.unwrap();
                prop_assert_eq!(&read.events[..], &all[..read.events.len()]);
                // Everything terminated by a newline must have been read.
                let newlines = bytes[..cut].iter().filter(|b| **b == b'\n').count();
                prop_assert!(read.events.len() >= newlines, "cut {}", cut);
            }
        }

    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn unknown_types_and_fields_are_ignored(
            items in prop::collection::vec((timestamp(), kind()), 1..5),
            extra in "[a-z]{1,8}",
            kind_name in "[a-z_]{1,12}",
        ) {
            prop_assume!(!KNOWN_TYPES.contains(&kind_name.as_str()));
            let bytes = write_log(&items);
            let text = String::from_utf8(bytes).unwrap();
            let mut out = String::new();
            let mut unknown = 0;
            for line in text.lines() {
                let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
                let obj = value.as_object_mut().unwrap();
                if !obj.contains_key(&extra) {
                    obj.insert(format!("x_{extra}"), serde_json::json!({"nested": [1, 2]}));
                }
                out.push_str(&value.to_string());
                out.push('\n');
                // A future event type between the known ones.
                out.push_str(&format!(
                    "{{\"schema_version\":1,\"seq\":99,\"ts\":\"2026-01-01T00:00:00.000000Z\",\"type\":\"{kind_name}\",\"a\":1}}\n"
                ));
                unknown += 1;
            }
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(EVENTS_FILE);
            fs::write(&path, out).unwrap();
            let read = read_events(&path).unwrap();
            prop_assert_eq!(read.unknown, unknown);
            prop_assert!(!read.truncated);
            let kinds: Vec<&EventKind> = read.events.iter().map(|e| &e.kind).collect();
            let expected: Vec<&EventKind> = items.iter().map(|(_, k)| k).collect();
            prop_assert_eq!(kinds, expected);
        }
    }
}
