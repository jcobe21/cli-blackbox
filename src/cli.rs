//! Command-line interface definitions.
//!
//! Kept separate from `main.rs` so the argument surface can be reviewed (and
//! tested) on its own, without any of the recording machinery.

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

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

/// A flight recorder for technical terminal sessions.
#[derive(Debug, Parser)]
#[command(name = "bbx", version, about, long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Start a recorded shell session.
    Start {
        /// Human-readable title for the session.
        title: String,
        /// Also save the changes made to files named in commands (off by default).
        #[arg(long, long_help = TRACK_FILES_LONG_HELP)]
        track_files: bool,
    },
    /// Add a note to the running session (use from inside a session).
    Note {
        /// Free-form text to record.
        text: String,
    },
    /// Copy a file into the running session (use from inside a session).
    Attach {
        /// File to attach.
        path: PathBuf,
    },
    /// List recorded sessions.
    List,
    /// Show the timeline of a session.
    Show {
        /// Session id (as printed by `bbx list`).
        id: String,
    },
    /// Generate a Markdown report for a session.
    Report {
        /// Session id (as printed by `bbx list`).
        id: String,
        /// Optionally enrich the report with an LLM. Without this flag the
        /// report is fully deterministic and nothing leaves the machine.
        #[arg(long, value_enum)]
        llm: Option<LlmChoice>,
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
