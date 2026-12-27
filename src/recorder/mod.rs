//! `bbx start`: runs the user's shell inside a PTY, shows its output as if
//! nothing were in between, and records everything into a session directory.
//!
//! Threads:
//! - input: stdin → PTY (keystrokes, untouched);
//! - reader: PTY → channel (blocking reads);
//! - signals: SIGWINCH resizes the PTY; SIGTERM/SIGHUP end the shell cleanly;
//! - ipc: answers `bbx note` / `bbx attach` on a Unix socket (ADR 005);
//! - main: channel → screen + `output.raw` + events, until the shell exits.
//!
//! The reader and ipc threads feed the same channel, so the main loop is
//! the only writer of `events.jsonl` and notes land in order with the
//! commands around them.

mod hooks;
mod terminal;
mod watch;

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty};
use signal_hook::consts::{SIGHUP, SIGTERM, SIGWINCH};
use signal_hook::iterator::Signals;
use time::OffsetDateTime;

use self::hooks::ShellKind;
use crate::annotate;
use crate::ipc::{self, Response};
use crate::parser::{Marker, MarkerScanner, Piece, Tracker};
use crate::store::{self, EventKind, EventLog, Meta, SessionDir, Timestamp, SCHEMA_VERSION};

/// Set inside a recorded shell to the session id. Used to refuse nested
/// recordings, and available to prompts that want to show "recording".
pub const SESSION_ENV: &str = "BBX_SESSION_ID";

/// How often the main loop checks whether the shell has exited.
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// After the shell exits, how long to wait for the last output. Background
/// jobs that outlive the shell can keep the PTY open forever, so we don't
/// wait for end-of-file.
const DRAIN_TIMEOUT: Duration = Duration::from_millis(200);
/// How long the socket thread waits for the main loop to write a note.
/// Shorter than the client's own wait, so the client hears why.
const ANNOTATION_TIMEOUT: Duration = Duration::from_secs(5);
/// How often the end-of-session drain checks whether the socket thread is
/// done.
const DRAIN_POLL: Duration = Duration::from_millis(20);

/// What the main loop is fed.
enum Input {
    /// Bytes from the shell's terminal.
    Output(Vec<u8>),
    /// A note or attachment from the socket, ready to be logged.
    Annotation(Annotation),
}

/// An event from `bbx note` / `bbx attach` and where to send its `seq`
/// (or why it couldn't be written).
struct Annotation {
    kind: EventKind,
    reply: Sender<Result<u64, String>>,
}

/// Records an interactive session titled `title`; with `track_files`, also
/// the files its commands change (ADR 003); with `share_days`, shares it
/// with AI agents for that many days (`bbx context`, ADR 011). Returns the
/// shell's exit code, which `bbx` then exits with.
pub fn start(title: &str, track_files: bool, share_days: Option<u32>) -> Result<i32> {
    if let Some(id) = std::env::var_os(SESSION_ENV) {
        bail!(
            "already recording session {}; nested recordings aren't supported",
            id.to_string_lossy()
        );
    }
    if !terminal::is_terminal() {
        bail!("`bbx start` needs an interactive terminal");
    }
    if share_days.is_some() {
        crate::context::share::require_person("`bbx start --share`")?;
    }
    let (shell, kind) = user_shell()?;
    // Must be read before any thread exists: the local time zone can't be
    // determined safely in a multi-threaded process.
    let local_start = OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc());

    let cwd = std::env::current_dir().context("reading the current directory")?;
    let sessions_dir = store::sessions_dir(&store::data_dir()?);
    let session = store::create_session_dir(&sessions_dir, title, local_start)?;
    let mut meta = Meta {
        schema_version: SCHEMA_VERSION,
        title: title.to_string(),
        host: rustix::system::uname()
            .nodename()
            .to_string_lossy()
            .into_owned(),
        user: user_name(),
        shell: shell.to_string_lossy().into_owned(),
        cwd: cwd.to_string_lossy().into_owned(),
        started_at: Timestamp::from_datetime(local_start),
        ended_at: None,
        track_files,
    };
    meta.write(&session.path)?;
    if let Some(days) = share_days {
        crate::context::share::share(&session, days, Timestamp::from_datetime(local_start))?;
    }
    let mut log = EventLog::create(&session.path.join(store::EVENTS_FILE))?;
    let raw_path = session.path.join(store::OUTPUT_FILE);
    let raw = OpenOptions::new()
        .append(true)
        .create_new(true)
        .mode(store::PRIVATE_FILE_MODE)
        .open(&raw_path)
        .with_context(|| format!("creating {}", raw_path.display()))?;
    log.append(EventKind::SessionStart {
        title: title.to_string(),
        shell: meta.shell.clone(),
        cwd: meta.cwd.clone(),
        bbx_version: env!("CARGO_PKG_VERSION").to_string(),
    })?;

    let nonce = hooks::new_nonce()?;
    let init = hooks::ShellInit::create(kind, &nonce, track_files)?;
    let files = if track_files {
        Some(watch::FileWatch::spawn(
            session.path.clone(),
            init.ack_path(),
        )?)
    } else {
        None
    };

    let (inputs, received) = mpsc::channel();
    // Recording works without it; only notes and attachments are lost.
    let mut ipc = match start_ipc(&session, inputs.clone()) {
        Ok(server) => Some(server),
        Err(err) => {
            say!("bbx: warning: `bbx note` and `bbx attach` won't work in this session: {err:#}");
            None
        }
    };

    let pair = native_pty_system()
        .openpty(terminal::size().unwrap_or_default())
        .context("opening a pseudo-terminal")?;
    let mut cmd = CommandBuilder::new(&shell);
    init.apply(&mut cmd);
    cmd.cwd(&cwd);
    cmd.env(SESSION_ENV, &session.id);
    match &ipc {
        Some(server) => cmd.env(ipc::SOCKET_ENV, server.path()),
        None => cmd.env_remove(ipc::SOCKET_ENV),
    }
    let mut child = pair
        .slave
        .spawn_command(cmd)
        .with_context(|| format!("starting {}", shell.display()))?;
    // Our copy of the slave side must go, or we'd never see end-of-file.
    drop(pair.slave);
    let reader = pair.master.try_clone_reader()?;
    let writer = pair.master.take_writer()?;

    say!(
        "bbx: recording \"{title}\" (session {}). Type `exit` to stop.",
        session.id
    );
    if let Some(days) = share_days {
        say!(
            "bbx: shared with AI agents for {} (`bbx context`); `bbx unshare {}` stops it.",
            if days == 1 {
                "1 day".to_string()
            } else {
                format!("{days} days")
            },
            session.id
        );
    }
    if track_files {
        say!("bbx: also saving changes to files named in your commands (--track-files).");
    }
    let raw_mode = terminal::RawMode::enable()?;

    let signals =
        Signals::new([SIGWINCH, SIGTERM, SIGHUP]).context("installing signal handlers")?;
    let signals_handle = signals.handle();
    let signal_thread = {
        let master = pair.master;
        let killer = child.clone_killer();
        thread::spawn(move || handle_signals(signals, master, killer))
    };
    thread::spawn(move || forward_input(writer));
    spawn_reader(reader, inputs);

    let mut recording = Recording {
        scanner: MarkerScanner::new(&nonce),
        tracker: match kind {
            ShellKind::Bash => Tracker::new(),
            ShellKind::Zsh => Tracker::for_zsh(),
        },
        log,
        raw,
        screen: io::stdout(),
        files,
        first_error: None,
    };
    let status = recording.pump(&received, &mut *child)?;
    recording.finish();
    // Stop taking notes before `session_end`, then write the ones already
    // on their way, so none comes after it.
    if let Some(server) = &mut ipc {
        server.stop();
    }
    recording.drain_annotations(&received, ipc.as_ref());
    drop(ipc);

    signals_handle.close();
    let _ = signal_thread.join();
    drop(raw_mode);
    drop(init);

    // A shell killed by a signal has no exit code.
    let exit_code = match status.signal() {
        Some(_) => None,
        None => i32::try_from(status.exit_code()).ok(),
    };
    recording.record(|log| log.append(EventKind::SessionEnd { exit_code }));
    meta.ended_at = Some(Timestamp::now());
    if let Err(err) = meta.write(&session.path) {
        recording.first_error.get_or_insert(err);
    }

    if let Some(reason) = recording.files.as_ref().and_then(|f| f.stopped()) {
        say!("bbx: warning: {reason}");
    }
    match recording.first_error {
        None => say!("bbx: session saved to {}", session.path.display()),
        Some(err) => say!(
            "bbx: warning: the recording in {} may be incomplete: {err:#}",
            session.path.display()
        ),
    }
    Ok(exit_code.unwrap_or(1))
}

/// Everything the main loop writes to.
struct Recording {
    scanner: MarkerScanner,
    tracker: Tracker,
    log: EventLog,
    raw: File,
    screen: io::Stdout,
    /// File tracking, with `--track-files`.
    files: Option<watch::FileWatch>,
    /// A failing disk must not break the user's shell: we keep going, show
    /// the output, and report the first recording error at the end.
    first_error: Option<anyhow::Error>,
}

impl Recording {
    /// Moves output from the PTY to the screen and the session until the
    /// shell exits; returns its exit status.
    fn pump(
        &mut self,
        inputs: &Receiver<Input>,
        child: &mut dyn portable_pty::Child,
    ) -> Result<portable_pty::ExitStatus> {
        loop {
            match inputs.recv_timeout(POLL_INTERVAL) {
                Ok(input) => self.handle_input(input),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    if child.try_wait()?.is_some() {
                        break;
                    }
                }
            }
        }
        // The shell is gone (or the PTY closed): collect what's left.
        while let Ok(input) = inputs.recv_timeout(DRAIN_TIMEOUT) {
            self.handle_input(input);
        }
        child.wait().context("waiting for the shell to exit")
    }

    fn handle_input(&mut self, input: Input) {
        match input {
            Input::Output(chunk) => self.handle_chunk(&chunk),
            Input::Annotation(annotation) => self.annotate(annotation),
        }
    }

    /// Writes a note or attachment event and tells the socket thread how
    /// it went.
    fn annotate(&mut self, annotation: Annotation) {
        let result = self.log.append(annotation.kind);
        let reply = match &result {
            Ok(seq) => Ok(*seq),
            Err(err) => Err(format!("couldn't write to events.jsonl: {err:#}")),
        };
        // The client may have given up waiting; the event is written anyway.
        let _ = annotation.reply.send(reply);
        self.note_error(result.map(drop));
    }

    /// Writes the notes that arrived after the shell exited, and waits (at
    /// most [`ANNOTATION_TIMEOUT`]) for one the stopped `server` is still
    /// handling, e.g. a file being copied. Late output (from background
    /// jobs) is dropped, as it was before notes existed.
    fn drain_annotations(&mut self, inputs: &Receiver<Input>, server: Option<&ipc::Server>) {
        let deadline = Instant::now() + ANNOTATION_TIMEOUT;
        while Instant::now() < deadline {
            // Checked before waiting: a finished server has already sent
            // everything it will send.
            let serving = server.is_some_and(|s| !s.is_finished());
            match inputs.recv_timeout(DRAIN_POLL) {
                Ok(Input::Annotation(annotation)) => self.annotate(annotation),
                Ok(Input::Output(_)) => {}
                Err(RecvTimeoutError::Timeout) if serving => {}
                Err(_) => break,
            }
        }
    }

    fn handle_chunk(&mut self, chunk: &[u8]) {
        let mut pieces = Vec::new();
        self.scanner.feed(chunk, &mut pieces);
        self.handle_pieces(pieces);
    }

    fn finish(&mut self) {
        let mut pieces = Vec::new();
        self.scanner.finish(&mut pieces);
        self.handle_pieces(pieces);
    }

    fn handle_pieces(&mut self, pieces: Vec<Piece>) {
        for piece in pieces {
            match piece {
                Piece::Output(bytes) => {
                    // The screen comes first: the user must never wait for
                    // the disk. Errors here mean the terminal went away
                    // (e.g. SSH dropped); recording continues regardless.
                    let _ = self.screen.write_all(&bytes);
                    let _ = self.screen.flush();
                    let result = self.raw.write_all(&bytes).context("writing output.raw");
                    self.note_error(result);
                    self.tracker.output(&bytes);
                }
                Piece::Marker(marker) => self.handle_marker(marker),
                Piece::Error { detail, raw } => {
                    if let Some(watch) = &mut self.files {
                        watch.answer();
                    }
                    let result = self
                        .tracker
                        .error(detail, &raw, Timestamp::now(), &mut self.log);
                    self.note_error(result);
                }
            }
        }
    }

    fn handle_marker(&mut self, marker: Marker) {
        let mut files = Vec::new();
        if let Some(watch) = &mut self.files {
            match &marker {
                // The shell waits for this before running the command.
                Marker::CommandStart { cmd, cwd } => watch.command_started(cmd, cwd),
                Marker::CommandEnd { .. } => {
                    if let Some(seq) = self.tracker.open_seq() {
                        match watch.command_finished(seq) {
                            Ok(found) => files = found,
                            Err(err) => {
                                self.first_error.get_or_insert(err);
                            }
                        }
                    }
                }
            }
        }
        let result = self
            .tracker
            .marker(marker, Timestamp::now(), files, &mut self.log);
        self.note_error(result);
    }

    fn record(&mut self, write: impl FnOnce(&mut EventLog) -> Result<u64>) {
        let result = write(&mut self.log).map(drop);
        self.note_error(result);
    }

    fn note_error(&mut self, result: Result<()>) {
        if let Err(err) = result {
            self.first_error.get_or_insert(err);
        }
    }
}

/// Reads the PTY on its own thread, so the main loop can notice the shell
/// exiting even while no output arrives.
fn spawn_reader(mut reader: Box<dyn Read + Send>, tx: Sender<Input>) {
    thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        loop {
            match reader.read(&mut buf) {
                // EOF, or EIO once the shell's side of the PTY is closed.
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(Input::Output(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
}

/// Opens the socket `bbx note` / `bbx attach` talk to. Requests are checked
/// and files copied on the socket's thread; only the finished event goes
/// to the main loop, so it is logged in order with the commands and the
/// terminal never waits for a file copy.
fn start_ipc(session: &SessionDir, inputs: Sender<Input>) -> Result<ipc::Server> {
    let session_dir = session.path.clone();
    ipc::Server::start(ipc::socket_path(&session.id), move |request| {
        let (kind, copy) = match annotate::prepare(request, &session_dir) {
            Ok(prepared) => prepared,
            Err(err) => {
                return Response::Error {
                    message: format!("{err:#}"),
                }
            }
        };
        let stored_as = match &kind {
            EventKind::Attachment { stored_as, .. } => Some(stored_as.clone()),
            _ => None,
        };
        // A copy whose event was never written is removed again.
        let undo = |message: String| {
            if let Some(copy) = &copy {
                let _ = std::fs::remove_file(copy);
            }
            Response::Error { message }
        };
        let (reply, answer) = mpsc::channel();
        if inputs
            .send(Input::Annotation(Annotation { kind, reply }))
            .is_err()
        {
            return undo("the session is ending".into());
        }
        match answer.recv_timeout(ANNOTATION_TIMEOUT) {
            Ok(Ok(seq)) => Response::Ok { seq, stored_as },
            Ok(Err(message)) => undo(message),
            Err(RecvTimeoutError::Disconnected) => {
                undo("the session ended before this could be recorded".into())
            }
            // Still queued: it may yet be written, so the copy stays.
            Err(RecvTimeoutError::Timeout) => Response::Error {
                message: format!(
                    "the recorder didn't confirm within {} s; check the session later",
                    ANNOTATION_TIMEOUT.as_secs()
                ),
            },
        }
    })
}

/// Copies keystrokes to the shell. Ends when stdin closes, which (through
/// the PTY writer's drop) sends end-of-file to the shell.
fn forward_input(mut writer: Box<dyn Write + Send>) {
    let mut stdin = io::stdin().lock();
    let mut buf = [0u8; 4096];
    loop {
        match stdin.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if writer
                    .write_all(&buf[..n])
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn handle_signals(
    mut signals: Signals,
    master: Box<dyn MasterPty + Send>,
    mut killer: Box<dyn ChildKiller + Send + Sync>,
) {
    for signal in signals.forever() {
        match signal {
            SIGWINCH => {
                if let Some(size) = terminal::size() {
                    let _ = master.resize(size);
                }
            }
            // Asked to stop (or the terminal hung up): hang up the shell like
            // a closing terminal would, so the session still ends cleanly
            // and the terminal gets restored.
            _ => {
                let _ = killer.kill();
            }
        }
    }
}

/// The shell to record: `$SHELL` (bash if it isn't set), which must be
/// one bbx has hooks for. Its real path ends up in `meta.json`.
fn user_shell() -> Result<(PathBuf, ShellKind)> {
    choose_shell(std::env::var_os("SHELL"))
}

fn choose_shell(shell: Option<OsString>) -> Result<(PathBuf, ShellKind)> {
    let shell = shell
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/bin/bash"));
    match ShellKind::of(&shell) {
        Some(kind) => Ok((shell, kind)),
        None => bail!(
            "bbx can record bash and zsh, but $SHELL is {}. To record one of them, run e.g.: SHELL=$(command -v zsh) bbx start ...",
            shell.display()
        ),
    }
}

fn user_name() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| rustix::process::getuid().as_raw().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_comes_from_shell_variable_or_defaults_to_bash() {
        let chosen = |s: Option<&str>| choose_shell(s.map(OsString::from)).unwrap();
        let bash = (PathBuf::from("/bin/bash"), ShellKind::Bash);
        assert_eq!(chosen(None), bash);
        assert_eq!(chosen(Some("")), bash);
        assert_eq!(
            chosen(Some("/usr/local/bin/bash")),
            (PathBuf::from("/usr/local/bin/bash"), ShellKind::Bash)
        );
        assert_eq!(
            chosen(Some("/opt/homebrew/bin/zsh")),
            (PathBuf::from("/opt/homebrew/bin/zsh"), ShellKind::Zsh)
        );
    }

    #[test]
    fn other_shells_are_refused_with_a_hint() {
        let err = choose_shell(Some("/usr/bin/fish".into())).unwrap_err();
        let msg = format!("{err:#}");
        assert!(msg.contains("bash and zsh"), "{msg}");
        assert!(msg.contains("/usr/bin/fish"), "{msg}");
        assert!(msg.contains("SHELL=$(command -v zsh) bbx start"), "{msg}");
    }
}
