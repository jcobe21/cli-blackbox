mod cli;
mod files;
mod parser;
mod recorder;
mod store;
mod view;

use anyhow::bail;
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
        Command::Report { .. } => "report",
    };
    bail!("`bbx {name}` is not implemented yet")
}
