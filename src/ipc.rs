//! The Unix socket through which `bbx note` and `bbx attach`, run inside a
//! recorded shell, reach the recorder (ADR 005).
//!
//! One connection carries one request and one answer, each a single line
//! of JSON:
//!
//! ```text
//! → {"v":1,"op":"note","text":"swapped cable"}
//! ← {"status":"ok","seq":12}
//! → {"v":1,"op":"attach","path":"/home/me/scope.png","force":false,"max_size":52428800}
//! ← {"status":"ok","seq":13,"stored_as":"attachments/scope.png"}
//! ← {"status":"error","message":"…"}
//! ```
//!
//! The socket sits in a folder only the user can open (`$XDG_RUNTIME_DIR/bbx`,
//! mode 0700), which is what keeps other users out.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// Set inside a recorded shell to the recorder's socket.
pub const SOCKET_ENV: &str = "BBX_SESSION_SOCKET";

/// Version of the request format, so a `bbx` upgraded in the middle of a
/// recording gets a clear answer from the older recorder.
const PROTOCOL_VERSION: u32 = 1;
/// Longest request the recorder reads. Notes are capped far lower, but JSON
/// escaping can make a note up to six times longer on the wire.
const MAX_REQUEST: u64 = 1024 * 1024;
const MAX_RESPONSE: u64 = 64 * 1024;
/// How long the recorder waits for a client to send its request, so one
/// that connects and says nothing can't hold up the next note for long.
const SERVER_IO_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest socket path, without the closing NUL: `sun_path` is 108 bytes on
/// Linux but only 104 on macOS and the BSDs.
#[cfg(target_os = "linux")]
const MAX_SOCKET_PATH: usize = 107;
#[cfg(not(target_os = "linux"))]
const MAX_SOCKET_PATH: usize = 103;
/// A socket nobody listens on is only cleaned up once it is this old: a
/// recorder starting right now may have bound it but not be listening yet.
pub const STALE_AGE: Duration = Duration::from_secs(60);

/// What `bbx note` / `bbx attach` ask the recorder for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Note {
        text: String,
        /// The AI agent that ran `bbx note`, if any ([`crate::agent`]). An
        /// older recorder ignores the field and records the note without it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
    /// The recorder copies the file itself (ADR 005), so `path` is absolute.
    Attach {
        path: PathBuf,
        force: bool,
        max_size: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
    },
}

/// The recorder's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Response {
    /// Recorded as event `seq`.
    Ok {
        seq: u64,
        /// For an attachment: where the copy is, relative to the session.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stored_as: Option<String>,
    },
    Error {
        message: String,
    },
}

#[derive(Serialize)]
struct Envelope<'a> {
    v: u32,
    #[serde(flatten)]
    request: &'a Request,
}

/// One request as sent on the wire, newline included.
pub fn encode_request(request: &Request) -> Result<String> {
    let envelope = Envelope {
        v: PROTOCOL_VERSION,
        request,
    };
    let mut line = serde_json::to_string(&envelope).context("encoding the request")?;
    line.push('\n');
    Ok(line)
}

/// Parses a request line. The error is the message sent back to the client.
pub fn decode_request(line: &str) -> Result<Request, String> {
    let value: serde_json::Value =
        serde_json::from_str(line).map_err(|err| format!("malformed request: {err}"))?;
    let version = value.get("v").and_then(serde_json::Value::as_u64);
    if version != Some(u64::from(PROTOCOL_VERSION)) {
        return Err(format!(
            "this recording was started by bbx {}, which doesn't understand this request \
             (protocol version {}); add it with `--session` after the session ends",
            env!("CARGO_PKG_VERSION"),
            version.map_or_else(|| "missing".to_string(), |v| v.to_string()),
        ));
    }
    serde_json::from_value(value).map_err(|err| {
        format!(
            "this recording (bbx {}) doesn't understand the request: {err}",
            env!("CARGO_PKG_VERSION")
        )
    })
}

// ---------------------------------------------------------------------------
// Where the socket lives
// ---------------------------------------------------------------------------

/// Where the recorder of session `id` listens. It depends only on the id
/// and the environment, so `bbx note --session` can tell from another
/// terminal whether that session is still being recorded.
pub fn socket_path(id: &str) -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from);
    socket_path_in(
        runtime.as_deref(),
        &std::env::temp_dir(),
        id,
        MAX_SOCKET_PATH,
    )
}

/// `<runtime dir>/bbx/<id>.sock`, or, when that is longer than `max_len`
/// (a socket address is small), a shorter name or folder: a fixed-size hash
/// of the id, then the temp dir, then `/tmp`. macOS has no runtime dir and
/// a long per-user temp dir (`/var/folders/…/T/`), so there it is usually
/// `<temp dir>/bbx-<uid>/<hash>.sock`.
fn socket_path_in(
    runtime_dir: Option<&Path>,
    temp_dir: &Path,
    id: &str,
    max_len: usize,
) -> PathBuf {
    let uid = rustix::process::getuid().as_raw();
    let mut dirs: Vec<PathBuf> = runtime_dir.map(|d| d.join("bbx")).into_iter().collect();
    dirs.push(temp_dir.join(format!("bbx-{uid}")));
    let last_resort = PathBuf::from(format!("/tmp/bbx-{uid}"));
    dirs.push(last_resort.clone());
    let hashed = format!("{:016x}.sock", fnv1a(id));
    let names = [format!("{id}.sock"), hashed.clone()];
    for dir in &dirs {
        for name in &names {
            let path = dir.join(name);
            if path.as_os_str().len() <= max_len {
                return path;
            }
        }
    }
    // Unreachable in practice: this is at most 41 bytes.
    last_resort.join(hashed)
}

/// FNV-1a, 64 bits: a stable hash that needs no dependency. Only used to
/// shorten a name, so collisions just mean "already in use".
fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Creates `dir` (mode 0700) if needed and makes sure only this user can
/// get into it. In a shared `/tmp` someone else could have made it first.
fn private_dir(dir: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err).with_context(|| format!("creating {}", dir.display())),
    }
    let meta = fs::symlink_metadata(dir).with_context(|| format!("checking {}", dir.display()))?;
    let uid = rustix::process::getuid().as_raw();
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        bail!(
            "{} is not a private folder (it must be a folder owned by you with mode 0700)",
            dir.display()
        );
    }
    Ok(())
}

/// True if a recorder is listening at `path`.
pub fn is_listening(path: &Path) -> bool {
    // The recorder sees the connection close without a request and moves on.
    UnixStream::connect(path).is_ok()
}

/// Removes sockets left in `dir` by recorders that were killed (`kill -9`
/// can't be caught). Each session has its own socket name, so they never
/// get in the way; this only keeps the folder tidy.
fn remove_stale(dir: &Path, older_than: Duration) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let old = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age >= older_than);
        if meta.file_type().is_socket() && old && !is_listening(&path) {
            let _ = fs::remove_file(&path);
        }
    }
}

// ---------------------------------------------------------------------------
// Recorder side
// ---------------------------------------------------------------------------

/// The recorder's listening socket. Dropping it stops taking requests and
/// removes the socket file, on a clean exit, after SIGTERM/SIGHUP (which
/// end the session normally) and while unwinding from a panic.
#[derive(Debug)]
pub struct Server {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Listens at `path` and answers each request with `handler`, one at a
    /// time, on a thread of its own, so the terminal never waits for it.
    pub fn start<H>(path: PathBuf, handler: H) -> Result<Self>
    where
        H: FnMut(Request) -> Response + Send + 'static,
    {
        let dir = path
            .parent()
            .context("the socket path has no folder")?
            .to_path_buf();
        private_dir(&dir)?;
        remove_stale(&dir, STALE_AGE);
        let listener = bind(&path)?;
        // From here on, `drop` removes the file.
        let mut server = Self {
            path,
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
        };
        // The folder already keeps others out; this is a second lock.
        fs::set_permissions(&server.path, fs::Permissions::from_mode(0o600))
            .with_context(|| format!("restricting {}", server.path.display()))?;
        let stop = Arc::clone(&server.stop);
        server.thread = Some(thread::spawn(move || serve(&listener, &stop, handler)));
        Ok(server)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stops taking new requests and removes the socket file; a request
    /// already being handled is still answered. Safe to call twice.
    pub fn stop(&mut self) {
        if self.stop.swap(true, Ordering::SeqCst) {
            return;
        }
        // Wakes the thread from `accept` so it sees `stop` and ends.
        let _ = UnixStream::connect(&self.path);
        let _ = fs::remove_file(&self.path);
    }

    /// True once the last request has been handled after [`Server::stop`],
    /// so the recorder knows no more events can come from it.
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Binds `path`, replacing a socket left there by a recorder that died.
fn bind(path: &Path) -> Result<UnixListener> {
    match UnixListener::bind(path) {
        Ok(listener) => Ok(listener),
        Err(err) if err.kind() == io::ErrorKind::AddrInUse => {
            let is_socket = fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_socket());
            if !is_socket {
                bail!("{} exists and is not a socket", path.display());
            }
            if is_listening(path) {
                bail!(
                    "another recorder is already listening on {}",
                    path.display()
                );
            }
            fs::remove_file(path)
                .with_context(|| format!("removing the stale socket {}", path.display()))?;
            UnixListener::bind(path).with_context(|| format!("listening on {}", path.display()))
        }
        Err(err) => Err(err).with_context(|| format!("listening on {}", path.display())),
    }
}

fn serve<H>(listener: &UnixListener, stop: &AtomicBool, mut handler: H)
where
    H: FnMut(Request) -> Response,
{
    for stream in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        match stream {
            Ok(stream) => serve_one(&stream, &mut handler),
            // E.g. out of file descriptors: back off instead of spinning.
            Err(_) => thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn serve_one<H>(stream: &UnixStream, handler: &mut H)
where
    H: FnMut(Request) -> Response,
{
    let _ = stream.set_read_timeout(Some(SERVER_IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SERVER_IO_TIMEOUT));
    let response = match read_line(stream, MAX_REQUEST) {
        // Closed without a request: someone checking whether we're alive.
        Ok(None) => return,
        Ok(Some(line)) => match decode_request(&line) {
            Ok(request) => handler(request),
            Err(message) => Response::Error { message },
        },
        Err(err) => Response::Error {
            message: format!("{err:#}"),
        },
    };
    // The client may have given up; nothing to do about it.
    let _ = write_response(stream, &response);
}

fn write_response(mut stream: &UnixStream, response: &Response) -> Result<()> {
    let mut line = serde_json::to_string(response).context("encoding the answer")?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    Ok(())
}

/// One line of at most `limit` bytes, without its newline; `None` if the
/// other side closed the connection without sending anything.
fn read_line(stream: &UnixStream, limit: u64) -> Result<Option<String>> {
    let mut bytes = Vec::new();
    BufReader::new(stream.take(limit))
        .read_until(b'\n', &mut bytes)
        .context("reading from the socket")?;
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.pop() != Some(b'\n') {
        if bytes.len() as u64 + 1 >= limit {
            bail!("message longer than {limit} bytes");
        }
        bail!("connection closed in the middle of a message");
    }
    String::from_utf8(bytes)
        .map(Some)
        .context("message is not valid UTF-8")
}

// ---------------------------------------------------------------------------
// Client side
// ---------------------------------------------------------------------------

/// Connects to a recorder. The raw error is returned so the caller can
/// explain `NotFound` / `ConnectionRefused` ("that recording has ended").
pub fn connect(socket: &Path) -> io::Result<UnixStream> {
    UnixStream::connect(socket)
}

/// Sends `request` and waits at most `timeout` for the answer.
pub fn exchange(stream: &UnixStream, request: &Request, timeout: Duration) -> Result<Response> {
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let mut writer = stream;
    writer
        .write_all(encode_request(request)?.as_bytes())
        .context("sending the request to the recorder")?;
    let line = match read_line(stream, MAX_RESPONSE) {
        Ok(Some(line)) => line,
        Ok(None) => bail!("the recorder closed the connection without answering"),
        Err(err)
            if err.downcast_ref::<io::Error>().is_some_and(|e| {
                matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                )
            }) =>
        {
            bail!(
                "the recorder didn't answer within {} s; it may still record this",
                timeout.as_secs()
            )
        }
        Err(err) => return Err(err.context("reading the recorder's answer")),
    };
    serde_json::from_str(&line).context("the recorder's answer is malformed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn note(text: &str) -> Request {
        Request::Note {
            text: text.into(),
            by: None,
        }
    }

    #[test]
    fn requests_have_a_stable_wire_format() {
        assert_eq!(
            encode_request(&note("swapped cable")).unwrap(),
            "{\"v\":1,\"op\":\"note\",\"text\":\"swapped cable\"}\n"
        );
        let attach = Request::Attach {
            path: "/home/me/scope.png".into(),
            force: false,
            max_size: 52_428_800,
            by: None,
        };
        let line = encode_request(&attach).unwrap();
        assert_eq!(
            line,
            "{\"v\":1,\"op\":\"attach\",\"path\":\"/home/me/scope.png\",\"force\":false,\"max_size\":52428800}\n"
        );
        assert_eq!(decode_request(line.trim_end()).unwrap(), attach);
    }

    #[test]
    fn responses_have_a_stable_wire_format() {
        let cases = [
            (
                Response::Ok {
                    seq: 12,
                    stored_as: None,
                },
                r#"{"status":"ok","seq":12}"#,
            ),
            (
                Response::Ok {
                    seq: 13,
                    stored_as: Some("attachments/scope.png".into()),
                },
                r#"{"status":"ok","seq":13,"stored_as":"attachments/scope.png"}"#,
            ),
            (
                Response::Error {
                    message: "nope".into(),
                },
                r#"{"status":"error","message":"nope"}"#,
            ),
        ];
        for (response, json) in cases {
            assert_eq!(serde_json::to_string(&response).unwrap(), json);
            assert_eq!(serde_json::from_str::<Response>(json).unwrap(), response);
        }
    }

    #[test]
    fn bad_requests_get_a_readable_error() {
        let err = decode_request("not json").unwrap_err();
        assert!(err.starts_with("malformed request"), "{err}");
        let err = decode_request(r#"{"op":"note","text":"x"}"#).unwrap_err();
        assert!(err.contains("protocol version missing"), "{err}");
        let err = decode_request(r#"{"v":2,"op":"note","text":"x"}"#).unwrap_err();
        assert!(err.contains("protocol version 2"), "{err}");
        let err = decode_request(r#"{"v":1,"op":"rewind"}"#).unwrap_err();
        assert!(err.contains("doesn't understand"), "{err}");
        // Unknown extra fields are fine, as in the event log.
        assert_eq!(
            decode_request(r#"{"v":1,"op":"note","text":"x","later":true}"#).unwrap(),
            note("x")
        );
    }

    #[test]
    fn socket_path_fits_in_a_socket_address() {
        let id = "20261019-090507-board-bring-up";
        let tmp = Path::new("/tmp");
        let at =
            |runtime: Option<&Path>, id: &str| socket_path_in(runtime, tmp, id, MAX_SOCKET_PATH);
        assert_eq!(
            at(Some(Path::new("/run/user/1000")), id),
            Path::new("/run/user/1000/bbx/20261019-090507-board-bring-up.sock")
        );
        // A long runtime dir: same folder, shorter (hashed) name.
        let long = PathBuf::from(format!("/run/{}", "d".repeat(70)));
        let path = at(Some(&long), id);
        assert_eq!(path.parent().unwrap(), long.join("bbx"));
        assert_eq!(
            path.file_name().unwrap().len(),
            "0123456789abcdef.sock".len()
        );
        assert_eq!(path, at(Some(&long), id), "stable");
        assert_ne!(path, at(Some(&long), "20261019-090507-other"));
        // Too long even for that: another folder.
        let huge = PathBuf::from(format!("/run/{}", "d".repeat(120)));
        let path = at(Some(&huge), id);
        assert!(!path.starts_with(&huge));
        assert!(path.as_os_str().len() <= MAX_SOCKET_PATH);
    }

    /// macOS: no `XDG_RUNTIME_DIR`, a long per-user `$TMPDIR` (with a
    /// trailing slash) and a 104-byte `sun_path`.
    #[test]
    fn socket_path_on_macos_uses_the_user_temp_dir() {
        const MACOS_MAX: usize = 103;
        let uid = rustix::process::getuid().as_raw();
        let tmpdir = Path::new("/var/folders/zz/zyxvpxvq6csfxvn_n0000000000000/T/");
        let dir = tmpdir.join(format!("bbx-{uid}"));
        // A short title fits as it is.
        let short = socket_path_in(None, tmpdir, "20261019-090507-build", MACOS_MAX);
        assert_eq!(short, dir.join("20261019-090507-build.sock"));
        // The longest slug (40 characters) plus a "-2" for a second session
        // in the same second: still the private temp dir, hashed name.
        let id = format!("20261019-090507-{}-2", "a".repeat(40));
        let path = socket_path_in(None, tmpdir, &id, MACOS_MAX);
        assert_eq!(path.parent().unwrap(), dir);
        assert!(path.as_os_str().len() <= MACOS_MAX, "{}", path.display());
        // A temp dir too long even for a hashed name: /tmp/bbx-<uid>.
        let deep = PathBuf::from(format!("/var/folders/{}/T", "x".repeat(90)));
        let path = socket_path_in(None, &deep, &id, MACOS_MAX);
        assert_eq!(
            path.parent().unwrap(),
            Path::new(&format!("/tmp/bbx-{uid}"))
        );
    }

    /// A server in a fresh private folder that answers notes with `seq` 7
    /// and reports what it got.
    fn echo_server(dir: &Path) -> (Server, mpsc::Receiver<Request>) {
        let (tx, rx) = mpsc::channel();
        let server = Server::start(dir.join("bbx/s.sock"), move |request| {
            let _ = tx.send(request);
            Response::Ok {
                seq: 7,
                stored_as: None,
            }
        })
        .unwrap();
        (server, rx)
    }

    fn send(socket: &Path, request: &Request) -> Response {
        let stream = connect(socket).unwrap();
        exchange(&stream, request, Duration::from_secs(5)).unwrap()
    }

    #[test]
    fn server_answers_and_cleans_up() {
        let tmp = tempfile::tempdir().unwrap();
        let (server, got) = echo_server(tmp.path());
        let path = server.path().to_path_buf();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(&path), 0o600);

        // A liveness check (connect, then close) doesn't disturb it.
        assert!(is_listening(&path));
        let answer = send(&path, &note("hello"));
        assert_eq!(
            answer,
            Response::Ok {
                seq: 7,
                stored_as: None
            }
        );
        assert_eq!(got.recv().unwrap(), note("hello"));

        drop(server);
        assert!(!path.exists());
        assert!(!is_listening(&path));
    }

    #[test]
    fn a_stopped_server_finishes_the_request_in_hand() {
        let tmp = tempfile::tempdir().unwrap();
        let (started, handling) = mpsc::channel();
        let (release, wait) = mpsc::channel::<()>();
        let mut server = Server::start(tmp.path().join("bbx/s.sock"), move |_| {
            let _ = started.send(());
            let _ = wait.recv();
            Response::Ok {
                seq: 1,
                stored_as: None,
            }
        })
        .unwrap();
        let path = server.path().to_path_buf();
        let client = thread::spawn(move || send(&path, &note("slow")));
        handling.recv().unwrap();

        server.stop();
        assert!(!server.path().exists(), "no new requests");
        assert!(!server.is_finished(), "still answering the one in hand");
        release.send(()).unwrap();
        assert!(matches!(
            client.join().unwrap(),
            Response::Ok { seq: 1, .. }
        ));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !server.is_finished() {
            assert!(std::time::Instant::now() < deadline, "serve thread hung");
            thread::sleep(Duration::from_millis(10));
        }
        server.stop();
    }

    #[test]
    fn malformed_and_oversized_requests_are_answered_with_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let (server, got) = echo_server(tmp.path());
        // `None` if the connection was reset: the server stops reading at
        // the limit, and closing with unread data resets the connection.
        let ask = |bytes: &[u8]| {
            let mut stream = connect(server.path()).unwrap();
            let _ = stream.write_all(bytes);
            let _ = stream.shutdown(std::net::Shutdown::Write);
            let mut answer = String::new();
            stream.read_to_string(&mut answer).ok()?;
            Some(serde_json::from_str::<Response>(answer.trim_end()).unwrap())
        };
        let is_error = |r: Option<Response>, what: &str| match r {
            Some(Response::Error { message }) => assert!(message.contains(what), "{message}"),
            other => panic!("{other:?}"),
        };
        is_error(ask(b"{\"v\":1}\n"), "doesn't understand");
        is_error(ask(b"{\"v\":1,\"op\":\"note\""), "closed in the middle");
        match ask(&vec![b'x'; MAX_REQUEST as usize + 10]) {
            None => {}
            answer => is_error(answer, "longer than"),
        }
        assert!(got.try_recv().is_err(), "the handler never saw them");
        assert!(matches!(
            send(server.path(), &note("ok")),
            Response::Ok { .. }
        ));
    }

    #[test]
    fn a_stale_socket_is_replaced_and_a_live_one_is_not() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("bbx");
        private_dir(&dir).unwrap();
        let path = dir.join("s.sock");
        // What `kill -9` leaves behind: the file, with nobody listening.
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists() && !is_listening(&path));

        let (server, _got) = echo_server(tmp.path());
        assert!(is_listening(&path));
        let err = Server::start(path.clone(), |_| Response::Error {
            message: String::new(),
        })
        .unwrap_err();
        assert!(err.to_string().contains("already listening"), "{err}");
        assert!(is_listening(&path), "the live socket was left alone");
        drop(server);
    }

    #[test]
    fn old_stale_sockets_are_tidied_up() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("bbx");
        private_dir(&dir).unwrap();
        let stale = dir.join("old.sock");
        drop(UnixListener::bind(&stale).unwrap());
        let (server, _got) = echo_server(tmp.path());
        fs::write(dir.join("not-a-socket"), "x").unwrap();

        remove_stale(&dir, STALE_AGE);
        assert!(stale.exists(), "too recent: its recorder may be starting");
        remove_stale(&dir, Duration::ZERO);
        assert!(!stale.exists());
        assert!(is_listening(server.path()));
        assert!(dir.join("not-a-socket").exists());
    }

    #[test]
    fn a_folder_others_can_enter_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("bbx");
        fs::create_dir(&dir).unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        let err = Server::start(dir.join("s.sock"), |_| Response::Error {
            message: String::new(),
        })
        .unwrap_err();
        assert!(err.to_string().contains("not a private folder"), "{err}");
        assert!(!dir.join("s.sock").exists());
    }

    #[test]
    fn a_silent_client_gets_a_timeout_not_a_hang() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("bbx");
        private_dir(&dir).unwrap();
        let path = dir.join("mute.sock");
        // Listening, but never answering.
        let _listener = UnixListener::bind(&path).unwrap();
        let stream = connect(&path).unwrap();
        let err = exchange(&stream, &note("x"), Duration::from_millis(100)).unwrap_err();
        assert!(err.to_string().contains("didn't answer"), "{err:#}");
    }
}
