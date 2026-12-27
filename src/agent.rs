//! Telling whether `bbx` was run by an AI coding agent rather than the user.
//!
//! Agents mark the shell they run commands in with environment variables.
//! `bbx note` and `bbx attach` use them to record who wrote a note or added
//! a file, so a note an agent wrote never reads as the user's in a report.
//! This is a label for honest agents, not a security boundary: an agent
//! can unset the variables, and a terminal started from an agent's shell
//! inherits them.

/// Longest label kept; anything after it is dropped.
const MAX_LABEL: usize = 40;

/// The agent running this process, if one is detected, as a short label
/// such as `claude-code`.
pub fn detect() -> Option<String> {
    detect_from(|name| std::env::var(name).ok())
}

/// [`detect`] with the environment passed in, for tests.
///
/// `AI_AGENT` (a name, set by several agents) wins; then each agent's own
/// variable.
pub fn detect_from(env: impl Fn(&str) -> Option<String>) -> Option<String> {
    let set = |name: &str| env(name).is_some_and(|v| !v.is_empty());
    if let Some(label) = env("AI_AGENT").and_then(|v| clean_label(&v)) {
        return Some(label);
    }
    let known = [
        ("CLAUDECODE", "claude-code"),
        ("GEMINI_CLI", "gemini-cli"),
        ("CODEX_SANDBOX", "codex"),
        ("CODEX_SANDBOX_NETWORK_DISABLED", "codex"),
    ];
    known
        .iter()
        .find(|(var, _)| set(var))
        .map(|(_, label)| (*label).to_string())
}

/// The label to store for `raw`: its leading run of letters, digits and
/// `-`, lowercased and at most [`MAX_LABEL`] long (`claude-code_2-1-358`
/// becomes `claude-code`). `None` when nothing is left. The recorder applies
/// it to what it receives on its socket too, so a label is always tidy.
pub fn clean_label(raw: &str) -> Option<String> {
    let label: String = raw
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(MAX_LABEL)
        .collect::<String>()
        .to_ascii_lowercase();
    let label = label.trim_matches('-');
    (!label.is_empty()).then(|| label.to_string())
}

/// The name to show for a label: the product's own spelling for the ones
/// bbx knows, the label itself otherwise.
pub fn display_name(label: &str) -> String {
    match label {
        "claude-code" => "Claude Code",
        "gemini-cli" => "Gemini CLI",
        "codex" => "Codex",
        other => other,
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| vars.get(name).cloned()
    }

    #[test]
    fn known_agents_are_detected() {
        assert_eq!(detect_from(env(&[])), None);
        assert_eq!(
            detect_from(env(&[("CLAUDECODE", "1")])).as_deref(),
            Some("claude-code")
        );
        assert_eq!(
            detect_from(env(&[("GEMINI_CLI", "1")])).as_deref(),
            Some("gemini-cli")
        );
        assert_eq!(
            detect_from(env(&[("CODEX_SANDBOX", "seatbelt")])).as_deref(),
            Some("codex")
        );
        assert_eq!(detect_from(env(&[("CLAUDECODE", "")])), None);
    }

    #[test]
    fn ai_agent_wins_and_is_tidied() {
        let both = env(&[
            ("AI_AGENT", "claude-code_2-1-358_agent"),
            ("GEMINI_CLI", "1"),
        ]);
        assert_eq!(detect_from(both).as_deref(), Some("claude-code"));
        // Nothing usable in AI_AGENT: fall back to the other variables.
        let junk = env(&[("AI_AGENT", "_!"), ("CLAUDECODE", "1")]);
        assert_eq!(detect_from(junk).as_deref(), Some("claude-code"));
    }

    #[test]
    fn labels_are_short_and_safe() {
        assert_eq!(clean_label("  Cursor ").as_deref(), Some("cursor"));
        assert_eq!(clean_label("-x-").as_deref(), Some("x"));
        assert_eq!(clean_label("\x1b[31mred"), None);
        assert_eq!(clean_label("").as_deref(), None);
        assert_eq!(clean_label(&"a".repeat(100)).map(|l| l.len()), Some(40));
        assert_eq!(display_name("claude-code"), "Claude Code");
        assert_eq!(display_name("cursor"), "cursor");
    }
}
