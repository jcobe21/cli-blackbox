//! Runs file tracking (ADR 003) on its own thread, and tells the shell
//! hooks when the "before" copy of a command's files has been taken. A slow
//! or hung filesystem (a stuck network mount, say) can then delay a command
//! by at most [`TIMEOUT`] once, and never freeze the terminal.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};

use crate::files::{self, Snapshot};
use crate::store::{FileChange, DIFFS_DIR, PRIVATE_FILE_MODE};

/// How long a command's start or end may wait for its file check. Past
/// this, tracking is switched off for the rest of the session.
const TIMEOUT: Duration = Duration::from_secs(1);

enum Job {
    /// A command is starting: remember what its files look like now.
    Before { paths: Vec<PathBuf> },
    /// The command whose `command_start` has this `seq` finished.
    After { seq: u64 },
}

/// Answers from the thread, one per job, in order.
enum Done {
    Before,
    After {
        seq: u64,
        result: Result<Vec<FileChange>>,
    },
}

/// The recorder's handle on the file-tracking thread.
pub struct FileWatch {
    jobs: Sender<Job>,
    done: Receiver<Done>,
    /// The pipe the hooks wait on after each start marker.
    ack: Option<File>,
    home: Option<PathBuf>,
    /// The running command's files were snapshotted.
    watching: bool,
    /// Why tracking was switched off, if it was.
    stopped: Option<String>,
}

impl FileWatch {
    /// Starts the thread. `ack` is the pipe created with the rcfile.
    pub fn spawn(session_dir: PathBuf, ack: Option<&Path>) -> Result<Self> {
        let ack = ack
            .map(|path| {
                // Non-blocking: if the hooks ever stop reading, answers are
                // dropped instead of blocking the recorder.
                OpenOptions::new()
                    .read(true)
                    .write(true)
                    .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
                    .open(path)
                    .with_context(|| format!("opening {}", path.display()))
            })
            .transpose()?;
        let (jobs, job_rx) = mpsc::channel();
        let (done_tx, done) = mpsc::channel();
        thread::spawn(move || run(&job_rx, &done_tx, &session_dir));
        Ok(Self {
            jobs,
            done,
            ack,
            home: std::env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(PathBuf::from),
            watching: false,
            stopped: None,
        })
    }

    /// Takes the "before" snapshot of the files `cmd` names, then lets the
    /// shell run it. Waits at most [`TIMEOUT`].
    pub fn command_started(&mut self, cmd: &str, cwd: &str) {
        self.watching = false;
        if self.stopped.is_none() {
            let paths = files::candidates(cmd, Path::new(cwd), self.home.as_deref());
            if !paths.is_empty() {
                self.watching = self.request(Job::Before { paths }).is_some();
            }
        }
        self.answer();
    }

    /// Compares the files of the command that just ended (`seq` of its
    /// `command_start`) and returns the ones it changed. Waits at most
    /// [`TIMEOUT`].
    pub fn command_finished(&mut self, seq: u64) -> Result<Vec<FileChange>> {
        if !std::mem::take(&mut self.watching) || self.stopped.is_some() {
            return Ok(Vec::new());
        }
        match self.request(Job::After { seq }) {
            Some(Done::After { seq: s, result }) if s == seq => result,
            Some(_) => {
                self.stop("file tracking got out of step and was switched off");
                Ok(Vec::new())
            }
            None => Ok(Vec::new()),
        }
    }

    /// Lets the shell go on. Also used for a start marker bbx couldn't
    /// parse, so the hooks never wait for an answer that won't come.
    pub fn answer(&mut self) {
        if let Some(ack) = &mut self.ack {
            // Fails only if the pipe is full, i.e. nobody is waiting.
            let _ = ack.write_all(b"\n");
        }
    }

    /// Why tracking was switched off during the session, if it was.
    pub fn stopped(&self) -> Option<&str> {
        self.stopped.as_deref()
    }

    fn request(&mut self, job: Job) -> Option<Done> {
        if self.jobs.send(job).is_err() {
            self.stop("the file-tracking thread stopped unexpectedly");
            return None;
        }
        match self.done.recv_timeout(TIMEOUT) {
            Ok(done) => Some(done),
            Err(RecvTimeoutError::Timeout) => {
                self.stop(&format!(
                    "checking files took longer than {} s (slow or stuck filesystem?), \
                     so file tracking was switched off for the rest of the session",
                    TIMEOUT.as_secs()
                ));
                None
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.stop("the file-tracking thread stopped unexpectedly");
                None
            }
        }
    }

    fn stop(&mut self, reason: &str) {
        self.watching = false;
        self.stopped.get_or_insert_with(|| reason.to_string());
    }
}

/// The thread: one "before" set at a time (the running command's files),
/// replaced by the next command's if a command never finishes.
fn run(jobs: &Receiver<Job>, done: &Sender<Done>, session_dir: &Path) {
    let mut before: Option<Vec<(PathBuf, Snapshot)>> = None;
    for job in jobs {
        match job {
            Job::Before { paths } => {
                let mut seen = HashSet::new();
                let snapshots = paths
                    .iter()
                    .filter_map(|p| files::locate(p))
                    .filter(|p| seen.insert(p.clone()))
                    .map(|p| {
                        let snapshot = Snapshot::take(&p);
                        (p, snapshot)
                    })
                    .collect();
                before = Some(snapshots);
                if done.send(Done::Before).is_err() {
                    return;
                }
            }
            Job::After { seq } => {
                let result = match before.take() {
                    Some(snapshots) => changes(seq, &snapshots, session_dir),
                    None => Ok(Vec::new()),
                };
                if done.send(Done::After { seq, result }).is_err() {
                    return;
                }
            }
        }
    }
}

/// Compares each file with its "before" snapshot and writes the diffs of
/// one command to `diffs/<seq>.diff`.
fn changes(
    seq: u64,
    snapshots: &[(PathBuf, Snapshot)],
    session_dir: &Path,
) -> Result<Vec<FileChange>> {
    let diff_name = format!("{DIFFS_DIR}/{seq}.diff");
    let mut out = Vec::new();
    let mut patch = String::new();
    for (path, before) in snapshots {
        let after = Snapshot::take(path);
        if let Some(mut found) = files::compare(path, before, &after) {
            if let Some(diff) = found.diff {
                patch.push_str(&diff);
                found.change.diff = Some(diff_name.clone());
            }
            out.push(found.change);
        }
    }
    if !patch.is_empty() {
        let dir = session_dir.join(DIFFS_DIR);
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(crate::store::PRIVATE_DIR_MODE)
            .create(&dir)
            .with_context(|| format!("creating {}", dir.display()))?;
        let path = session_dir.join(&diff_name);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(PRIVATE_FILE_MODE)
            .open(&path)
            .and_then(|mut f| f.write_all(patch.as_bytes()))
            .with_context(|| format!("writing {}", path.display()))?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Change;
    use std::fs;

    #[test]
    fn records_changes_and_writes_one_diff_per_command() {
        let session = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let cwd = fs::canonicalize(work.path()).unwrap();
        fs::write(cwd.join("a.txt"), "one\n").unwrap();
        let snapshots: Vec<_> = ["a.txt", "b.txt", "c.txt"]
            .iter()
            .map(|name| (cwd.join(name), Snapshot::take(&cwd.join(name))))
            .collect();
        fs::write(cwd.join("a.txt"), "one\ntwo\n").unwrap();
        fs::write(cwd.join("b.txt"), "new\n").unwrap();

        let found = changes(7, &snapshots, session.path()).unwrap();

        let summary: Vec<_> = found
            .iter()
            .map(|c| {
                (
                    c.path.rsplit('/').next().unwrap(),
                    c.change,
                    c.diff.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("a.txt", Change::Modified, Some("diffs/7.diff")),
                ("b.txt", Change::Created, Some("diffs/7.diff")),
            ]
        );
        let patch = fs::read_to_string(session.path().join("diffs/7.diff")).unwrap();
        assert!(patch.contains("+two") && patch.contains("+new"), "{patch}");
    }

    #[test]
    fn commands_without_files_cost_nothing() {
        let session = tempfile::tempdir().unwrap();
        let mut watch = FileWatch::spawn(session.path().to_path_buf(), None).unwrap();
        watch.command_started("ls -la", "/");
        assert!(!watch.watching);
        assert!(watch.command_finished(1).unwrap().is_empty());
        assert!(!session.path().join(DIFFS_DIR).exists());
    }
}
