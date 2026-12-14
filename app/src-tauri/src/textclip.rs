//! The shared text clipboard: what the poll decides about each reading. Plain
//! data and a pure function; the session code in core.rs does the clipboard
//! and the sending.

/// Texts longer than this stay local (a whole document, say).
pub const MAX_TEXT: usize = 60_000;

/// One look at the clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    Text(String),
    /// Read fine, and it holds no text (files, a picture, nothing).
    NoText,
    /// Could not be read (busy, or any other failure): says nothing.
    Unknown,
}

#[derive(Debug, Default)]
pub struct TextState {
    /// Whether the starting point is known yet.
    started: bool,
    /// The text on the clipboard as far as we know, sent or received; empty
    /// when it holds none. A text equal to it is not sent.
    last: String,
}

impl TextState {
    /// A text from the peer is on the clipboard now. It also counts as the
    /// starting point: nothing before it is ever sent.
    pub fn received(&mut self, text: String) {
        self.started = true;
        self.last = text;
    }

    /// Take one reading. Returns the text to send when it is new; the caller
    /// still checks the permission (`last` moves either way).
    pub fn observe(&mut self, reading: Reading) -> Option<String> {
        match reading {
            Reading::Unknown => None,
            Reading::NoText => {
                self.started = true;
                self.last.clear();
                None
            }
            Reading::Text(text) => {
                if !self.started {
                    // Whatever was there before the session is not shared.
                    self.started = true;
                    self.last = text;
                    return None;
                }
                if text.is_empty() || text.len() > MAX_TEXT || text == self.last {
                    return None;
                }
                self.last.clone_from(&text);
                Some(text)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Reading {
        Reading::Text(s.to_string())
    }

    #[test]
    fn the_starting_point_is_never_sent() {
        let mut s = TextState::default();
        assert_eq!(s.observe(text("old")), None);
        assert_eq!(s.observe(text("old")), None);
        assert_eq!(s.observe(text("new")), Some("new".into()));
    }

    #[test]
    fn nothing_is_sent_before_the_starting_point() {
        let mut s = TextState::default();
        assert_eq!(s.observe(Reading::Unknown), None);
        assert_eq!(s.observe(Reading::Unknown), None);
        // The first real reading is the starting point, not a change.
        assert_eq!(s.observe(text("old")), None);
    }

    #[test]
    fn no_text_can_be_the_starting_point() {
        let mut s = TextState::default();
        assert_eq!(s.observe(Reading::NoText), None);
        assert_eq!(s.observe(text("first")), Some("first".into()));
    }

    #[test]
    fn the_same_text_is_not_sent_twice() {
        let mut s = TextState::default();
        s.observe(text("a"));
        assert_eq!(s.observe(text("b")), Some("b".into()));
        assert_eq!(s.observe(text("b")), None);
    }

    #[test]
    fn the_same_text_after_something_else_is_sent_again() {
        let mut s = TextState::default();
        s.observe(text("a"));
        assert_eq!(s.observe(text("b")), Some("b".into()));
        assert_eq!(s.observe(Reading::NoText), None);
        assert_eq!(s.observe(text("b")), Some("b".into()));
    }

    #[test]
    fn an_unreadable_clipboard_changes_nothing() {
        let mut s = TextState::default();
        s.observe(text("a"));
        assert_eq!(s.observe(text("b")), Some("b".into()));
        assert_eq!(s.observe(Reading::Unknown), None);
        assert_eq!(s.observe(text("b")), None);
    }

    #[test]
    fn empty_and_long_texts_are_ignored() {
        let mut s = TextState::default();
        s.observe(text("a"));
        assert_eq!(s.observe(text("")), None);
        assert_eq!(s.observe(text(&"x".repeat(MAX_TEXT + 1))), None);
        // `last` was kept: the same text is still not new.
        assert_eq!(s.observe(text("a")), None);
        assert_eq!(
            s.observe(text(&"x".repeat(MAX_TEXT))).map(|t| t.len()),
            Some(MAX_TEXT)
        );
    }

    #[test]
    fn a_received_text_is_not_sent_back() {
        let mut s = TextState::default();
        s.received("from the peer".into());
        assert_eq!(s.observe(text("from the peer")), None);
        assert_eq!(s.observe(text("mine")), Some("mine".into()));
    }
}
