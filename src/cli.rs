//! Command-line interface definitions.
//!
//! Kept separate from `main.rs` so the argument surface can be reviewed (and
//! tested) on its own, without any of the recording machinery.

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};
use clap_complete::Shell;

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
  bbx show last                   the timeline of the latest session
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

`note` and `attach` are planned and not implemented yet.";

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

const SESSION_ID_HELP: &str = "\
Session id as printed by `bbx list`, an unambiguous start of one \
(e.g. 20261022-14), or `last` for the most recent.";

const SHOW_LONG_ABOUT: &str = "\
Show the timeline of a session in the terminal.

One line per command: time since the start (+00:12), how long it took,
its status and the command line. The folder is printed when it changes.
Notes (\u{1F4DD}) and attachments (\u{1F4CE}) appear in order, and in
--track-files recordings the files each command changed are listed under it.

Status:
  \u{2713}      succeeded
  \u{2717} N    failed with exit status N
  \u{26A1}      interrupted with Ctrl-C
  \u{2026}      never finished (still running, or the recording was cut off)

Works on sessions that are still recording or were cut off.
Colour is used only when writing to a terminal and NO_COLOR is not set.";

const SHOW_AFTER_LONG_HELP: &str = "\
Examples:
  bbx show last                 timeline of the latest session
  bbx show 20261022-14 -o       ...with each command's output
  bbx show last --failed        only what failed, with its output
  bbx show last --cmd 3         everything command 3 printed, cleaned up
  bbx show last --cmd 3 | less";

const RM_LONG_ABOUT: &str = "\
Delete recorded sessions, including their output, diffs and attachments.

Asks for confirmation on a terminal; use --yes to skip it (needed in
scripts). This cannot be undone.

A session that is still recording is refused when it is the one you are
inside (BBX_SESSION_ID). A session without an end record may be recording
in another terminal or may have been cut off; bbx cannot tell which, so it
warns before deleting it.";

const RM_AFTER_LONG_HELP: &str = "\
Examples:
  bbx rm 20261022-143000-fix-nginx
  bbx rm 20261022-14 --yes
  bbx rm last";

const COMPLETIONS_LONG_ABOUT: &str = "\
Print a shell completion script to standard output.

Install it once, then restart the shell:
  bash:        bbx completions bash > ~/.local/share/bash-completion/completions/bbx
  zsh:         bbx completions zsh > ~/.zfunc/_bbx   (with ~/.zfunc in your fpath)
  fish:        bbx completions fish > ~/.config/fish/completions/bbx.fish
  elvish:      bbx completions elvish > ~/.config/elvish/lib/bbx.elv
  powershell:  bbx completions powershell >> $PROFILE";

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
    List {
        /// Print JSON (an array of sessions) instead of a table, for scripts.
        #[arg(long)]
        json: bool,
    },
    /// Show the timeline of a session.
    #[command(long_about = SHOW_LONG_ABOUT, after_long_help = SHOW_AFTER_LONG_HELP)]
    Show {
        #[arg(help = "Session id, unique id prefix or `last`", long_help = SESSION_ID_HELP)]
        id: String,
        /// Also print each command's output.
        #[arg(short, long, conflicts_with = "cmd")]
        output: bool,
        /// Only failed, interrupted and unfinished commands, with their output.
        #[arg(long, conflicts_with = "cmd")]
        failed: bool,
        /// Print the full cleaned output of command number N and nothing else.
        #[arg(long, value_name = "N")]
        cmd: Option<usize>,
        /// When to use colour.
        #[arg(long, value_enum, default_value_t = ColorChoice::Auto)]
        color: ColorChoice,
    },
    /// Delete recorded sessions.
    #[command(long_about = RM_LONG_ABOUT, after_long_help = RM_AFTER_LONG_HELP)]
    Rm {
        #[arg(required = true, help = "Session ids, unique id prefixes or `last`", long_help = SESSION_ID_HELP)]
        ids: Vec<String>,
        /// Don't ask for confirmation.
        #[arg(short, long)]
        yes: bool,
    },
    /// Print a shell completion script.
    #[command(long_about = COMPLETIONS_LONG_ABOUT)]
    Completions {
        /// Shell to generate the script for.
        #[arg(value_enum)]
        shell: Shell,
    },
    /// Write a readable Markdown report of a session.
    #[command(long_about = REPORT_LONG_ABOUT)]
    Report {
        #[arg(help = "Session id, unique id prefix or `last`", long_help = SESSION_ID_HELP)]
        id: String,
        /// Also have an LLM write up the report [not implemented yet].
        #[arg(long, value_enum)]
        llm: Option<LlmChoice>,
    },
}

/// When `bbx show` uses colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ColorChoice {
    /// Only when writing to a terminal and NO_COLOR is not set.
    Auto,
    Always,
    Never,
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
        insta::assert_snapshot!("show_long_help", help(&["bbx", "show", "--help"]));
        insta::assert_snapshot!("rm_long_help", help(&["bbx", "rm", "--help"]));
        insta::assert_snapshot!(
            "completions_long_help",
            help(&["bbx", "completions", "--help"])
        );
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
