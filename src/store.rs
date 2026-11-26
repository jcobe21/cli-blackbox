//! Session storage: one directory per session, holding `meta.json`, the
//! append-only `events.jsonl` and the raw terminal stream `output.raw`.
//!
//! The formats are documented in `docs/event-schema.md` and
//! `docs/session-layout.md`; both are public contracts.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use time::format_description::well_known::Rfc3339;
use time::format_description::BorrowedFormatItem;
use time::macros::format_description;
use time::{OffsetDateTime, UtcOffset};

/// Version written into every event and into `meta.json`.
pub const SCHEMA_VERSION: u32 = 1;

pub const META_FILE: &str = "meta.json";
pub const EVENTS_FILE: &str = "events.jsonl";
pub const OUTPUT_FILE: &str = "output.raw";
/// Folder for the diffs of `bbx start --track-files` (ADR 003).
pub const DIFFS_DIR: &str = "diffs";
/// Folder for the files added with `bbx attach` (ADR 005).
pub const ATTACHMENTS_DIR: &str = "attachments";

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
        Ok(Self::from_datetime(dt))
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
    },
    Attachment {
        original_path: String,
        stored_as: String,
        size_bytes: u64,
    },
    SessionEnd {
        exit_code: Option<i32>,
    },
    MarkerError {
        detail: String,
        raw: String,
    },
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
    /// appending after it would turn it into a broken line in the middle of
    /// the file, which readers reject.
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
}

/// Reads a session's events following the compatibility rules of the schema:
/// unknown event types are skipped and an incomplete last line is tolerated.
pub fn read_events(path: &Path) -> Result<EventsRead> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let mut read = EventsRead::default();
    let mut lines = text.split('\n').enumerate().peekable();
    while let Some((index, line)) = lines.next() {
        if line.is_empty() {
            continue;
        }
        let is_last = lines.peek().is_none();
        match serde_json::from_str::<Event>(line) {
            Ok(event) => read.events.push(event),
            Err(_) if is_unknown_type(line) => read.unknown += 1,
            // No trailing newline: the writer died before finishing this line.
            Err(_) if is_last => read.truncated = true,
            Err(err) => bail!("{}:{}: invalid event: {err}", path.display(), index + 1),
        }
    }
    Ok(read)
}

fn is_unknown_type(line: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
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
        let mut file = File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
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
/// be read by humans; exact UTC times live in `meta.json`.
pub fn create_session_dir(
    sessions_dir: &Path,
    title: &str,
    local_start: OffsetDateTime,
) -> Result<SessionDir> {
    const ID_FORMAT: &[BorrowedFormatItem<'static>] =
        format_description!("[year][month][day]-[hour][minute][second]");

    fs::create_dir_all(sessions_dir)
        .with_context(|| format!("creating {}", sessions_dir.display()))?;
    let base = format!("{}-{}", local_start.format(ID_FORMAT)?, slug(title));
    // Two sessions started in the same second with the same title get -2, -3…
    for n in 1..=100 {
        let id = if n == 1 {
            base.clone()
        } else {
            format!("{base}-{n}")
        };
        let path = sessions_dir.join(&id);
        match fs::create_dir(&path) {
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

/// All session directories, oldest first (ids start with the start time).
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
    sessions.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(sessions)
}

/// The session `id` names: an id as printed by `bbx list`, or `last` for
/// the most recent one (ids start with a date, so `last` can't be one).
pub fn find_session(sessions_dir: &Path, id: &str) -> Result<SessionDir> {
    let sessions = list_sessions(sessions_dir)?;
    if id == "last" {
        sessions
            .into_iter()
            .last()
            .context("no sessions yet; `bbx start \"<title>\"` records one")
    } else {
        sessions
            .into_iter()
            .find(|s| s.id == id)
            .with_context(|| format!("no session `{id}`; `bbx list` shows the ids"))
    }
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
    fn event_log_matches_schema_example() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        let mut log = EventLog::create(&path).unwrap();
        let seq = log
            .append_at(
                ts(datetime!(2026-10-16 18:03:40.551870 UTC)),
                EventKind::Note {
                    text: "restarted the db, now tests pass".into(),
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

    #[test]
    fn read_events_rejects_corruption_in_the_middle() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        fs::write(&path, "not json\n{}\n").unwrap();
        let err = read_events(&path).unwrap_err().to_string();
        assert!(err.contains(":1: invalid event"), "{err}");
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
        let seq = log.append(EventKind::Note { text: "b".into() }).unwrap();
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
        live.append(EventKind::Note { text: "a".into() }).unwrap();
        let err = EventLog::open_existing(&path).unwrap_err().to_string();
        assert!(err.contains("still being recorded"), "{err}");
        drop(live);
        let mut later = EventLog::open_existing(&path).unwrap();
        assert_eq!(
            later.append(EventKind::Note { text: "b".into() }).unwrap(),
            1
        );
    }

    #[test]
    fn open_existing_starts_an_empty_log_at_zero() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        fs::write(&path, "").unwrap();
        let mut log = EventLog::open_existing(&path).unwrap();
        assert_eq!(log.append(EventKind::Note { text: "a".into() }).unwrap(), 0);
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
