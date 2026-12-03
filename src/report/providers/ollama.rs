//! Ollama's chat API (`POST /api/chat`), run on this machine by default.

use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use super::{agent, post_json, short};
use crate::report::llm::{Completion, LlmProvider, Prompt, Settings};

/// Context window asked for, in tokens: at least this much…
const MIN_CONTEXT: usize = 8_192;
/// …and at most this much, so a small machine isn't asked for more memory
/// than a session write-up needs.
const MAX_CONTEXT: usize = 32_768;
/// Tokens kept free for the answer.
const ANSWER_TOKENS: usize = 4_096;

pub struct Ollama {
    settings: Settings,
    agent: ureq::Agent,
    timeout: Duration,
}

impl Ollama {
    pub fn new(settings: &Settings, timeout: Duration) -> Self {
        Self {
            settings: settings.clone(),
            agent: agent(settings, timeout),
            timeout,
        }
    }
}

impl LlmProvider for Ollama {
    fn name(&self) -> &str {
        "ollama"
    }

    fn complete(&self, prompt: &Prompt) -> Result<Completion> {
        let url = format!("{}/api/chat", self.settings.base_url);
        let body = request_body(&self.settings.model, prompt);
        let answer = post_json(&self.agent, &url, &[], &body, &self.settings, self.timeout)?;
        parse_response(answer.status, &answer.body, &self.settings.model)
    }
}

/// Ollama's own default context (2 048 or 4 096 tokens, depending on the
/// version) would silently drop the start of a long prompt, so the window is
/// sized from the prompt: about 3 characters a token, which is on the safe
/// side for logs and code.
fn context_tokens(prompt: &Prompt) -> usize {
    let needed = prompt.chars() / 3 + ANSWER_TOKENS;
    needed
        .div_ceil(1024)
        .saturating_mul(1024)
        .clamp(MIN_CONTEXT, MAX_CONTEXT)
}

pub(super) fn request_body(model: &str, prompt: &Prompt) -> Value {
    json!({
        "model": model,
        "stream": false,
        "messages": [
            {"role": "system", "content": prompt.system},
            {"role": "user", "content": prompt.user},
        ],
        "options": {"num_ctx": context_tokens(prompt)},
    })
}

pub(super) fn parse_response(status: u16, body: &str, model: &str) -> Result<Completion> {
    let json: Option<Value> = serde_json::from_str(body).ok();
    let error = json
        .as_ref()
        .and_then(|v| v["error"].as_str())
        .map(short)
        .unwrap_or_else(|| short(body));
    if status == 404 && error.contains("not found") {
        bail!("Ollama has no model `{model}`: run `ollama pull {model}`, or pick one with --model ({error})");
    }
    if !(200..300).contains(&status) {
        bail!("Ollama answered {status}: {error}");
    }
    let json = json.ok_or_else(|| anyhow!("Ollama sent an answer bbx can't read: {error}"))?;
    let text = json["message"]["content"]
        .as_str()
        .ok_or_else(|| anyhow!("Ollama's answer has no message text: {}", short(body)))?;
    Ok(Completion {
        text: text.to_string(),
        cut_off: json["done_reason"].as_str() == Some("length"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(chars: usize) -> Prompt {
        Prompt {
            system: String::new(),
            user: "x".repeat(chars),
        }
    }

    #[test]
    fn context_grows_with_the_prompt_within_limits() {
        assert_eq!(context_tokens(&prompt(100)), MIN_CONTEXT);
        // 48 000 characters ≈ 16 000 tokens + 4 096 for the answer.
        assert_eq!(context_tokens(&prompt(48_000)), 20_480);
        assert_eq!(context_tokens(&prompt(1_000_000)), MAX_CONTEXT);
    }

    #[test]
    fn responses() {
        let ok = parse_response(
            200,
            r###"{"message":{"content":"hi"},"done_reason":"length"}"###,
            "m",
        )
        .unwrap();
        assert_eq!(ok.text, "hi");
        assert!(ok.cut_off);
        assert!(parse_response(200, "not json", "m").is_err());
        assert!(parse_response(200, r###"{"message":{}}"###, "m").is_err());
        let err = parse_response(400, r###"{"error":"bad\nthing"}"###, "m")
            .unwrap_err()
            .to_string();
        assert_eq!(err, "Ollama answered 400: bad thing");
    }
}
