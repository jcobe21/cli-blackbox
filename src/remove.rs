//! `bbx rm`: delete sessions, with the safety checks around it.

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;

use anyhow::{bail, Result};

use crate::ipc;
use crate::recorder::SESSION_ENV;
use crate::store::{self, Meta, SessionDir};
use crate::view;

/// Deletes the sessions named by `queries` (ids, prefixes or `last`).
///
/// Everything is resolved and checked before anything is deleted, so a typo
/// in the last id doesn't leave the earlier ones half-removed. Without `yes`
/// a terminal is required to confirm; scripts must say `--yes`.
pub fn remove(sessions_dir: &Path, queries: &[String], yes: bool) -> Result<()> {
    let all = store::list_sessions(sessions_dir)?;
    let mut chosen: Vec<SessionDir> = Vec::new();
    for query in queries {
        let session = store::resolve_session(&all, query)?;
        if !chosen.iter().any(|s| s.id == session.id) {
            chosen.push(session);
        }
    }

    // The session this shell is part of gets its own, clearer message.
    let current = std::env::var(SESSION_ENV).ok();
    if let Some(s) = chosen.iter().find(|s| current.as_deref() == Some(&s.id)) {
        bail!(
            "`{}` is the session you are recording in right now; type `exit` first",
            s.id
        );
    }
    // Recorded in another terminal: its recorder holds the log's lock (or,
    // on a file system without locks, answers on its socket).
    let live: Vec<&str> = chosen
        .iter()
        .filter(|s| {
            store::is_locked(s)
                || (!store::has_ended(s) && ipc::is_listening(&ipc::socket_path(&s.id)))
        })
        .map(|s| s.id.as_str())
        .collect();
    if !live.is_empty() {
        bail!(
            "{} still being recorded in another terminal (or another bbx is adding to it); \
             type `exit` in that session first. Nothing was deleted",
            live.iter()
                .map(|id| format!("`{id}` is"))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let unended: Vec<&SessionDir> = chosen.iter().filter(|s| !store::has_ended(s)).collect();
    for s in &unended {
        eprintln!(
            "bbx: warning: `{}` has no end record: it may still be recording in another terminal",
            s.id
        );
    }

    if !yes {
        if !io::stdin().is_terminal() {
            bail!("not a terminal: pass --yes to delete without asking");
        }
        let prompt = prompt_text(&chosen);
        if !confirm(&prompt, &mut io::stdin().lock(), &mut io::stderr())? {
            eprintln!("bbx: nothing deleted");
            return Ok(());
        }
    }
    for s in &chosen {
        store::delete_session(sessions_dir, s)?;
        eprintln!("bbx: deleted {}", s.id);
    }
    Ok(())
}

/// `Delete 1 session "title" (12 commands)? [y/N]`, or a list for several.
fn prompt_text(chosen: &[SessionDir]) -> String {
    let describe = |s: &SessionDir| {
        let title = Meta::read(&s.path)
            .map(|m| m.title)
            .unwrap_or_else(|_| "(meta.json unreadable)".into());
        let n = view::command_count(s);
        let noun = if n == 1 { "command" } else { "commands" };
        (title, format!("{n} {noun}"))
    };
    if let [one] = chosen {
        let (title, n) = describe(one);
        return format!("Delete 1 session \"{title}\" ({n})? [y/N] ");
    }
    let mut text = String::new();
    for s in chosen {
        let (title, n) = describe(s);
        text.push_str(&format!("  {}  \"{title}\" ({n})\n", s.id));
    }
    text.push_str(&format!("Delete {} sessions? [y/N] ", chosen.len()));
    text
}

/// Asks `prompt`; only `y`/`yes` (any case) confirms.
fn confirm(prompt: &str, input: &mut impl BufRead, out: &mut impl Write) -> Result<bool> {
    write!(out, "{prompt}")?;
    out.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    Ok(matches!(
        line.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session recorded in another terminal holds the lock on its
    /// `events.jsonl` (ADR 005). Deleting it would lose the whole recording,
    /// even with `--yes`.
    #[test]
    fn a_session_recording_in_another_terminal_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let sessions = tmp.path().join("sessions");
        let live = sessions.join("20261127-100000-live");
        std::fs::create_dir_all(&live).unwrap();
        let log = store::EventLog::create(&live.join(store::EVENTS_FILE)).unwrap();

        let err = remove(&sessions, &["last".to_string()], true).unwrap_err();
        assert!(err.to_string().contains("being recorded"), "{err}");
        assert!(live.exists());

        // Once the recorder is gone (lock dropped), it can go.
        drop(log);
        remove(&sessions, &["last".to_string()], true).unwrap();
        assert!(!live.exists());
    }

    #[test]
    fn only_yes_confirms() {
        let ask = |answer: &str| confirm("?", &mut answer.as_bytes(), &mut Vec::new()).unwrap();
        assert!(ask("y\n"));
        assert!(ask("YES\n"));
        assert!(!ask("\n"));
        assert!(!ask("n\n"));
        assert!(!ask(""));
    }
}
