//! Command-line interface definitions.
//!
//! Kept separate from `main.rs` so the argument surface can be reviewed (and
//! tested) on its own, without any of the recording machinery.

use std::path::PathBuf;

use clap::{Parser, Subcommand, ValueEnum};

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
