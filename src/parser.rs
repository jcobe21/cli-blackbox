//! Turns the raw PTY stream into what the user sees plus structured events.
//!
//! Two layers, both free of I/O so they can be tested byte by byte:
//! - [`MarkerScanner`] splits the stream into plain output and our private
//!   shell-integration markers (format: ADR 002).
//! - [`Tracker`] pairs those markers into `command_start` / `command` events
//!   and keeps track of byte offsets into `output.raw`.

use anyhow::Result;

use crate::store::{EventKind, EventLog, FileChange, OutputRange, Timestamp};

/// OSC number used by our hooks. Must match `assets/hooks/bash.sh`.
const OSC_NUMBER: &str = "6973";
const BEL: u8 = 0x07;
const ESC: u8 = 0x1b;
/// A marker longer than this is not ours (or is broken); it is passed through
/// instead of being buffered forever.
const MAX_MARKER_LEN: usize = 64 * 1024;
/// How much of a broken marker is kept in a `marker_error` event.
const MAX_ERROR_RAW_LEN: usize = 256;

/// A message from the shell hooks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Marker {
    /// A command line is about to run.
    CommandStart { cmd: String, cwd: String },
    /// The command line finished. `None` if the shell sent no usable code.
    CommandEnd { exit_code: Option<i32> },
}

/// One piece of the PTY stream, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    /// Bytes for the user's terminal (and `output.raw`).
    Output(Vec<u8>),
    Marker(Marker),
    /// Something that looked like our marker but wasn't valid.
    Error {
        detail: String,
        raw: Vec<u8>,
    },
}

/// Streaming splitter of output and markers. Bytes that can't be part of a
/// marker are released immediately, so the terminal never lags behind; only
/// a possible marker split across two reads is held back.
#[derive(Debug)]
pub struct MarkerScanner {
    /// `ESC ] 6973 ; <nonce> ;` — only markers from this session match.
    prefix: Vec<u8>,
    pending: Vec<u8>,
}

impl MarkerScanner {
    pub fn new(nonce: &str) -> Self {
        let mut prefix = vec![ESC, b']'];
        prefix.extend_from_slice(format!("{OSC_NUMBER};{nonce};").as_bytes());
        Self {
            prefix,
            pending: Vec::new(),
        }
    }

    /// Feeds the next chunk read from the PTY and appends the resulting
    /// pieces to `out`.
    pub fn feed(&mut self, input: &[u8], out: &mut Vec<Piece>) {
        let joined;
        let buf: &[u8] = if self.pending.is_empty() {
            input
        } else {
            self.pending.extend_from_slice(input);
            joined = std::mem::take(&mut self.pending);
            &joined
        };

        let mut output_start = 0;
        let mut pos = 0;
        while let Some(found) = buf[pos..].iter().position(|&b| b == ESC) {
            let start = pos + found;
            let rest = &buf[start..];
            let compared = rest.len().min(self.prefix.len());
            if rest[..compared] != self.prefix[..compared] {
                pos = start + 1;
                continue;
            }
            if compared < self.prefix.len() {
                // Could be the beginning of a marker cut by the read.
                push_output(out, &buf[output_start..start]);
                self.pending = rest.to_vec();
                return;
            }
            match rest.iter().position(|&b| b == BEL) {
                Some(bel) => {
                    push_output(out, &buf[output_start..start]);
                    let body = &rest[self.prefix.len()..bel];
                    out.push(match parse_body(body) {
                        Ok(marker) => Piece::Marker(marker),
                        Err(detail) => Piece::Error {
                            detail,
                            raw: truncate(&rest[..=bel]),
                        },
                    });
                    pos = start + bel + 1;
                    output_start = pos;
                }
                None if rest.len() <= MAX_MARKER_LEN => {
                    push_output(out, &buf[output_start..start]);
                    self.pending = rest.to_vec();
                    return;
                }
                None => {
                    // Never terminated: give the bytes back to the user.
                    out.push(Piece::Error {
                        detail: format!("marker longer than {MAX_MARKER_LEN} bytes"),
                        raw: truncate(rest),
                    });
                    pos = start + 1;
                }
            }
        }
        push_output(out, &buf[output_start..]);
    }

    /// Releases anything still held back, e.g. when the shell has exited.
    pub fn finish(&mut self, out: &mut Vec<Piece>) {
        let pending = std::mem::take(&mut self.pending);
        if pending.len() >= self.prefix.len() {
            // A marker was really begun. A shorter tail (e.g. a lone ESC) was
            // only a maybe and is plain output, not a recording problem.
            out.push(Piece::Error {
                detail: "stream ended inside a marker".to_string(),
                raw: truncate(&pending),
            });
        }
        push_output(out, &pending);
    }
}

fn push_output(out: &mut Vec<Piece>, bytes: &[u8]) {
    if !bytes.is_empty() {
        out.push(Piece::Output(bytes.to_vec()));
    }
}

fn truncate(bytes: &[u8]) -> Vec<u8> {
    bytes[..bytes.len().min(MAX_ERROR_RAW_LEN)].to_vec()
}

fn parse_body(body: &[u8]) -> Result<Marker, String> {
    let mut fields = body.split(|&b| b == b';');
    let kind = fields.next().unwrap_or_default();
    let fields: Vec<String> = fields.map(unescape).collect::<Result<_, _>>()?;
    match (kind, fields.as_slice()) {
        (b"C", [cmd, cwd]) => Ok(Marker::CommandStart {
            cmd: cmd.clone(),
            cwd: cwd.clone(),
        }),
        (b"D", [code]) => Ok(Marker::CommandEnd {
            exit_code: code.parse().ok(),
        }),
        _ => Err(format!(
            "unknown marker kind {:?} with {} field(s)",
            String::from_utf8_lossy(kind),
            fields.len()
        )),
    }
}

/// Reverses the hooks' `\xNN` escaping. Text that isn't valid UTF-8 (e.g. a
/// file name in Latin-1) is kept lossily rather than rejected.
fn unescape(field: &[u8]) -> Result<String, String> {
    let mut bytes = Vec::with_capacity(field.len());
    let mut i = 0;
    while i < field.len() {
        if field[i] == b'\\' {
            let hex = field
                .get(i + 1..i + 4)
                .filter(|h| h[0] == b'x')
                .and_then(|h| std::str::from_utf8(&h[1..]).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .ok_or_else(|| "invalid escape in marker field".to_string())?;
            bytes.push(hex);
            i += 4;
        } else {
            bytes.push(field[i]);
            i += 1;
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// A command whose `command_start` has been logged but not its `command`.
#[derive(Debug)]
struct OpenCommand {
    seq: u64,
    cmd: String,
    cwd: String,
    started_at: Timestamp,
    offset: u64,
}

/// Turns pieces into events. Owns the running byte offset into `output.raw`,
/// so the caller must report every output byte it stores via
/// [`Tracker::output`].
#[derive(Debug, Default)]
pub struct Tracker {
    offset: u64,
    open: Option<OpenCommand>,
}

impl Tracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records that `len` bytes were appended to `output.raw`.
    pub fn output(&mut self, len: usize) {
        self.offset += len as u64;
    }

    /// `seq` of the `command_start` whose command is still running.
    pub fn open_seq(&self) -> Option<u64> {
        self.open.as_ref().map(|open| open.seq)
    }

    /// Logs the event(s) for `marker`. `files` is what file tracking found
    /// for the command that just ended (ignored for other markers).
    pub fn marker(
        &mut self,
        marker: Marker,
        now: Timestamp,
        files: Vec<FileChange>,
        log: &mut EventLog,
    ) -> Result<()> {
        match marker {
            Marker::CommandStart { cmd, cwd } => {
                if let Some(prev) = self.open.take() {
                    // Shouldn't happen with our hooks; keep the old one as
                    // "never finished" (ADR 001) and say so.
                    log.append_at(
                        now,
                        EventKind::MarkerError {
                            detail: format!("command started before {:?} finished", prev.cmd),
                            raw: String::new(),
                        },
                    )?;
                }
                let seq = log.append_at(
                    now,
                    EventKind::CommandStart {
                        cmd: cmd.clone(),
                        cwd: cwd.clone(),
                        started_at: now,
                        output_offset: self.offset,
                    },
                )?;
                self.open = Some(OpenCommand {
                    seq,
                    cmd,
                    cwd,
                    started_at: now,
                    offset: self.offset,
                });
            }
            Marker::CommandEnd { exit_code } => match self.open.take() {
                Some(open) => {
                    log.append_at(
                        now,
                        EventKind::Command {
                            start_seq: open.seq,
                            cmd: open.cmd,
                            cwd: open.cwd,
                            started_at: open.started_at,
                            ended_at: now,
                            exit_code,
                            output: OutputRange {
                                offset: open.offset,
                                len: self.offset - open.offset,
                            },
                            files,
                        },
                    )?;
                }
                None => {
                    log.append_at(
                        now,
                        EventKind::MarkerError {
                            detail: "command end without a command start".to_string(),
                            raw: String::new(),
                        },
                    )?;
                }
            },
        }
        Ok(())
    }

    pub fn error(
        &mut self,
        detail: String,
        raw: &[u8],
        now: Timestamp,
        log: &mut EventLog,
    ) -> Result<()> {
        log.append_at(
            now,
            EventKind::MarkerError {
                detail,
                raw: String::from_utf8_lossy(raw).into_owned(),
            },
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::EVENTS_FILE;
    use time::macros::datetime;

    const NONCE: &str = "0123abcd";

    fn marker(body: &str) -> Vec<u8> {
        format!("\x1b]6973;{NONCE};{body}\x07").into_bytes()
    }

    /// Feeds `chunks` one by one and returns all pieces, with adjacent
    /// outputs merged so results don't depend on where reads were cut.
    fn scan(chunks: &[&[u8]]) -> Vec<Piece> {
        let mut scanner = MarkerScanner::new(NONCE);
        let mut raw = Vec::new();
        for chunk in chunks {
            scanner.feed(chunk, &mut raw);
        }
        scanner.finish(&mut raw);
        let mut merged: Vec<Piece> = Vec::new();
        for piece in raw {
            match (merged.last_mut(), piece) {
                (Some(Piece::Output(prev)), Piece::Output(next)) => prev.extend(next),
                (_, piece) => merged.push(piece),
            }
        }
        merged
    }

    /// Readable rendering of pieces for snapshots: one per line, bytes shown
    /// as escaped text.
    fn describe(pieces: &[Piece]) -> String {
        let text = |b: &[u8]| String::from_utf8_lossy(b).escape_debug().to_string();
        pieces
            .iter()
            .map(|piece| match piece {
                Piece::Output(bytes) => format!("output  \"{}\"\n", text(bytes)),
                Piece::Marker(m) => format!("marker  {m:?}\n"),
                Piece::Error { detail, raw } => format!("error   {detail}: \"{}\"\n", text(raw)),
            })
            .collect()
    }

    fn sample_stream() -> Vec<u8> {
        let mut s = b"$ ".to_vec();
        s.extend(marker(r"C;echo hi\x3b ls \x5c;/home/user"));
        s.extend(b"hi\r\n\x1b[31mred\x1b[0m\r\n");
        s.extend(marker("D;0"));
        s.extend(b"$ ");
        s
    }

    #[test]
    fn splits_output_and_markers() {
        insta::assert_snapshot!(describe(&scan(&[&sample_stream()])));
    }

    #[test]
    fn result_is_the_same_for_every_split_point() {
        let stream = sample_stream();
        let whole = scan(&[&stream]);
        for cut in 0..=stream.len() {
            let (a, b) = stream.split_at(cut);
            assert_eq!(scan(&[a, b]), whole, "cut at byte {cut}");
        }
        let bytes: Vec<&[u8]> = stream.chunks(1).collect();
        assert_eq!(scan(&bytes), whole);
    }

    #[test]
    fn other_escape_sequences_pass_through() {
        let stream = concat!(
            "\x1b]133;A\x07",               // standard OSC 133 from the user's terminal setup
            "\x1b]6973;othernonce;D;0\x07", // another session's marker, e.g. `cat output.raw`
            "\x1b[1mbold\x1b[0m",
        );
        assert_eq!(
            scan(&[stream.as_bytes()]),
            [Piece::Output(stream.as_bytes().to_vec())]
        );
    }

    #[test]
    fn broken_markers_are_reported() {
        let mut stream = marker("Z;what");
        stream.extend(marker(r"C;bad\xzz;/"));
        stream.extend(marker("D;not-a-number"));
        insta::assert_snapshot!(describe(&scan(&[&stream])));
    }

    #[test]
    fn unterminated_marker_at_end_is_given_back() {
        let stream = format!("ok\x1b]6973;{NONCE};C;sleep");
        insta::assert_snapshot!(describe(&scan(&[stream.as_bytes()])));
    }

    #[test]
    fn escape_cut_off_at_the_end_is_plain_output() {
        // Found by proptest: a lone ESC (or any partial prefix) at the end of
        // the stream was reported as a marker_error.
        for tail in [&b"\x1b"[..], b"\x1b]69", b"\x1b]6973;0123abc"] {
            assert_eq!(scan(&[tail]), [Piece::Output(tail.to_vec())]);
        }
    }

    #[test]
    fn oversized_marker_is_given_back() {
        let mut stream = format!("\x1b]6973;{NONCE};C;").into_bytes();
        stream.extend(std::iter::repeat_n(b'a', MAX_MARKER_LEN + 10));
        let pieces = scan(&[&stream]);
        assert!(matches!(&pieces[0], Piece::Error { detail, .. } if detail.contains("longer")));
        assert_eq!(pieces[1], Piece::Output(stream));
        assert_eq!(pieces.len(), 2);
    }

    #[test]
    fn unescape_restores_bytes() {
        assert_eq!(unescape(br"a\x3bb\x5cc\x0ad").unwrap(), "a;b\\c\nd");
        assert_eq!(unescape("ñ".as_bytes()).unwrap(), "ñ");
        assert!(unescape(br"trailing\x4").is_err());
    }

    /// Runs a stream through scanner + tracker the way the recorder does,
    /// with a fake clock ticking one second per piece.
    fn record(stream: &[u8]) -> String {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(EVENTS_FILE);
        let mut log = EventLog::create(&path).unwrap();
        let mut tracker = Tracker::new();
        let mut pieces = Vec::new();
        let mut scanner = MarkerScanner::new(NONCE);
        scanner.feed(stream, &mut pieces);
        scanner.finish(&mut pieces);
        let mut now = datetime!(2026-10-19 10:00:00 UTC);
        for piece in pieces {
            now += time::Duration::SECOND;
            let ts = Timestamp::from_datetime(now);
            match piece {
                Piece::Output(bytes) => tracker.output(bytes.len()),
                Piece::Marker(m) => tracker.marker(m, ts, Vec::new(), &mut log).unwrap(),
                Piece::Error { detail, raw } => tracker.error(detail, &raw, ts, &mut log).unwrap(),
            }
        }
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn tracker_pairs_commands_with_output_ranges() {
        let mut stream = b"$ ".to_vec(); // offsets 0..2
        stream.extend(marker("C;make;/src"));
        stream.extend(b"error: oops\r\n"); // offsets 2..15
        stream.extend(marker("D;2"));
        stream.extend(b"$ ");
        stream.extend(marker("C;sleep 100;/src")); // still running when the stream ends
        stream.extend(b"^C");
        insta::assert_snapshot!(record(&stream));
    }

    #[test]
    fn tracker_reports_out_of_order_markers() {
        let mut stream = marker("D;0");
        stream.extend(marker("C;a;/"));
        stream.extend(marker("C;b;/"));
        insta::assert_snapshot!(record(&stream));
    }
}

#[cfg(test)]
mod prop_tests {
    //! Property tests, see docs/testing-properties.md.
    use super::*;
    use crate::store::{read_events, Event, EVENTS_FILE};
    use proptest::prelude::*;
    use time::macros::datetime;

    const NONCE: &str = "0123abcd";
    const PREFIX: &[u8] = b"\x1b]6973;0123abcd;";

    /// Rust twin of `__bbx_escape` in assets/hooks/bash.sh (C locale: bytes).
    fn escape_field(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for &b in bytes {
            if b == b'\\' || b == b';' || b < 0x20 || b == 0x7f {
                out.extend(format!("\\x{b:02x}").bytes());
            } else {
                out.push(b);
            }
        }
        out
    }

    fn marker_bytes(nonce: &str, kind: &str, fields: &[Vec<u8>]) -> Vec<u8> {
        let mut m = format!("\x1b]6973;{nonce};{kind}").into_bytes();
        for f in fields {
            m.push(b';');
            m.extend(escape_field(f));
        }
        m.push(BEL);
        m
    }

    fn scan_chunks(chunks: &[&[u8]]) -> Vec<Piece> {
        let mut scanner = MarkerScanner::new(NONCE);
        let mut raw = Vec::new();
        for chunk in chunks {
            scanner.feed(chunk, &mut raw);
        }
        scanner.finish(&mut raw);
        let mut merged: Vec<Piece> = Vec::new();
        for piece in raw {
            match (merged.last_mut(), piece) {
                (Some(Piece::Output(prev)), Piece::Output(next)) => prev.extend(next),
                (_, piece) => merged.push(piece),
            }
        }
        merged
    }

    fn other_nonce() -> impl Strategy<Value = String> {
        "[a-f0-9]{1,8}".prop_filter("other nonce", |n| n != NONCE)
    }

    fn fragment() -> impl Strategy<Value = Vec<u8>> {
        let specials = vec![
            0x1b_u8, b']', b'6', b'9', b'7', b'3', b';', 0x07, b'C', b'D',
        ];
        prop_oneof![
            prop::collection::vec(any::<u8>(), 0..24),
            prop::collection::vec(prop::sample::select(specials), 0..12),
            (
                prop::collection::vec(any::<u8>(), 0..16),
                prop::collection::vec(any::<u8>(), 0..16)
            )
                .prop_map(|(a, b)| marker_bytes(NONCE, "C", &[a, b])),
            (0i32..300).prop_map(|c| marker_bytes(NONCE, "D", &[c.to_string().into_bytes()])),
            Just(PREFIX.to_vec()),
            Just(PREFIX[..7].to_vec()),
            other_nonce().prop_map(|n| marker_bytes(&n, "D", &[b"0".to_vec()])),
        ]
    }

    fn stream() -> impl Strategy<Value = Vec<u8>> {
        prop::collection::vec(fragment(), 0..10).prop_map(|f| f.concat())
    }

    /// Splits `stream` at the given (wrapped) offsets.
    fn split<'a>(stream: &'a [u8], cuts: &[usize]) -> Vec<&'a [u8]> {
        let mut points: Vec<usize> = cuts.iter().map(|c| c % (stream.len() + 1)).collect();
        points.sort_unstable();
        let mut chunks = Vec::new();
        let mut prev = 0;
        for p in points {
            chunks.push(&stream[prev..p]);
            prev = p;
        }
        chunks.push(&stream[prev..]);
        chunks
    }

    fn only_output(stream: &[u8]) -> Vec<Piece> {
        if stream.is_empty() {
            vec![]
        } else {
            vec![Piece::Output(stream.to_vec())]
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn chunking_does_not_change_the_result(
            stream in stream(),
            cuts in prop::collection::vec(any::<usize>(), 0..8),
        ) {
            let whole = scan_chunks(&[&stream]);
            prop_assert_eq!(scan_chunks(&split(&stream, &cuts)), whole);
        }

        #[test]
        fn markers_never_leak_into_output(stream in stream()) {
            let pieces = scan_chunks(&[&stream]);
            let has_error = pieces.iter().any(|p| matches!(p, Piece::Error { .. }));
            for piece in &pieces {
                if let Piece::Output(bytes) = piece {
                    // Only a marker given back as broken/unterminated may reappear.
                    prop_assert!(
                        has_error || !bytes.windows(PREFIX.len()).any(|w| w == PREFIX)
                    );
                }
            }
        }

        #[test]
        fn streams_without_our_prefix_are_untouched(stream in stream()) {
            if !stream.windows(PREFIX.len()).any(|w| w == PREFIX) {
                prop_assert_eq!(scan_chunks(&[&stream]), only_output(&stream));
            }
        }

        #[test]
        fn garbage_never_panics(
            chunks in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..64), 0..8),
        ) {
            let refs: Vec<&[u8]> = chunks.iter().map(Vec::as_slice).collect();
            let _ = scan_chunks(&refs);
        }

        #[test]
        fn foreign_nonce_passes_through_untouched(
            parts in prop::collection::vec(
                prop_oneof![
                    "[ -~]{0,10}".prop_map(String::into_bytes),
                    other_nonce().prop_map(|n| marker_bytes(&n, "C", &[b"ls".to_vec(), b"/".to_vec()])),
                    Just(b"\x1b]133;A\x07".to_vec()),
                    Just(b"\x1b[31m".to_vec()),
                ],
                0..8),
            cuts in prop::collection::vec(any::<usize>(), 0..6),
        ) {
            let stream = parts.concat();
            prop_assert_eq!(scan_chunks(&split(&stream, &cuts)), only_output(&stream));
        }

        #[test]
        fn escape_round_trips_arbitrary_bytes(value in prop::collection::vec(any::<u8>(), 0..64)) {
            let escaped = escape_field(&value);
            prop_assert!(!escaped.iter().any(|&b| b == b';' || b == BEL || b == ESC));
            prop_assert_eq!(unescape(&escaped).ok(), Some(String::from_utf8_lossy(&value).into_owned()));
        }

        #[test]
        fn marker_fields_round_trip_through_the_scanner(
            cmd in prop::collection::vec(any::<u8>(), 0..32),
            cwd in prop::collection::vec(any::<u8>(), 0..32),
            cuts in prop::collection::vec(any::<usize>(), 0..4),
        ) {
            let stream = marker_bytes(NONCE, "C", &[cmd.clone(), cwd.clone()]);
            let pieces = scan_chunks(&split(&stream, &cuts));
            prop_assert_eq!(pieces, vec![Piece::Marker(Marker::CommandStart {
                cmd: String::from_utf8_lossy(&cmd).into_owned(),
                cwd: String::from_utf8_lossy(&cwd).into_owned(),
            })]);
        }
    }

    /// The real bash function and the Rust decoder agree. Skipped without bash.
    #[test]
    fn bash_escape_function_matches_the_decoder() {
        use std::os::unix::ffi::OsStrExt;
        use std::process::Command;
        if Command::new("bash").arg("--version").output().is_err() {
            return;
        }
        let script = include_str!("../assets/hooks/bash.sh");
        let start = script.find("__bbx_escape() {").unwrap();
        let end = start + script[start..].find("\n}\n").unwrap() + 3;
        let program = format!(
            "{}\n__bbx_escape \"$1\"; printf %s \"$__bbx_escaped\"",
            &script[start..end]
        );
        let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig::with_cases(48));
        // No NUL: argv can't carry it.
        let strat = prop::collection::vec(1u8..=255, 0..24);
        let result = runner.run(&strat, |value| {
            let out = Command::new("bash")
                .args(["-c", &program, "bash"])
                .arg(std::ffi::OsStr::from_bytes(&value))
                .output()
                .unwrap();
            prop_assert_eq!(&out.stdout, &escape_field(&value));
            prop_assert_eq!(
                unescape(&out.stdout).ok(),
                Some(String::from_utf8_lossy(&value).into_owned())
            );
            Ok(())
        });
        assert!(result.is_ok(), "{result:?}");
    }

    #[derive(Debug, Clone)]
    enum Op {
        Output(usize),
        Start(String),
        End(Option<i32>),
        Error,
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            (0usize..200).prop_map(Op::Output),
            "[a-z ]{0,6}".prop_map(Op::Start),
            prop::option::of(any::<i32>()).prop_map(Op::End),
            Just(Op::Error),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn tracker_keeps_seq_monotonic_and_ranges_disjoint(ops in prop::collection::vec(op(), 0..40)) {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(EVENTS_FILE);
            let mut log = EventLog::create(&path).unwrap();
            let mut tracker = Tracker::new();
            let mut now = datetime!(2026-10-19 10:00:00 UTC);
            let mut total = 0u64;
            for op in ops {
                now += time::Duration::SECOND;
                let ts = Timestamp::from_datetime(now);
                match op {
                    Op::Output(n) => {
                        tracker.output(n);
                        total += n as u64;
                    }
                    Op::Start(cmd) => tracker
                        .marker(Marker::CommandStart { cmd, cwd: "/".into() }, ts, Vec::new(), &mut log)
                        .unwrap(),
                    Op::End(exit_code) => tracker
                        .marker(Marker::CommandEnd { exit_code }, ts, Vec::new(), &mut log)
                        .unwrap(),
                    Op::Error => tracker.error("x".into(), b"raw", ts, &mut log).unwrap(),
                }
            }
            let events: Vec<Event> = read_events(&path).unwrap().events;
            for (i, e) in events.iter().enumerate() {
                prop_assert_eq!(e.seq, i as u64);
            }
            let mut ranges: Vec<(u64, u64)> = Vec::new();
            for e in &events {
                match &e.kind {
                    EventKind::Command { start_seq, output, .. } => {
                        prop_assert!(*start_seq < e.seq);
                        prop_assert!(output.offset + output.len <= total);
                        ranges.push((output.offset, output.offset + output.len));
                    }
                    EventKind::CommandStart { output_offset, .. } => {
                        prop_assert!(*output_offset <= total);
                    }
                    _ => {}
                }
            }
            ranges.sort_unstable();
            for pair in ranges.windows(2) {
                prop_assert!(pair[0].1 <= pair[1].0, "overlap {:?}", pair);
            }
        }
    }
}
