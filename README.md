# PeerDesk

Açık kaynaklı, sunucusuz (P2P) uzak masaüstü ve büyük dosya aktarım uygulaması.

- **P2P**: [Iroh](https://iroh.computer) ile doğrudan QUIC bağlantı, hole punching, gerekirse relay.
- **Uçtan uca şifreli**: QUIC + TLS 1.3. Relay içeriği göremez.
- **Düşük gecikme, yüksek kalite**: H.264 (CPU varsayılan, NVENC opsiyonel), WebCodecs donanım decode.
- **Büyük dosya aktarımı**: BLAKE3 doğrulamalı, kaldığı yerden devam eden aktarım.
- **Hafif**: Rust + Tauri.

> Durum: **Aşama 1** — ID ile P2P bağlantı (CLI). Ayrıntılı yol haritası için [PLAN.md](PLAN.md).

## Proje yapısı

| Klasör | İçerik |
|---|---|
| `crates/peerdesk-proto` | Protokol mesajları, ALPN, sürüm |
| `crates/peerdesk-net` | Iroh ağ katmanı |
| `crates/peerdesk-capture` | Ekran, imleç, ses yakalama |
| `crates/peerdesk-codec` | Video encoder'lar |
| `crates/peerdesk-input` | Fare / klavye enjeksiyonu |
| `crates/peerdesk-transfer` | Dosya aktarımı |
| `crates/peerdesk-cli` | GUI'siz test aracı (`peerdesk`) |
| `app/` | Tauri masaüstü uygulaması |

## Geliştirme

Gereksinimler: Rust (stable), Node.js 20+, Windows'ta WebView2 (Windows 11'de hazır).

```powershell
cargo test --workspace          # testler
cargo run -p peerdesk-cli -- version

cd app
npm install
npm run tauri dev               # uygulamayı geliştirme modunda aç
npm run tauri build             # kurulum dosyası (NSIS)
```

## Bağlantı testi (CLI)

İki bilgisayarda:

```powershell
# 1. bilgisayar: ID'yi göster ve bağlantı bekle
cargo run -p peerdesk-cli -- listen

# 2. bilgisayar: 1. bilgisayarın ID'sine bağlan
cargo run -p peerdesk-cli -- connect <ID>
```

Bağlanınca ping süresi ve bağlantı türü (`direct P2P` veya `relay`) yazılır. Sonra yazdığın satırlar karşıya gider. Komutlar: `/ping`, `/path`, `/quit`.

Diğer seçenekler: `peerdesk id --regenerate` (yeni ID), `--relay <URL>` (kendi relay sunucun), `--no-relay`.

## Gizlilik ve ağ

Varsayılan olarak Iroh'un ücretsiz public relay ve discovery sunucuları kullanılır. Bu sunucular yalnızca meta veri (IP, Node ID, zaman) görür, içerik göremez. İleride ayarlardan kendi relay sunucunuzu tanımlayabileceksiniz.

## Lisans

[AGPL-3.0-or-later](LICENSE)
