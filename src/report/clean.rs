//! Turns a command's raw terminal output into plain text lines (ADR 004).
//!
//! This is a deliberately small line model, not a terminal emulator: it knows
//! just enough cursor movement to collapse progress bars and prompts that are
//! redrawn in place, drops every other escape sequence, and leaves out what
//! full-screen programs draw on the alternate screen.

/// What a command printed, as plain text.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CleanOutput {
    /// Lines without trailing spaces; no empty lines at the start or end.
    pub lines: Vec<String>,
    /// A full-screen program (editor, pager) ran. What it drew is not in
    /// `lines`, because a screen drawing means nothing as text.
    pub full_screen: bool,
}

/// Cleans one command's output. Invalid UTF-8 becomes `�`.
pub fn clean(raw: &[u8]) -> CleanOutput {
    let mut screen = Screen::default();
    let mut state = State::Ground;
    for c in String::from_utf8_lossy(raw).chars() {
        state = screen.feed(state, c);
    }
    screen.finish()
}

/// Characters that show as nothing (or reorder what is around them) but a
/// model still reads. Recorded text could use them to hide instructions
/// from the user or split a secret so the redaction rules miss it.
///
/// This is Unicode's Default_Ignorable_Code_Point set (DerivedCoreProperties,
/// Unicode 16: zero-width characters, bidi controls including U+061C, the
/// BOM, variation selectors, Hangul fillers, the U+E0000 tag block), plus
/// the line and paragraph separators and the interlinear annotation marks,
/// which terminals also draw as nothing. Variation selectors can carry any
/// text inside one visible emoji.
pub fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{00AD}'                    // soft hyphen
        | '\u{034F}'                  // combining grapheme joiner
        | '\u{061C}'                  // Arabic letter mark (bidi)
        | '\u{115F}'..='\u{1160}'     // Hangul choseong/jungseong fillers
        | '\u{17B4}'..='\u{17B5}'     // Khmer inherent vowels
        | '\u{180B}'..='\u{180F}'     // Mongolian variation selectors, vowel separator
        | '\u{200B}'..='\u{200F}'     // zero-width space/joiners, LRM, RLM
        | '\u{2028}'..='\u{2029}'     // line and paragraph separators
        | '\u{202A}'..='\u{202E}'     // bidi embeddings and overrides
        | '\u{2060}'..='\u{206F}'     // word joiner, invisible operators, bidi isolates
        | '\u{3164}'                  // Hangul filler
        | '\u{FE00}'..='\u{FE0F}'     // variation selectors
        | '\u{FEFF}'                  // BOM / zero-width no-break space
        | '\u{FFA0}'                  // halfwidth Hangul filler
        | '\u{FFF0}'..='\u{FFFB}'     // unassigned, interlinear annotation marks
        | '\u{1BCA0}'..='\u{1BCA3}'   // shorthand format controls
        | '\u{1D173}'..='\u{1D17A}'   // musical symbol format controls
        | '\u{E0000}'..='\u{E0FFF}'   // tags, variation selectors supplement
    )
}

/// `text` without [`is_invisible`] characters, for text that goes to a
/// model (`--llm`, `bbx context`; ADR 011). Applied before redaction.
/// Emoji joined with U+200D come out as their separate parts.
pub fn strip_invisible(text: &str) -> std::borrow::Cow<'_, str> {
    if text.chars().any(is_invisible) {
        text.chars()
            .filter(|c| !is_invisible(*c))
            .collect::<String>()
            .into()
    } else {
        text.into()
    }
}

/// Where the parser is inside an escape sequence.
#[derive(Debug)]
enum State {
    Ground,
    /// After ESC.
    Esc,
    /// After ESC and an intermediate byte (e.g. `ESC ( B`): one more to go.
    EscIntermediate,
    /// Control Sequence (`ESC [`), collecting parameter bytes.
    Csi(String),
    /// Operating System Command (`ESC ]`, window title, OSC 3008…): ends
    /// with BEL or `ESC \`.
    Osc,
    /// DCS, SOS, PM and APC strings: end with `ESC \`.
    Str,
}

const ESC: char = '\u{1b}';

/// Cursor movements never go further than this, however big the number in
/// the sequence. Without it `ESC [ 999999999999 C` followed by text asked
/// for a terabyte of spaces. Text itself can still make a line longer.
const MAX_JUMP: usize = 1 << 14;

/// `cur` moved by `n`, but not past [`MAX_JUMP`] (a position already past
/// it, reached by printing text or line feeds, is left as it is).
fn moved(cur: usize, n: usize) -> usize {
    cur.saturating_add(n).min(cur.max(MAX_JUMP))
}

#[derive(Debug, Default)]
struct Screen {
    lines: Vec<Vec<char>>,
    row: usize,
    col: usize,
    /// The alternate screen is on: nothing is kept until it is switched off.
    alt: bool,
    full_screen: bool,
}

impl Screen {
    fn feed(&mut self, state: State, c: char) -> State {
        match state {
            State::Ground => match c {
                ESC => State::Esc,
                c if c.is_control() => {
                    self.control(c);
                    State::Ground
                }
                c => {
                    self.print(c);
                    State::Ground
                }
            },
            State::Esc => match c {
                '[' => State::Csi(String::new()),
                ']' => State::Osc,
                'P' | 'X' | '^' | '_' => State::Str,
                ' '..='/' => State::EscIntermediate,
                // Index, next line, reverse index.
                'D' => {
                    self.move_down(1);
                    State::Ground
                }
                'E' => {
                    self.control('\r');
                    self.move_down(1);
                    State::Ground
                }
                'M' => {
                    self.move_up(1);
                    State::Ground
                }
                ESC => State::Esc,
                // Two-byte sequences (`ESC \`, `ESC =`, `ESC 7`…) and junk.
                _ => State::Ground,
            },
            State::EscIntermediate => match c {
                ESC => State::Esc,
                _ => State::Ground,
            },
            State::Csi(mut params) => match c {
                '0'..='?' | ' '..='/' => {
                    params.push(c);
                    State::Csi(params)
                }
                '@'..='~' => {
                    self.csi(&params, c);
                    State::Ground
                }
                ESC => State::Esc,
                // Controls inside a sequence are carried out, as a VT does.
                c if c.is_control() => {
                    self.control(c);
                    State::Csi(params)
                }
                // Not a valid sequence: give up on it.
                _ => State::Ground,
            },
            State::Osc => match c {
                '\u{7}' => State::Ground,
                // `ESC \` ends it; the `\` is then dropped as a two-byte sequence.
                ESC => State::Esc,
                _ => State::Osc,
            },
            State::Str => match c {
                ESC => State::Esc,
                _ => State::Str,
            },
        }
    }

    fn control(&mut self, c: char) {
        if self.alt {
            return;
        }
        match c {
            '\r' => self.col = 0,
            // Line feed, vertical tab, form feed. The tty already turned the
            // program's `\n` into `\r\n`, so a bare one keeps the column.
            '\n' | '\u{b}' | '\u{c}' => self.move_down(1),
            '\u{8}' => self.col = self.col.saturating_sub(1),
            '\t' => self.col = (self.col / 8 + 1) * 8,
            // Bell, shift in/out, NUL, DEL, C1 controls: nothing to show.
            _ => {}
        }
    }

    fn print(&mut self, c: char) {
        if self.alt {
            return;
        }
        let col = self.col;
        let line = self.line_mut();
        if col < line.len() {
            line[col] = c;
        } else {
            line.resize(col, ' ');
            line.push(c);
        }
        self.col += 1;
    }

    /// The line under the cursor, created (with any lines above it) if needed.
    fn line_mut(&mut self) -> &mut Vec<char> {
        if self.lines.len() <= self.row {
            self.lines.resize_with(self.row + 1, Vec::new);
        }
        &mut self.lines[self.row]
    }

    fn move_down(&mut self, n: usize) {
        if !self.alt {
            self.row += n;
        }
    }

    /// Like [`Self::move_down`] for a count taken from an escape sequence.
    fn jump_down(&mut self, n: usize) {
        if !self.alt {
            self.row = moved(self.row, n);
        }
    }

    fn move_up(&mut self, n: usize) {
        if !self.alt {
            self.row = self.row.saturating_sub(n);
        }
    }

    fn csi(&mut self, params: &str, final_char: char) {
        if let Some(modes) = params.strip_prefix('?') {
            self.private_mode(modes, final_char);
            return;
        }
        // `ESC [ > …`, `ESC [ = …` and sequences with intermediates are
        // terminal settings, never text or cursor movement.
        if self.alt
            || params.starts_with(['>', '=', '<'])
            || params.contains(|c: char| (' '..='/').contains(&c))
        {
            return;
        }
        let args: Vec<usize> = params.split(';').map(|p| p.parse().unwrap_or(0)).collect();
        // Missing or 0 means 1 for counts and positions.
        let n = |i: usize| {
            args.get(i)
                .copied()
                .filter(|&v| v > 0)
                .unwrap_or(1)
                .min(MAX_JUMP)
        };
        let mode = args.first().copied().unwrap_or(0);
        match final_char {
            'A' => self.move_up(n(0)),
            'B' => self.jump_down(n(0)),
            'C' => self.col = moved(self.col, n(0)),
            'D' => self.col = self.col.saturating_sub(n(0)),
            'E' => {
                self.jump_down(n(0));
                self.col = 0;
            }
            'F' => {
                self.move_up(n(0));
                self.col = 0;
            }
            'G' | '`' => self.col = n(0) - 1,
            // Absolute rows are taken from this command's first line: there
            // is no fixed screen here, and it makes `clear` come out empty.
            'd' => self.row = n(0) - 1,
            'H' | 'f' => {
                self.row = n(0) - 1;
                self.col = n(1) - 1;
            }
            'K' => self.erase_in_line(mode),
            'J' => self.erase_in_display(mode),
            'X' => self.erase_chars(n(0)),
            'P' => self.delete_chars(n(0)),
            '@' => self.insert_blanks(n(0)),
            // Colours (`m`) and everything else don't change the text.
            _ => {}
        }
    }

    /// `ESC [ ? … h/l`. Only the alternate screen matters here.
    fn private_mode(&mut self, modes: &str, final_char: char) {
        let alt_screen = modes
            .split(';')
            .any(|m| matches!(m, "1049" | "1047" | "47"));
        match (alt_screen, final_char) {
            (true, 'h') => {
                self.alt = true;
                self.full_screen = true;
            }
            (true, 'l') => self.alt = false,
            _ => {}
        }
    }

    fn erase_in_line(&mut self, mode: usize) {
        let col = self.col;
        let Some(line) = self.lines.get_mut(self.row) else {
            return;
        };
        match mode {
            0 => line.truncate(col),
            1 => line.iter_mut().take(col + 1).for_each(|c| *c = ' '),
            _ => line.clear(),
        }
    }

    fn erase_in_display(&mut self, mode: usize) {
        match mode {
            0 => {
                self.erase_in_line(0);
                self.lines.truncate(self.row + 1);
            }
            1 => {
                let row = self.row;
                self.lines.iter_mut().take(row).for_each(Vec::clear);
                self.erase_in_line(1);
            }
            _ => self.lines.iter_mut().for_each(Vec::clear),
        }
    }

    fn erase_chars(&mut self, n: usize) {
        let col = self.col;
        if let Some(line) = self.lines.get_mut(self.row) {
            line.iter_mut().skip(col).take(n).for_each(|c| *c = ' ');
        }
    }

    fn delete_chars(&mut self, n: usize) {
        let col = self.col;
        if let Some(line) = self.lines.get_mut(self.row) {
            if col < line.len() {
                line.drain(col..(col + n).min(line.len()));
            }
        }
    }

    fn insert_blanks(&mut self, n: usize) {
        let col = self.col;
        if let Some(line) = self.lines.get_mut(self.row) {
            if col < line.len() {
                line.splice(col..col, std::iter::repeat_n(' ', n));
            }
        }
    }

    fn finish(self) -> CleanOutput {
        let mut lines: Vec<String> = self
            .lines
            .into_iter()
            .map(|l| l.into_iter().collect::<String>().trim_end().to_string())
            .collect();
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        let first_text = lines
            .iter()
            .position(|l| !l.is_empty())
            .unwrap_or(lines.len());
        lines.drain(..first_text);
        CleanOutput {
            lines,
            full_screen: self.full_screen,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invisible_characters_are_stripped() {
        let hidden = "ghp_\u{200B}abc \u{202E}evil\u{202C} \u{E0049}\u{E0067}x\u{FEFF}";
        assert_eq!(strip_invisible(hidden), "ghp_abc evil x");
        // Each one the security review split a token with (2026-12-27).
        for c in [
            '\u{034F}',
            '\u{061C}',
            '\u{115F}',
            '\u{17B4}',
            '\u{180B}',
            '\u{2028}',
            '\u{3164}',
            '\u{FE0F}',
            '\u{FFA0}',
            '\u{FFF9}',
            '\u{1BCA0}',
            '\u{1D173}',
            '\u{E0101}',
        ] {
            assert_eq!(
                strip_invisible(&format!("ab{c}cd")),
                "abcd",
                "U+{:04X}",
                c as u32
            );
        }
        // An emoji with text hidden in variation selectors keeps only the
        // emoji.
        let smuggled: String = std::iter::once('😀')
            .chain(
                "rm -rf"
                    .bytes()
                    .map(|b| char::from_u32(0xE0100 + u32::from(b)).unwrap()),
            )
            .collect();
        assert_eq!(strip_invisible(&smuggled), "😀");
        assert!(matches!(
            strip_invisible("plain ñ 😀"),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    fn text(raw: &str) -> Vec<String> {
        clean(raw.as_bytes()).lines
    }

    #[test]
    fn plain_lines_pass_through() {
        assert_eq!(text("a\r\nb c\r\n"), ["a", "b c"]);
        assert_eq!(text(""), Vec::<String>::new());
    }

    #[test]
    fn colours_are_dropped() {
        // `ls --color` as recorded on 2026-10-20.
        let raw = "\x1b[0m\x1b[01;34mdocs\x1b[0m  \x1b[01;34msrc\x1b[0m  Cargo.toml\r\n";
        assert_eq!(text(raw), ["docs  src  Cargo.toml"]);
    }

    #[test]
    fn titles_and_osc_3008_are_dropped() {
        let raw = "\x1b]0;user@host:~\x07ok\x1b]3008;end=1;machineid=abc\x1b\\\r\n";
        assert_eq!(text(raw), ["ok"]);
    }

    #[test]
    fn carriage_return_progress_keeps_final_state() {
        assert_eq!(text(" 10%\r 50%\r100% done\r\n"), ["100% done"]);
    }

    #[test]
    fn cursor_up_and_erase_below_redraws_in_place() {
        // dnf5's multi-line progress: draw 2 lines, go up, erase, redraw.
        let raw = "[1/2] a  0%\r\n[2/2] b  0%\x1b[1A\r\x1b[0J\
                   [1/2] a 100%\r\n[2/2] b 100%\r\nComplete!\r\n";
        assert_eq!(text(raw), ["[1/2] a 100%", "[2/2] b 100%", "Complete!"]);
    }

    #[test]
    fn erase_line_and_backspace() {
        // less's prompt is erased with `\r ESC[K`.
        assert_eq!(text("line\r\n:\r\x1b[K"), ["line"]);
        assert_eq!(text("abc\x08\x08X\r\n"), ["aXc"]);
        assert_eq!(text("abcdef\r\x1b[3C\x1b[K\r\n"), ["abc"]);
    }

    #[test]
    fn column_moves_and_tabs() {
        assert_eq!(text("a\tb\r\n"), ["a       b"]);
        assert_eq!(text("abc\x1b[5Gz\r\n"), ["abc z"]);
        assert_eq!(text("abcdef\x1b[3G\x1b[2P\r\n"), ["abef"]);
        assert_eq!(text("abcdef\x1b[3G\x1b[2X\r\n"), ["ab  ef"]);
        assert_eq!(text("abef\x1b[3G\x1b[2@cd\r\n"), ["abcdef"]);
    }

    #[test]
    fn huge_cursor_moves_do_not_exhaust_memory() {
        // Found by proptest: each of these tried to allocate hundreds of GB
        // (or overflowed) when text followed.
        for seq in ["C", "G", "H", "B", "E", "d", "C\x1b[99999999999C"] {
            let raw = format!("\x1b[999999999999{seq}x\r\n");
            let out = clean(raw.as_bytes());
            assert!(out.lines.iter().all(|l| l.len() < 100_000), "{seq}");
        }
        // Long output is still all there.
        let many: String = (0..40_000).map(|i| format!("{i}\r\n")).collect();
        assert_eq!(clean(many.as_bytes()).lines.len(), 40_000);
    }

    #[test]
    fn clear_comes_out_empty() {
        assert_eq!(text("old\r\n\x1b[H\x1b[2J\x1b[3J"), Vec::<String>::new());
        assert_eq!(text("old\r\n\x1b[H\x1b[2Jnew\r\n"), ["new"]);
    }

    #[test]
    fn full_screen_programs_are_left_out() {
        // Start and end of `nano` as recorded on 2026-10-21.
        let raw = "\x1b[?2004h\x1b[?1049h\x1b[22;0;0t\x1b[1;45r\x1b(B\x1b[m\x1b[H\x1b[2J\
                   \x1b[43;89H\x1b(B\x1b[0;7m[ Read 44 lines ]\x1b[45;1H\
                   \x1b[?1049l\x1b[23;0;0t\r\x1b[?1l\x1b>\x1b[?2004l";
        let out = clean(raw.as_bytes());
        assert_eq!(out.lines, Vec::<String>::new());
        assert!(out.full_screen);
    }

    #[test]
    fn text_around_a_full_screen_program_is_kept() {
        let raw = "before\r\n\x1b[?1049hdrawing\x1b[?1049lafter\r\n";
        let out = clean(raw.as_bytes());
        assert_eq!(out.lines, ["before", "after"]);
        assert!(out.full_screen);
        assert!(!clean(b"plain\r\n").full_screen);
    }

    #[test]
    fn settings_sequences_are_not_text() {
        assert_eq!(
            text("\x1b[>4;2mx\x1b[>4;m\x1b=\x1b>\x1b(B\x1b7y\x1b8\r\n"),
            ["xy"]
        );
        assert_eq!(text("\x1bPq#0;2;0;0;0\x1b\\z\r\n"), ["z"]);
    }

    #[test]
    fn leading_and_trailing_blank_lines_are_trimmed() {
        assert_eq!(text("\r\n\r\n  a  \r\n\r\nb\r\n\r\n\r\n"), ["  a", "", "b"]);
    }

    #[test]
    fn invalid_utf8_is_replaced() {
        assert_eq!(clean(b"a\xffb\r\n").lines, ["a\u{fffd}b"]);
        assert_eq!(text("ñandú\r\n"), ["ñandú"]);
    }

    #[test]
    fn broken_sequences_do_not_swallow_text() {
        // An unfinished CSI followed by a new escape sequence.
        assert_eq!(text("a\x1b[12\x1b[0mb\r\n"), ["ab"]);
        // An unterminated OSC at the very end is simply dropped.
        assert_eq!(text("ok\r\n\x1b]0;title"), ["ok"]);
    }
}

#[cfg(test)]
mod prop_tests {
    //! Property tests, see docs/testing-properties.md.
    use super::*;
    use proptest::prelude::*;

    /// Terminal-ish input: text, controls, and CSI/OSC sequences with
    /// parameters, including huge ones.
    fn fragment() -> impl Strategy<Value = Vec<u8>> {
        let finals = vec![
            'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'J', 'K', 'X', 'P', '@', 'd', 'f', 'm', 'h',
            'l',
        ];
        prop_oneof![
            prop::collection::vec(any::<u8>(), 0..16),
            "[ -~]{0,12}".prop_map(String::into_bytes),
            prop::sample::select(vec![
                &b"\r"[..],
                b"\n",
                b"\r\n",
                b"\x08",
                b"\t",
                b"\x1b",
                b"\x1b\\",
                b"\x07",
                b"\x1b[?1049h",
                b"\x1b[?1049l",
                b"\x1b]0;title\x07",
                b"\x1bP",
            ])
            .prop_map(<[u8]>::to_vec),
            (
                "[0-9;?>=]{0,12}",
                prop::sample::select(finals),
                prop::option::of(0u64..1_000_000_000)
            )
                .prop_map(|(params, fin, num)| {
                    let n = num.map(|n| n.to_string()).unwrap_or_default();
                    format!("\x1b[{n}{params}{fin}").into_bytes()
                }),
        ]
    }

    fn raw() -> impl Strategy<Value = Vec<u8>> {
        prop::collection::vec(fragment(), 0..24).prop_map(|f| f.concat())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(256))]

        #[test]
        fn never_panics_on_arbitrary_bytes(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
            let _ = clean(&bytes);
        }

        #[test]
        fn output_is_plain_text(raw in raw()) {
            let out = clean(&raw);
            for line in &out.lines {
                prop_assert!(!line.contains(ESC), "ESC left in {:?}", line);
                prop_assert!(!line.contains(['\r', '\n', '\u{7}', '\u{8}']), "control in {:?}", line);
                prop_assert_eq!(line.trim_end(), line.as_str());
            }
            // No empty lines at the start or end.
            prop_assert!(out.lines.first().is_none_or(|l| !l.is_empty()));
            prop_assert!(out.lines.last().is_none_or(|l| !l.is_empty()));
        }

        #[test]
        fn text_without_escapes_keeps_its_content(
            words in prop::collection::vec("[a-zA-Z0-9]{1,8}", 0..20),
        ) {
            // Plain `\r\n` text comes out line for line.
            let raw: String = words.iter().map(|w| format!("{w}\r\n")).collect();
            prop_assert_eq!(clean(raw.as_bytes()).lines, words);
        }
    }
}
