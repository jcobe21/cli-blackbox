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
  bbx list                        see your recorded sessions
  bbx report <id>                 write report.md, a readable account
  bbx report last                 ...of the most recent session

Sessions are kept in ~/.local/share/cli-blackbox/sessions/<id>/:
  meta.json      title, host, user, start and end time
  events.jsonl   one line per event (command started, finished, ...)
  output.raw     the terminal output exactly as you saw it
  diffs/         with --track-files: the changes made to files
  report.md      written by `bbx report`

Environment:
  BBX_DATA_DIR     keep sessions in $BBX_DATA_DIR/sessions/ instead
  BBX_SESSION_ID   set inside a recording; bbx refuses to nest recordings

`note`, `attach` and `show` are planned and not implemented yet.";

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

The report is made on this machine, without an LLM.

Secrets are redacted: tokens and keys in known formats (GitHub, GitLab,
Slack, Stripe, Google, AWS, OpenAI, Anthropic, npm, JWTs, private key
blocks), passwords in URLs and command lines (mysql -p..., sshpass -p,
--password ...), values of password=, token=, secret=, api_key=,
Authorization: headers and the like, and random-looking strings right
after a word like key or token. Each is replaced with [REDACTED:<rule>],
and the report says how many were replaced by which rule. Emails, IP
addresses, host names, git hashes and UUIDs are kept. The rules can miss a
secret with no known format or name: check the report before sharing.

Only report.md is redacted. events.jsonl, output.raw and diffs/ keep
everything exactly as recorded, so nothing is lost; don't share those.";

const NO_REDACT_LONG_HELP: &str = "\
Don't redact secrets: the report shows everything that was on screen,
passwords and tokens included. It says so at the top.";

const REDACT_PII_LONG_HELP: &str = "\
Also redact email addresses and IPv4 addresses (127.x and 0.0.0.0 are
kept). Host names are always kept.";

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
    /// Add a note to the running session [not implemented yet].
    Note {
        /// Free-form text to record.
        text: String,
    },
    /// Copy a file into the running session [not implemented yet].
    Attach {
        /// File to attach.
        path: PathBuf,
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
        /// Show secrets as recorded instead of redacting them.
        #[arg(long, long_help = NO_REDACT_LONG_HELP)]
        no_redact: bool,
        /// Also redact email and IPv4 addresses.
        #[arg(long, long_help = REDACT_PII_LONG_HELP, conflicts_with = "no_redact")]
        redact_pii: bool,
    },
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
        insta::assert_snapshot!("report_long_help", help(&["bbx", "report", "--help"]));
    }

    #[test]
    fn report_redacts_unless_told_not_to() {
        let parse = |args: &[&str]| match Cli::try_parse_from(args).unwrap().command {
            Command::Report {
                no_redact,
                redact_pii,
                ..
            } => (no_redact, redact_pii),
            other => panic!("unexpected command: {other:?}"),
        };
        assert_eq!(parse(&["bbx", "report", "x"]), (false, false));
        assert_eq!(parse(&["bbx", "report", "x", "--no-redact"]), (true, false));
        assert_eq!(
            parse(&["bbx", "report", "x", "--redact-pii"]),
            (false, true)
        );
        let both = Cli::try_parse_from(["bbx", "report", "x", "--no-redact", "--redact-pii"]);
        assert_eq!(
            both.unwrap_err().kind(),
            clap::error::ErrorKind::ArgumentConflict
        );
    }

    #[test]
    fn report_parses_llm_flag() {
        let cli = Cli::try_parse_from(["bbx", "report", "abc", "--llm", "ollama"]).unwrap();
        match cli.command {
            Command::Report { id, llm, .. } => {
                assert_eq!(id, "abc");
                assert_eq!(llm, Some(LlmChoice::Ollama));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }
}
