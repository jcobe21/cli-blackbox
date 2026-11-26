//! Command-line interface definitions.
//!
//! Kept separate from `main.rs` so the argument surface can be reviewed (and
//! tested) on its own, without any of the recording machinery.

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

const LONG_ABOUT: &str = "\
A flight recorder for technical terminal sessions.

Start a recording, work in your terminal as usual, and bbx keeps what
happened: every command with its folder, timing, exit code and output.
Everything stays on this machine.";

const AFTER_HELP: &str = "\
Run `bbx --help` for a quick start, or `bbx <command> --help` for details.";

const AFTER_LONG_HELP: &str = "\
Quick start:
  bbx start \"api timeout test\"    record a session; type `exit` to stop
  bbx start --track-files \"fix\"   ...and save the changes made to files
  bbx note swapped the cable      inside a session: add a note
  bbx attach scope.png            inside a session: keep a copy of a file
  bbx list                        see your recorded sessions
  bbx report <id>                 write report.md, a readable account
  bbx report last                 ...of the most recent session

Sessions are kept in ~/.local/share/cli-blackbox/sessions/<id>/:
  meta.json      title, host, user, start and end time
  events.jsonl   one line per event (command started, finished, ...)
  output.raw     the terminal output exactly as you saw it
  diffs/         with --track-files: the changes made to files
  attachments/   files added with `bbx attach`
  report.md      written by `bbx report`

Environment:
  BBX_DATA_DIR         keep sessions in $BBX_DATA_DIR/sessions/ instead
  BBX_SESSION_ID       set inside a recording; bbx refuses to nest recordings
  BBX_SESSION_SOCKET   set inside a recording; where `bbx note` and
                       `bbx attach` reach the recorder

`show` is planned and not implemented yet.";

const START_LONG_ABOUT: &str = "\
Start a recorded bash session.

bbx opens your usual bash (your ~/.bashrc, prompt and aliases) and records
every command: what you typed, the folder, start and end time, exit code
and the output exactly as you saw it. Type `exit` or press Ctrl-D to stop.
If the terminal or SSH connection drops, what was recorded is kept.

Your keystrokes are not recorded, so passwords typed at a hidden prompt
(sudo, ssh) are not saved. Anything shown on screen is.";

const START_AFTER_LONG_HELP: &str = "\
Examples:
  bbx start \"Checkout API test fails\"
  bbx start --track-files \"fix nginx config\"

Redo saved file changes (on this or another machine), checking first:
  cd ~/.local/share/cli-blackbox/sessions/<id>
  patch -d / -p1 --dry-run < diffs/<n>.diff
  patch -d / -p1 < diffs/<n>.diff";

const TRACK_FILES_LONG_HELP: &str = "\
Also save the changes your commands make to the files they name.

When a command names a file (`nano notes.txt`, `sed -i ... app.conf`,
`echo x > out.txt`), bbx compares the file before and after the command.
If it changed, the session notes whether it was created, modified or
deleted, its size and the lines added and removed, and saves the change
itself as a diff in the session's diffs/ folder.

Never read, only noted by name:
  - binary files and files over 1 MiB;
  - anything in a .ssh, .gnupg, .password-store, .aws or .kube folder;
  - .env*, .netrc, .pgpass, id_*, *.key, *_key, *.pem, *.p12, *.pfx, *.kdbx;
  - names containing secret, password, passwd, token or credential;
  - /etc/shadow and /etc/gshadow.
The old content of a deleted file is never saved.

Not tracked: files a command changes without naming them (make, git
checkout, package managers), and names bbx can't work out without running
the shell ($VAR, *.txt, ~user).";

const LIST_LONG_ABOUT: &str = "\
List recorded sessions, oldest first.

Columns:
  ID         session id, also the folder name
  STARTED    local start time
  DURATION   `unfinished` while recording, or if bbx was killed
  CMDS       commands run, not counting the final `exit`
  TITLE      title given to `bbx start`

A `?` means part of the session's files is damaged. The session is still
listed so you can look at what was saved.";

const REPORT_LONG_ABOUT: &str = "\
Write a readable Markdown report of a session.

The report is saved as report.md in the session folder (replacing an older
one) and has: a summary, a timeline, every command with its output, what
failed and whether it was tried again, the files changed (with
--track-files) or the commands that removed, moved or copied files
(without it), the commands to reproduce the work, and open questions.

`bbx report last` reports on the most recent session.

Output is cleaned up: colours and progress-bar redraws are removed, and
full-screen programs (nano, vi, less) are noted instead of shown. Long
output is trimmed to its start, the lines that look like errors or
warnings, and its end; the full output stays in output.raw.

The report is made on this machine, without an LLM, and is not redacted:
it contains everything that was on screen. Check it before sharing.";

const NOTE_LONG_ABOUT: &str = "\
Add a note to the running session.

Run it inside a recorded shell to say what you just tried, saw or decided.
The note goes into the timeline between the commands around it, and into
the report. It prints nothing when it works.

Quotes are optional: the words are joined with spaces. Quote the note if it
has characters the shell would interpret (; | & > $ ! ' \"). A note that
starts with `-` goes after `--`. With `-` alone, the note is read from
stdin (up to 64 KiB).

Forgot to note something? `--session last` adds it to the most recent
finished session, after its end.";

const NOTE_AFTER_LONG_HELP: &str = "\
Examples:
  bbx note restarted the db, now tests pass
  bbx note \"rebooted the board; error is gone\"
  bbx note -- -v made no difference
  dmesg | tail -3 | bbx note -
  bbx note --session last \"root cause: loose cable\"";

const ATTACH_LONG_ABOUT: &str = "\
Copy a file into the running session.

The copy goes to the session's attachments/ folder (a file with the same
name becomes name-2.ext, ...), and the timeline and report say where it
came from. Take a scope capture, a log or a config as it was right then:
later changes to the original don't affect the copy.

Refused: folders (pack them with tar first), devices and pipes, files over
--max-size (50M by default), and, unless --force, files that look like
they hold secrets, by the same rules as `bbx start --track-files`:
  - anything in a .ssh, .gnupg, .password-store, .aws or .kube folder;
  - .env*, .netrc, .pgpass, id_*, *.key, *_key, *.pem, *.p12, *.pfx, *.kdbx;
  - names containing secret, password, passwd, token or credential;
  - /etc/shadow and /etc/gshadow.

It prints nothing when it works. `--session last` adds the file to the
most recent finished session instead.";

const ATTACH_AFTER_LONG_HELP: &str = "\
Examples:
  bbx attach ./scope_capture.png
  bbx attach --max-size 200M /var/log/deploy.log
  bbx attach --session last ~/Downloads/datasheet.pdf";

/// A flight recorder for technical terminal sessions.
#[derive(Debug, Parser)]
#[command(
    name = "bbx",
    version,
    about,
    long_about = LONG_ABOUT,
    after_help = AFTER_HELP,
    after_long_help = AFTER_LONG_HELP,
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Start a recorded shell session.
    #[command(long_about = START_LONG_ABOUT, after_long_help = START_AFTER_LONG_HELP)]
    Start {
        /// Human-readable title for the session, e.g. "fix the timeout".
        title: String,
        /// Also save the changes made to files named in commands (off by default).
        #[arg(long, long_help = TRACK_FILES_LONG_HELP)]
        track_files: bool,
    },
    /// Add a note to the running session.
    #[command(long_about = NOTE_LONG_ABOUT, after_long_help = NOTE_AFTER_LONG_HELP)]
    Note {
        /// The note; several words are joined with spaces. `-` reads it from stdin.
        #[arg(required = true, num_args = 1.., value_name = "TEXT")]
        text: Vec<String>,
        /// Add it to a finished session instead: an id from `bbx list`, or `last`.
        #[arg(long, value_name = "ID")]
        session: Option<String>,
    },
    /// Copy a file into the running session.
    #[command(long_about = ATTACH_LONG_ABOUT, after_long_help = ATTACH_AFTER_LONG_HELP)]
    Attach {
        /// File to attach.
        path: PathBuf,
        /// Attach it even if it looks like it holds secrets.
        #[arg(long)]
        force: bool,
        /// Largest file accepted, e.g. 200M or 1G.
        #[arg(long, value_name = "SIZE", default_value = "50M", value_parser = parse_size)]
        max_size: u64,
        /// Add it to a finished session instead: an id from `bbx list`, or `last`.
        #[arg(long, value_name = "ID")]
        session: Option<String>,
    },
    /// List recorded sessions.
    #[command(long_about = LIST_LONG_ABOUT)]
    List,
    /// Show the timeline of a session [not implemented yet].
    Show {
        /// Session id (as printed by `bbx list`).
        id: String,
    },
    /// Write a readable Markdown report of a session.
    #[command(long_about = REPORT_LONG_ABOUT)]
    Report {
        /// Session id (as printed by `bbx list`), or `last` for the most recent.
        id: String,
        /// Also have an LLM write up the report [not implemented yet].
        #[arg(long, value_enum)]
        llm: Option<LlmChoice>,
    },
}

/// `--max-size`: bytes, or a number with K, M or G (powers of 1024; `MiB`
/// and `MB` are read the same), so the limit is easy to type.
fn parse_size(text: &str) -> Result<u64, String> {
    let lower = text.trim().to_ascii_lowercase();
    let digits_end = lower
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(lower.len());
    let (number, unit) = lower.split_at(digits_end);
    let shift = match unit.trim() {
        "" | "b" => 0,
        "k" | "kb" | "kib" => 10,
        "m" | "mb" | "mib" => 20,
        "g" | "gb" | "gib" => 30,
        _ => return Err(format!("`{text}` is not a size; try 50M or 1G")),
    };
    let number: u64 = number
        .parse()
        .map_err(|_| format!("`{text}` is not a size; try 50M or 1G"))?;
    let bytes = number
        .checked_mul(1 << shift)
        .ok_or_else(|| format!("`{text}` is too large"))?;
    if bytes == 0 {
        return Err("the size must be more than 0".into());
    }
    Ok(bytes)
}

/// LLM providers that can enrich a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LlmChoice {
    /// Local model served by Ollama.
    Ollama,
    /// Anthropic API (requires an API key).
    Anthropic,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn start_parses_track_files() {
        let cli = Cli::try_parse_from(["bbx", "start", "--track-files", "fix"]).unwrap();
        match cli.command {
            Command::Start { title, track_files } => {
                assert_eq!(title, "fix");
                assert!(track_files);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    /// The help text exactly as printed for `args`, for review in snapshots.
    fn help(args: &[&str]) -> String {
        let err = Cli::try_parse_from(args).unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::DisplayHelp);
        err.render().to_string()
    }

    #[test]
    fn help_texts() {
        insta::assert_snapshot!("short_help", help(&["bbx", "-h"]));
        insta::assert_snapshot!("long_help", help(&["bbx", "--help"]));
        insta::assert_snapshot!("start_short_help", help(&["bbx", "start", "-h"]));
        insta::assert_snapshot!("start_long_help", help(&["bbx", "start", "--help"]));
        insta::assert_snapshot!("list_long_help", help(&["bbx", "list", "--help"]));
        insta::assert_snapshot!("note_long_help", help(&["bbx", "note", "--help"]));
        insta::assert_snapshot!("attach_long_help", help(&["bbx", "attach", "--help"]));
    }

    #[test]
    fn note_words_are_kept_apart_from_options() {
        let cli = Cli::try_parse_from(["bbx", "note", "fixed", "it", "--session", "last"]).unwrap();
        match cli.command {
            Command::Note { text, session } => {
                assert_eq!(text, ["fixed", "it"]);
                assert_eq!(session.as_deref(), Some("last"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
        let cli = Cli::try_parse_from(["bbx", "note", "-"]).unwrap();
        assert!(matches!(cli.command, Command::Note { text, .. } if text == ["-"]));
        assert!(Cli::try_parse_from(["bbx", "note"]).is_err());
    }

    #[test]
    fn attach_defaults_to_a_50_mib_limit() {
        let cli = Cli::try_parse_from(["bbx", "attach", "x.png"]).unwrap();
        match cli.command {
            Command::Attach {
                path,
                force,
                max_size,
                session,
            } => {
                assert_eq!(path, PathBuf::from("x.png"));
                assert!(!force);
                assert_eq!(max_size, 50 * 1024 * 1024);
                assert!(session.is_none());
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn sizes_take_binary_units() {
        assert_eq!(parse_size("1048576"), Ok(1 << 20));
        assert_eq!(parse_size("200M"), Ok(200 << 20));
        assert_eq!(parse_size("200MiB"), Ok(200 << 20));
        assert_eq!(parse_size("1g"), Ok(1 << 30));
        assert_eq!(parse_size("512 KB"), Ok(512 << 10));
        assert!(parse_size("0").is_err());
        assert!(parse_size("M").is_err());
        assert!(parse_size("1.5G").is_err());
        assert!(parse_size("12T").is_err());
        assert!(parse_size("99999999999999999G").is_err());
    }

    #[test]
    fn report_parses_llm_flag() {
        let cli = Cli::try_parse_from(["bbx", "report", "abc", "--llm", "ollama"]).unwrap();
        match cli.command {
            Command::Report { id, llm } => {
                assert_eq!(id, "abc");
                assert_eq!(llm, Some(LlmChoice::Ollama));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }
}
