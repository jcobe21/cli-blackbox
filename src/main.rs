mod cli;

use anyhow::bail;
use clap::Parser;

use cli::{Cli, Command};

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let name = match cli.command {
        Command::Start { .. } => "start",
        Command::Note { .. } => "note",
        Command::Attach { .. } => "attach",
        Command::List => "list",
        Command::Show { .. } => "show",
        Command::Report { .. } => "report",
    };
    bail!("`bbx {name}` is not implemented yet")
}
