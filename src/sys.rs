//! The few OS calls that differ between Linux and macOS, so the rest of the
//! code doesn't need `cfg` attributes. Everything else bbx uses through
//! `rustix` (termios, `flock`, `uname`, `getuid`, …) exists on both.

use std::io;
use std::path::Path;

/// Fills `buf` with random bytes from the kernel.
///
/// Linux has `getrandom(2)`, which works even where `/dev` isn't mounted
/// (minimal containers). `rustix` only offers it on Linux; elsewhere
/// `/dev/urandom` is always there and never blocks once the system is up.
pub fn random_bytes(buf: &mut [u8]) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let mut filled = 0;
        while filled < buf.len() {
            filled +=
                rustix::rand::getrandom(&mut buf[filled..], rustix::rand::GetRandomFlags::empty())?;
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        urandom(buf)
    }
}

#[cfg(any(not(target_os = "linux"), test))]
fn urandom(buf: &mut [u8]) -> io::Result<()> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")?.read_exact(buf)
}

/// Creates a named pipe at `path` that only the user can read and write.
/// Fails if anything already exists there.
pub fn make_fifo(path: &Path) -> io::Result<()> {
    #[cfg(not(target_vendor = "apple"))]
    {
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            path,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        )?;
        Ok(())
    }
    #[cfg(target_vendor = "apple")]
    {
        mkfifo_command(path)
    }
}

/// `mkfifo(1)`: macOS only got `mkfifoat(2)` in version 13, so `rustix`
/// leaves it out there, and calling `mkfifo(3)` ourselves would take
/// `unsafe` code. bbx only makes one pipe per recording (with
/// `--track-files`), so the extra process doesn't matter. `-m` sets the
/// mode without regard to the umask, on BSD and GNU alike.
#[cfg(any(target_vendor = "apple", test))]
fn mkfifo_command(path: &Path) -> io::Result<()> {
    let output = std::process::Command::new("mkfifo")
        .args(["-m", "600", "--"])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .output()?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let kind = if std::fs::symlink_metadata(path).is_ok() {
        io::ErrorKind::AlreadyExists
    } else {
        io::ErrorKind::Other
    };
    Err(io::Error::new(
        kind,
        format!("mkfifo failed ({}): {}", output.status, stderr.trim()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};

    #[test]
    fn random_bytes_fill_the_buffer() {
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        random_bytes(&mut a).unwrap();
        random_bytes(&mut b).unwrap();
        assert_ne!(a, b);
        urandom(&mut a).unwrap();
        assert_ne!(a, b);
    }

    fn assert_private_fifo(path: &Path) {
        let meta = fs::symlink_metadata(path).unwrap();
        assert!(meta.file_type().is_fifo());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn fifos_are_private_and_never_replace_a_file() {
        let dir = tempfile::tempdir().unwrap();
        for (i, make) in [make_fifo, mkfifo_command].into_iter().enumerate() {
            let pipe = dir.path().join(format!("pipe-{i}"));
            make(&pipe).unwrap();
            assert_private_fifo(&pipe);
            let err = make(&pipe).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::AlreadyExists, "{err}");

            let file = dir.path().join(format!("file-{i}"));
            fs::write(&file, "keep").unwrap();
            assert!(make(&file).is_err());
            assert_eq!(fs::read_to_string(&file).unwrap(), "keep");
        }
    }
}
