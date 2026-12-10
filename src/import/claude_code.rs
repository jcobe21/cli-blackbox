//! Reads the shell commands an assistant ran out of a Claude Code
//! transcript (ADR 009).
//!
//! Claude Code keeps each conversation as JSONL in
//! `~/.claude/projects/<folder>/<session>.jsonl`. The format is not
//! documented and changes between versions, so only the little this needs
//! is read, and everything else is ignored:
//!
//! - a line with `"type": "assistant"` holds `message.content`, a list of
//!   blocks; a `tool_use` block named `Bash` is one command
//!   (`input.command`, `input.description`, `input.run_in_background`),
//!   with the line's `timestamp`, `cwd` and `sessionId`;
//! - a line with `"type": "user"` can hold `tool_result` blocks that answer
//!   it by `tool_use_id`: `content` (text, or a list of text blocks) and
//!   `is_error`. A failed command's text starts with `Exit code N`. The
//!   line's `toolUseResult` may say `interrupted`, or name a
//!   `backgroundTaskId` when the command was left running.
//!
//! A line that is not a JSON object, or a `Bash` call that lacks its command
//! or time, is counted in [`Parsed::bad_lines`] and skipped; nothing here
//! panics or fails on odd input (property-tested).

use std::collections::HashMap;
use std::io::{self, BufRead};

use serde_json::Value;

use crate::store::Timestamp;

/// The tool name of a shell command in Claude Code.
const SHELL_TOOL: &str = "Bash";
/// What Claude Code answers when a command printed nothing.
const NO_OUTPUT: &str = "(Bash completed with no output)";

/// One shell command the assistant asked to run, with its result if the
/// transcript has one.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    /// Claude Code's id for the call (`toolu_…`).
    pub id: String,
    /// Claude Code's session id; empty if the line didn't say.
    pub session: String,
    pub cmd: String,
    pub description: Option<String>,
    pub cwd: Option<String>,
    /// When the assistant asked for it. Includes any time the user took to
    /// allow it.
    pub asked_at: Timestamp,
    pub background: bool,
    pub result: Option<CallResult>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CallResult {
    pub at: Timestamp,
    pub is_error: bool,
    pub interrupted: bool,
    pub background: bool,
    /// The text the assistant got back, as it got it.
    pub text: String,
}

/// What became of a call, worked out from its result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// It ran and ended with this exit status.
    Exited { code: i32, output: String },
    /// It ran, but the transcript doesn't give its exit status: left in the
    /// background, or interrupted.
    Unknown { output: String, background: bool },
    /// It never ran: refused by a permission rule or by the user, or blocked
    /// by Claude Code itself. The text says why.
    NotRun,
    /// No result in the transcript (cut off, or still running).
    NoResult,
}

impl Call {
    pub fn outcome(&self) -> Outcome {
        let Some(result) = &self.result else {
            return Outcome::NoResult;
        };
        let background = self.background || result.background;
        if result.interrupted {
            return Outcome::Unknown {
                output: clean_text(&result.text),
                background,
            };
        }
        if result.is_error {
            // A command that ran and failed is reported as "Exit code N";
            // any other error means it was never run.
            return match exit_code_line(&result.text) {
                Some((code, rest)) => Outcome::Exited {
                    code,
                    output: clean_text(rest),
                },
                None => Outcome::NotRun,
            };
        }
        if background {
            Outcome::Unknown {
                output: clean_text(&result.text),
                background,
            }
        } else {
            Outcome::Exited {
                code: 0,
                output: clean_text(&result.text),
            }
        }
    }
}

/// What a transcript holds.
#[derive(Debug, Default)]
pub struct Parsed {
    /// The shell commands, in the order they were asked for.
    pub calls: Vec<Call>,
    /// Line numbers (from 1) that couldn't be read: not JSON, or a `Bash`
    /// call or result without the fields it needs.
    pub bad_lines: Vec<usize>,
}

/// Reads a transcript. Only an I/O error fails; bad lines are counted.
pub fn parse(reader: impl BufRead) -> io::Result<Parsed> {
    let mut parsed = Parsed::default();
    // Call id → index in `parsed.calls`.
    let mut by_id: HashMap<String, usize> = HashMap::new();
    for (index, line) in reader.split(b'\n').enumerate() {
        let line = line?;
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let value = serde_json::from_slice::<Value>(&line)
            .or_else(|_| serde_json::from_slice::<Value>(&lone_surrogates_replaced(&line)));
        let ok = match value {
            Ok(Value::Object(object)) => read_line(&Value::Object(object), &mut parsed, &mut by_id),
            _ => false,
        };
        if !ok {
            parsed.bad_lines.push(index + 1);
        }
    }
    Ok(parsed)
}

/// `line` with each `\uXXXX` escape of half a UTF-16 surrogate pair
/// written as U+FFFD. JavaScript can cut a long output in the middle of an
/// emoji, and `JSON.stringify` then writes the lone half, which serde
/// refuses: without this the whole line, often a command's result, would
/// be lost.
fn lone_surrogates_replaced(line: &[u8]) -> Vec<u8> {
    fn unit(bytes: &[u8]) -> Option<u16> {
        let hex = std::str::from_utf8(bytes.get(..4)?).ok()?;
        u16::from_str_radix(hex, 16).ok()
    }
    let is_high = |u: u16| (0xD800..0xDC00).contains(&u);
    let is_low = |u: u16| (0xDC00..0xE000).contains(&u);
    let mut out = Vec::with_capacity(line.len());
    let mut i = 0;
    while i < line.len() {
        if line[i] != b'\\' {
            out.push(line[i]);
            i += 1;
            continue;
        }
        // An escape: the backslash and the byte after it go together.
        match (line.get(i + 1), line.get(i + 2..).and_then(unit)) {
            (Some(b'u'), Some(u)) if is_high(u) || is_low(u) => {
                let pair = is_high(u)
                    && line.get(i + 6..i + 8) == Some(br"\u".as_slice())
                    && line.get(i + 8..).and_then(unit).is_some_and(is_low);
                if pair {
                    out.extend_from_slice(&line[i..i + 12]);
                    i += 12;
                } else {
                    out.extend_from_slice(br"\ufffd");
                    i += 6;
                }
            }
            (Some(&next), _) => {
                out.extend_from_slice(&[b'\\', next]);
                i += 2;
            }
            (None, _) => {
                out.push(b'\\');
                i += 1;
            }
        }
    }
    out
}

/// Takes what is wanted from one line; false if the line is damaged.
fn read_line(line: &Value, parsed: &mut Parsed, by_id: &mut HashMap<String, usize>) -> bool {
    let blocks = match line.pointer("/message/content") {
        Some(Value::Array(blocks)) => blocks,
        _ => return true,
    };
    let mut ok = true;
    match line.get("type").and_then(Value::as_str) {
        Some("assistant") => {
            for block in blocks.iter().filter(|b| is_block(b, "tool_use")) {
                if block.get("name").and_then(Value::as_str) != Some(SHELL_TOOL) {
                    continue;
                }
                match call(line, block) {
                    Some(call) => {
                        // The same message can be logged twice; keep the first.
                        if !by_id.contains_key(&call.id) {
                            by_id.insert(call.id.clone(), parsed.calls.len());
                            parsed.calls.push(call);
                        }
                    }
                    None => ok = false,
                }
            }
        }
        Some("user") => {
            for block in blocks.iter().filter(|b| is_block(b, "tool_result")) {
                let Some(id) = block.get("tool_use_id").and_then(Value::as_str) else {
                    continue;
                };
                // Results of other tools (Read, Edit, …) are not wanted.
                let Some(&i) = by_id.get(id) else {
                    continue;
                };
                match result(line, block) {
                    Some(result) => {
                        let call = &mut parsed.calls[i];
                        if call.result.is_none() {
                            call.result = Some(result);
                        }
                    }
                    None => ok = false,
                }
            }
        }
        _ => {}
    }
    ok
}

fn is_block(block: &Value, kind: &str) -> bool {
    block.get("type").and_then(Value::as_str) == Some(kind)
}

fn timestamp(line: &Value) -> Option<Timestamp> {
    let text = line.get("timestamp")?.as_str()?;
    serde_json::from_value(Value::String(text.to_string())).ok()
}

fn text_field(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

fn call(line: &Value, block: &Value) -> Option<Call> {
    let input = block.get("input")?;
    Some(Call {
        id: text_field(block, "id")?,
        session: text_field(line, "sessionId").unwrap_or_default(),
        cmd: text_field(input, "command")?,
        description: text_field(input, "description").filter(|d| !d.trim().is_empty()),
        cwd: text_field(line, "cwd").filter(|c| !c.is_empty()),
        asked_at: timestamp(line)?,
        background: input.get("run_in_background").and_then(Value::as_bool) == Some(true),
        result: None,
    })
}

fn result(line: &Value, block: &Value) -> Option<CallResult> {
    let text = match block.get("content") {
        Some(Value::String(text)) => text.clone(),
        // A list of blocks: the text ones, joined; images are left out.
        Some(Value::Array(parts)) => parts
            .iter()
            .filter(|p| is_block(p, "text"))
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        None | Some(Value::Null) => String::new(),
        Some(_) => return None,
    };
    let extra = line.get("toolUseResult");
    let flag = |key: &str| extra.and_then(|e| e.get(key)).and_then(Value::as_bool) == Some(true);
    Some(CallResult {
        at: timestamp(line)?,
        is_error: block.get("is_error").and_then(Value::as_bool) == Some(true),
        interrupted: flag("interrupted"),
        background: extra
            .and_then(|e| e.get("backgroundTaskId"))
            .is_some_and(Value::is_string),
        text,
    })
}

/// `Exit code 2\nrest` → (2, "rest").
fn exit_code_line(text: &str) -> Option<(i32, &str)> {
    let rest = text.strip_prefix("Exit code ")?;
    let (first, rest) = rest.split_once('\n').unwrap_or((rest, ""));
    let code = first.trim().parse().ok()?;
    Some((code, rest))
}

/// The output as a person would want to read it: without the line Claude
/// Code writes when there was none.
fn clean_text(text: &str) -> String {
    if text.trim() == NO_OUTPUT {
        String::new()
    } else {
        text.to_string()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use proptest::prelude::*;

    /// A small synthetic transcript in the shape Claude Code writes: one
    /// command that worked, one that failed, one refused, one left in the
    /// background, one with no result, and lines bbx doesn't care about.
    pub(crate) const SAMPLE: &str = concat!(
        r#"{"type":"mode","mode":"normal","sessionId":"sess-1"}"#,
        "\n",
        r#"{"type":"user","timestamp":"2026-10-21T13:50:00.000Z","cwd":"/home/user/fpga","sessionId":"sess-1","message":{"role":"user","content":"please run the tests"}}"#,
        "\n",
        r#"{"type":"assistant","timestamp":"2026-10-21T13:50:05.000Z","cwd":"/home/user/fpga","sessionId":"sess-1","message":{"id":"m1","content":[{"type":"text","text":"Running them."},{"type":"tool_use","id":"toolu_01","name":"Bash","input":{"command":"make test","description":"Run the test suite"}}]}}"#,
        "\n",
        r#"{"type":"api-request-blob","message":{"content":[{"type":"tool_use","id":"toolu_99","name":"Bash","input":{"command":"not a real call"}}]}}"#,
        "\n",
        r#"{"type":"user","timestamp":"2026-10-21T13:50:09.500Z","cwd":"/home/user/fpga","sessionId":"sess-1","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_01","content":"Exit code 2\ntb.vhd:42: error: 'clk' is not declared\nmake: *** [test] Error 2","is_error":true}]},"toolUseResult":{"stdout":"","stderr":"","interrupted":false}}"#,
        "\n",
        r#"{"type":"assistant","timestamp":"2026-10-21T13:50:20.000Z","cwd":"/home/user/fpga","sessionId":"sess-1","message":{"id":"m2","content":[{"type":"tool_use","id":"toolu_02","name":"Read","input":{"file_path":"/home/user/fpga/tb.vhd"}}]}}"#,
        "\n",
        r#"{"type":"user","timestamp":"2026-10-21T13:50:21.000Z","sessionId":"sess-1","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_02","content":"file text"}]}}"#,
        "\n",
        r#"{"type":"assistant","timestamp":"2026-10-21T13:51:00.000Z","cwd":"/home/user/fpga","sessionId":"sess-1","message":{"id":"m3","content":[{"type":"tool_use","id":"toolu_03","name":"Bash","input":{"command":"rm -rf build"}}]}}"#,
        "\n",
        r#"{"type":"user","timestamp":"2026-10-21T13:51:02.000Z","sessionId":"sess-1","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_03","content":"Permission for this command was denied.","is_error":true}]}}"#,
        "\n",
        "this line is not JSON\n",
        r#"{"type":"assistant","timestamp":"2026-10-21T13:52:00.000Z","cwd":"/home/user/fpga","sessionId":"sess-1","message":{"id":"m4","content":[{"type":"tool_use","id":"toolu_04","name":"Bash","input":{"command":"make test","description":"Run the tests again"}}]}}"#,
        "\n",
        r#"{"type":"user","timestamp":"2026-10-21T13:52:30.250Z","sessionId":"sess-1","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_04","content":[{"type":"text","text":"all 12 tests passed"}],"is_error":false}]}}"#,
        "\n",
        r#"{"type":"assistant","timestamp":"2026-10-21T13:53:00.000Z","cwd":"/home/user/fpga","sessionId":"sess-1","message":{"id":"m5","content":[{"type":"tool_use","id":"toolu_05","name":"Bash","input":{"command":"make sim-long","run_in_background":true}}]}}"#,
        "\n",
        r#"{"type":"user","timestamp":"2026-10-21T13:53:01.000Z","sessionId":"sess-1","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_05","content":"Command running in background with ID: b1"}]}}"#,
        "\n",
        r#"{"type":"assistant","timestamp":"2026-10-21T13:54:00.000Z","cwd":"/home/user/fpga","sessionId":"sess-1","message":{"id":"m6","content":[{"type":"tool_use","id":"toolu_06","name":"Bash","input":{"command":"ls"}}]}}"#,
        "\n",
        r#"{"type":"assistant","timestamp":"2026-10-21T13:55:00.000Z","message":{"content":[{"type":"tool_use","id":"toolu_07","name":"Bash","input":{"description":"no command"}}]}}"#,
        "\n",
    );

    fn sample() -> Parsed {
        parse(SAMPLE.as_bytes()).unwrap()
    }

    #[test]
    fn finds_the_shell_commands_and_their_results() {
        let parsed = sample();
        let ids: Vec<&str> = parsed.calls.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            ["toolu_01", "toolu_03", "toolu_04", "toolu_05", "toolu_06"]
        );
        let first = &parsed.calls[0];
        assert_eq!(first.cmd, "make test");
        assert_eq!(first.description.as_deref(), Some("Run the test suite"));
        assert_eq!(first.cwd.as_deref(), Some("/home/user/fpga"));
        assert_eq!(first.session, "sess-1");
        // The non-JSON line and the call without a command.
        assert_eq!(parsed.bad_lines, [10, 16]);
    }

    #[test]
    fn outcomes() {
        let outcomes: Vec<Outcome> = sample().calls.iter().map(Call::outcome).collect();
        assert_eq!(
            outcomes,
            [
                Outcome::Exited {
                    code: 2,
                    output: "tb.vhd:42: error: 'clk' is not declared\nmake: *** [test] Error 2"
                        .into()
                },
                Outcome::NotRun,
                Outcome::Exited {
                    code: 0,
                    output: "all 12 tests passed".into()
                },
                Outcome::Unknown {
                    output: "Command running in background with ID: b1".into(),
                    background: true
                },
                Outcome::NoResult,
            ]
        );
    }

    #[test]
    fn a_command_that_timed_out_into_the_background_has_no_exit_status() {
        let text = concat!(
            r#"{"type":"assistant","timestamp":"2026-10-21T13:50:05Z","message":{"content":[{"type":"tool_use","id":"t","name":"Bash","input":{"command":"sleep 900"}}]}}"#,
            "\n",
            r#"{"type":"user","timestamp":"2026-10-21T14:00:05Z","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":"Command did not complete in time"}]},"toolUseResult":{"backgroundTaskId":"b2","interrupted":false}}"#,
        );
        let parsed = parse(text.as_bytes()).unwrap();
        assert!(matches!(
            parsed.calls[0].outcome(),
            Outcome::Unknown {
                background: true,
                ..
            }
        ));
    }

    #[test]
    fn an_interrupted_command_has_no_exit_status() {
        let text = concat!(
            r#"{"type":"assistant","timestamp":"2026-10-21T13:50:05Z","message":{"content":[{"type":"tool_use","id":"t","name":"Bash","input":{"command":"ping host"}}]}}"#,
            "\n",
            r#"{"type":"user","timestamp":"2026-10-21T13:50:09Z","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":"64 bytes","is_error":true}]},"toolUseResult":{"interrupted":true}}"#,
        );
        let parsed = parse(text.as_bytes()).unwrap();
        assert_eq!(
            parsed.calls[0].outcome(),
            Outcome::Unknown {
                output: "64 bytes".into(),
                background: false
            }
        );
    }

    #[test]
    fn no_output_marker_and_exit_code_lines() {
        assert_eq!(clean_text(NO_OUTPUT), "");
        assert_eq!(clean_text("x\n"), "x\n");
        assert_eq!(exit_code_line("Exit code 1"), Some((1, "")));
        assert_eq!(
            exit_code_line("Exit code 127\nnot found"),
            Some((127, "not found"))
        );
        assert_eq!(exit_code_line("Exit code x\n"), None);
        assert_eq!(exit_code_line("exit code 1"), None);
    }

    #[test]
    fn invalid_utf8_and_odd_shapes_are_bad_lines_not_errors() {
        let mut bytes = b"[1,2]\n\"text\"\n".to_vec();
        bytes.extend_from_slice(&[0xff, 0xfe, b'\n']);
        bytes.extend_from_slice(
            br#"{"type":"assistant","timestamp":"not a time","message":{"content":[{"type":"tool_use","id":"t","name":"Bash","input":{"command":"ls"}}]}}"#,
        );
        bytes.extend_from_slice(b"\n{\"type\":\"assistant\",\"message\":{\"content\":\"text\"}}\n");
        let parsed = parse(bytes.as_slice()).unwrap();
        assert!(parsed.calls.is_empty());
        assert_eq!(parsed.bad_lines, [1, 2, 3, 4]);
    }

    /// Output cut in the middle of an emoji: the lone half is replaced, and
    /// the call keeps its result.
    #[test]
    fn a_lone_surrogate_does_not_lose_the_line() {
        let text = concat!(
            r#"{"type":"assistant","timestamp":"2026-10-21T13:50:05Z","message":{"content":[{"type":"tool_use","id":"t","name":"Bash","input":{"command":"cat log"}}]}}"#,
            "\n",
            r#"{"type":"user","timestamp":"2026-10-21T13:50:06Z","message":{"content":[{"type":"tool_result","tool_use_id":"t","content":"ok \ud83d\ude00 cut \ud83d","is_error":false}]}}"#,
            "\n",
        );
        let parsed = parse(text.as_bytes()).unwrap();
        assert!(parsed.bad_lines.is_empty(), "{:?}", parsed.bad_lines);
        assert_eq!(
            parsed.calls[0].outcome(),
            Outcome::Exited {
                code: 0,
                output: "ok \u{1f600} cut \u{fffd}".into()
            }
        );
        // A low half alone, an escaped backslash before `u`, other escapes,
        // and an escape cut off at the end.
        assert_eq!(
            lone_surrogates_replaced(br#""\ude00 \\ud83d \n \ud83d\"" \ud8"#),
            br#""\ufffd \\ud83d \n \ufffd\"" \ud8"#
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        /// Any bytes at all: parsing never panics.
        #[test]
        fn parse_never_panics_on_bytes(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
            let _ = parse(bytes.as_slice()).unwrap();
        }

        /// JSON lines in roughly the right shape, with any values in the
        /// fields bbx reads: never a panic, and every call's outcome works.
        #[test]
        fn parse_never_panics_on_odd_json(
            kind in prop::sample::select(vec!["assistant", "user", "system", ""]),
            block in prop::sample::select(vec!["tool_use", "tool_result", "text"]),
            id in prop::option::of("[a-z]{0,3}"),
            content in prop_oneof![
                Just(serde_json::json!(null)),
                any::<i64>().prop_map(|n| serde_json::json!(n)),
                ".{0,40}".prop_map(|s| serde_json::json!(s)),
                ".{0,20}".prop_map(|s| serde_json::json!([{"type": "text", "text": s}, {"type": "image"}])),
            ],
            command in prop_oneof![
                Just(serde_json::json!(null)),
                ".{0,20}".prop_map(|s| serde_json::json!(s)),
                any::<bool>().prop_map(|b| serde_json::json!(b)),
            ],
            ts in prop_oneof![
                Just(serde_json::json!("2026-10-21T13:50:05Z")),
                ".{0,25}".prop_map(|s| serde_json::json!(s)),
                any::<i64>().prop_map(|n| serde_json::json!(n)),
            ],
            is_error in prop::option::of(any::<bool>()),
            extra in prop::option::of(any::<bool>()),
            lines in 1usize..4,
        ) {
            let line = serde_json::json!({
                "type": kind,
                "timestamp": ts,
                "message": {"content": [{
                    "type": block,
                    "id": id,
                    "tool_use_id": id,
                    "name": "Bash",
                    "input": {"command": command, "run_in_background": extra},
                    "content": content,
                    "is_error": is_error,
                }]},
                "toolUseResult": {"interrupted": extra, "backgroundTaskId": id},
            });
            let text = format!("{line}\n").repeat(lines);
            let parsed = parse(text.as_bytes()).unwrap();
            for call in &parsed.calls {
                let _ = call.outcome();
            }
        }
    }
}
