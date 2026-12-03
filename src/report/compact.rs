//! Rule-based trimming of long command output for the report (ADR 004).
//!
//! The report has to stay readable for a 4 000-line `dnf upgrade`, but must
//! not hide the error that explains a failure. These fixed rules keep the
//! start, every line that looks like a problem and the end. They are the same
//! for every run, so reports are reproducible. The full output always stays
//! in `output.raw`.

/// Output up to this many lines (after collapsing similar runs) is shown whole.
pub const SHOW_ALL_UP_TO: usize = 40;
/// Lines kept from the start of long output, for context.
pub const HEAD: usize = 5;
/// Lines kept from the end of long output, where the result usually is.
pub const TAIL: usize = 20;
/// Lines kept from the end when the command failed: the explanation tends to
/// be longer than a success message.
pub const TAIL_FAILED: usize = 50;
/// Problem lines kept. The first ones are kept because the root cause is
/// usually the first error; later ones are often its consequences.
pub const MAX_PROBLEMS: usize = 15;
/// Runs of at least this many similar lines are collapsed.
pub const MIN_SIMILAR_RUN: usize = 4;

/// Words (lowercase) that make a line a "problem line".
const PROBLEM_WORDS: &[&str] = &[
    "error",
    "fail",
    "fatal",
    "warning",
    "denied",
    "not found",
    "no such file",
    "cannot",
    "can't",
    "unable",
    "traceback",
    "panic",
    "exception",
    "segmentation fault",
    "abort",
    "timed out",
    "refused",
];

/// A line of output, or a stand-in for lines that were left out.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Line(String),
    /// A run of `n` similar lines between a kept first and last one.
    Similar(usize),
}

impl Piece {
    /// How many original lines this piece stands for.
    fn weight(&self) -> usize {
        match self {
            Piece::Line(_) => 1,
            Piece::Similar(n) => *n,
        }
    }
}

/// Returns the lines to show. Lines bbx wrote itself look like
/// `[… 1234 lines skipped …]`.
pub fn compact(lines: &[String], failed: bool) -> Vec<String> {
    let pieces = collapse_similar(lines);
    if pieces.len() <= SHOW_ALL_UP_TO {
        return render(&pieces, &vec![true; pieces.len()]);
    }

    let mut keep = vec![false; pieces.len()];
    keep.iter_mut().take(HEAD).for_each(|k| *k = true);
    let tail = if failed { TAIL_FAILED } else { TAIL };
    keep.iter_mut().rev().take(tail).for_each(|k| *k = true);
    let problems = pieces
        .iter()
        .enumerate()
        .filter(|(_, p)| matches!(p, Piece::Line(l) if is_problem(l)))
        .map(|(i, _)| i)
        .take(MAX_PROBLEMS);
    for i in problems {
        let end = (i + 1).min(pieces.len() - 1);
        keep[i.saturating_sub(1)..=end]
            .iter_mut()
            .for_each(|k| *k = true);
    }
    render(&pieces, &keep)
}

/// True if the line contains one of [`PROBLEM_WORDS`], ignoring case.
pub fn is_problem(line: &str) -> bool {
    let lower = line.to_lowercase();
    PROBLEM_WORDS.iter().any(|w| lower.contains(w))
}

/// Collapses runs of similar lines (see [`similarity_key`]) to their first
/// and last line, and runs of blank lines to one.
fn collapse_similar(lines: &[String]) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let key = similarity_key(&lines[i]);
        let run = lines[i..]
            .iter()
            .take_while(|l| similarity_key(l) == key)
            .count();
        if key.is_empty() {
            pieces.push(Piece::Line(String::new()));
        } else if run >= MIN_SIMILAR_RUN {
            pieces.push(Piece::Line(lines[i].clone()));
            pieces.push(Piece::Similar(run - 2));
            pieces.push(Piece::Line(lines[i + run - 1].clone()));
        } else {
            pieces.extend(lines[i..i + run].iter().cloned().map(Piece::Line));
        }
        i += run;
    }
    pieces
}

/// The line with every run of digits replaced by `#` and every run of
/// spaces by one, so `64 bytes … seq=1` and `64 bytes … seq=2` count as
/// similar, and so do `[  9%]` and `[ 10%]`. Text in quotes counts as the
/// same too, so git's `Submodule path 'a': checked out '1f64…'` lines
/// collapse; but not in problem lines, where the quoted name is often the
/// point (`cannot stat 'a'`). Empty for a blank line.
fn similarity_key(line: &str) -> String {
    let same_quotes = !is_problem(line);
    let mut key = String::with_capacity(line.len());
    let mut rest = line.trim();
    while let Some(c) = rest.chars().next() {
        rest = &rest[c.len_utf8()..];
        if same_quotes && matches!(c, '\'' | '"') {
            if let Some(end) = rest.find(c) {
                key.push(c);
                key.push('…');
                key.push(c);
                rest = &rest[end + 1..];
                continue;
            }
        }
        let c = match c {
            '0'..='9' => '#',
            c if c.is_whitespace() => ' ',
            c => c,
        };
        if !(matches!(c, '#' | ' ') && key.ends_with(c)) {
            key.push(c);
        }
    }
    key
}

/// Writes the kept pieces, replacing each gap with a count. A gap of a
/// single line is shown instead: a marker wouldn't save any space.
fn render(pieces: &[Piece], keep: &[bool]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < pieces.len() {
        let gap = keep[i..].iter().take_while(|k| !**k).count();
        if gap > 1 || (gap == 1 && matches!(pieces[i], Piece::Similar(_))) {
            let skipped: usize = pieces[i..i + gap].iter().map(Piece::weight).sum();
            out.push(format!("[… {skipped} lines skipped …]"));
            i += gap;
            continue;
        }
        match &pieces[i] {
            Piece::Line(line) => out.push(line.clone()),
            Piece::Similar(n) => out.push(format!("[… {n} similar lines …]")),
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &[&str]) -> Vec<String> {
        text.iter().map(|s| s.to_string()).collect()
    }

    fn numbered(prefix: &str, n: usize) -> Vec<String> {
        (1..=n).map(|i| format!("{prefix} {i}")).collect()
    }

    #[test]
    fn short_output_is_shown_whole() {
        let out = lines(&["a", "", "b"]);
        assert_eq!(compact(&out, false), out);
        assert_eq!(compact(&[], false), Vec::<String>::new());
    }

    #[test]
    fn similar_runs_keep_first_and_last() {
        let mut out = lines(&["PING host"]);
        out.extend((1..=300).map(|i| format!("64 bytes from host: icmp_seq={i} time=0.{i} ms")));
        out.push("done".into());
        assert_eq!(
            compact(&out, false),
            [
                "PING host",
                "64 bytes from host: icmp_seq=1 time=0.1 ms",
                "[… 298 similar lines …]",
                "64 bytes from host: icmp_seq=300 time=0.300 ms",
                "done",
            ]
        );
    }

    #[test]
    fn padded_numbers_are_similar() {
        let out: Vec<String> = (1..=12).map(|i| format!("[{i:3}%] unit_{i}")).collect();
        assert_eq!(
            compact(&out, false),
            ["[  1%] unit_1", "[… 10 similar lines …]", "[ 12%] unit_12"]
        );
    }

    #[test]
    fn lines_that_differ_only_in_quotes_are_similar() {
        let out: Vec<String> = ["BSP/A", "BSP/B-Discovery", "CMSIS", "HAL_Driver", "FatFs"]
            .iter()
            .map(|p| format!("Submodule path 'Drivers/{p}': checked out '6d0dc370bf{p}'"))
            .collect();
        assert_eq!(
            compact(&out, false),
            [out[0].as_str(), "[… 3 similar lines …]", out[4].as_str()]
        );
    }

    #[test]
    fn problem_lines_keep_their_quoted_names() {
        let out: Vec<String> = ["a", "b", "c", "d"]
            .iter()
            .map(|f| format!("cp: cannot stat '{f}': No such file or directory"))
            .collect();
        assert_eq!(compact(&out, false), out);
    }

    #[test]
    fn short_similar_runs_and_blank_runs() {
        let out = lines(&["x 1", "x 2", "x 3", "", "", "", "y"]);
        assert_eq!(compact(&out, false), ["x 1", "x 2", "x 3", "", "y"]);
    }

    #[test]
    fn long_output_keeps_head_problems_and_tail() {
        let mut out = Vec::new();
        for i in 1..=100 {
            out.push(format!(
                "step {i} of a long build, with words {}",
                "w".repeat(i)
            ));
        }
        out[49] = "src/x.c:3: error: missing ;".into();
        let shown = compact(&out, false);
        assert_eq!(shown.len(), HEAD + 1 + 3 + 1 + TAIL);
        assert_eq!(shown[HEAD], "[… 43 lines skipped …]");
        assert_eq!(shown[HEAD + 2], "src/x.c:3: error: missing ;");
        assert_eq!(shown[HEAD + 4], "[… 29 lines skipped …]");
        assert_eq!(shown.last(), out.last());
    }

    #[test]
    fn failed_commands_keep_a_longer_tail() {
        let out: Vec<String> = (1..=200).map(|i| "a".repeat(i)).collect();
        let ok = compact(&out, false);
        let failed = compact(&out, true);
        assert_eq!(ok.len(), HEAD + 1 + TAIL);
        assert_eq!(failed.len(), HEAD + 1 + TAIL_FAILED);
        assert_eq!(failed[HEAD], "[… 145 lines skipped …]");
    }

    #[test]
    fn only_the_first_problems_are_kept() {
        let out: Vec<String> = (1..=400)
            .map(|i| match i % 10 {
                0 => format!("warning {}", "!".repeat(i)),
                _ => "b".repeat(i),
            })
            .collect();
        let shown = compact(&out, false);
        let problems = shown.iter().filter(|l| l.starts_with("warning")).count();
        // The first 15, plus any that fall in the last 20 lines.
        assert_eq!(problems, MAX_PROBLEMS + 2);
    }

    #[test]
    fn skipped_counts_include_collapsed_runs() {
        let mut out: Vec<String> = (1..=30).map(|i| "c".repeat(i)).collect();
        out.extend(numbered("progress", 1000));
        out.extend((1..=30).map(|i| "d".repeat(i)));
        let shown = compact(&out, false);
        // 25 + 1000 + 10 lines between the head and the tail.
        assert_eq!(shown[HEAD], "[… 1035 lines skipped …]");
        assert_eq!(shown.len(), HEAD + 1 + TAIL);
    }

    #[test]
    fn problem_words_ignore_case() {
        assert!(is_problem("FATAL: no route"));
        assert!(is_problem("Permission denied"));
        assert!(is_problem("bash: jjj: command not found..."));
        assert!(is_problem("Connection timed out"));
        assert!(!is_problem("Complete!"));
    }
}

#[cfg(test)]
mod prop_tests {
    //! Property tests, see docs/testing-properties.md.
    use super::*;
    use proptest::prelude::*;

    /// Letters-only, so no two lines are "similar" and none collapse.
    fn unique_word(mut n: usize) -> String {
        let mut s = String::new();
        loop {
            s.push((b'a' + (n % 26) as u8) as char);
            n /= 26;
            if n == 0 {
                return s;
            }
        }
    }

    fn any_lines() -> impl Strategy<Value = Vec<String>> {
        // A small vocabulary makes runs of similar lines, blanks and problem
        // lines (with and without quotes) common.
        let words = [
            "",
            "ok",
            "ok 1",
            "ok 22",
            "64 bytes seq=7",
            "[ 9%] built",
            "[10%] built",
            "error: boom",
            "cannot stat 'a'",
            "cannot stat 'b'",
            "Warning x",
            "'q' \"r\"",
            "done",
        ];
        prop::collection::vec(prop::sample::select(words.to_vec()), 0..200)
            .prop_map(|v| v.into_iter().map(String::from).collect())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn never_panics_and_stays_within_budget(lines in any_lines(), failed in any::<bool>()) {
            let out = compact(&lines, failed);
            let tail = if failed { TAIL_FAILED } else { TAIL };
            // Kept lines, plus at most one marker line per gap.
            let kept = HEAD + tail + 3 * MAX_PROBLEMS;
            prop_assert!(out.len() <= SHOW_ALL_UP_TO.max(2 * kept + 1), "{} lines", out.len());
            prop_assert!(out.len() <= lines.len().max(1) + 1);
        }

        #[test]
        fn first_and_last_lines_are_kept(lines in any_lines(), failed in any::<bool>()) {
            let out = compact(&lines, failed);
            prop_assert_eq!(out.first(), lines.first());
            prop_assert_eq!(out.last(), lines.last());
        }

        #[test]
        fn short_output_is_unchanged(n in 0usize..=SHOW_ALL_UP_TO) {
            let lines: Vec<String> = (0..n).map(unique_word).collect();
            prop_assert_eq!(compact(&lines, false), lines);
        }

        #[test]
        fn problem_lines_within_budget_are_kept(
            total in 60usize..300,
            problems in prop::collection::btree_set(0usize..300, 0..=MAX_PROBLEMS),
            failed in any::<bool>(),
        ) {
            let lines: Vec<String> = (0..total)
                .map(|i| {
                    if problems.contains(&i) {
                        format!("error {}", unique_word(i))
                    } else {
                        unique_word(i)
                    }
                })
                .collect();
            let out = compact(&lines, failed);
            for line in lines.iter().filter(|l| l.starts_with("error ")) {
                prop_assert!(out.contains(line), "lost {line:?}");
            }
        }

        /// Problem lines of any shape among any noise (similar runs, blanks):
        /// each one is shown, or (inside a run of look-alikes, which keeps
        /// its first and last line, ADR 004) a line similar to it is.
        #[test]
        fn every_problem_line_is_kept_or_has_a_look_alike_kept(
            noise in prop::collection::vec(noise_line(), 0..300),
            problems in prop::collection::vec(
                (problem_line(), any::<prop::sample::Index>()),
                0..=MAX_PROBLEMS,
            ),
            failed in any::<bool>(),
        ) {
            let mut lines = noise;
            for (line, at) in &problems {
                let at = at.index(lines.len() + 1);
                lines.insert(at, line.clone());
            }
            let out = compact(&lines, failed);
            for (line, _) in &problems {
                let key = similarity_key(line);
                prop_assert!(
                    out.contains(line) || out.iter().any(|o| similarity_key(o) == key),
                    "lost {:?}", line
                );
            }
        }

        /// Past MAX_PROBLEMS, the first ones are the ones kept: the root
        /// cause is usually the first error.
        #[test]
        fn the_first_problem_lines_are_kept(
            total in 100usize..400,
            problems in prop::collection::btree_set(0usize..400, MAX_PROBLEMS + 1..3 * MAX_PROBLEMS),
            failed in any::<bool>(),
        ) {
            let lines: Vec<String> = (0..total)
                .map(|i| {
                    if problems.contains(&i) {
                        format!("Error: {}", unique_word(i))
                    } else {
                        unique_word(i)
                    }
                })
                .collect();
            let out = compact(&lines, failed);
            for line in lines.iter().filter(|l| l.starts_with("Error: ")).take(MAX_PROBLEMS) {
                prop_assert!(out.contains(line), "lost {line:?}");
            }
        }
    }

    /// Output that is no problem: progress, counters, blanks, words.
    fn noise_line() -> impl Strategy<Value = String> {
        prop_oneof![
            prop::sample::select(vec![
                "",
                "ok",
                "64 bytes seq=7",
                "64 bytes seq=8",
                "[ 9%] built",
                "[10%] built",
                "Submodule path 'a': checked out 'b'",
                "done",
            ])
            .prop_map(String::from),
            "[a-z0-9 '\"%]{0,20}",
        ]
        .prop_filter("not a problem line", |l| !is_problem(l))
    }

    /// A line holding a problem word, in any case, with anything around it.
    fn problem_line() -> impl Strategy<Value = String> {
        (
            "[a-z0-9 ':]{0,12}",
            prop::sample::select(PROBLEM_WORDS.to_vec()),
            any::<bool>(),
            "[a-z0-9 '\":/.]{0,12}",
        )
            .prop_map(|(before, word, upper, after)| {
                let word = if upper {
                    word.to_uppercase()
                } else {
                    word.to_string()
                };
                format!("{before}{word}{after}")
            })
    }
}
