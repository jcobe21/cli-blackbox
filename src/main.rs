mod cli;
mod files;
mod parser;
mod recorder;
mod redact;
mod report;
mod store;
mod view;

use anyhow::{bail, Context};
use clap::Parser;
use time::UtcOffset;

use cli::{Cli, Command};

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let name = match cli.command {
        Command::Start { title, track_files } => {
            let code = recorder::start(&title, track_files)?;
            std::process::exit(code);
        }
        Command::List => {
            // Read while still single-threaded (see `time` docs on soundness).
            let local = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
            let sessions = store::list_sessions(&store::sessions_dir(&store::data_dir()?))?;
            view::list(&mut std::io::stdout().lock(), &sessions, local)?;
            return Ok(());
        }
        Command::Note { .. } => "note",
        Command::Attach { .. } => "attach",
        Command::Show { .. } => "show",
        Command::Report {
            id,
            llm,
            no_redact,
            redact_pii,
        } => {
            if llm.is_some() {
                bail!("`--llm` is not implemented yet; `bbx report {id}` writes the report without it");
            }
            let local = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
            let sessions = store::list_sessions(&store::sessions_dir(&store::data_dir()?))?;
            // Ids start with a date, so `last` can't be one.
            let session = if id == "last" {
                sessions
                    .into_iter()
                    .last()
                    .context("no sessions yet; `bbx start \"<title>\"` records one")?
            } else {
                sessions
                    .into_iter()
                    .find(|s| s.id == id)
                    .with_context(|| format!("no session `{id}`; `bbx list` shows the ids"))?
            };
            // On unless the user explicitly opts out (privacy by default).
            let redactor = (!no_redact).then(|| {
                redact::Redactor::new(if redact_pii {
                    redact::Scope::SecretsAndPii
                } else {
                    redact::Scope::Secrets
                })
            });
            let (path, redaction) = report::write(&session, local, redactor)?;
            eprintln!("{}", redaction.summary());
            eprintln!("bbx: report written to {}", path.display());
            return Ok(());
        }
    };
    bail!("`bbx {name}` is not implemented yet")
}
