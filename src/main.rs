/// `eprintln!` that ignores a failed write. bbx's stderr lines are messages
/// for the user; when stderr is closed or full (the terminal went away) the
/// work must still be done and the exit status kept, where `eprintln!`
/// would panic and exit 101 (QA-04).
macro_rules! say {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

// musl's allocator makes `bbx report` and `show` up to 2x slower; recording
// itself is bound by terminal I/O and doesn't change (ADR 010).
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

mod agent;
mod annotate;
mod cli;
mod context;
mod files;
mod import;
mod ipc;
mod parser;
mod recorder;
mod redact;
mod remove;
mod report;
mod store;
mod sys;
mod view;

use std::io::{IsTerminal, Write};

use anyhow::Result;
use clap::{CommandFactory, Parser};
use time::UtcOffset;

use cli::{Cli, ColorChoice, Command};

/// Colour only on a terminal and when `NO_COLOR` (no-color.org) is unset or
/// empty, unless the user forced it either way.
fn use_color(choice: ColorChoice) -> bool {
    match choice {
        ColorChoice::Always => true,
        ColorChoice::Never => false,
        ColorChoice::Auto => {
            std::io::stdout().is_terminal()
                && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
        }
    }
}

/// A reader that stops early (`bbx show last | head`, quitting `less`) closes
/// the pipe; Rust ignores SIGPIPE, so the next write fails with EPIPE. That
/// is the reader's choice, not an error worth an `Error:` line and status 1.
fn ignore_closed_pipe(result: Result<()>) -> Result<()> {
    match result {
        Err(err)
            if err.chain().any(|cause| {
                cause
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe)
            }) =>
        {
            Ok(())
        }
        other => other,
    }
}

/// Damaged lines in `events.jsonl` are skipped so the rest of the session
/// still shows (QA-07); one line on stderr says so, wherever stdout goes.
fn warn_skipped_lines(lines: &[usize]) {
    if let Some(summary) = store::bad_lines_summary(lines) {
        say!("bbx: warning: {summary}");
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Start {
            title,
            track_files,
            share,
        } => {
            let days = share.then_some(context::share::DEFAULT_DAYS);
            let code = recorder::start(&title, track_files, days)?;
            std::process::exit(code);
        }
        Command::List { json } => {
            let sessions = store::list_sessions(&store::sessions_dir(&store::data_dir()?))?;
            let printed = if json {
                view::list_json(&mut std::io::stdout().lock(), &sessions)
            } else {
                // Read while still single-threaded (see `time` docs on soundness).
                let local = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
                view::list(&mut std::io::stdout().lock(), &sessions, local)
            };
            ignore_closed_pipe(printed)
        }
        Command::Note { text, session } => annotate::note(&text, session.as_deref()),
        Command::Attach {
            path,
            force,
            max_size,
            session,
        } => annotate::attach(&path, force, max_size, session.as_deref()),
        Command::Show {
            id,
            output,
            failed,
            cmd,
            color,
        } => {
            let local = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
            let sessions = store::list_sessions(&store::sessions_dir(&store::data_dir()?))?;
            let session = store::resolve_session(&sessions, &id)?;
            // Lenient: a damaged session should still show what it can.
            let loaded = report::load_with(&session, true)?;
            warn_skipped_lines(&loaded.skipped_lines);
            let mut out = std::io::stdout().lock();
            let printed = match cmd {
                Some(n) => view::show_command(&mut out, &loaded, n),
                None => {
                    let opts = view::ShowOptions {
                        output,
                        failed,
                        color: use_color(color),
                    };
                    view::show(&mut out, &loaded, opts, local)
                }
            };
            ignore_closed_pipe(printed)
        }
        Command::Import {
            from:
                cli::ImportSource::ClaudeCode {
                    transcript,
                    latest: _,
                    session,
                    all,
                },
        } => {
            // clap guarantees a transcript unless --latest was given.
            import::claude_code(&import::Options {
                transcript,
                session,
                all,
            })
        }
        Command::Context {
            id,
            failures,
            last,
            cmd,
            max_chars,
            redact_pii,
        } => ignore_closed_pipe(context::run(&context::Options {
            target: id,
            failures,
            last: last.map(|n| usize::try_from(n).unwrap_or(usize::MAX)),
            cmd,
            max_chars: usize::try_from(max_chars).unwrap_or(usize::MAX),
            scope: if redact_pii {
                redact::Scope::SecretsAndPii
            } else {
                redact::Scope::Secrets
            },
        })),
        Command::Share { id, days } => {
            context::share::require_person("`bbx share`")?;
            let inside = std::env::var(recorder::SESSION_ENV).ok();
            let sessions = store::sessions_dir(&store::data_dir()?);
            let picked = context::pick(&sessions, id.as_deref(), inside.as_deref())?;
            let share = context::share::share(&picked.session, days, store::Timestamp::now())?;
            let local = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
            say!(
                "bbx: session {} shared with AI agents until {}; `bbx context` can read it, \
                 `bbx unshare {}` stops it.",
                picked.session.id,
                context::share::local_time(share.expires_at, local),
                picked.session.id
            );
            Ok(())
        }
        Command::Unshare { id } => {
            let inside = std::env::var(recorder::SESSION_ENV).ok();
            let sessions = store::sessions_dir(&store::data_dir()?);
            let picked = context::pick(&sessions, id.as_deref(), inside.as_deref())?;
            if context::share::unshare(&picked.session)? {
                say!(
                    "bbx: session {} is no longer shared with AI agents.",
                    picked.session.id
                );
            } else {
                say!("bbx: session {} was not shared.", picked.session.id);
            }
            Ok(())
        }
        Command::Rm { ids, yes } => {
            remove::remove(&store::sessions_dir(&store::data_dir()?), &ids, yes)?;
            Ok(())
        }
        Command::Completions { shell } => {
            let mut command = Cli::command();
            // clap_complete panics when its writer fails (full disk, closed
            // pipe), so render into memory and do the fallible write here.
            let mut script = Vec::new();
            clap_complete::generate(shell, &mut command, "bbx", &mut script);
            ignore_closed_pipe(std::io::stdout().write_all(&script).map_err(Into::into))
        }
        Command::Report {
            id,
            llm,
            model,
            dry_run,
            yes,
            max_prompt_chars,
            timeout,
            no_redact,
            redact_pii,
        } => {
            let local = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
            let sessions = store::list_sessions(&store::sessions_dir(&store::data_dir()?))?;
            let session = store::resolve_session(&sessions, &id)?;
            let scope = if redact_pii {
                redact::Scope::SecretsAndPii
            } else {
                redact::Scope::Secrets
            };
            // On unless the user explicitly opts out (privacy by default).
            let redactor = (!no_redact).then(|| redact::Redactor::new(scope));
            // report.md first, always: the write-up is extra and may fail.
            let (path, reported) = report::write(&session, local, redactor)?;
            warn_skipped_lines(&reported.skipped_lines);
            say!("{}", reported.redaction.summary());
            say!("bbx: report written to {}", path.display());
            let Some(llm) = llm else {
                return Ok(());
            };
            if no_redact {
                say!("bbx: --no-redact applies to report.md only; the LLM prompt is redacted");
            }
            let options = report::llm::Options {
                backend: match llm {
                    cli::LlmChoice::Ollama => report::llm::Backend::Ollama,
                    cli::LlmChoice::Anthropic => report::llm::Backend::Anthropic,
                },
                model,
                yes,
                dry_run,
                max_prompt_chars: usize::try_from(max_prompt_chars).unwrap_or(usize::MAX),
                timeout: std::time::Duration::from_secs(timeout),
                scope,
            };
            report::llm::run(&session, local, &options)
        }
    }
}
