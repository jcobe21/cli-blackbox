//! `bbx note` and `bbx attach`: what they accept, how an attached file is
//! copied into the session, and adding either to a finished session after
//! the fact (ADR 005).
//!
//! Inside a recording the request goes to the recorder over its socket
//! (`ipc`), and the recorder does the work with the functions here, so
//! only one process ever writes to a live session. With `--session` there
//! is no recorder, and this process does the same work itself.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, IsTerminal, Read};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};

use crate::files;
use crate::ipc::{self, Request, Response};
use crate::store::{self, EventKind, EventLog, SessionDir, ATTACHMENTS_DIR, EVENTS_FILE};

/// Longest note. Enough for a pasted stack trace or `dmesg | tail`; more
/// than that belongs in a file, attached.
pub const MAX_NOTE_BYTES: usize = 64 * 1024;
/// Longest stored file name, in characters (the extension is kept).
const MAX_NAME_CHARS: usize = 80;
/// How long `bbx note` waits for the recorder. Writing one line is quick;
/// this only matters if the recorder is stuck.
const NOTE_TIMEOUT: Duration = Duration::from_secs(10);
/// `bbx attach` also waits while the recorder copies the file, which can
/// take a while on a slow or network disk.
const ATTACH_TIMEOUT: Duration = Duration::from_secs(120);

/// Where a note or attachment goes.
enum Target {
    /// The recording this shell is part of, through its socket.
    Live(PathBuf),
    /// A session that is no longer being recorded (`--session`).
    Finished(SessionDir),
}

/// `bbx note`: adds `words` (joined by spaces, or stdin for `-`) to the
/// running session, or with `session` to a finished one. Prints nothing on
/// success inside a session, so it costs the user nothing to use.
pub fn note(words: &[String], session: Option<&str>) -> Result<()> {
    let target = target(session, "note")?;
    let text = if words == ["-"] {
        read_stdin_note()?
    } else {
        words.join(" ")
    };
    let text = check_note(&text)?;
    let by = crate::agent::detect();
    match target {
        Target::Live(socket) => {
            send(&socket, &Request::Note { text, by }, NOTE_TIMEOUT)?;
        }
        Target::Finished(session) => {
            append_after(&session, EventKind::Note { text, by })?;
            say!("bbx: note added to session {}", session.id);
        }
    }
    Ok(())
}

/// `bbx attach`: copies `path` into the session's `attachments/` folder.
/// Directories, files over `max_size` and (without `force`) files that look
/// like secrets are refused.
pub fn attach(path: &Path, force: bool, max_size: u64, session: Option<&str>) -> Result<()> {
    let target = target(session, "file")?;
    let source = std::path::absolute(path)
        .with_context(|| format!("finding the full path of {}", path.display()))?;
    // The recorder checks again when it copies; checking here first gives
    // the common mistakes an answer without bothering it.
    check_source(&source, force, max_size)?;
    let by = crate::agent::detect();
    match target {
        Target::Live(socket) => {
            let request = Request::Attach {
                path: source,
                force,
                max_size,
                by,
            };
            send(&socket, &request, ATTACH_TIMEOUT)?;
        }
        Target::Finished(session) => {
            let (kind, copy) = store_attachment(&session.path, &source, force, max_size, by)?;
            let stored_as = match &kind {
                EventKind::Attachment { stored_as, .. } => stored_as.clone(),
                _ => String::new(),
            };
            if let Err(err) = append_after(&session, kind) {
                let _ = fs::remove_file(&copy);
                return Err(err);
            }
            say!(
                "bbx: {} attached to session {} as {stored_as}",
                source.display(),
                session.id
            );
        }
    }
    Ok(())
}

fn target(session: Option<&str>, what: &str) -> Result<Target> {
    if let Some(id) = session {
        return finished_session(id, "run this inside it, without `--session`")
            .map(Target::Finished);
    }
    if let Some(socket) = std::env::var_os(ipc::SOCKET_ENV).filter(|s| !s.is_empty()) {
        return Ok(Target::Live(PathBuf::from(socket)));
    }
    if let Some(id) = std::env::var_os(crate::recorder::SESSION_ENV) {
        bail!(
            "session {} can't take a {what} right now: its recorder couldn't open its socket \
             when it started (see the warning it printed then).\n\
             After the session ends, add it with `--session {}`.",
            id.to_string_lossy(),
            id.to_string_lossy()
        );
    }
    bail!(
        "not inside a recorded session, so there is nowhere to add the {what}.\n\
         Start one with `bbx start \"<title>\"`, or add it to a finished session with \
         `--session last` (or an id from `bbx list`)."
    )
}

/// Sends a request to the live recorder and turns its answer into a result.
fn send(socket: &Path, request: &Request, timeout: Duration) -> Result<u64> {
    let stream = ipc::connect(socket).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => anyhow!(
            "the recording this shell belongs to is no longer running ({} is gone).\n\
             Add it to the finished session with `--session last` (or an id from `bbx list`).",
            socket.display()
        ),
        _ => anyhow!(err).context(format!(
            "connecting to the recorder at {}",
            socket.display()
        )),
    })?;
    match ipc::exchange(&stream, request, timeout)? {
        Response::Ok { seq, .. } => Ok(seq),
        Response::Error { message } => Err(anyhow!(message)),
    }
}

/// The session `id` names, if events can be added to it from outside: it
/// must not be recording any more. A session without `session_end` whose
/// socket nobody answers on was killed; adding to it is fine. `advice`
/// says what to do instead while it records.
pub(crate) fn finished_session(id: &str, advice: &str) -> Result<SessionDir> {
    let session = store::find_session(&store::sessions_dir(&store::data_dir()?), id)?;
    let read = store::read_events(&session.path.join(EVENTS_FILE))?;
    let ended = read
        .events
        .iter()
        .any(|e| matches!(e.kind, EventKind::SessionEnd { .. }));
    if !ended && ipc::is_listening(&ipc::socket_path(&session.id)) {
        bail!("session {} is still being recorded; {advice}", session.id);
    }
    Ok(session)
}

/// Appends to a finished session's log. Such events come after its
/// `session_end`; their `ts` shows they were added later.
fn append_after(session: &SessionDir, kind: EventKind) -> Result<u64> {
    EventLog::open_existing(&session.path.join(EVENTS_FILE))?.append(kind)
}

fn read_stdin_note() -> Result<String> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        say!("bbx: type the note, then press Ctrl-D on an empty line");
    }
    let mut bytes = Vec::new();
    stdin
        .lock()
        .take(MAX_NOTE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .context("reading the note from stdin")?;
    if bytes.len() > MAX_NOTE_BYTES {
        bail!(too_long());
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn too_long() -> String {
    format!(
        "the note is longer than {} KiB; save it to a file and `bbx attach` it instead",
        MAX_NOTE_BYTES / 1024
    )
}

/// The note as it will be stored: without trailing newlines (piped text
/// always ends in one), not empty, not too long. The recorder applies the
/// same rule to what it receives.
pub fn check_note(text: &str) -> Result<String> {
    let text = text.trim_end_matches(['\n', '\r']);
    if text.trim().is_empty() {
        bail!("the note is empty");
    }
    if text.len() > MAX_NOTE_BYTES {
        bail!(too_long());
    }
    Ok(text.to_string())
}

/// What the recorder does with a request from the socket: the event to
/// write and, for an attachment, the copy to remove if that write fails.
pub fn prepare(request: Request, session_dir: &Path) -> Result<(EventKind, Option<PathBuf>)> {
    match request {
        Request::Note { text, by } => Ok((
            EventKind::Note {
                text: check_note(&text)?,
                by: by.as_deref().and_then(crate::agent::clean_label),
            },
            None,
        )),
        Request::Attach {
            path,
            force,
            max_size,
            by,
        } => {
            if !path.is_absolute() {
                bail!(
                    "the path to attach must be absolute, not {}",
                    path.display()
                );
            }
            let by = by.as_deref().and_then(crate::agent::clean_label);
            let (kind, copy) = store_attachment(session_dir, &path, force, max_size, by)?;
            Ok((kind, Some(copy)))
        }
    }
}

// ---------------------------------------------------------------------------
// Attachments
// ---------------------------------------------------------------------------

/// Refuses what can't or shouldn't be attached; returns the file's size.
fn check_source(source: &Path, force: bool, max_size: u64) -> Result<u64> {
    let meta = fs::metadata(source).map_err(|err| match err.kind() {
        io::ErrorKind::NotFound => anyhow!("{}: no such file", source.display()),
        _ => anyhow!(err).context(format!("reading {}", source.display())),
    })?;
    if meta.is_dir() {
        bail!(
            "{} is a folder; attach its files one by one, or pack it first \
             (tar czf folder.tgz <folder>) and attach that",
            source.display()
        );
    }
    if !meta.is_file() {
        bail!(
            "{} is not a regular file (a device, pipe or socket), so it can't be attached",
            source.display()
        );
    }
    // Same rules as `--track-files` (ADR 003).
    if !force && files::is_sensitive(source) {
        bail!(
            "{} looks like it holds secrets (keys, passwords, tokens), so bbx won't copy it.\n\
             Add --force if you really want it in the session.",
            source.display()
        );
    }
    if meta.len() > max_size {
        bail!(
            "{} is {}, over the {} limit for attachments; raise it with --max-size {}M",
            source.display(),
            human_size(meta.len()),
            human_size(max_size),
            meta.len().div_ceil(1024 * 1024)
        );
    }
    Ok(meta.len())
}

/// Copies `source` into `<session>/attachments/` under a safe, unused name
/// and returns its `attachment` event and the copy's path. The copy keeps
/// the source's read/write permissions, so a file only you could read
/// stays that way. `by` is the AI agent that asked for it, if any.
pub fn store_attachment(
    session_dir: &Path,
    source: &Path,
    force: bool,
    max_size: u64,
    by: Option<String>,
) -> Result<(EventKind, PathBuf)> {
    check_source(source, force, max_size)?;
    // Non-blocking, in case a pipe was swapped in since the check: opening
    // one for reading would otherwise wait for a writer forever.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
        .open(source)
        .with_context(|| format!("opening {}", source.display()))?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        bail!("{} is not a regular file", source.display());
    }
    let dir = session_dir.join(ATTACHMENTS_DIR);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(store::PRIVATE_DIR_MODE)
        .create(&dir)
        .with_context(|| format!("creating {}", dir.display()))?;
    // The owner's bits only (a read-only file stays read-only): the copy is
    // as private as the session's other files.
    let mode = meta.permissions().mode() & store::PRIVATE_FILE_MODE;
    let (name, mut dest) = claim_name(&dir, &safe_name(source.file_name()), mode)?;
    let dest_path = dir.join(&name);
    // One byte over the limit is enough to know the file grew past it.
    // Saturating: the socket may send any number.
    let copied = io::copy(&mut file.take(max_size.saturating_add(1)), &mut dest);
    let size_bytes = match copied {
        Ok(n) if n <= max_size => n,
        Ok(_) => {
            let _ = fs::remove_file(&dest_path);
            bail!(
                "{} grew past the {} limit while it was being copied",
                source.display(),
                human_size(max_size)
            );
        }
        Err(err) => {
            let _ = fs::remove_file(&dest_path);
            return Err(err).with_context(|| format!("copying {}", source.display()));
        }
    };
    let kind = EventKind::Attachment {
        original_path: source.to_string_lossy().into_owned(),
        stored_as: format!("{ATTACHMENTS_DIR}/{name}"),
        size_bytes,
        by,
    };
    Ok((kind, dest_path))
}

/// A file name that is safe to create and to type in a shell: letters,
/// digits, `.`, `_`, `-` and `+`; anything else becomes `-`. No leading dot
/// (no hidden files, no `..`) or dash (not mistaken for an option), and at
/// most [`MAX_NAME_CHARS`] characters with the extension kept.
fn safe_name(name: Option<&OsStr>) -> String {
    let name = name.map(OsStr::to_string_lossy).unwrap_or_default();
    let mut out = String::new();
    for c in name.chars() {
        if c.is_alphanumeric() || matches!(c, '.' | '_' | '-' | '+') {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_start_matches(['.', '-']).trim_end_matches('-');
    let out = if out.chars().count() > MAX_NAME_CHARS {
        let (stem, ext) = split_ext(out);
        let ext_chars = ext.map_or(0, |e| e.chars().count() + 1);
        let stem: String = stem
            .chars()
            .take(MAX_NAME_CHARS.saturating_sub(ext_chars))
            .collect();
        match ext {
            Some(ext) => format!("{stem}.{ext}"),
            None => stem,
        }
    } else {
        out.to_string()
    };
    if out.is_empty() {
        "attachment".to_string()
    } else {
        out
    }
}

/// `scope.png` → (`scope`, `png`). A leading dot doesn't start an extension.
fn split_ext(name: &str) -> (&str, Option<&str>) {
    match name.rfind('.') {
        Some(i) if i > 0 && i + 1 < name.len() => (&name[..i], Some(&name[i + 1..])),
        _ => (name, None),
    }
}

/// The `n`th name to try: `scope.png`, `scope-2.png`, `scope-3.png`…
fn numbered(name: &str, n: u32) -> String {
    if n == 1 {
        return name.to_string();
    }
    match split_ext(name) {
        (stem, Some(ext)) => format!("{stem}-{n}.{ext}"),
        (stem, None) => format!("{stem}-{n}"),
    }
}

/// Creates the first free name for `name` in `dir`. `create_new` makes the
/// check and the creation one step, so two attachments at once can't end
/// up with the same name.
fn claim_name(dir: &Path, name: &str, mode: u32) -> Result<(String, File)> {
    for n in 1..=1000 {
        let candidate = numbered(name, n);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(dir.join(&candidate))
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("creating {}", dir.join(&candidate).display()))
            }
        }
    }
    bail!("too many attachments named {name} in {}", dir.display())
}

/// `512 bytes`, `12.0 KiB`, `50.0 MiB`.
fn human_size(bytes: u64) -> String {
    const UNITS: &[&str] = &["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(raw: &str) -> String {
        safe_name(Some(OsStr::new(raw)))
    }

    #[test]
    fn stored_names_are_safe() {
        assert_eq!(name("scope_capture.png"), "scope_capture.png");
        assert_eq!(name("my scope (1).png"), "my-scope-1-.png");
        assert_eq!(name("ñandú 🚀.txt"), "ñandú-.txt");
        assert_eq!(name(".bashrc"), "bashrc");
        assert_eq!(name("..."), "attachment");
        assert_eq!(name("-rf"), "rf");
        assert_eq!(name("a\nb\x1b[31m"), "a-b-31m");
        assert_eq!(name("$(reboot)`x`"), "reboot-x");
        assert_eq!(safe_name(None), "attachment");
        let long = name(&format!("{}.tar.gz", "x".repeat(200)));
        assert_eq!(long.chars().count(), MAX_NAME_CHARS);
        assert!(long.ends_with("xx.gz"), "{long}");
    }

    #[test]
    fn collisions_get_a_number_before_the_extension() {
        assert_eq!(numbered("scope.png", 1), "scope.png");
        assert_eq!(numbered("scope.png", 2), "scope-2.png");
        assert_eq!(numbered("Makefile", 3), "Makefile-3");
        assert_eq!(numbered("archive.tar.gz", 2), "archive.tar-2.gz");
        assert_eq!(numbered("trailing.", 2), "trailing.-2");
    }

    #[test]
    fn claiming_skips_names_in_use() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("scope.png"), "a").unwrap();
        fs::write(dir.path().join("scope-2.png"), "b").unwrap();
        let (name, _file) = claim_name(dir.path(), "scope.png", 0o644).unwrap();
        assert_eq!(name, "scope-3.png");
        assert_eq!(fs::read(dir.path().join("scope.png")).unwrap(), b"a");
    }

    struct Fixture {
        _tmp: tempfile::TempDir,
        session: PathBuf,
        work: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let session = tmp.path().join("session");
        let work = tmp.path().join("work");
        fs::create_dir_all(&session).unwrap();
        fs::create_dir_all(&work).unwrap();
        Fixture {
            _tmp: tmp,
            session,
            work,
        }
    }

    fn stored(kind: &EventKind) -> (&str, &str, u64) {
        match kind {
            EventKind::Attachment {
                original_path,
                stored_as,
                size_bytes,
                by: None,
            } => (original_path, stored_as, *size_bytes),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn attaching_copies_the_bytes_under_a_unique_name() {
        let f = fixture();
        let source = f.work.join("scope.png");
        fs::write(&source, b"\x89PNG\0data").unwrap();
        fs::set_permissions(&source, fs::Permissions::from_mode(0o600)).unwrap();

        let (first, copy) = store_attachment(&f.session, &source, false, 1024, None).unwrap();
        let (second, _) = store_attachment(&f.session, &source, false, 1024, None).unwrap();
        assert_eq!(
            stored(&first),
            (source.to_str().unwrap(), "attachments/scope.png", 9)
        );
        assert_eq!(stored(&second).1, "attachments/scope-2.png");
        assert_eq!(fs::read(&copy).unwrap(), b"\x89PNG\0data");
        let mode = fs::metadata(&copy).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "a private file stays private");
    }

    /// The copy and its folder are as private as the session's other
    /// files, whatever the original's mode; a read-only file stays
    /// read-only.
    #[test]
    fn an_attached_copy_is_private() {
        let f = fixture();
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        for (source_mode, copy_mode) in [(0o644, 0o600), (0o444, 0o400), (0o755, 0o600)] {
            let source = f.work.join(format!("log-{source_mode:o}.txt"));
            fs::write(&source, b"x").unwrap();
            fs::set_permissions(&source, fs::Permissions::from_mode(source_mode)).unwrap();
            let (_, copy) = store_attachment(&f.session, &source, false, 1024, None).unwrap();
            assert_eq!(mode(&copy), copy_mode, "{source_mode:o}");
        }
        assert_eq!(mode(&f.session.join(ATTACHMENTS_DIR)), 0o700);
    }

    /// `--max-size 18446744073709551615` parses, and the socket takes any
    /// number: the copy must not overflow (a panic in debug builds, an
    /// empty copy in release ones).
    #[test]
    fn the_largest_max_size_still_copies() {
        let f = fixture();
        let source = f.work.join("log.txt");
        fs::write(&source, b"all of it").unwrap();
        let (kind, copy) = store_attachment(&f.session, &source, false, u64::MAX, None).unwrap();
        assert_eq!(stored(&kind).2, 9);
        assert_eq!(fs::read(copy).unwrap(), b"all of it");
    }

    #[test]
    fn folders_devices_big_and_sensitive_files_are_refused() {
        let f = fixture();
        let refuse = |path: &Path, force: bool, max: u64, what: &str| {
            let err = store_attachment(&f.session, path, force, max, None).unwrap_err();
            let err = format!("{err:#}");
            assert!(err.contains(what), "{path:?}: {err}");
        };
        refuse(&f.work, false, 1024, "is a folder");
        refuse(Path::new("/dev/null"), false, 1024, "not a regular file");
        refuse(&f.work.join("missing"), false, 1024, "no such file");

        let pipe = f.work.join("pipe");
        crate::sys::make_fifo(&pipe).unwrap();
        refuse(&pipe, false, 1024, "not a regular file");

        let big = f.work.join("big.bin");
        fs::write(&big, vec![0u8; 2048]).unwrap();
        refuse(
            &big,
            false,
            1024,
            "over the 1.0 KiB limit for attachments; raise it with --max-size 1M",
        );

        let key = f.work.join("id_ed25519");
        fs::write(&key, "-----BEGIN OPENSSH PRIVATE KEY-----").unwrap();
        refuse(&key, false, 1024, "--force");
        assert!(!f.session.join(ATTACHMENTS_DIR).exists(), "nothing copied");

        // Through a symlink with an innocent name, too.
        let link = f.work.join("notes.txt");
        std::os::unix::fs::symlink(&key, &link).unwrap();
        refuse(&link, false, 1024, "--force");

        let (kind, _) = store_attachment(&f.session, &key, true, 1024, None).unwrap();
        assert_eq!(stored(&kind).1, "attachments/id_ed25519");
    }

    #[test]
    fn requests_from_the_socket_are_checked_too() {
        let f = fixture();
        let err = prepare(
            Request::Attach {
                path: "relative.txt".into(),
                force: false,
                max_size: 10,
                by: None,
            },
            &f.session,
        )
        .unwrap_err();
        assert!(err.to_string().contains("absolute"), "{err}");
        let err = prepare(
            Request::Note {
                text: "\n".into(),
                by: None,
            },
            &f.session,
        )
        .unwrap_err();
        assert!(err.to_string().contains("empty"), "{err}");
        let (kind, copy) = prepare(
            Request::Note {
                text: "hi\n".into(),
                by: None,
            },
            &f.session,
        )
        .unwrap();
        assert_eq!(
            kind,
            EventKind::Note {
                text: "hi".into(),
                by: None
            }
        );
        assert!(copy.is_none());
    }

    #[test]
    fn notes_are_trimmed_and_capped() {
        assert_eq!(
            check_note("line one\nline two\n\n").unwrap(),
            "line one\nline two"
        );
        assert_eq!(check_note("  indented\r\n").unwrap(), "  indented");
        assert!(check_note("  \n ").is_err());
        assert!(check_note(&"x".repeat(MAX_NOTE_BYTES)).is_ok());
        let err = check_note(&"x".repeat(MAX_NOTE_BYTES + 1)).unwrap_err();
        assert!(err.to_string().contains("bbx attach"), "{err}");
    }

    #[test]
    fn sizes_read_like_a_person_would_write_them() {
        assert_eq!(human_size(512), "512 bytes");
        assert_eq!(human_size(1536), "1.5 KiB");
        assert_eq!(human_size(50 * 1024 * 1024), "50.0 MiB");
        assert_eq!(human_size(3 * 1024 * 1024 * 1024), "3.0 GiB");
    }
}
