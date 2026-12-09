//! The few texts shown from the Rust side, in Turkish and English: the tray
//! menu, its tooltip and the connection bar's title. The web pages have their
//! own (app/src/i18n). Every text is a `match` over both languages, so a new
//! one does not compile until it has both.

use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Tr,
    En,
}

impl Lang {
    /// `Settings::language`: "tr", "en", or "auto" for the system's.
    pub fn from_setting(setting: &str) -> Self {
        match setting {
            "tr" => Self::Tr,
            "en" => Self::En,
            _ => system(),
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Tr => "tr",
            Self::En => "en",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Text {
    /// Tray menu.
    Open,
    CopyId,
    Quit,
    /// Tray tooltip while someone is connected; `{peer}` is their name.
    ConnectedTo,
    /// The connection bar's name on its taskbar button.
    BarTitle,
}

impl Text {
    #[cfg(test)]
    const ALL: [Self; 5] = [
        Self::Open,
        Self::CopyId,
        Self::Quit,
        Self::ConnectedTo,
        Self::BarTitle,
    ];

    fn get(self, lang: Lang) -> &'static str {
        use Lang::{En, Tr};
        match (self, lang) {
            (Self::Open, Tr) => "PeerDesk'i aç",
            (Self::Open, En) => "Open PeerDesk",
            (Self::CopyId, Tr) => "ID'mi kopyala",
            (Self::CopyId, En) => "Copy my ID",
            (Self::Quit, Tr) => "Çık",
            (Self::Quit, En) => "Quit",
            (Self::ConnectedTo, Tr) => "PeerDesk: {peer} ile bağlı",
            (Self::ConnectedTo, En) => "PeerDesk: connected to {peer}",
            (Self::BarTitle, Tr) => "PeerDesk bağlantısı",
            (Self::BarTitle, En) => "PeerDesk connection",
        }
    }
}

/// `text` in the language in use.
pub fn t(text: Text) -> &'static str {
    text.get(current())
}

static ENGLISH: AtomicBool = AtomicBool::new(false);

/// The language in use.
pub fn current() -> Lang {
    if ENGLISH.load(Ordering::Relaxed) {
        Lang::En
    } else {
        Lang::Tr
    }
}

/// Use the language `Settings::language` asks for.
pub fn set(setting: &str) {
    ENGLISH.store(Lang::from_setting(setting) == Lang::En, Ordering::Relaxed);
}

/// Turkish when Windows shows Turkish, English for every other language.
#[allow(unsafe_code)]
pub fn system() -> Lang {
    #[cfg(windows)]
    {
        // SAFETY: takes nothing, only reads the user's display language.
        let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
        // The low 10 bits of a LANGID are the primary language; 0x1f is Turkish.
        if id & 0x3ff == 0x1f {
            Lang::Tr
        } else {
            Lang::En
        }
    }
    #[cfg(not(windows))]
    {
        let l = std::env::var("LC_ALL")
            .or_else(|_| std::env::var("LANG"))
            .unwrap_or_default();
        if l.starts_with("tr") {
            Lang::Tr
        } else {
            Lang::En
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setting_wins_over_system() {
        assert_eq!(Lang::from_setting("tr"), Lang::Tr);
        assert_eq!(Lang::from_setting("en"), Lang::En);
        assert_eq!(Lang::from_setting("auto"), system());
    }

    /// Both languages have each text, with the same `{places}`.
    #[test]
    fn every_text_in_both_languages() {
        let places = |s: &str| -> Vec<String> {
            s.split('{')
                .skip(1)
                .filter_map(|p| p.split_once('}'))
                .map(|(name, _)| name.to_string())
                .collect()
        };
        for text in Text::ALL {
            let (tr, en) = (text.get(Lang::Tr), text.get(Lang::En));
            assert!(!tr.is_empty() && !en.is_empty(), "{text:?}");
            assert_ne!(tr, en, "{text:?} is not translated");
            assert_eq!(places(tr), places(en), "{text:?}");
        }
    }
}
