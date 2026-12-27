//! Which sessions AI agents may read with `bbx context` (ADR 011).
//!
//! Nothing is shared by default. The user shares one session at a time, from
//! their own terminal, for a number of days; `shared.json` in the session
//! folder records it. This keeps an agent (or an instruction hidden in some
//! recorded output) from browsing the user's whole history through bbx. It
//! is not a lock: an agent running as the user can read the raw files.

use std::fs::{self, OpenOptions};
use std::io::{self, IsTerminal, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use time::Duration;

use crate::store::{SessionDir, Timestamp, PRIVATE_FILE_MODE};

/// The file that marks a session as shared, in its folder.
pub const SHARE_FILE: &str = "shared.json";
/// How long a share lasts unless `--days` says otherwise.
pub const DEFAULT_DAYS: u32 = 7;
/// Longest share `--days` accepts.
pub const MAX_DAYS: u32 = 365;

/// The content of `shared.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    pub shared_at: Timestamp,
    pub expires_at: Timestamp,
}

/// Whether agents may read a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Shared(Share),
    /// Was shared, but the share ran out.
    Expired(Share),
    NotShared,
}

/// Largest `shared.json` read; bbx writes about 100 bytes.
const MAX_SHARE_BYTES: u64 = 4096;
/// How far ahead of this machine's clock `shared_at` may be, for a session
/// shared on a machine whose clock was a little off.
const CLOCK_SLACK: Duration = Duration::days(1);

/// The share status of the session in `dir` at `now`. A `shared.json` bbx
/// can't read, or that bbx can't have written, counts as not shared: when in
/// doubt, don't hand data out. That covers a symlink, a pipe (which would
/// block), a huge file, a share made in the future and one longer than
/// [`MAX_DAYS`].
pub fn status(dir: &Path, now: Timestamp) -> Status {
    let Some(text) = read_small_file(&dir.join(SHARE_FILE)) else {
        return Status::NotShared;
    };
    let Ok(share) = serde_json::from_str::<Share>(&text) else {
        return Status::NotShared;
    };
    let (from, until) = (share.shared_at.datetime(), share.expires_at.datetime());
    let possible = from <= now.datetime() + CLOCK_SLACK
        && until > from
        && until - from <= Duration::days(i64::from(MAX_DAYS));
    if !possible {
        Status::NotShared
    } else if until > now.datetime() {
        Status::Shared(share)
    } else {
        Status::Expired(share)
    }
}

/// The text of the regular file at `path`, if it is one, not a symlink and
/// at most [`MAX_SHARE_BYTES`] long.
fn read_small_file(path: &Path) -> Option<String> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)
        .ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_SHARE_BYTES {
        return None;
    }
    let mut text = String::new();
    file.take(MAX_SHARE_BYTES).read_to_string(&mut text).ok()?;
    Some(text)
}

/// Refuses unless a person is at a terminal: stdin and stderr are terminals
/// and no AI agent is detected ([`crate::agent`]). Sharing is the user's
/// decision; an agent's shell tool has no terminal, or says who it is.
pub fn require_person(action: &str) -> Result<()> {
    let terminal = io::stdin().is_terminal() && io::stderr().is_terminal();
    check_person(action, terminal, crate::agent::detect().as_deref())
}

/// [`require_person`] with its facts passed in, for tests.
fn check_person(action: &str, terminal: bool, agent: Option<&str>) -> Result<()> {
    if let Some(agent) = agent {
        bail!(
            "{action} is for the user to decide, and this looks like an AI agent's shell \
             ({}). Run it yourself, in your own terminal.",
            crate::agent::display_name(agent)
        );
    }
    if !terminal {
        bail!("{action} must be run by you, in a terminal (it refuses scripts and pipes)");
    }
    Ok(())
}

/// Marks `session` as shared from `now` for `days` days, replacing an
/// earlier share. Written atomically, private like the session's raw files.
pub fn share(session: &SessionDir, days: u32, now: Timestamp) -> Result<Share> {
    let share = Share {
        shared_at: now,
        expires_at: Timestamp::from_datetime(now.datetime() + Duration::days(i64::from(days))),
    };
    let path = session.path.join(SHARE_FILE);
    let tmp = session.path.join(format!("{SHARE_FILE}.tmp"));
    let mut json = serde_json::to_string_pretty(&share).context("serializing the share")?;
    json.push('\n');
    let _ = fs::remove_file(&tmp);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_FILE_MODE)
        .open(&tmp)
        .with_context(|| format!("creating {}", tmp.display()))?;
    file.write_all(json.as_bytes())?;
    file.sync_all()?;
    fs::rename(&tmp, &path).with_context(|| format!("writing {}", path.display()))?;
    Ok(share)
}

/// `2027-01-03 11:00`: when a share ends, in local time, for messages.
pub fn local_time(ts: Timestamp, local: time::UtcOffset) -> String {
    const FORMAT: &[time::format_description::BorrowedFormatItem<'static>] =
        time::macros::format_description!("[year]-[month]-[day] [hour]:[minute]");
    // Formatting a valid date with a fixed description can't fail.
    ts.at_offset(local).format(FORMAT).unwrap_or_default()
}

/// Stops sharing `session`. Returns whether it was shared (expired or not).
pub fn unshare(session: &SessionDir) -> Result<bool> {
    let path = session.path.join(SHARE_FILE);
    match fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err).with_context(|| format!("removing {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn at(dt: time::OffsetDateTime) -> Timestamp {
        Timestamp::from_datetime(dt)
    }

    fn session(dir: &Path) -> SessionDir {
        SessionDir {
            id: "20261227-100000-x".into(),
            path: dir.to_path_buf(),
        }
    }

    #[test]
    fn a_share_lasts_its_days_and_can_be_removed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let s = session(dir.path());
        let now = at(datetime!(2026-12-27 10:00 UTC));
        assert_eq!(status(dir.path(), now), Status::NotShared);

        let share = share(&s, 7, now).unwrap();
        assert_eq!(share.expires_at, at(datetime!(2027-01-03 10:00 UTC)));
        let mode = fs::metadata(dir.path().join(SHARE_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(status(dir.path(), now), Status::Shared(share.clone()));
        let later = at(datetime!(2027-01-03 10:00 UTC));
        assert_eq!(status(dir.path(), later), Status::Expired(share));

        assert!(unshare(&s).unwrap());
        assert!(!unshare(&s).unwrap());
        assert_eq!(status(dir.path(), now), Status::NotShared);
    }

    #[test]
    fn an_unreadable_share_is_no_share() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(SHARE_FILE), "{not json").unwrap();
        let now = at(datetime!(2026-12-27 10:00 UTC));
        assert_eq!(status(dir.path(), now), Status::NotShared);
    }

    /// A `shared.json` bbx can't have written doesn't share anything, and
    /// none of them can hang or flood `bbx context`.
    #[test]
    fn a_share_bbx_could_not_have_written_is_no_share() {
        let now = at(datetime!(2026-12-27 10:00 UTC));
        let write = |shared: &str, expires: &str| {
            let dir = tempfile::tempdir().unwrap();
            let json = format!(r#"{{"shared_at":"{shared}","expires_at":"{expires}"}}"#);
            fs::write(dir.path().join(SHARE_FILE), json).unwrap();
            status(dir.path(), now)
        };
        // As bbx writes it: shared.
        assert!(matches!(
            write("2026-12-27T09:00:00.000000Z", "2027-01-03T09:00:00.000000Z"),
            Status::Shared(_)
        ));
        // Longer than MAX_DAYS, made in the future, or ending before it began.
        for (shared, expires) in [
            ("2026-12-27T09:00:00.000000Z", "9999-01-01T00:00:00.000000Z"),
            ("2027-06-01T00:00:00.000000Z", "2027-06-08T00:00:00.000000Z"),
            ("2026-12-27T09:00:00.000000Z", "2026-12-20T09:00:00.000000Z"),
        ] {
            assert_eq!(
                write(shared, expires),
                Status::NotShared,
                "{shared} {expires}"
            );
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SHARE_FILE);
        // A symlink to a real share elsewhere.
        let real = dir.path().join("elsewhere.json");
        share(&session(dir.path()), 7, now).unwrap();
        fs::rename(&path, &real).unwrap();
        std::os::unix::fs::symlink(&real, &path).unwrap();
        assert_eq!(status(dir.path(), now), Status::NotShared);
        fs::remove_file(&path).unwrap();
        // A pipe: must not block.
        crate::sys::make_fifo(&path).unwrap();
        assert_eq!(status(dir.path(), now), Status::NotShared);
        fs::remove_file(&path).unwrap();
        // A folder, and a file far bigger than any share.
        fs::create_dir(&path).unwrap();
        assert_eq!(status(dir.path(), now), Status::NotShared);
        fs::remove_dir(&path).unwrap();
        fs::write(&path, " ".repeat(10_000)).unwrap();
        assert_eq!(status(dir.path(), now), Status::NotShared);
    }

    #[test]
    fn only_a_person_at_a_terminal_may_share() {
        assert!(check_person("sharing", true, None).is_ok());
        let err = check_person("sharing", false, None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("in a terminal"), "{err}");
        let err = check_person("sharing", true, Some("claude-code"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("AI agent's shell (Claude Code)"), "{err}");
    }
}
