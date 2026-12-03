//! Anthropic's Messages API (`POST /v1/messages`). Remote: only used with
//! `--llm anthropic`, and only after the user agreed (ADR 007).

use std::fmt;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use super::{agent, post_json, short};
use crate::report::llm::{Completion, LlmProvider, Prompt, Settings, ANTHROPIC_KEY_ENV};

const API_VERSION: &str = "2026-10-21";
/// Room for the answer. Thinking counts against it too; a write-up is a few
/// thousand tokens.
const MAX_TOKENS: u32 = 16_000;
/// Server-side fallback when a safety classifier declines: the request is
/// re-run on another model instead of failing. Only these models take it.
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
const FALLBACK_MODELS: [&str; 2] = ["claude-opus-5-5", "claude-sonnet-5-5"];
/// Shown when a model id is refused.
const KNOWN_MODELS: &str = "claude-opus-5-5, claude-sonnet-5-5, claude-haiku-5-5";

pub struct Anthropic {
    settings: Settings,
    key: String,
    agent: ureq::Agent,
    timeout: Duration,
}

/// Never prints the key.
impl fmt::Debug for Anthropic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Anthropic")
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

impl Anthropic {
    /// Fails without an API key, before anything is sent.
    pub fn new(
        settings: &Settings,
        env: &dyn Fn(&str) -> Option<String>,
        timeout: Duration,
    ) -> Result<Self> {
        let key = env(ANTHROPIC_KEY_ENV)
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .ok_or_else(|| {
                anyhow!(
                    "{ANTHROPIC_KEY_ENV} is not set: export an Anthropic API key to use \
                     --llm anthropic, or use --llm ollama for a local model \
                     (report.md was written)"
                )
            })?;
        Ok(Self {
            settings: settings.clone(),
            key,
            agent: agent(settings, timeout),
            timeout,
        })
    }
}

impl LlmProvider for Anthropic {
    fn name(&self) -> &str {
        "anthropic"
    }

    fn complete(&self, prompt: &Prompt) -> Result<Completion> {
        let url = format!("{}/v1/messages", self.settings.base_url);
        let model = &self.settings.model;
        let mut headers = vec![
            ("x-api-key", self.key.as_str()),
            ("anthropic-version", API_VERSION),
        ];
        if uses_fallback(model) {
            headers.push(("anthropic-beta", FALLBACK_BETA));
        }
        let body = request_body(model, prompt);
        let answer = post_json(
            &self.agent,
            &url,
            &headers,
            &body,
            &self.settings,
            self.timeout,
        )?;
        parse_response(answer.status, &answer.body, model)
    }
}

fn uses_fallback(model: &str) -> bool {
    FALLBACK_MODELS.contains(&model)
}

/// No `temperature`: current models and API version refuse it, and the
/// prompt asks for facts, not variety.
pub(super) fn request_body(model: &str, prompt: &Prompt) -> Value {
    let mut body = json!({
        "model": model,
        "max_tokens": MAX_TOKENS,
        "system": prompt.system,
        "messages": [{"role": "user", "content": prompt.user}],
    });
    if uses_fallback(model) {
        body["fallbacks"] = json!("default");
    }
    body
}

pub(super) fn parse_response(status: u16, body: &str, model: &str) -> Result<Completion> {
    let json: Option<Value> = serde_json::from_str(body).ok();
    if !(200..300).contains(&status) {
        let message = json
            .as_ref()
            .and_then(|v| v["error"]["message"].as_str())
            .map(short)
            .unwrap_or_else(|| short(body));
        match status {
            401 | 403 => bail!(
                "the Anthropic API key was refused ({status}: {message}); check \
                 {ANTHROPIC_KEY_ENV}"
            ),
            404 => {
                bail!("Anthropic has no model `{model}` ({message}); current ids: {KNOWN_MODELS}")
            }
            429 => bail!("Anthropic rate limit reached ({message}); try again later"),
            529 => bail!("Anthropic is overloaded (529: {message}); try again later"),
            _ => bail!("Anthropic answered {status}: {message}"),
        }
    }
    let json =
        json.ok_or_else(|| anyhow!("Anthropic sent an answer bbx can't read: {}", short(body)))?;
    let stop = json["stop_reason"].as_str().unwrap_or("");
    if stop == "refusal" {
        let category = json["stop_details"]["category"]
            .as_str()
            .unwrap_or("unspecified");
        bail!(
            "the model declined to write this up (category: {category}); try another \
             model with --model, or --llm ollama"
        );
    }
    let text: String = json["content"]
        .as_array()
        .map(|blocks| {
            blocks
                .iter()
                .filter(|b| b["type"] == "text")
                .filter_map(|b| b["text"].as_str())
                .collect()
        })
        .unwrap_or_default();
    Ok(Completion {
        text,
        cut_off: stop == "max_tokens",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_only_for_models_that_take_it() {
        let p = Prompt {
            system: "s".into(),
            user: "u".into(),
        };
        assert_eq!(request_body("claude-opus-5-5", &p)["fallbacks"], "default");
        assert_eq!(
            request_body("claude-sonnet-5-5", &p)["fallbacks"],
            "default"
        );
        assert!(request_body("claude-haiku-5-5", &p)
            .get("fallbacks")
            .is_none());
    }

    #[test]
    fn only_text_blocks_are_kept() {
        let c = parse_response(
            200,
            r###"{"content":[{"type":"fallback","from":{"model":"a"},"to":{"model":"b"}},{"type":"text","text":"ok"}],"stop_reason":"end_turn"}"###,
            "m",
        )
        .unwrap();
        assert_eq!(c.text, "ok");
        assert!(!c.cut_off);
        assert!(parse_response(200, "<html>", "m").is_err());
        let err = parse_response(502, "<html>bad gateway</html>", "m")
            .unwrap_err()
            .to_string();
        assert_eq!(err, "Anthropic answered 502: <html>bad gateway</html>");
    }

    #[test]
    fn debug_hides_the_key() {
        let settings = crate::report::llm::Settings::resolve(
            crate::report::llm::Backend::Anthropic,
            None,
            &|_| None,
        )
        .unwrap();
        let env = |_: &str| Some("test-key-not-real".to_string());
        let a = Anthropic::new(&settings, &env, Duration::from_secs(1)).unwrap();
        assert!(!format!("{a:?}").contains("test-key-not-real"));
    }
}
