//! Which sessions AI agents may read with `bbx context` (ADR 011).
//!
//! Nothing is shared by default. The user shares one session at a time, from
//! their own terminal, for a number of days; `shared.json` in the session
//! folder records it. This keeps an agent (or an instruction hidden in some
//! recorded output) from browsing the user's whole history through bbx. It
//! is not a lock: an agent running as the user can read the raw files.

use std::fs::{self, OpenOptions};
use std::io::{self, IsTerminal, Write};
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

/// The share status of the session in `dir` at `now`. A `shared.json` bbx
/// can't read counts as not shared: when in doubt, don't hand data out.
pub fn status(dir: &Path, now: Timestamp) -> Status {
    let Ok(text) = fs::read_to_string(dir.join(SHARE_FILE)) else {
        return Status::NotShared;
    };
    match serde_json::from_str::<Share>(&text) {
        Ok(share) if share.expires_at.datetime() > now.datetime() => Status::Shared(share),
        Ok(share) => Status::Expired(share),
        Err(_) => Status::NotShared,
    }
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
