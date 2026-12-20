//! The few texts shown from the Rust side, in every language of the app: the
//! tray menu, its tooltip and the connection bar's title. The web pages have
//! their own (app/src/i18n). Each language is one row, so a new one does not
//! compile until it has every text.

use std::sync::atomic::{AtomicUsize, Ordering};

/// One language: its code, the primary language ID Windows gives it, and the
/// texts in the order of [`Text`].
struct Row(Lang, &'static str, u16, [&'static str; 5]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En,
    Tr,
    Es,
    Fr,
    De,
    It,
    Pt,
    Ru,
    Zh,
    Ja,
    Ko,
    Ar,
    Hi,
    Id,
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

/// In the order of [`Lang`]. The same codes as `LANGS` in app/src/i18n/index.ts.
#[rustfmt::skip]
const ROWS: [Row; 14] = [
    Row(Lang::En, "en", 0x09, ["Open PeerDesk", "Copy my ID", "Quit", "PeerDesk: connected to {peer}", "PeerDesk connection"]),
    Row(Lang::Tr, "tr", 0x1f, ["PeerDesk'i aç", "ID'mi kopyala", "Çık", "PeerDesk: {peer} ile bağlı", "PeerDesk bağlantısı"]),
    Row(Lang::Es, "es", 0x0a, ["Abrir PeerDesk", "Copiar mi ID", "Salir", "PeerDesk: conectado con {peer}", "Conexión de PeerDesk"]),
    Row(Lang::Fr, "fr", 0x0c, ["Ouvrir PeerDesk", "Copier mon ID", "Quitter", "PeerDesk : connecté à {peer}", "Connexion PeerDesk"]),
    Row(Lang::De, "de", 0x07, ["PeerDesk öffnen", "Meine ID kopieren", "Beenden", "PeerDesk: verbunden mit {peer}", "PeerDesk-Verbindung"]),
    Row(Lang::It, "it", 0x10, ["Apri PeerDesk", "Copia il mio ID", "Esci", "PeerDesk: connesso a {peer}", "Connessione PeerDesk"]),
    Row(Lang::Pt, "pt", 0x16, ["Abrir o PeerDesk", "Copiar meu ID", "Sair", "PeerDesk: conectado a {peer}", "Conexão do PeerDesk"]),
    Row(Lang::Ru, "ru", 0x19, ["Открыть PeerDesk", "Скопировать мой ID", "Выход", "PeerDesk: подключено к {peer}", "Подключение PeerDesk"]),
    Row(Lang::Zh, "zh", 0x04, ["打开 PeerDesk", "复制我的 ID", "退出", "PeerDesk：已连接到 {peer}", "PeerDesk 连接"]),
    Row(Lang::Ja, "ja", 0x11, ["PeerDesk を開く", "自分の ID をコピー", "終了", "PeerDesk: {peer} と接続中", "PeerDesk の接続"]),
    Row(Lang::Ko, "ko", 0x12, ["PeerDesk 열기", "내 ID 복사", "종료", "PeerDesk: {peer}에 연결됨", "PeerDesk 연결"]),
    Row(Lang::Ar, "ar", 0x01, ["فتح PeerDesk", "نسخ معرّفي", "إنهاء", "PeerDesk: متصل بـ {peer}", "اتصال PeerDesk"]),
    Row(Lang::Hi, "hi", 0x39, ["PeerDesk खोलें", "मेरी ID कॉपी करें", "बंद करें", "PeerDesk: {peer} से कनेक्टेड", "PeerDesk कनेक्शन"]),
    Row(Lang::Id, "id", 0x21, ["Buka PeerDesk", "Salin ID saya", "Keluar", "PeerDesk: terhubung ke {peer}", "Koneksi PeerDesk"]),
];

impl Lang {
    /// `Settings::language`: a code, or "auto" for the system's.
    pub fn from_setting(setting: &str) -> Self {
        ROWS.iter()
            .find(|r| r.1 == setting)
            .map_or_else(system, |r| r.0)
    }

    pub fn code(self) -> &'static str {
        ROWS[self as usize].1
    }
}

/// `text` in the language in use.
pub fn t(text: Text) -> &'static str {
    ROWS[CURRENT.load(Ordering::Relaxed)].3[text as usize]
}

/// Index in [`ROWS`].
static CURRENT: AtomicUsize = AtomicUsize::new(0);

/// The language in use.
pub fn current() -> Lang {
    ROWS[CURRENT.load(Ordering::Relaxed)].0
}

/// Use the language `Settings::language` asks for.
pub fn set(setting: &str) {
    CURRENT.store(Lang::from_setting(setting) as usize, Ordering::Relaxed);
}

/// The language Windows is shown in, English when PeerDesk does not speak it.
#[allow(unsafe_code)]
pub fn system() -> Lang {
    #[cfg(windows)]
    let found = {
        // SAFETY: takes nothing, only reads the user's display language.
        let id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
        // The low 10 bits of a LANGID are the primary language.
        ROWS.iter().find(|r| r.2 == id & 0x3ff)
    };
    #[cfg(not(windows))]
    let found = {
        let l = std::env::var("LC_ALL")
            .or_else(|_| std::env::var("LANG"))
            .unwrap_or_default();
        ROWS.iter().find(|r| l.starts_with(r.1))
    };
    found.map_or(Lang::En, |r| r.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setting_wins_over_system() {
        assert_eq!(Lang::from_setting("tr"), Lang::Tr);
        assert_eq!(Lang::from_setting("en"), Lang::En);
        assert_eq!(Lang::from_setting("ar"), Lang::Ar);
        assert_eq!(Lang::from_setting("auto"), system());
        assert_eq!(Lang::from_setting("xx"), system());
    }

    #[test]
    fn rows_are_in_order_and_complete() {
        for (i, row) in ROWS.iter().enumerate() {
            assert_eq!(row.0 as usize, i, "{}", row.1);
            assert_eq!(row.0.code(), row.1);
            assert!(row.3.iter().all(|s| !s.is_empty()), "{}", row.1);
            for (text, has) in row.3.iter().zip([false, false, false, true, false]) {
                assert_eq!(text.contains("{peer}"), has, "{}: {text}", row.1);
            }
            assert_eq!(ROWS.iter().filter(|r| r.2 == row.2).count(), 1);
        }
    }
}
