//! HTTP clients for the LLM write-up (ADR 007): a local Ollama and the
//! Anthropic Messages API.
//!
//! Plain blocking HTTP with `ureq`, one request per run. The request and
//! response shapes are pure functions (`*_body`, `parse_*`) so they are
//! tested without a network; the `complete` methods only add the HTTP call
//! and turn transport errors into messages a user can act on.

mod anthropic;
mod ollama;

use std::io;
use std::time::Duration;

use anyhow::{anyhow, Result};

use super::llm::{Backend, LlmProvider, Settings};

pub use anthropic::Anthropic;
pub use ollama::Ollama;

/// How long connecting may take. Short: a server that doesn't accept a
/// connection within this is not coming.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Error texts from a server are shown up to this many characters.
const MAX_ERROR_CHARS: usize = 300;

/// The provider for `settings`. Fails before anything is sent when it can't
/// work, e.g. without an API key, so the user isn't asked to agree first.
pub fn create(
    settings: &Settings,
    env: &dyn Fn(&str) -> Option<String>,
    timeout: Duration,
) -> Result<Box<dyn LlmProvider>> {
    Ok(match settings.backend {
        Backend::Ollama => Box::new(Ollama::new(settings, timeout)),
        Backend::Anthropic => Box::new(Anthropic::new(settings, env, timeout)?),
    })
}

/// An HTTP client for one provider. Status codes are read, not turned into
/// errors, so the server's own explanation can be shown. Redirects are not
/// followed: a request (and an API key) goes only where the user said.
fn agent(settings: &Settings, timeout: Duration) -> ureq::Agent {
    let mut config = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_connect(Some(CONNECT_TIMEOUT.min(timeout)))
        .timeout_global(Some(timeout))
        .user_agent(concat!("bbx/", env!("CARGO_PKG_VERSION")));
    if settings.is_loopback() {
        // An HTTP(S)_PROXY from the environment must not carry a request
        // for this machine somewhere else.
        config = config.proxy(None);
    }
    ureq::Agent::new_with_config(config.build())
}

/// Status and body of an answer.
struct Answer {
    status: u16,
    body: String,
}

/// Sends `body` as JSON to `url` with `headers` and reads the whole answer.
fn post_json(
    agent: &ureq::Agent,
    url: &str,
    headers: &[(&str, &str)],
    body: &serde_json::Value,
    settings: &Settings,
    timeout: Duration,
) -> Result<Answer> {
    let mut request = agent.post(url);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let mut response = request
        .send_json(body)
        .map_err(|err| transport_error(err, settings, timeout))?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|err| transport_error(err, settings, timeout))?;
    Ok(Answer { status, body })
}

/// A transport error in the user's terms: what went wrong and what to do.
fn transport_error(err: ureq::Error, settings: &Settings, timeout: Duration) -> anyhow::Error {
    let at = &settings.base_url;
    let refused = |kind: io::ErrorKind| {
        matches!(
            kind,
            io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset
        )
    };
    match err {
        ureq::Error::Io(ref e) if refused(e.kind()) => match settings.backend {
            Backend::Ollama => anyhow!(
                "Ollama is not running at {at}: start it with `ollama serve` (or set \
                 BBX_OLLAMA_URL to where it runs)"
            ),
            Backend::Anthropic => anyhow!("nothing answers at {at} (connection refused)"),
        },
        ureq::Error::ConnectionFailed => anyhow!("could not connect to {at}"),
        ureq::Error::HostNotFound => anyhow!(
            "host {} not found: check the network or the URL",
            settings.host
        ),
        ureq::Error::Timeout(_) => anyhow!(
            "no answer from {at} within {} s; a slow model may need a longer --timeout",
            timeout.as_secs()
        ),
        other => anyhow!("request to {at} failed: {other}"),
    }
}

/// `text` cut to [`MAX_ERROR_CHARS`] and to one line.
fn short(text: &str) -> String {
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() > MAX_ERROR_CHARS {
        let cut: String = one_line.chars().take(MAX_ERROR_CHARS).collect();
        format!("{cut}…")
    } else {
        one_line
    }
}

/// A one-thread HTTP server on 127.0.0.1 for tests: answers each
/// connection with the next canned response and keeps what it received.
#[cfg(test)]
pub mod fake_server {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::Duration;

    #[derive(Debug, Clone)]
    pub struct Request {
        /// Request line and headers, as sent.
        pub head: String,
        pub body: String,
    }

    pub struct Server {
        /// `http://127.0.0.1:<port>`.
        pub url: String,
        received: Arc<Mutex<Vec<Request>>>,
        thread: Option<thread::JoinHandle<()>>,
    }

    impl Server {
        /// Waits for the server to answer every response, then returns the
        /// requests it got.
        pub fn requests(mut self) -> Vec<Request> {
            if let Some(t) = self.thread.take() {
                t.join().unwrap();
            }
            self.received.lock().unwrap().clone()
        }
    }

    /// Serves `responses` (status, JSON body), one per connection, in order.
    pub fn serve(responses: Vec<(u16, String)>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let received = Arc::new(Mutex::new(Vec::new()));
        let store = Arc::clone(&received);
        let thread = thread::spawn(move || {
            for (status, body) in responses {
                let (stream, _) = listener.accept().unwrap();
                let request = read_request(&stream);
                store.lock().unwrap().push(request);
                let mut stream = stream;
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        Server {
            url,
            received,
            thread: Some(thread),
        }
    }

    /// Accepts one connection, reads the request and never answers, to test
    /// timeouts. Returns the URL; the thread ends after `hold`.
    pub fn silent(hold: Duration) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                let _ = read_request(&stream);
                thread::sleep(hold);
            }
        });
        url
    }

    /// A URL on 127.0.0.1 where nothing listens.
    pub fn closed() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        url
    }

    fn read_request(stream: &TcpStream) -> Request {
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut reader = BufReader::new(stream);
        let mut head = String::new();
        let mut length = 0usize;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
            head.push_str(&line);
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        Request {
            head,
            body: String::from_utf8(body).unwrap(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::llm::{Completion, Prompt};

    fn settings(backend: Backend, url: &str) -> Settings {
        let var = match backend {
            Backend::Ollama => "BBX_OLLAMA_URL",
            Backend::Anthropic => "BBX_ANTHROPIC_URL",
        };
        let url = url.to_string();
        Settings::resolve(backend, None, &move |name| {
            (name == var).then(|| url.clone())
        })
        .unwrap()
    }

    fn prompt() -> Prompt {
        Prompt {
            system: "Write it up.".into(),
            user: "<session>\n#1 ls\n</session>\n".into(),
        }
    }

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn ollama_round_trip() {
        let server = fake_server::serve(vec![(
            200,
            r###"{"model":"llama3.2","message":{"role":"assistant","content":"## Summary\n\nIt listed files (#1)."},"done":true,"done_reason":"stop"}"###.into(),
        )]);
        let s = settings(Backend::Ollama, &server.url);
        let provider = create(&s, &no_env, Duration::from_secs(5)).unwrap();
        let answer = provider.complete(&prompt()).unwrap();
        assert_eq!(
            answer,
            Completion {
                text: "## Summary\n\nIt listed files (#1).".into(),
                cut_off: false
            }
        );
        let requests = server.requests();
        assert!(
            requests[0].head.starts_with("POST /api/chat HTTP/1.1\r\n"),
            "{}",
            requests[0].head
        );
        let body: serde_json::Value = serde_json::from_str(&requests[0].body).unwrap();
        assert_eq!(body["model"], "llama3.2");
        assert_eq!(body["stream"], false);
        assert_eq!(body["messages"][0]["role"], "system");
        assert_eq!(body["messages"][0]["content"], "Write it up.");
        assert_eq!(body["messages"][1]["role"], "user");
        assert_eq!(body["messages"][1]["content"], prompt().user);
        assert!(body["options"]["num_ctx"].as_u64().unwrap() >= 8192);
    }

    #[test]
    fn anthropic_round_trip() {
        let server = fake_server::serve(vec![(
            200,
            r###"{"id":"msg_1","type":"message","role":"assistant","model":"claude-opus-5-5","content":[{"type":"thinking","thinking":"","signature":"x"},{"type":"text","text":"## Summary\n\n"},{"type":"text","text":"It listed files (#1)."}],"stop_reason":"max_tokens","usage":{"input_tokens":10,"output_tokens":20}}"###.into(),
        )]);
        let s = settings(Backend::Anthropic, &server.url);
        let env =
            |name: &str| (name == "ANTHROPIC_API_KEY").then(|| "test-key-not-real".to_string());
        let provider = create(&s, &env, Duration::from_secs(5)).unwrap();
        let answer = provider.complete(&prompt()).unwrap();
        assert_eq!(answer.text, "## Summary\n\nIt listed files (#1).");
        assert!(answer.cut_off, "max_tokens means cut off");

        let requests = server.requests();
        let head = requests[0].head.to_ascii_lowercase();
        assert!(head.starts_with("post /v1/messages http/1.1\r\n"), "{head}");
        assert!(
            head.contains("\r\nx-api-key: test-key-not-real\r\n"),
            "{head}"
        );
        assert!(
            head.contains("\r\nanthropic-version: 2026-10-21\r\n"),
            "{head}"
        );
        assert!(
            head.contains("\r\nanthropic-beta: server-side-fallback-2026-07-01\r\n"),
            "{head}"
        );
        let body: serde_json::Value = serde_json::from_str(&requests[0].body).unwrap();
        assert_eq!(body["model"], "claude-opus-5-5");
        assert_eq!(body["system"], "Write it up.");
        assert_eq!(body["messages"][0]["role"], "user");
        assert_eq!(body["messages"][0]["content"], prompt().user);
        assert_eq!(body["fallbacks"], "default");
        assert!(body["max_tokens"].as_u64().unwrap() > 1000);
        assert!(body.get("temperature").is_none());
    }

    #[test]
    fn anthropic_needs_a_key_before_anything_is_sent() {
        let s = settings(Backend::Anthropic, &fake_server::closed());
        let err = create(&s, &no_env, Duration::from_secs(5))
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("ANTHROPIC_API_KEY is not set"), "{err}");
        assert!(err.contains("--llm ollama"), "{err}");
        let blank = |_: &str| Some("  ".to_string());
        assert!(create(&s, &blank, Duration::from_secs(5)).is_err());
    }

    #[test]
    fn ollama_not_running_says_how_to_start_it() {
        let s = settings(Backend::Ollama, &fake_server::closed());
        let provider = create(&s, &no_env, Duration::from_secs(5)).unwrap();
        let err = provider.complete(&prompt()).unwrap_err().to_string();
        assert!(
            err.contains("Ollama is not running at http://127.0.0.1:"),
            "{err}"
        );
        assert!(err.contains("ollama serve"), "{err}");
    }

    #[test]
    fn a_server_that_never_answers_times_out() {
        let url = fake_server::silent(Duration::from_secs(5));
        let s = settings(Backend::Ollama, &url);
        let provider = create(&s, &no_env, Duration::from_secs(1)).unwrap();
        let started = std::time::Instant::now();
        let err = provider.complete(&prompt()).unwrap_err().to_string();
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "{:?}",
            started.elapsed()
        );
        assert!(
            err.contains("within 1 s") && err.contains("--timeout"),
            "{err}"
        );
    }

    #[test]
    fn server_errors_are_explained() {
        let server = fake_server::serve(vec![
            (
                404,
                r###"{"error":"model \"mistral\" not found, try pulling it first"}"###.into(),
            ),
            (500, "oops".into()),
        ]);
        let s = settings(Backend::Ollama, &server.url);
        let provider = create(&s, &no_env, Duration::from_secs(5)).unwrap();
        let err = provider.complete(&prompt()).unwrap_err().to_string();
        assert!(err.contains("ollama pull llama3.2"), "{err}");
        let err = provider.complete(&prompt()).unwrap_err().to_string();
        assert!(err.contains("500") && err.contains("oops"), "{err}");
        server.requests();

        let server = fake_server::serve(vec![
            (401, r###"{"type":"error","error":{"type":"authentication_error","message":"invalid x-api-key"}}"###.into()),
            (404, r###"{"type":"error","error":{"type":"not_found_error","message":"model: claude-nope"}}"###.into()),
            (529, r###"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"###.into()),
            (200, r###"{"type":"message","content":[],"stop_reason":"refusal","stop_details":{"type":"refusal","category":"cyber"}}"###.into()),
        ]);
        let s = settings(Backend::Anthropic, &server.url);
        let env =
            |name: &str| (name == "ANTHROPIC_API_KEY").then(|| "test-key-not-real".to_string());
        let provider = create(&s, &env, Duration::from_secs(5)).unwrap();
        let errors: Vec<String> = (0..4)
            .map(|_| provider.complete(&prompt()).unwrap_err().to_string())
            .collect();
        assert!(
            errors[0].contains("API key was refused") && errors[0].contains("ANTHROPIC_API_KEY"),
            "{}",
            errors[0]
        );
        assert!(
            !errors[0].contains("test-key-not-real"),
            "the key is never shown"
        );
        assert!(errors[1].contains("claude-sonnet-5-5"), "{}", errors[1]);
        assert!(
            errors[2].contains("overloaded") && errors[2].contains("529"),
            "{}",
            errors[2]
        );
        assert!(
            errors[3].contains("declined") && errors[3].contains("cyber"),
            "{}",
            errors[3]
        );
        server.requests();
    }

    #[test]
    fn short_keeps_errors_to_one_line() {
        assert_eq!(short("a\n  b\tc"), "a b c");
        let long = "x".repeat(400);
        assert_eq!(short(&long).chars().count(), MAX_ERROR_CHARS + 1);
    }
}
