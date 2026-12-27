//! Renders a loaded [`Session`] as Markdown (ADR 004, point 3).
//!
//! Pure function of its input, so the output is snapshot-tested: the same
//! session and time zone always give the same bytes.

use std::fmt::Write as _;

use time::format_description::BorrowedFormatItem;
use time::macros::format_description;
use time::UtcOffset;

use super::compact;
use super::{Command, Entry, Redaction, Session};
use crate::redact::Scope;
use crate::store::{Change, FileChange, Skip, Timestamp};

/// Diff lines shown per command before pointing to the diff file.
const MAX_DIFF_LINES: usize = 60;
/// Command text in the timeline table and headings is shortened beyond this.
const MAX_CMD_CHARS: usize = 80;
/// Output lines quoted under "What failed".
const FAILED_TAIL: usize = 5;
/// How many commands after a failure are searched for another try with the
/// same program. Further away it is more likely a new task than a retry.
const RETRY_WINDOW: usize = 5;

/// Programs that remove, move or overwrite files, with what they do. Without
/// `--track-files` nothing records their effect, so the report lists them.
const FILE_WRITERS: &[(&str, &str)] = &[
    ("rm", "removed"),
    ("rmdir", "removed"),
    ("unlink", "removed"),
    ("shred", "removed"),
    ("mv", "moved"),
    ("cp", "copied"),
    ("rsync", "copied"),
    ("install", "copied"),
    ("ln", "linked"),
    ("dd", "wrote"),
    ("truncate", "truncated"),
];

/// Commands left out of "How to reproduce" when they don't redirect output:
/// they only look at things.
const VIEWERS: &[&str] = &[
    "ls", "ll", "pwd", "cat", "less", "more", "head", "tail", "man", "clear", "history",
];
/// Interactive editors, whose recorded changes are replayed with `patch`.
const EDITORS: &[&str] = &[
    "nano", "pico", "vi", "vim", "nvim", "view", "emacs", "micro", "joe", "mcedit", "ne", "hx",
    "kak",
];

const DATE: &[BorrowedFormatItem<'static>] = format_description!("[year]-[month]-[day]");
const TIME: &[BorrowedFormatItem<'static>] = format_description!("[hour]:[minute]:[second]");
const OFFSET: &[BorrowedFormatItem<'static>] =
    format_description!("[offset_hour sign:mandatory]:[offset_minute]");

pub fn render(session: &Session, local: UtcOffset) -> String {
    let mut md = String::new();
    let commands: Vec<&Command> = session
        .entries
        .iter()
        .filter_map(|e| match e {
            Entry::Command(c) => Some(c),
            _ => None,
        })
        .collect();

    header(&mut md, session, local);
    summary(&mut md, session, &commands);
    timeline(&mut md, session, local);
    command_details(&mut md, &commands, local);
    what_failed(&mut md, &commands);
    if session.meta.track_files {
        files_changed(&mut md, &commands);
    } else {
        files_touched(&mut md, &commands);
    }
    reproduce(&mut md, session, &commands);
    open_questions(&mut md, session, &commands);
    let _ = writeln!(
        md,
        "---\n\n*Written by bbx {} from the recorded session, without an LLM. \
         Full output: `output.raw` in the session folder.*",
        env!("CARGO_PKG_VERSION")
    );
    md
}

fn header(md: &mut String, session: &Session, local: UtcOffset) {
    let meta = &session.meta;
    let start = meta.started_at.at_offset(local);
    let when = match meta.ended_at {
        Some(end) => {
            let end_local = end.at_offset(local);
            let end_text = if end_local.date() == start.date() {
                fmt(end_local, TIME)
            } else {
                format!("{} {}", fmt(end_local, DATE), fmt(end_local, TIME))
            };
            format!(
                "{} {} → {} (UTC{}), {}",
                fmt(start, DATE),
                fmt(start, TIME),
                end_text,
                fmt(start, OFFSET),
                crate::view::format_duration(end.datetime() - meta.started_at.datetime())
            )
        }
        None => format!(
            "{} {} (UTC{}), did not finish normally",
            fmt(start, DATE),
            fmt(start, TIME),
            fmt(start, OFFSET)
        ),
    };
    let tracking = if meta.track_files {
        "file tracking on"
    } else {
        "file tracking off"
    };
    let _ = write!(
        md,
        "# {}\n\n\
         - **When:** {when}\n\
         - **Where:** {}@{} · {} · started in {}\n\
         - **Session:** {} · {tracking}\n\n\
         > {}\n\n",
        meta.title.trim(),
        meta.user,
        meta.host,
        meta.shell,
        code(&meta.cwd),
        code(&session.id),
        redaction_line(&session.redaction),
    );
}

/// Says whether the report was redacted and by which rules, so a reader
/// knows what the placeholders are and what was left in on purpose.
fn redaction_line(redaction: &Redaction) -> String {
    let (scope, findings) = match redaction {
        Redaction::Off => {
            return "**Not redacted** (`--no-redact`). This report shows everything that \
                    was on screen, including any password or token that was printed. \
                    Check it before sharing."
                .to_string();
        }
        Redaction::On { scope, findings } => (scope, findings),
    };
    let what = if findings.is_empty() {
        "no secrets found".to_string()
    } else {
        format!("{findings} replaced with `[REDACTED:<rule>]`")
    };
    let kept = match scope {
        Scope::Secrets => "Emails, IP addresses and host names are kept.",
        Scope::SecretsAndPii => "Emails and IPv4 addresses are redacted too.",
    };
    format!(
        "**Redacted:** {what}. {kept} The rules can miss a secret with no known \
         format or name, so check before sharing. The files in the session folder \
         are not redacted."
    )
}

fn summary(md: &mut String, session: &Session, commands: &[&Command]) {
    md.push_str("## Summary\n\n");
    let count = |f: fn(&Command) -> bool| commands.iter().filter(|c| f(c)).count();
    let parts: Vec<String> = [
        (count(|c| c.finished() && c.exit_code == Some(0)), "ok"),
        (count(Command::failed), "failed"),
        (count(|c| c.exit_code == Some(130)), "stopped with Ctrl-C"),
        (count(Command::interrupted_without_status), "interrupted"),
        (count(Command::background), "in background"),
        (
            count(|c| !c.finished() && !c.background()),
            "never finished",
        ),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| format!("{n} {what}"))
    .collect();
    let _ = if parts.is_empty() {
        writeln!(md, "- No commands were run.")
    } else {
        writeln!(
            md,
            "- {}: {}.",
            plural(commands.len(), "command", "commands"),
            parts.join(", ")
        )
    };
    let by_ai: Vec<&str> = commands
        .iter()
        .filter_map(|c| c.assistant().map(|a| a.name.as_str()))
        .collect();
    if !by_ai.is_empty() {
        let mut names = by_ai.clone();
        names.sort_unstable();
        names.dedup();
        let _ = writeln!(
            md,
            "- {} run by an AI assistant ({}), imported from its transcript and marked **AI**.",
            if by_ai.len() == commands.len() {
                "All of them were".to_string()
            } else {
                format!(
                    "{} of them {}",
                    by_ai.len(),
                    if by_ai.len() == 1 { "was" } else { "were" }
                )
            },
            names.join(", ")
        );
    }
    if session.meta.track_files {
        let files = changed_paths(commands).len();
        let _ = writeln!(md, "- {} changed.", plural(files, "file", "files"));
    } else {
        let touched = commands
            .iter()
            .filter(|c| !file_actions(c).is_empty())
            .count();
        if touched > 0 {
            let _ = writeln!(
                md,
                "- File tracking was off: {} removed, moved or copied files \
                 with no record of what changed (see \"Files touched\").",
                plural(touched, "command", "commands")
            );
        } else {
            md.push_str(
                "- File tracking was off: edits made with commands aren't recorded \
                 (`bbx start --track-files` records them).\n",
            );
        }
    }
    let notes = session
        .entries
        .iter()
        .filter(|e| matches!(e, Entry::Note { .. }))
        .count();
    if notes > 0 {
        let _ = writeln!(md, "- {}.", plural(notes, "note", "notes"));
    }
    for warning in &session.warnings {
        let _ = writeln!(md, "- **Warning:** {warning}");
    }
    md.push('\n');
}

fn timeline(md: &mut String, session: &Session, local: UtcOffset) {
    md.push_str("## Timeline\n\n");
    if session.entries.is_empty() {
        md.push_str("Nothing was recorded.\n\n");
        return;
    }
    md.push_str("| # | Time | Took | Result | Command |\n|--:|---|--:|---|---|\n");
    for entry in &session.entries {
        let _ = match entry {
            Entry::Command(c) => writeln!(
                md,
                "| {} | {} | {} | {} | {} |",
                c.number,
                clock(c.started_at, local),
                took(c),
                result(c),
                table_cell(&format!("{}{}", ai(c), code(&short(&c.cmd))))
            ),
            Entry::Note { at, text, by } => writeln!(
                md,
                "|  | {} |  | note | {}{} |",
                clock(*at, local),
                agent_mark(by.as_deref()),
                table_cell(&short(text))
            ),
            Entry::Attachment {
                at,
                original_path,
                stored_as,
                by,
            } => writeln!(
                md,
                "|  | {} |  | attached | {}{}, saved as {} |",
                clock(*at, local),
                agent_mark(by.as_deref()),
                table_cell(&code(original_path)),
                table_cell(&code(stored_as))
            ),
        };
    }
    md.push('\n');
}

fn command_details(md: &mut String, commands: &[&Command], local: UtcOffset) {
    if commands.is_empty() {
        return;
    }
    md.push_str("## Commands\n\n");
    let mut cwd: Option<&str> = None;
    for c in commands {
        let mark = if c.assistant().is_some() { " (AI)" } else { "" };
        let _ = writeln!(md, "### {}. {}{mark}\n", c.number, code(&short(&c.cmd)));
        if short(&c.cmd) != c.cmd {
            fenced(md, "bash", c.cmd.lines());
        }
        let mut facts = vec![clock(c.started_at, local), result(c)];
        if c.finished() {
            facts.insert(1, took(c));
        }
        if cwd != Some(c.cwd.as_str()) {
            facts.push(format!("in {}", code(&c.cwd)));
            cwd = Some(&c.cwd);
        }
        if let Some(a) = c.assistant() {
            facts.push(match &a.description {
                Some(why) => format!("run by {}: {}", a.name, why.trim()),
                None => format!("run by {}", a.name),
            });
        }
        let _ = writeln!(md, "{}\n", facts.join(" · "));

        if c.output.full_screen {
            md.push_str("Full-screen program: its screen is not shown.\n\n");
        }
        let lines = compact::compact(&c.output.lines, c.failed() || !c.finished());
        if !lines.is_empty() {
            fenced(md, "text", lines.iter().map(String::as_str));
        } else if !c.output.full_screen {
            md.push_str("No output.\n\n");
        }

        if !c.files.is_empty() {
            md.push_str("Files changed:\n\n");
            for f in &c.files {
                let _ = writeln!(md, "- {}", file_line(f));
            }
            md.push('\n');
        }
        if let Some((path, text)) = &c.diff {
            let all: Vec<&str> = text.lines().collect();
            fenced(md, "diff", all.iter().take(MAX_DIFF_LINES).copied());
            if all.len() > MAX_DIFF_LINES {
                let _ = writeln!(
                    md,
                    "{} more diff lines in {}.\n",
                    all.len() - MAX_DIFF_LINES,
                    code(path)
                );
            }
        }
    }
}

fn what_failed(md: &mut String, commands: &[&Command]) {
    md.push_str("## What failed\n\n");
    let failed: Vec<&&Command> = commands
        .iter()
        .filter(|c| c.failed() || c.interrupted())
        .collect();
    if failed.is_empty() {
        md.push_str("Nothing failed.\n\n");
        return;
    }
    for c in failed {
        let _ = writeln!(
            md,
            "- **#{}** {}{}: {}.{}",
            c.number,
            ai(c),
            code(&short(&c.cmd)),
            result(c),
            retry(c, commands)
        );
        let tail = &c.output.lines[c.output.lines.len().saturating_sub(FAILED_TAIL)..];
        if !tail.is_empty() {
            md.push('\n');
            let mut block = String::new();
            fenced(&mut block, "text", tail.iter().map(String::as_str));
            // Indented so the block belongs to the list item.
            for line in block.lines() {
                let _ = writeln!(md, "{}", format!("  {line}").trim_end());
            }
        }
    }
    // A quoted block already ends with a blank line.
    if !md.ends_with("\n\n") {
        md.push('\n');
    }
}

/// What happened next to a failed command: the next command with the same
/// program, if it came soon after. Said as a fact, not as "the fix": bbx
/// can't tell whether it was one.
fn retry(failed: &Command, commands: &[&Command]) -> String {
    let program = first_program(&failed.cmd);
    if program.is_empty() {
        return String::new();
    }
    let mut later = commands
        .iter()
        .filter(|c| c.number > failed.number)
        .filter(|c| first_program(&c.cmd) == program);
    match later.next() {
        Some(next) if next.number - failed.number <= RETRY_WINDOW => {
            let outcome = if next.finished() && next.exit_code == Some(0) {
                "it worked".to_string()
            } else {
                format!("it ended with {}", result(next))
            };
            format!(
                " Tried again in **#{}** ({}{}): {outcome}.",
                next.number,
                ai(next),
                code(&short(&next.cmd))
            )
        }
        Some(_) => String::new(),
        None => format!(" {} was not run again.", code(program)),
    }
}

fn files_touched(md: &mut String, commands: &[&Command]) {
    let rows: Vec<(&Command, Vec<&str>)> = commands
        .iter()
        .map(|c| (*c, file_actions(c)))
        .filter(|(_, actions)| !actions.is_empty())
        .collect();
    if rows.is_empty() {
        return;
    }
    md.push_str(
        "## Files touched\n\n\
         File tracking was off, so what these commands did to files isn't \
         recorded. `cp` and `mv` replace files of the same name without asking. \
         `bbx start --track-files` records the changes.\n\n\
         | # | Did | Result | Command |\n|--:|---|---|---|\n",
    );
    for (c, actions) in rows {
        let _ = writeln!(
            md,
            "| {} | {} | {} | {} |",
            c.number,
            actions.join(", "),
            result(c),
            table_cell(&format!("{}{}", ai(c), code(&short(&c.cmd))))
        );
    }
    md.push('\n');
}

fn files_changed(md: &mut String, commands: &[&Command]) {
    md.push_str("## Files changed\n\n");
    let rows: Vec<(usize, &FileChange)> = commands
        .iter()
        .flat_map(|c| c.files.iter().map(|f| (c.number, f)))
        .collect();
    if rows.is_empty() {
        md.push_str("No file named in a command was changed.\n\n");
        return;
    }
    md.push_str("| File | Change | Lines | By | Diff |\n|---|---|--:|--:|---|\n");
    for (number, f) in rows {
        let diff = match (&f.diff, f.skipped) {
            (Some(path), _) => code(path),
            (None, Some(why)) => skip_reason(why).to_string(),
            (None, None) => String::new(),
        };
        let _ = writeln!(
            md,
            "| {} | {} | {} | #{number} | {} |",
            table_cell(&code(&f.path)),
            change_word(f.change),
            line_counts(f),
            table_cell(&diff)
        );
    }
    md.push('\n');
}

fn reproduce(md: &mut String, session: &Session, commands: &[&Command]) {
    md.push_str("## How to reproduce\n\n");
    let mut script: Vec<String> = Vec::new();
    let mut cwd: Option<&str> = None;
    // With an assistant's commands imported, a comment says who ran each run
    // of lines.
    let mixed = commands.iter().any(|c| c.assistant().is_some());
    let mut last_by: Option<Option<&str>> = None;
    for c in commands {
        if !c.finished() || c.exit_code != Some(0) {
            continue;
        }
        let sudo = c.cmd.split_whitespace().next() == Some("sudo");
        let program = first_program(&c.cmd);
        let redirects = c.cmd.contains('>');
        // Every part counts: `cd BSP && rm -r old` must not be dropped as a `cd`.
        let parts: Vec<&str> = command_parts(&c.cmd).collect();
        let changes_dir = parts.contains(&"cd");
        // `bbx note`/`bbx attach` annotate the session; they are not steps.
        if parts
            .iter()
            .all(|p| *p == "cd" || *p == "bbx" || (VIEWERS.contains(p) && !redirects))
        {
            continue;
        }
        let editor = EDITORS.contains(&program);
        // An editor that changed nothing recorded: nothing to repeat.
        if editor && session.meta.track_files && c.files.is_empty() {
            continue;
        }
        let by = c.assistant().map(|a| a.name.as_str());
        if mixed && last_by != Some(by) {
            script.push(match by {
                Some(name) => format!("# run by the AI assistant ({name}):"),
                None => "# run by the user:".to_string(),
            });
            last_by = Some(by);
        }
        if cwd != Some(c.cwd.as_str()) {
            script.push(format!("cd {}", shell_quote(&c.cwd)));
            cwd = Some(&c.cwd);
        }
        match &c.diff {
            Some((rel, _)) if editor && c.files.iter().all(|f| f.diff.is_some()) => {
                let diff = session.dir.join(rel);
                script.push(format!("# {}: the edit is replayed with", c.cmd.trim()));
                script.push(format!(
                    "{}patch -d / -p1 < {}",
                    if sudo { "sudo " } else { "" },
                    shell_quote(&diff.to_string_lossy())
                ));
            }
            _ => script.push(c.cmd.trim_end().to_string()),
        }
        // The line moved the shell itself, so the next command needs its own `cd`.
        if changes_dir {
            cwd = None;
        }
    }
    if script.is_empty() {
        md.push_str("No successful command changed anything to repeat.\n\n");
        return;
    }
    md.push_str(
        "The commands that succeeded, in order. Failed attempts and commands \
         that only look at things (`ls`, `cat`, …) are left out.\n\n",
    );
    fenced(md, "bash", script.iter().map(String::as_str));
}

fn open_questions(md: &mut String, session: &Session, commands: &[&Command]) {
    md.push_str("## Open questions\n\n");
    let mut items = Vec::new();
    for c in commands {
        if c.background() {
            items.push(format!(
                "**#{}** {}{} was left running in the background: its result is not in the session.",
                c.number,
                ai(c),
                code(&short(&c.cmd))
            ));
        } else if !c.finished() && c.assistant().is_some() {
            items.push(format!(
                "**#{}** {}{} has no result in the assistant's transcript: was it still \
                 running when it was imported?",
                c.number,
                ai(c),
                code(&short(&c.cmd))
            ));
        } else if !c.finished() {
            items.push(format!(
                "**#{}** {} never finished: did it hang, or did the session end while it ran?",
                c.number,
                code(&short(&c.cmd))
            ));
        } else if c.interrupted() {
            items.push(format!(
                "**#{}** {}{} was {}: on purpose, or because it hung?",
                c.number,
                ai(c),
                code(&short(&c.cmd)),
                if c.interrupted_without_status() {
                    "interrupted"
                } else {
                    "stopped with Ctrl-C"
                }
            ));
        }
    }
    items.extend(session.warnings.iter().cloned());
    if items.is_empty() {
        md.push_str("None that the recorder could detect.\n\n");
        return;
    }
    for item in items {
        let _ = writeln!(md, "- {item}");
    }
    md.push('\n');
}

// ---- small helpers -------------------------------------------------------

/// The program a command line starts with, past a leading `sudo`.
fn first_program(cmd: &str) -> &str {
    let mut words = cmd.split_whitespace();
    match words.next() {
        Some("sudo") => words.next().unwrap_or(""),
        Some(word) => word,
        None => "",
    }
}

/// The program of each part of `a && b; c | d`, in order, empty parts left
/// out. A separator inside quotes or after a `\` is text, so
/// `echo "a; rm b"` is one `echo`. Commands inside `"$(…)"` are not looked
/// for: rare in an interactive line, and only a report row is lost.
fn command_parts(cmd: &str) -> impl Iterator<Item = &str> {
    split_unquoted(cmd)
        .into_iter()
        .map(first_program)
        .filter(|p| !p.is_empty())
}

/// `cmd` cut at every newline, `;`, `&` and `|` that bash would see as a
/// separator: not inside '…' or "…", not escaped with `\`. An unclosed
/// quote runs to the end.
fn split_unquoted(cmd: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in cmd.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            // No escapes inside single quotes: `'a\'` is closed.
            (Some('\''), '\'') => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => escaped = true,
            (Some('"'), '"') => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '\n' | ';' | '&' | '|') => {
                parts.push(&cmd[start..i]);
                start = i + c.len_utf8();
            }
            (None, _) => {}
        }
    }
    parts.push(&cmd[start..]);
    parts
}

/// What each [`FILE_WRITERS`] program in the line does, once each, in order,
/// so `cd x && rm y` counts.
fn file_actions(c: &Command) -> Vec<&'static str> {
    let mut actions = Vec::new();
    for program in command_parts(&c.cmd) {
        let found = FILE_WRITERS.iter().find(|(p, _)| *p == program);
        if let Some((_, action)) = found {
            if !actions.contains(action) {
                actions.push(*action);
            }
        }
    }
    actions
}

fn fmt(dt: time::OffsetDateTime, format: &[BorrowedFormatItem<'_>]) -> String {
    // Formatting a valid date with a fixed description can't fail.
    dt.format(format).unwrap_or_default()
}

fn clock(ts: Timestamp, local: UtcOffset) -> String {
    fmt(ts.at_offset(local), TIME)
}

fn took(c: &Command) -> String {
    let Some(end) = c.ended_at else {
        return String::new();
    };
    let d = end.datetime() - c.started_at.datetime();
    if d.whole_seconds() < 60 {
        format!("{:.1}s", d.as_seconds_f64().max(0.0))
    } else {
        crate::view::format_duration(d)
    }
}

fn result(c: &Command) -> String {
    if c.background() {
        return "in background".into();
    }
    if c.interrupted_without_status() {
        return "interrupted".into();
    }
    match (c.finished(), c.exit_code) {
        (false, _) => "never finished".into(),
        (true, Some(0)) => "ok".into(),
        (true, Some(130)) => "Ctrl-C (130)".into(),
        (true, Some(127)) => "not found (127)".into(),
        (true, Some(n)) => format!("exit {n}"),
        (true, None) => "unknown".into(),
    }
}

/// The mark before a command an AI assistant ran.
fn ai(c: &Command) -> &'static str {
    if c.assistant().is_some() {
        "**AI** "
    } else {
        ""
    }
}

/// `**AI** (Claude Code) ` before a note or attachment an AI agent added.
fn agent_mark(by: Option<&str>) -> String {
    match by {
        Some(name) => format!("**AI** ({}) ", table_cell(name)),
        None => String::new(),
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// First line of a command, shortened for headings and tables.
fn short(text: &str) -> String {
    let first = text.trim().lines().next().unwrap_or("");
    let multi_line = text.trim().lines().nth(1).is_some();
    if first.chars().count() > MAX_CMD_CHARS {
        let cut: String = first.chars().take(MAX_CMD_CHARS - 1).collect();
        format!("{cut}…")
    } else if multi_line {
        format!("{first} …")
    } else {
        first.to_string()
    }
}

/// Inline code that survives backticks in the text.
fn code(text: &str) -> String {
    let longest = longest_backtick_run(text);
    let fence = "`".repeat(longest + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    format!("{fence}{pad}{text}{pad}{fence}")
}

/// GitHub tables split cells on `|`, even inside code.
fn table_cell(text: &str) -> String {
    text.replace('|', "\\|")
}

/// A fenced block whose fence is longer than any backtick run inside it.
fn fenced<'a>(md: &mut String, lang: &str, lines: impl Iterator<Item = &'a str> + Clone) {
    let longest = lines.clone().map(longest_backtick_run).max().unwrap_or(0);
    let fence = "`".repeat((longest + 1).max(3));
    let _ = writeln!(md, "{fence}{lang}");
    for line in lines {
        let _ = writeln!(md, "{line}");
    }
    let _ = writeln!(md, "{fence}\n");
}

fn longest_backtick_run(text: &str) -> usize {
    text.split(|c| c != '`').map(str::len).max().unwrap_or(0)
}

/// Quotes a path for bash only when needed.
fn shell_quote(text: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "/._-+,:@%".contains(c);
    if !text.is_empty() && text.chars().all(safe) {
        text.to_string()
    } else {
        format!("'{}'", text.replace('\'', r"'\''"))
    }
}

fn changed_paths<'a>(commands: &[&'a Command]) -> Vec<&'a str> {
    let mut paths: Vec<&str> = commands
        .iter()
        .flat_map(|c| c.files.iter().map(|f| f.path.as_str()))
        .collect();
    paths.sort_unstable();
    paths.dedup();
    paths
}

fn file_line(f: &FileChange) -> String {
    let mut line = format!("{}: {}", code(&f.path), change_word(f.change));
    let counts = line_counts(f);
    if !counts.is_empty() {
        let _ = write!(line, ", {counts}");
    }
    if let Some(why) = f.skipped {
        let _ = write!(line, " ({})", skip_reason(why));
    }
    line
}

fn change_word(change: Change) -> &'static str {
    match change {
        Change::Created => "created",
        Change::Modified => "modified",
        Change::Deleted => "deleted",
    }
}

fn line_counts(f: &FileChange) -> String {
    match (f.lines_added, f.lines_removed) {
        (Some(a), Some(r)) => format!("+{a} −{r}"),
        _ => String::new(),
    }
}

fn skip_reason(why: Skip) -> &'static str {
    match why {
        Skip::Binary => "binary, not read",
        Skip::TooLarge => "over 1 MiB, not read",
        Skip::Unreadable => "could not be read",
        Skip::Sensitive => "sensitive file, never read",
        Skip::Deleted => "old content is never kept",
        Skip::NotAFile => "folder or special file",
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::redact::{Findings, Redactor};
    use crate::report::clean::{self, CleanOutput};
    use crate::store::Meta;
    use time::macros::datetime;

    fn at(secs: i64) -> Timestamp {
        Timestamp::from_datetime(datetime!(2026-10-21 13:48:40 UTC) + time::Duration::seconds(secs))
    }

    fn command(number: usize, cmd: &str, cwd: &str, start: i64, end: Option<i64>) -> Command {
        Command {
            number,
            cmd: cmd.into(),
            cwd: cwd.into(),
            started_at: at(start),
            ended_at: end.map(at),
            exit_code: end.map(|_| 0),
            output: CleanOutput::default(),
            files: Vec::new(),
            diff: None,
            by: crate::report::By::User,
        }
    }

    /// What `bbx report` gives a session without secrets: redaction is on
    /// by default.
    fn nothing_found() -> Redaction {
        Redaction::On {
            scope: Scope::Secrets,
            findings: Findings::default(),
        }
    }

    fn meta(track_files: bool) -> Meta {
        Meta {
            schema_version: 1,
            title: "Checkout API test fails".into(),
            host: "lab-pc".into(),
            user: "user".into(),
            shell: "/bin/bash".into(),
            cwd: "/home/user/fpga".into(),
            started_at: at(0),
            ended_at: Some(at(754)),
            track_files,
        }
    }

    /// A session with one of everything the report has to show.
    fn sample() -> Session {
        let mut ls = command(1, "ls", "/home/user/fpga", 8, Some(8));
        ls.output = clean::clean(b"\x1b[01;34mbuild\x1b[0m  top.vhd  tb.vhd\r\n");

        let mut make = command(2, "make sim", "/home/user/fpga", 20, Some(95));
        make.exit_code = Some(2);
        let mut raw = String::new();
        for i in 1..=60 {
            raw.push_str(&format!("[{i:3}%] compiling unit_{i}.vhd\r\n"));
        }
        raw.push_str("tb.vhd:42: error: 'clk' is not declared\r\nmake: *** [sim] Error 2\r\n");
        make.output = clean::clean(raw.as_bytes());

        let mut nano = command(3, "nano tb.vhd", "/home/user/fpga", 100, Some(160));
        nano.output = clean::clean(b"\x1b[?1049h\x1b[H\x1b[2Jdrawing\x1b[?1049l\r");
        nano.files = vec![FileChange {
            path: "/home/user/fpga/tb.vhd".into(),
            change: Change::Modified,
            size_before: Some(900),
            size_after: Some(931),
            lines_added: Some(1),
            lines_removed: Some(0),
            diff: Some("diffs/5.diff".into()),
            skipped: None,
        }];
        nano.diff = Some((
            "diffs/5.diff".into(),
            "--- a/home/user/fpga/tb.vhd\n+++ b/home/user/fpga/tb.vhd\n@@ -40,2 +40,3 @@\n \
             architecture sim of tb is\n+  signal clk : std_logic := '0';\n begin\n"
                .into(),
        ));

        let mut sim = command(
            4,
            "make sim | tee sim.log",
            "/home/user/fpga",
            170,
            Some(400),
        );
        sim.output = clean::clean(b"progress 10%\rprogress 100%\r\nsimulation passed\r\n");

        let mut cat = command(5, "cat sim.log", "/home/user/fpga", 410, Some(410));
        cat.output = clean::clean(b"simulation passed\r\n");

        let mut ping = command(6, "ping fpga-board", "/tmp", 500, Some(510));
        ping.exit_code = Some(130);
        ping.output = clean::clean(b"64 bytes: seq=1\r\n^C\r\n");

        let tail = command(7, "tail -f /var/log/messages", "/tmp", 700, None);

        Session {
            id: "20261021-154840-checkout-api-test-fails".into(),
            dir: PathBuf::from("/data/sessions/20261021-154840-checkout-api-test-fails"),
            meta: meta(true),
            entries: vec![
                Entry::Command(ls),
                Entry::Command(make),
                Entry::Note {
                    at: at(98),
                    text: "clk missing in the testbench".into(),
                    by: None,
                },
                Entry::Command(nano),
                Entry::Command(sim),
                Entry::Command(cat),
                Entry::Attachment {
                    at: at(420),
                    original_path: "/home/user/fpga/wave.png".into(),
                    stored_as: "attachments/wave.png".into(),
                    by: None,
                },
                Entry::Command(ping),
                Entry::Command(tail),
            ],
            warnings: vec!["The recording didn't finish normally.".into()],
            skipped_lines: Vec::new(),
            redaction: nothing_found(),
        }
    }

    #[test]
    fn full_report() {
        let offset = UtcOffset::from_hms(2, 0, 0).unwrap();
        insta::assert_snapshot!(render(&sample(), offset));
    }

    /// Shaped like a real session (2026-10-21): failures retried with the same
    /// program, files removed, moved and copied with tracking off.
    #[test]
    fn retries_and_untracked_file_commands() {
        let dir = "/home/user/SEMP/Practica2";
        let failed = |mut c: Command, code: i32, out: &[u8]| {
            c.exit_code = Some(code);
            c.output = clean::clean(out);
            c
        };
        let commands = vec![
            failed(
                command(1, "git pull", "/home/user/SEMP", 0, Some(1)),
                128,
                b"fatal: not a git repository\r\n",
            ),
            failed(
                command(2, "cp -r ~/lib/BSP/ ./Drivers/BSP/", dir, 10, Some(10)),
                1,
                b"cp: cannot create directory './Drivers/BSP/': No such file or directory\r\n",
            ),
            command(3, "cp -r ~/lib/* .", dir, 20, Some(21)),
            command(4, "ls", dir, 22, Some(22)),
            command(
                5,
                "cd BSP && rm -r Adafruit_Shield/ STM324*",
                dir,
                30,
                Some(30),
            ),
            failed(
                command(6, "mkdir /Spare", dir, 40, Some(40)),
                1,
                b"mkdir: cannot create directory '/Spare': Permission denied\r\n",
            ),
            command(7, "mkdir Spare", dir, 41, Some(41)),
            command(8, "sudo mv Drivers/CMSIS/DSP Spare/.", dir, 50, Some(50)),
        ];
        let session = Session {
            id: "20261021-234848-prueba-practica-semp".into(),
            dir: PathBuf::from("/data/sessions/20261021-234848-prueba-practica-semp"),
            meta: meta(false),
            entries: commands.into_iter().map(Entry::Command).collect(),
            warnings: Vec::new(),
            skipped_lines: Vec::new(),
            redaction: nothing_found(),
        };
        insta::assert_snapshot!(render(&session, UtcOffset::UTC));
    }

    #[test]
    fn programs_and_file_actions() {
        assert_eq!(first_program("sudo dnf install x"), "dnf");
        assert_eq!(first_program("  ls -l"), "ls");
        assert_eq!(first_program("sudo"), "");
        assert_eq!(first_program(""), "");
        let actions = |cmd: &str| file_actions(&command(1, cmd, "/", 0, Some(0)));
        assert_eq!(
            actions("cd x && rm -r y; mv a b | cp c d"),
            ["removed", "moved", "copied"]
        );
        assert_eq!(actions("rm a; rm b"), ["removed"]);
        assert_eq!(actions("make 2>&1 | tee log"), Vec::<&str>::new());
        assert_eq!(actions("sudo dnf install vim"), Vec::<&str>::new());
    }

    /// Found by proptest: a damaged log with a date at the very end of the
    /// calendar made `to_offset` panic while rendering it in local time.
    #[test]
    fn dates_at_the_edge_of_the_calendar_do_not_panic() {
        let edge: Timestamp = serde_json::from_str(r#""9999-12-31T23:59:59Z""#).unwrap();
        let mut c = command(1, "make", "/w", 0, Some(0));
        c.started_at = edge;
        c.ended_at = Some(edge);
        let mut session = Session {
            id: "20261021-160000-edge".into(),
            dir: PathBuf::from("/data/sessions/20261021-160000-edge"),
            meta: meta(false),
            entries: vec![
                Entry::Command(c),
                Entry::Note {
                    at: edge,
                    text: "n".into(),
                    by: None,
                },
            ],
            warnings: Vec::new(),
            skipped_lines: Vec::new(),
            redaction: nothing_found(),
        };
        session.meta.started_at = edge;
        session.meta.ended_at = Some(edge);
        let east = UtcOffset::from_hms(2, 0, 0).unwrap();
        assert!(render(&session, east).contains("23:59:59"));
        let mut out = Vec::new();
        crate::view::show(&mut out, &session, Default::default(), east).unwrap();
    }

    #[test]
    fn notes_and_files_from_an_agent_are_marked_ai() {
        let session = Session {
            id: "20261021-160000-ai".into(),
            dir: PathBuf::from("/data/sessions/20261021-160000-ai"),
            meta: meta(false),
            entries: vec![
                Entry::Note {
                    at: at(1),
                    text: "mine".into(),
                    by: None,
                },
                Entry::Note {
                    at: at(2),
                    text: "root cause: the cable".into(),
                    by: Some("Claude Code".into()),
                },
                Entry::Attachment {
                    at: at(3),
                    original_path: "/tmp/log.txt".into(),
                    stored_as: "attachments/log.txt".into(),
                    by: Some("Claude Code".into()),
                },
            ],
            warnings: Vec::new(),
            skipped_lines: Vec::new(),
            redaction: nothing_found(),
        };
        let md = render(&session, UtcOffset::UTC);
        assert!(md.contains("| note | mine |"), "{md}");
        assert!(
            md.contains("| note | **AI** (Claude Code) root cause: the cable |"),
            "{md}"
        );
        assert!(
            md.contains("| attached | **AI** (Claude Code) `/tmp/log.txt`"),
            "{md}"
        );

        let mut out = Vec::new();
        crate::view::show(&mut out, &session, Default::default(), UtcOffset::UTC).unwrap();
        let shown = String::from_utf8(out).unwrap();
        assert!(shown.contains("📝 mine"), "{shown}");
        assert!(shown.contains("📝 AI (Claude Code) root cause"), "{shown}");
        assert!(
            shown.contains("📎 AI (Claude Code) attachments/log.txt"),
            "{shown}"
        );
    }

    #[test]
    fn empty_session_without_tracking() {
        let session = Session {
            id: "20261021-160000-empty".into(),
            dir: PathBuf::from("/data/sessions/20261021-160000-empty"),
            meta: meta(false),
            entries: Vec::new(),
            warnings: Vec::new(),
            skipped_lines: Vec::new(),
            redaction: nothing_found(),
        };
        insta::assert_snapshot!(render(&session, UtcOffset::UTC));
    }

    /// Fake secrets in real formats, built at run time so secret scanners
    /// don't flag this file. Each one appears somewhere in [`leaky`].
    struct Planted {
        github: String,
        password: &'static str,
        mysql: &'static str,
        aws_id: String,
        aws_secret: String,
        jwt: String,
        anthropic: String,
        key_line: &'static str,
        stripe: String,
        google: String,
        slack: String,
    }

    fn planted() -> Planted {
        Planted {
            github: format!("ghp_{}", "aB3dE6".repeat(6)),
            password: "hunter2-Xq9",
            mysql: "S3cretPass",
            aws_id: format!("AKIA{}", "IOSFODNN7EXAMPLE"),
            aws_secret: format!("wJalrXUtnFEMI/K7MDENG/{}", "bPxRfiCYEXAMPLEKEY"),
            jwt: format!(
                "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJqdWFuIn0.{}",
                "dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U"
            ),
            anthropic: format!("sk-ant-api03-{}", "Zx8Qp2Lm4Vn7Rt1Ks9Wd".repeat(3)),
            key_line: "MIIEowIBAAKCAQEAx5Zx8Qp2Lm4Vn7Rt1Ks9Wd",
            stripe: format!("sk_live_{}", "Zx8Qp2Lm4Vn7Rt1K"),
            google: format!("AIza{}", "Sy9Bq2Lm4Vn7Rt1Ks8Wd3Fg6Hj0Kl5Zx7Cv"),
            slack: format!("xoxb-{}-{}", "1234567890", "AbCdEf123456"),
        }
    }

    impl Planted {
        fn all(&self) -> Vec<&str> {
            vec![
                &self.github,
                self.password,
                self.mysql,
                &self.aws_id,
                &self.aws_secret,
                &self.jwt,
                &self.anthropic,
                self.key_line,
                &self.stripe,
                &self.google,
                &self.slack,
            ]
        }
    }

    /// A session that printed, typed and saved secrets everywhere the report
    /// looks: commands (and so "How to reproduce"), long trimmed output, the
    /// tail quoted under "What failed", a key block, a note and a diff.
    fn leaky(p: &Planted) -> Session {
        let dir = "/home/user/deploy";
        let mut export = command(
            1,
            &format!("export GITHUB_TOKEN={}", p.github),
            dir,
            0,
            Some(0),
        );
        export.output = CleanOutput::default();

        let clone = command(
            2,
            &format!(
                "git clone https://user:{}@git.example.com/infra.git",
                p.password
            ),
            dir,
            5,
            Some(9),
        );

        let mut mysql = command(
            3,
            &format!("mysql -u root -p{} -h db1.lab -e 'select 1'", p.mysql),
            dir,
            20,
            Some(21),
        );
        mysql.exit_code = Some(1);
        mysql.output = clean::clean(
            format!(
                "mysql: [Warning] Using a password on the command line interface can be insecure.\r\n\
                 ERROR 1045 (28000): Access denied for user 'root'@'10.0.0.7' (password: YES)\r\n\
                 retrying with \x1b[1m--password={}\x1b[0m\r\n",
                p.mysql
            )
            .as_bytes(),
        );

        let mut creds = command(4, "cat ~/.aws/credentials", dir, 30, Some(30));
        creds.output = clean::clean(
            format!(
                "[default]\r\naws_access_key_id = {}\r\naws_secret_access_key = {}\r\n",
                p.aws_id, p.aws_secret
            )
            .as_bytes(),
        );

        // Long enough to be trimmed; the token is in a line the trim keeps
        // (the end) and the JWT in the command.
        let mut curl = command(
            5,
            &format!(
                "curl -sv -H 'Authorization: Bearer {}' https://api.example.com/v1/keys",
                p.jwt
            ),
            dir,
            40,
            Some(42),
        );
        let mut raw = String::new();
        for i in 1..=80 {
            raw.push_str(&format!("< x-request-line-{i}: ok\r\n"));
        }
        raw.push_str(&format!(
            "{{\"name\": \"ci\", \"api_key\": \"{}\"}}\r\n",
            p.anthropic
        ));
        curl.output = clean::clean(raw.as_bytes());

        let mut vault = command(
            6,
            "vault kv get -field=key secret/deploy",
            dir,
            50,
            Some(51),
        );
        vault.output = clean::clean(
            format!(
                "-----BEGIN RSA PRIVATE KEY-----\r\n{}\r\nZm9vYmFyYmF6cXV4cXV1eA==\r\n\
                 -----END RSA PRIVATE KEY-----\r\n",
                p.key_line
            )
            .as_bytes(),
        );

        let mut nano = command(7, "nano config.yaml", dir, 60, Some(90));
        nano.output = clean::clean(b"\x1b[?1049h\x1b[H\x1b[2Jdrawing\x1b[?1049l\r");
        nano.files = vec![FileChange {
            path: format!("{dir}/config.yaml"),
            change: Change::Modified,
            size_before: Some(120),
            size_after: Some(260),
            lines_added: Some(3),
            lines_removed: Some(1),
            diff: Some("diffs/14.diff".into()),
            skipped: None,
        }];
        nano.diff = Some((
            "diffs/14.diff".into(),
            format!(
                "--- a/home/user/deploy/config.yaml\n+++ b/home/user/deploy/config.yaml\n\
                 @@ -1,2 +1,4 @@\n db_host: db1.lab\n-stripe_key: CHANGEME\n\
                 +stripe_key: {}\n+maps:\n+  api_key: {}\n",
                p.stripe, p.google
            ),
        ));

        // What must survive: SHAs, UUIDs, hosts, IPs, emails.
        let mut log = command(8, "git log -1 --format='%H %ae'", dir, 95, Some(95));
        log.output = clean::clean(
            b"3f2a9c1d2e8b74a6f9e0d1c2b3a4f5e6d7c8b9a0 user@example.com\r\n\
              deploy id 550e8400-e29b-41d4-a716-446655440000 on 10.0.0.7\r\n",
        );

        Session {
            id: "20261126-101500-rotate-keys".into(),
            dir: PathBuf::from("/data/sessions/20261126-101500-rotate-keys"),
            meta: Meta {
                title: "rotate keys".into(),
                cwd: dir.into(),
                ..meta(true)
            },
            entries: vec![
                Entry::Command(export),
                Entry::Command(clone),
                Entry::Command(mysql),
                Entry::Note {
                    at: at(25),
                    text: format!("old slack bot token was {}", p.slack),
                    by: None,
                },
                Entry::Command(creds),
                Entry::Command(curl),
                Entry::Command(vault),
                Entry::Command(nano),
                Entry::Command(log),
            ],
            warnings: Vec::new(),
            skipped_lines: Vec::new(),
            redaction: Redaction::Off,
        }
    }

    /// The stored name of an attachment comes from the file's own name, so
    /// a token in the name is in it too.
    #[test]
    fn attachment_names_are_redacted() {
        let p = planted();
        let mut session = Session {
            id: "20261127-090000-attach".into(),
            dir: PathBuf::from("/home/user/sessions/20261127-090000-attach"),
            meta: meta(false),
            entries: vec![Entry::Attachment {
                at: at(5),
                original_path: format!("/home/user/{}.txt", p.github),
                stored_as: format!("attachments/{}.txt", p.github),
                by: None,
            }],
            warnings: Vec::new(),
            skipped_lines: Vec::new(),
            redaction: Redaction::Off,
        };
        crate::report::redact(&mut session, Redactor::default());
        let md = render(&session, UtcOffset::UTC);
        assert!(!md.contains(&p.github[..12]), "{md}");
        assert!(
            md.contains("attachments/[REDACTED:github-token].txt"),
            "{md}"
        );
    }

    #[test]
    fn report_with_planted_secrets_is_redacted() {
        let p = planted();
        let mut session = leaky(&p);
        crate::report::redact(&mut session, Redactor::default());
        let md = render(&session, UtcOffset::UTC);
        for secret in p.all() {
            // Any 8 characters of it would be a leak.
            for start in 0..=secret.len() - 8 {
                let part = &secret[start..start + 8];
                assert!(!md.contains(part), "leaked {part:?} of {secret:?}:\n{md}");
            }
        }
        for kept in [
            "3f2a9c1d2e8b74a6f9e0d1c2b3a4f5e6d7c8b9a0",
            "550e8400-e29b-41d4-a716-446655440000",
            "user@example.com",
            "10.0.0.7",
            "git.example.com",
            "https://user:",
            "db1.lab",
        ] {
            assert!(md.contains(kept), "{kept} should be kept:\n{md}");
        }
        insta::assert_snapshot!(md);
    }

    /// An invisible character inside a token doesn't split it past the
    /// rules, and doesn't reach the report.
    #[test]
    fn a_token_split_by_an_invisible_character_is_redacted() {
        let p = planted();
        let split = format!("{}\u{FE0F}{}", &p.github[..14], &p.github[14..]);
        let mut session = leaky(&p);
        session.meta.title = format!("deploy {split}");
        session.entries.push(Entry::Note {
            at: Timestamp::from_datetime(datetime!(2026-10-16 18:10:00 UTC)),
            text: format!("token was {split}"),
            by: None,
        });
        crate::report::redact(&mut session, Redactor::default());
        let md = render(&session, UtcOffset::UTC);
        assert!(!md.contains(&p.github[14..]), "{md}");
        assert!(!md.contains('\u{FE0F}'), "{md}");
    }

    #[test]
    fn report_says_when_it_is_not_redacted() {
        let p = planted();
        let session = leaky(&p);
        let md = render(&session, UtcOffset::UTC);
        assert!(md.contains("> **Not redacted** (`--no-redact`)."), "{md}");
        assert!(md.contains(&p.github), "--no-redact must keep everything");
        assert_eq!(
            session.redaction.summary(),
            "bbx: not redacted (--no-redact): check the report before sharing"
        );
    }

    #[test]
    fn redaction_summary_and_pii_scope() {
        let p = planted();
        let mut session = leaky(&p);
        crate::report::redact(&mut session, Redactor::new(Scope::SecretsAndPii));
        let md = render(&session, UtcOffset::UTC);
        assert!(
            md.contains("Emails and IPv4 addresses are redacted too."),
            "{md}"
        );
        assert!(
            !md.contains("user@example.com") && !md.contains("10.0.0.7"),
            "{md}"
        );
        assert!(md.contains("db1.lab"), "host names are kept: {md}");
        assert!(session.redaction.summary().starts_with("bbx: redacted "));

        let mut clean_session = sample();
        crate::report::redact(&mut clean_session, Redactor::default());
        assert_eq!(clean_session.redaction, nothing_found());
        assert_eq!(
            clean_session.redaction.summary(),
            "bbx: no secrets found to redact"
        );
    }

    /// `echo "a; rm b"` only prints: a separator inside quotes (or escaped)
    /// doesn't start another command, so nothing is listed as touched.
    #[test]
    fn quoted_separators_are_not_command_boundaries() {
        let actions = |cmd: &str| file_actions(&command(1, cmd, "/", 0, Some(0)));
        let none = Vec::<&str>::new();
        assert_eq!(actions(r#"echo "a; rm b""#), none);
        assert_eq!(actions("echo 'x | mv a b && cp c d'"), none);
        assert_eq!(actions(r"echo a\; rm b"), none);
        assert_eq!(actions("echo \"line 1\nrm x\""), none);
        assert_eq!(actions(r#"echo "it's"; rm b"#), ["removed"]);
        assert_eq!(actions(r#"echo "a \" ; rm b""#), none);
        assert_eq!(actions(r"echo 'a\'; rm b"), ["removed"]);
        // Real separators next to quotes still count.
        assert_eq!(actions(r#"echo "a";rm b"#), ["removed"]);
        assert_eq!(actions(r"printf '%s\n' x && cp a b"), ["copied"]);
        assert_eq!(actions("echo 'a'|mv a b"), ["moved"]);
        // An unclosed quote runs to the end of the line, as bash reads it.
        assert_eq!(actions(r#"echo "a; rm b"#), none);
    }

    /// Same rule in "How to reproduce": a quoted `cd` doesn't move the
    /// shell, so the next command needs no `cd` of its own.
    #[test]
    fn reproduce_reads_quotes_too() {
        let commands = vec![
            command(1, r#"echo "now; cd /tmp" >> notes.txt"#, "/w", 0, Some(0)),
            command(2, "touch a", "/w", 1, Some(1)),
        ];
        let session = Session {
            id: "20261021-160000-q".into(),
            dir: PathBuf::from("/data/sessions/20261021-160000-q"),
            meta: meta(false),
            entries: commands.into_iter().map(Entry::Command).collect(),
            warnings: Vec::new(),
            skipped_lines: Vec::new(),
            redaction: nothing_found(),
        };
        let md = render(&session, UtcOffset::UTC);
        assert!(!md.contains("## Files touched"), "{md}");
        let script = md.split("## How to reproduce").nth(1).unwrap();
        assert_eq!(script.matches("cd /w").count(), 1, "{script}");
        assert!(script.contains("touch a"), "{script}");
    }

    /// `bbx note` and `bbx attach` annotate the session: they are not steps
    /// to repeat, so "How to reproduce" leaves them out.
    #[test]
    fn reproduce_leaves_out_bbx_itself() {
        let commands = vec![
            command(1, r#"bbx note "swapped the cable""#, "/w", 0, Some(0)),
            command(2, "bbx attach scope.png", "/w", 1, Some(1)),
            command(3, "make flash", "/w", 2, Some(2)),
        ];
        let session = Session {
            id: "20261203-100000-b".into(),
            dir: PathBuf::from("/data/sessions/20261203-100000-b"),
            meta: meta(false),
            entries: commands.into_iter().map(Entry::Command).collect(),
            warnings: Vec::new(),
            skipped_lines: Vec::new(),
            redaction: nothing_found(),
        };
        let md = render(&session, UtcOffset::UTC);
        let script = md.split("## How to reproduce").nth(1).unwrap();
        assert!(script.contains("make flash"), "{script}");
        assert!(!script.contains("bbx note"), "{script}");
        assert!(!script.contains("bbx attach"), "{script}");
    }

    /// What "What failed" says after a failure, for each kind of next try.
    #[test]
    fn retry_linking_in_what_failed() {
        let ended = |n: usize, cmd: &str, code: i32| {
            let mut c = command(n, cmd, "/w", n as i64, Some(n as i64));
            c.exit_code = Some(code);
            c
        };
        let said = |commands: &[Command]| {
            let refs: Vec<&Command> = commands.iter().collect();
            let mut md = String::new();
            what_failed(&mut md, &refs);
            md
        };

        // The next try with the same program, within RETRY_WINDOW: linked
        // with its result. `sudo` doesn't count as the program.
        let md = said(&[
            ended(1, "sudo dnf install vim", 1),
            ended(2, "ls", 0),
            ended(3, "dnf install vim", 0),
        ]);
        assert!(
            md.contains("Tried again in **#3** (`dnf install vim`): it worked."),
            "{md}"
        );
        // A retry that failed, was stopped or never finished says so.
        for (retry, outcome) in [
            (ended(2, "make", 2), "it ended with exit 2."),
            (ended(2, "make", 130), "it ended with Ctrl-C (130)."),
            (
                command(2, "make", "/w", 2, None),
                "it ended with never finished.",
            ),
        ] {
            let md = said(&[ended(1, "make", 2), retry]);
            let want = format!("Tried again in **#2** (`make`): {outcome}");
            assert!(md.contains(&want), "{md}");
        }
        // Ctrl-C counts as something to try again too.
        let md = said(&[ended(1, "ping host", 130), ended(2, "ping -c1 host", 0)]);
        assert!(
            md.contains("**#1**") && md.contains("Tried again in **#2**"),
            "{md}"
        );

        // Exactly RETRY_WINDOW commands later is still a retry; one more is
        // likely a new task, and then nothing is said.
        let far = |gap: usize| {
            let mut commands = vec![ended(1, "make", 2)];
            commands.extend((2..1 + gap).map(|n| ended(n, "ls", 0)));
            commands.push(ended(1 + gap, "make", 0));
            said(&commands)
        };
        assert!(far(RETRY_WINDOW).contains("Tried again in **#6**"));
        let md = far(RETRY_WINDOW + 1);
        assert!(
            !md.contains("Tried again") && !md.contains("not run again"),
            "{md}"
        );

        // Never again: said plainly.
        let md = said(&[ended(1, "make", 2), ended(2, "ls", 0)]);
        assert!(md.contains("`make` was not run again."), "{md}");
        // By program name only (known limit): a typo isn't linked to the
        // corrected command, and another `git` subcommand is.
        let md = said(&[ended(1, "gti status", 127), ended(2, "git status", 0)]);
        assert!(md.contains("`gti` was not run again."), "{md}");
        let md = said(&[ended(1, "git push", 1), ended(2, "git pull", 0)]);
        assert!(md.contains("Tried again in **#2** (`git pull`)"), "{md}");
        // Only later commands count; a success isn't listed at all.
        let md = said(&[ended(1, "make", 0), ended(2, "make", 2)]);
        assert!(
            !md.contains("**#1**") && md.contains("`make` was not run again."),
            "{md}"
        );
    }

    #[test]
    fn markdown_specials_are_escaped() {
        assert_eq!(code("ls"), "`ls`");
        assert_eq!(code("echo `date`"), "`` echo `date` ``");
        assert_eq!(table_cell(&code("a | b")), "`a \\| b`");
        assert_eq!(short("for i in 1 2\ndo echo $i\ndone"), "for i in 1 2 …");
        assert_eq!(short(&"x".repeat(100)).chars().count(), MAX_CMD_CHARS);
        assert_eq!(shell_quote("/home/user/a b"), "'/home/user/a b'");
        assert_eq!(shell_quote("/tmp/x.diff"), "/tmp/x.diff");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        let mut md = String::new();
        fenced(&mut md, "text", ["```", "x"].into_iter());
        assert!(md.starts_with("````text\n"));
    }
}

#[cfg(test)]
mod prop_tests {
    //! Property tests, see docs/testing-properties.md.
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        /// The parts are the line cut at single separator characters:
        /// nothing is lost or invented, whatever the quotes.
        #[test]
        fn split_parts_cover_the_whole_line(cmd in "[a-z \"'\\\\;&|\n€]{0,40}") {
            let parts = split_unquoted(&cmd);
            let kept: usize = parts.iter().map(|p| p.len()).sum();
            prop_assert_eq!(kept + parts.len() - 1, cmd.len());
            for p in &parts {
                prop_assert!(cmd.contains(p));
            }
        }

        /// Whatever is inside single quotes is text, never a command.
        #[test]
        fn single_quoted_text_is_never_a_command(text in "[a-z \"\\\\;&|\n]{0,40}") {
            let cmd = format!("echo '{text}'");
            prop_assert_eq!(command_parts(&cmd).collect::<Vec<_>>(), ["echo"]);
        }
    }
}
