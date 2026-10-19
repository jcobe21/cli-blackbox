//! The user's real terminal: raw mode and window size.
//!
//! While recording, bbx puts the terminal in raw mode so every keystroke
//! (Ctrl-C, arrows, tab…) goes untouched to the recorded shell. Leaving the
//! terminal raw after bbx exits would make it unusable, so restoring it is
//! wired into both `Drop` and the panic hook.

use anyhow::{Context, Result};
use portable_pty::PtySize;
use rustix::termios::{self, OptionalActions, Termios};

/// Raw mode for stdin; the original settings come back when this is dropped.
pub struct RawMode {
    original: Termios,
}

impl RawMode {
    pub fn enable() -> Result<Self> {
        let stdin = rustix::stdio::stdin();
        let original = termios::tcgetattr(stdin).context("reading terminal settings")?;
        let mut raw = original.clone();
        raw.make_raw();

        // Set the hook before switching, so there is no window in which a
        // panic could leave the terminal raw.
        let restore = original.clone();
        let previous_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = termios::tcsetattr(rustix::stdio::stdin(), OptionalActions::Now, &restore);
            previous_hook(info);
        }));

        termios::tcsetattr(stdin, OptionalActions::Now, &raw)
            .context("switching the terminal to raw mode")?;
        Ok(Self { original })
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        // Nothing useful can be done if this fails; the terminal is gone.
        let _ = termios::tcsetattr(rustix::stdio::stdin(), OptionalActions::Now, &self.original);
    }
}

pub fn is_terminal() -> bool {
    termios::isatty(rustix::stdio::stdin())
}

/// Current size of the user's terminal, if it can be read.
pub fn size() -> Option<PtySize> {
    let ws = termios::tcgetwinsize(rustix::stdio::stdin()).ok()?;
    if ws.ws_row == 0 || ws.ws_col == 0 {
        return None;
    }
    Some(PtySize {
        rows: ws.ws_row,
        cols: ws.ws_col,
        pixel_width: ws.ws_xpixel,
        pixel_height: ws.ws_ypixel,
    })
}
