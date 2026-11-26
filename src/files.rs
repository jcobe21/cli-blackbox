//! File tracking for `bbx start --track-files` (ADR 003): which files a
//! command line names, what they looked like before and after it ran, and
//! the resulting change record and diff.
//!
//! The privacy rules live here: sensitive, binary and large files are never
//! read, a deleted file's old content is never kept, and file content only
//! ever leaves this module inside a diff the user asked for.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use similar::{ChangeTag, TextDiff};

use crate::store::{Change, FileChange, Skip};

/// At most this many paths are checked per command, so a long command line
/// (or a here-document) can't turn into thousands of file reads.
pub const MAX_CANDIDATES: usize = 16;
/// Larger files are noted (size, created/modified/deleted) but never read.
pub const MAX_TEXT_SIZE: u64 = 1024 * 1024;
/// Past this, the diff gets coarser (still correct) instead of slower.
const DIFF_TIMEOUT: Duration = Duration::from_millis(300);

/// Words that keep the next word in "command name" position.
const RESERVED: &[&str] = &[
    "!", "if", "then", "else", "elif", "while", "until", "do", "time",
];

// ---------------------------------------------------------------------------
// Which files a command names
// ---------------------------------------------------------------------------

/// One shell word as the lexer saw it.
#[derive(Debug, Default)]
struct Word {
    text: String,
    /// Part of it was quoted or escaped.
    quoted: bool,
    /// Contains something only the shell can expand (`$`, globs, …).
    expands: bool,
    /// Started with an unquoted `~`, which is not included in `text`.
    tilde: bool,
}

/// Paths a command line names, resolved against `cwd`, in order and without
/// duplicates. This is a best-effort reading of bash syntax that never runs
/// anything: command names, options (`-x`), assignments and words only the
/// shell could expand (`$VAR`, `*.c`, `` `cmd` ``, `{a,b}`, `~user`) are
/// skipped.
pub fn candidates(cmd: &str, cwd: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for word in argument_words(cmd) {
        if word.expands || word.text.starts_with('-') {
            continue;
        }
        let path = if word.tilde {
            match (home, word.text.strip_prefix('/')) {
                (Some(home), Some(rest)) => home.join(rest),
                (Some(home), None) if word.text.is_empty() => home.to_path_buf(),
                // `~user/…`, or no home directory known.
                _ => continue,
            }
        } else if word.text.is_empty() {
            continue;
        } else {
            cwd.join(&word.text)
        };
        if seen.insert(path.clone()) {
            out.push(path);
            if out.len() == MAX_CANDIDATES {
                break;
            }
        }
    }
    out
}

/// Splits a command line into words and keeps those in argument or
/// redirection position.
fn argument_words(cmd: &str) -> Vec<Word> {
    let mut out = Vec::new();
    let mut word: Option<Word> = None;
    let mut command_position = true;
    // The next word follows `>`/`<`: a file name even in command position.
    let mut redirect_target = false;
    // The next word follows `<<`/`<<<`: a delimiter or a string, not a file.
    let mut skip_next = false;

    let mut end_word = |word: &mut Option<Word>,
                        command_position: &mut bool,
                        redirect_target: &mut bool,
                        skip_next: &mut bool| {
        let Some(w) = word.take() else { return };
        if std::mem::take(skip_next) {
            *redirect_target = false;
        } else if std::mem::take(redirect_target) {
            out.push(w);
        } else if *command_position {
            let keeps_position = (!w.quoted && is_assignment(&w.text))
                || (!w.quoted && !w.tilde && RESERVED.contains(&w.text.as_str()));
            *command_position = keeps_position;
        } else {
            out.push(w);
        }
    };

    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' => end_word(
                &mut word,
                &mut command_position,
                &mut redirect_target,
                &mut skip_next,
            ),
            '\n' | ';' | '&' | '|' | '(' | ')' => {
                end_word(
                    &mut word,
                    &mut command_position,
                    &mut redirect_target,
                    &mut skip_next,
                );
                command_position = true;
                redirect_target = false;
            }
            '<' | '>' => {
                // In `2>err.log` the digits name a file descriptor.
                if word
                    .as_ref()
                    .is_some_and(|w| !w.quoted && w.text.bytes().all(|b| b.is_ascii_digit()))
                {
                    word = None;
                }
                end_word(
                    &mut word,
                    &mut command_position,
                    &mut redirect_target,
                    &mut skip_next,
                );
                if c == '<' && chars.peek() == Some(&'<') {
                    while chars.next_if_eq(&'<').is_some() {}
                    chars.next_if_eq(&'-');
                    skip_next = true;
                    continue;
                }
                chars.next_if_eq(&'>');
                chars.next_if_eq(&'|');
                if chars.next_if_eq(&'&').is_some() {
                    // `>&2`, `<&-`: duplicates a descriptor, names no file.
                    while chars.next_if(|c| c.is_ascii_digit() || *c == '-').is_some() {}
                    continue;
                }
                redirect_target = true;
            }
            '#' if word.is_none() => {
                // A comment: the rest of the line is not part of the command.
                while chars.next_if(|c| *c != '\n').is_some() {}
            }
            '\'' => {
                let w = word.get_or_insert_with(Word::default);
                w.quoted = true;
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    w.text.push(c);
                }
            }
            '"' => {
                let w = word.get_or_insert_with(Word::default);
                w.quoted = true;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some(e @ ('"' | '\\' | '$' | '`')) => w.text.push(e),
                            Some('\n') | None => {}
                            Some(other) => {
                                w.text.push('\\');
                                w.text.push(other);
                            }
                        },
                        '$' | '`' => {
                            w.expands = true;
                            w.text.push(c);
                        }
                        _ => w.text.push(c),
                    }
                }
            }
            '\\' => match chars.next() {
                // Line continuation.
                Some('\n') | None => {}
                Some(e) => {
                    let w = word.get_or_insert_with(Word::default);
                    w.quoted = true;
                    w.text.push(e);
                }
            },
            '~' if word.is_none() => {
                word = Some(Word {
                    tilde: true,
                    ..Word::default()
                });
            }
            '$' | '`' | '*' | '?' | '[' | '{' => {
                let w = word.get_or_insert_with(Word::default);
                w.expands = true;
                w.text.push(c);
            }
            _ => word.get_or_insert_with(Word::default).text.push(c),
        }
    }
    end_word(
        &mut word,
        &mut command_position,
        &mut redirect_target,
        &mut skip_next,
    );
    out
}

/// `NAME=value` before a command sets a variable for it.
fn is_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else {
        return false;
    };
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The absolute path to watch for `candidate`: its folder resolved through
/// symlinks, plus its own name (not followed, so a removed symlink is seen
/// as removed). `None` if the folder doesn't exist, which rules out words
/// that were never file names (`s/a/b/`, URLs).
pub fn locate(candidate: &Path) -> Option<PathBuf> {
    let name = candidate.file_name()?;
    let parent = fs::canonicalize(candidate.parent()?).ok()?;
    Some(parent.join(name))
}

// ---------------------------------------------------------------------------
// Privacy rules
// ---------------------------------------------------------------------------

/// Files bbx never reads, so their content can't end up in a diff. Checked
/// on the path as named and on the file a symlink points to.
pub fn is_sensitive(path: &Path) -> bool {
    let target = fs::canonicalize(path).ok();
    std::iter::once(path)
        .chain(target.as_deref())
        .any(sensitive_name)
}

fn sensitive_name(path: &Path) -> bool {
    const FOLDERS: &[&str] = &[".ssh", ".gnupg", ".password-store", ".aws", ".kube"];
    const FILES: &[&str] = &[
        "/etc/shadow",
        "/etc/shadow-",
        "/etc/gshadow",
        "/etc/gshadow-",
    ];
    const PREFIXES: &[&str] = &[".env", "id_"];
    const SUFFIXES: &[&str] = &["_key", ".key", ".pem", ".p12", ".pfx", ".kdbx"];
    const NAMES: &[&str] = &[".netrc", ".pgpass"];
    const WORDS: &[&str] = &["secret", "password", "passwd", "token", "credential"];

    if FILES.iter().any(|f| path == Path::new(f)) {
        return true;
    }
    if path
        .parent()
        .is_some_and(|p| p.iter().any(|c| FOLDERS.iter().any(|f| c == *f)))
    {
        return true;
    }
    let Some(name) = path.file_name() else {
        return false;
    };
    let name = name.to_string_lossy().to_lowercase();
    PREFIXES.iter().any(|p| name.starts_with(p))
        || SUFFIXES.iter().any(|s| name.ends_with(s))
        || NAMES.contains(&name.as_str())
        || WORDS.iter().any(|w| name.contains(w))
}

// ---------------------------------------------------------------------------
// Before / after
// ---------------------------------------------------------------------------

/// What a path looked like at one moment. Text content is held in memory
/// only, and only for files the rules allow reading.
#[derive(Debug, Clone)]
pub struct Snapshot {
    /// `None` if nothing exists at the path.
    stat: Option<Stat>,
    content: Content,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stat {
    is_file: bool,
    size: u64,
    mtime: SystemTime,
    dev: u64,
    ino: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Content {
    Text(String),
    Unread(Skip),
}

impl Snapshot {
    pub fn take(path: &Path) -> Self {
        let Ok(meta) = fs::metadata(path) else {
            // Missing counts as empty, so a new file diffs against nothing.
            return Self {
                stat: None,
                content: Content::Text(String::new()),
            };
        };
        let stat = Stat {
            is_file: meta.is_file(),
            size: meta.len(),
            mtime: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            dev: meta.dev(),
            ino: meta.ino(),
        };
        let content = if !stat.is_file {
            Content::Unread(Skip::NotAFile)
        } else if is_sensitive(path) {
            Content::Unread(Skip::Sensitive)
        } else if stat.size > MAX_TEXT_SIZE {
            Content::Unread(Skip::TooLarge)
        } else {
            read_text(path)
        };
        Self {
            stat: Some(stat),
            content,
        }
    }
}

fn read_text(path: &Path) -> Content {
    let mut bytes = Vec::new();
    let read = File::open(path).and_then(|f| f.take(MAX_TEXT_SIZE + 1).read_to_end(&mut bytes));
    if read.is_err() {
        return Content::Unread(Skip::Unreadable);
    }
    // It may have grown since `stat`.
    if bytes.len() as u64 > MAX_TEXT_SIZE {
        return Content::Unread(Skip::TooLarge);
    }
    if bytes.contains(&0) {
        return Content::Unread(Skip::Binary);
    }
    match String::from_utf8(bytes) {
        Ok(text) => Content::Text(text),
        Err(_) => Content::Unread(Skip::Binary),
    }
}

/// A change found by [`compare`]: the record for the event log and, when
/// allowed, the unified diff of this one file.
#[derive(Debug)]
pub struct Compared {
    pub change: FileChange,
    pub diff: Option<String>,
}

/// What happened to `path` between `before` and `after`, or `None` if
/// nothing worth recording did.
pub fn compare(path: &Path, before: &Snapshot, after: &Snapshot) -> Option<Compared> {
    let change = match (&before.stat, &after.stat) {
        (None, None) => return None,
        (None, Some(_)) => Change::Created,
        (Some(_), None) => Change::Deleted,
        // Folders: only their creation or removal is of interest.
        (Some(b), Some(a)) if !b.is_file && !a.is_file => return None,
        (Some(b), Some(a)) => {
            let same_content = matches!(
                (&before.content, &after.content),
                (Content::Text(x), Content::Text(y)) if x == y
            );
            // Unchanged, or only touched (e.g. saved without edits).
            if b == a || (b.is_file && a.is_file && same_content) {
                return None;
            }
            Change::Modified
        }
    };

    let size = |s: &Snapshot| s.stat.as_ref().filter(|s| s.is_file).map(|s| s.size);
    let mut record = FileChange {
        path: path.to_string_lossy().into_owned(),
        change,
        size_before: size(before),
        size_after: size(after),
        lines_added: None,
        lines_removed: None,
        diff: None,
        skipped: None,
    };
    let (old, new) = match (&before.content, &after.content) {
        (Content::Text(old), Content::Text(new)) => (old, new),
        (_, Content::Unread(skip)) | (Content::Unread(skip), _) => {
            record.skipped = Some(*skip);
            return Some(Compared {
                change: record,
                diff: None,
            });
        }
    };
    let (added, removed, diff) = diff_text(path, old, new, change);
    record.lines_added = Some(added);
    record.lines_removed = Some(removed);
    let diff = if change == Change::Deleted {
        record.skipped = Some(Skip::Deleted);
        None
    } else {
        diff
    };
    Some(Compared {
        change: record,
        diff,
    })
}

/// Line counts and a unified diff with `a/` and `b/` prefixes on the path
/// from `/`, so `patch -d / -p1` can replay it.
fn diff_text(path: &Path, old: &str, new: &str, change: Change) -> (u64, u64, Option<String>) {
    let diff = TextDiff::configure()
        .timeout(DIFF_TIMEOUT)
        .diff_lines(old, new);
    let (mut added, mut removed) = (0, 0);
    for c in diff.iter_all_changes() {
        match c.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    if added + removed == 0 {
        return (0, 0, None);
    }
    let rel = path.strip_prefix("/").unwrap_or(path).to_string_lossy();
    let old_name = match change {
        Change::Created => "/dev/null".to_string(),
        _ => format!("a/{rel}"),
    };
    let text = diff
        .unified_diff()
        .context_radius(3)
        .header(&old_name, &format!("b/{rel}"))
        .to_string();
    (added, removed, Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::FileTimes;

    fn names(cmd: &str) -> Vec<String> {
        candidates(cmd, Path::new("/w"), Some(Path::new("/h")))
            .iter()
            .map(|p| p.display().to_string())
            .collect()
    }

    #[test]
    fn finds_files_named_as_arguments() {
        assert_eq!(names("nano CLAUDE.md "), ["/w/CLAUDE.md"]);
        assert_eq!(
            names("vim a.txt ../b.txt /etc/fstab"),
            ["/w/a.txt", "/w/../b.txt", "/etc/fstab"]
        );
        assert_eq!(names("sudo nano /etc/fstab"), ["/w/nano", "/etc/fstab"]);
        assert_eq!(
            names("sort -o out.txt --key=2 in.txt"),
            ["/w/out.txt", "/w/in.txt"]
        );
        assert_eq!(names("ls"), Vec::<String>::new());
        assert_eq!(names("ls -la"), Vec::<String>::new());
    }

    #[test]
    fn handles_quotes_escapes_and_home() {
        assert_eq!(
            names(r#"nano "my notes.txt" it\'s 'a b'"#),
            ["/w/my notes.txt", "/w/it's", "/w/a b"]
        );
        assert_eq!(names("cp ~/a.txt ~ x"), ["/h/a.txt", "/h", "/w/x"]);
        assert_eq!(names("cat '$HOME/x' \"lit\\$\""), ["/w/$HOME/x", "/w/lit$"]);
        assert_eq!(names("echo a\\\nb"), ["/w/ab"]);
    }

    #[test]
    fn skips_what_only_the_shell_can_expand() {
        assert_eq!(
            names("cat $HOME/x \"$f\" *.c a?.txt [ab].md {a,b} `pwd`/x ~user/y ok"),
            ["/w/ok"]
        );
    }

    #[test]
    fn follows_command_boundaries() {
        assert_eq!(
            names("make && vim x; cat y | tee z"),
            ["/w/x", "/w/y", "/w/z"]
        );
        assert_eq!(names("LANG=C FOO=1 sort f"), ["/w/f"]);
        assert_eq!(names("if test -f x; then nano x; fi"), ["/w/x"]);
        assert_eq!(names("(cd src && touch a)"), ["/w/src", "/w/a"]);
        assert_eq!(names("make # build it all"), Vec::<String>::new());
        assert_eq!(names("cmd\nnano x"), ["/w/x"]);
    }

    #[test]
    fn redirections_name_files_but_descriptors_do_not() {
        assert_eq!(
            names("echo hi >out.txt 2>>err.log"),
            ["/w/hi", "/w/out.txt", "/w/err.log"]
        );
        assert_eq!(names("make 2>&1 | tee log"), ["/w/log"]);
        assert_eq!(names("echo x >&2"), ["/w/x"]);
        assert_eq!(names("> new.txt"), ["/w/new.txt"]);
        assert_eq!(names("cmd &> all.log"), ["/w/all.log"]);
        assert_eq!(names("echo a >| forced"), ["/w/a", "/w/forced"]);
        // Here-documents and here-strings: the delimiter is not a file.
        assert_eq!(names("cat <<EOF > x\nbody\nEOF"), ["/w/x"]);
        assert_eq!(names("cat <<-'EOF'"), Vec::<String>::new());
        assert_eq!(names("grep a <<< word"), ["/w/a"]);
    }

    #[test]
    fn caps_and_deduplicates() {
        assert_eq!(names("cat a a b a"), ["/w/a", "/w/b"]);
        let many: Vec<String> = (0..40).map(|i| format!("f{i}")).collect();
        assert_eq!(
            names(&format!("touch {}", many.join(" "))).len(),
            MAX_CANDIDATES
        );
    }

    #[test]
    fn sensitive_files_are_recognised() {
        for path in [
            "/home/u/.ssh/config",
            "/root/.gnupg/pubring.kbx",
            "/home/u/.aws/credentials",
            "/home/u/.kube/config",
            "/home/u/.password-store/x.gpg",
            "/etc/shadow",
            "/etc/gshadow-",
            "/srv/app/.env",
            "/srv/app/.env.production",
            "/home/u/.netrc",
            "/home/u/.pgpass",
            "/home/u/id_ed25519.pub",
            "/etc/ssh/ssh_host_rsa_key",
            "/x/server.KEY",
            "/x/cert.pem",
            "/x/store.p12",
            "/x/vault.kdbx",
            "/x/client_secret.json",
            "/x/MyPasswords.txt",
            "/etc/passwd",
            "/x/github_token",
            "/x/credentials.yaml",
        ] {
            assert!(sensitive_name(Path::new(path)), "{path}");
        }
        for path in [
            "/home/u/CLAUDE.md",
            "/etc/fstab",
            "/x/keyboard.txt",
            "/x/monkey",
            "/x/environment",
            "/x/tokenizer.rs",
        ] {
            let flagged = sensitive_name(Path::new(path));
            // `tokenizer.rs` contains "token": a known, accepted false positive.
            assert_eq!(flagged, path.ends_with("tokenizer.rs"), "{path}");
        }
    }

    #[test]
    fn sensitive_check_follows_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".ssh")).unwrap();
        fs::write(dir.path().join(".ssh/config"), "Host x").unwrap();
        let link = dir.path().join("notes");
        std::os::unix::fs::symlink(dir.path().join(".ssh/config"), &link).unwrap();
        assert!(is_sensitive(&link));
    }

    #[test]
    fn locate_needs_an_existing_folder() {
        let dir = tempfile::tempdir().unwrap();
        let real = fs::canonicalize(dir.path()).unwrap();
        assert_eq!(
            locate(&dir.path().join("new.txt")),
            Some(real.join("new.txt"))
        );
        assert_eq!(
            locate(&dir.path().join("sub/../x")),
            None,
            "sub doesn't exist"
        );
        assert_eq!(locate(&dir.path().join("s/a/b/")), None);
        assert_eq!(locate(Path::new("/")), None);
    }

    /// A file in a temp dir with helpers to snapshot and compare it.
    struct Fixture {
        _dir: tempfile::TempDir,
        path: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = fs::canonicalize(dir.path()).unwrap().join(name);
            Self { _dir: dir, path }
        }

        fn write(&self, content: impl AsRef<[u8]>) {
            fs::write(&self.path, content).unwrap();
            // Distinct mtimes even on coarse clocks.
            let later = SystemTime::now() + Duration::from_secs(1);
            File::options()
                .write(true)
                .open(&self.path)
                .unwrap()
                .set_times(FileTimes::new().set_modified(later))
                .unwrap();
        }

        fn snap(&self) -> Snapshot {
            Snapshot::take(&self.path)
        }

        fn compare(&self, before: &Snapshot) -> Option<Compared> {
            compare(&self.path, before, &self.snap())
        }

        /// The diff with the temp dir replaced, for stable snapshots.
        fn diff(&self, c: &Compared) -> String {
            let dir = self.path.parent().unwrap().strip_prefix("/").unwrap();
            c.diff
                .as_deref()
                .unwrap()
                .replace(&dir.to_string_lossy().into_owned(), "TMP")
        }
    }

    #[test]
    fn modified_file_gets_counts_and_a_diff() {
        let f = Fixture::new("conf.txt");
        f.write("a\nb\nc\nd\n");
        let before = f.snap();
        f.write("a\nB\nc\nd\ne\n");
        let c = f.compare(&before).unwrap();
        assert_eq!(c.change.change, Change::Modified);
        assert_eq!(
            (c.change.lines_added, c.change.lines_removed),
            (Some(2), Some(1))
        );
        assert_eq!(
            (c.change.size_before, c.change.size_after),
            (Some(8), Some(10))
        );
        assert_eq!(c.change.skipped, None);
        insta::assert_snapshot!(f.diff(&c));
    }

    #[test]
    fn created_file_diffs_against_nothing() {
        let f = Fixture::new("new.txt");
        let before = f.snap();
        f.write("hello\nworld");
        let c = f.compare(&before).unwrap();
        assert_eq!(c.change.change, Change::Created);
        assert_eq!(
            (c.change.lines_added, c.change.lines_removed),
            (Some(2), Some(0))
        );
        assert_eq!(c.change.size_before, None);
        insta::assert_snapshot!(f.diff(&c));
    }

    #[test]
    fn deleted_file_keeps_counts_but_no_content() {
        let f = Fixture::new("old.txt");
        f.write("x\ny\n");
        let before = f.snap();
        fs::remove_file(&f.path).unwrap();
        let c = f.compare(&before).unwrap();
        assert_eq!(c.change.change, Change::Deleted);
        assert_eq!(
            (c.change.lines_added, c.change.lines_removed),
            (Some(0), Some(2))
        );
        assert_eq!(c.change.skipped, Some(Skip::Deleted));
        assert!(c.diff.is_none());
    }

    #[test]
    fn unchanged_or_only_touched_files_are_not_recorded() {
        let f = Fixture::new("same.txt");
        f.write("same\n");
        let before = f.snap();
        assert!(f.compare(&before).is_none());
        f.write("same\n"); // new mtime, same content
        assert!(f.compare(&before).is_none());
        let missing = Fixture::new("never.txt");
        assert!(missing.compare(&missing.snap()).is_none());
    }

    #[test]
    fn unreadable_kinds_are_noted_without_content() {
        let cases: [(&str, &[u8], Skip); 3] = [
            ("blob.bin", b"\x00\x01\x02", Skip::Binary),
            ("latin1.txt", b"caf\xe9", Skip::Binary),
            ("api_token.txt", b"hunter2", Skip::Sensitive),
        ];
        for (name, content, skip) in cases {
            let f = Fixture::new(name);
            let before = f.snap();
            f.write(content);
            let c = f.compare(&before).unwrap();
            assert_eq!(c.change.change, Change::Created, "{name}");
            assert_eq!(c.change.skipped, Some(skip), "{name}");
            assert_eq!(c.change.lines_added, None, "{name}");
            assert!(c.diff.is_none(), "{name}");
        }

        let f = Fixture::new("big.log");
        f.write("x\n");
        let before = f.snap();
        f.write(vec![b'y'; MAX_TEXT_SIZE as usize + 1]);
        let c = f.compare(&before).unwrap();
        assert_eq!(c.change.skipped, Some(Skip::TooLarge));
        assert_eq!(c.change.size_after, Some(MAX_TEXT_SIZE + 1));
    }

    #[test]
    fn folders_only_count_when_created_or_removed() {
        let f = Fixture::new("sub");
        let before = f.snap();
        fs::create_dir(&f.path).unwrap();
        let c = f.compare(&before).unwrap();
        assert_eq!(c.change.change, Change::Created);
        assert_eq!(c.change.skipped, Some(Skip::NotAFile));
        assert_eq!(c.change.size_after, None);

        let before = f.snap();
        fs::write(f.path.join("inside"), "x").unwrap();
        assert!(f.compare(&before).is_none());
    }
}

#[cfg(test)]
mod prop_tests {
    //! Property tests, see docs/testing-properties.md.
    use super::*;
    use proptest::prelude::*;

    /// An ordinary path segment: never sensitive on its own.
    fn plain() -> impl Strategy<Value = String> {
        "[a-z]{1,6}".prop_filter("not sensitive", |s| !sensitive_name(Path::new(s)))
    }

    /// What glues segments together: `/`, `//` or `/./`.
    fn glue() -> impl Strategy<Value = &'static str> {
        prop::sample::select(vec!["/", "//", "/./", "///"])
    }

    /// Joins segments with random glue, optionally adding `x/..` pairs.
    fn assemble(
        absolute: bool,
        segments: Vec<String>,
        glues: &[&'static str],
        dotdot: bool,
    ) -> String {
        let mut out = String::from(if absolute { "/" } else { "./" });
        for (i, seg) in segments.iter().enumerate() {
            if i > 0 {
                out.push_str(glues[i % glues.len()]);
            }
            out.push_str(seg);
            if dotdot && i % 2 == 0 && i + 1 < segments.len() {
                out.push_str("/x/..");
            }
        }
        out
    }

    fn sensitive_leaf() -> impl Strategy<Value = String> {
        prop_oneof![
            ("(id_|\\.env|ID_)", "[a-z]{0,6}").prop_map(|(p, s)| format!("{p}{s}")),
            (
                "[a-z]{0,6}",
                prop::sample::select(vec![
                    "_key", ".key", ".pem", ".p12", ".pfx", ".kdbx", ".PEM"
                ])
            )
                .prop_map(|(s, e)| format!("{s}{e}")),
            prop::sample::select(vec![".netrc", ".pgpass", ".NETRC"]).prop_map(String::from),
            (
                "[a-z]{0,4}",
                prop::sample::select(vec!["secret", "Password", "passwd", "TOKEN", "credential"]),
                "[a-z.]{0,4}"
            )
                .prop_map(|(a, w, b)| format!("{a}{w}{b}")),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn files_in_sensitive_folders_are_sensitive(
            before in prop::collection::vec(plain(), 0..3),
            folder in prop::sample::select(vec![".ssh", ".gnupg", ".password-store", ".aws", ".kube"]),
            inside in prop::collection::vec(plain(), 1..3),
            absolute in any::<bool>(),
            glues in prop::collection::vec(glue(), 1..4),
            dotdot in any::<bool>(),
        ) {
            let mut segments = before;
            segments.push(folder.to_string());
            segments.extend(inside);
            let path = assemble(absolute, segments, &glues, dotdot);
            prop_assert!(sensitive_name(Path::new(&path)), "{path}");
            prop_assert!(is_sensitive(Path::new(&path)), "{path}");
        }

        #[test]
        fn sensitive_file_names_are_sensitive_anywhere(
            dirs in prop::collection::vec(plain(), 0..4),
            leaf in sensitive_leaf(),
            absolute in any::<bool>(),
            glues in prop::collection::vec(glue(), 1..4),
            dotdot in any::<bool>(),
            trailing in prop::sample::select(vec!["", "/", "/.", "//"]),
        ) {
            let mut segments = dirs;
            segments.push(leaf);
            let path = assemble(absolute, segments, &glues, dotdot) + trailing;
            prop_assert!(sensitive_name(Path::new(&path)), "{path}");
        }

        #[test]
        fn candidates_never_panic_and_stay_bounded(
            cmd in prop_oneof![
                ".{0,80}",
                "[a-z0-9 /~.$`'\"\\\\<>&|;(){}*?#=\n-]{0,120}",
            ],
        ) {
            let out = candidates(&cmd, Path::new("/w"), Some(Path::new("/h")));
            prop_assert!(out.len() <= MAX_CANDIDATES);
            let unique: HashSet<_> = out.iter().collect();
            prop_assert_eq!(unique.len(), out.len());
            prop_assert!(out.iter().all(|p| p.is_absolute()));
            let _ = candidates(&cmd, Path::new("/w"), None);
        }

        #[test]
        fn candidates_never_panic_on_arbitrary_text(cmd in any::<String>()) {
            let _ = candidates(&cmd, Path::new("/"), Some(Path::new("/h")));
        }
    }

    #[test]
    fn etc_shadow_is_sensitive_however_it_is_spelled() {
        if !Path::new("/etc/shadow").exists() {
            return;
        }
        for path in [
            "/etc/shadow",
            "//etc//shadow",
            "/etc/./shadow",
            "/etc/../etc/shadow",
            "/tmp/../etc/shadow",
            "/etc/ssh/../shadow",
            "/etc/shadow/",
            "/etc/gshadow-",
        ] {
            assert!(is_sensitive(Path::new(path)), "{path}");
        }
    }
}
