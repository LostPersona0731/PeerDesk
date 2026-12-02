# PeerDesk

Açık kaynaklı, sunucusuz (P2P) uzak masaüstü ve büyük dosya aktarım uygulaması.

- **P2P**: [Iroh](https://iroh.computer) ile doğrudan QUIC bağlantı, hole punching, gerekirse relay.
- **Uçtan uca şifreli**: QUIC + TLS 1.3. Relay içeriği göremez.
- **Düşük gecikme, yüksek kalite**: H.264 (CPU varsayılan, NVENC opsiyonel), WebCodecs donanım decode.
- **Büyük dosya aktarımı**: BLAKE3 doğrulamalı, kaldığı yerden devam eden aktarım.
- **Hafif**: Rust + Tauri.

> Durum: **Aşama 4** — P2P bağlantı, büyük dosya aktarımı, ekran yayını ve uzaktan kontrol (CLI). Ayrıntılı yol haritası için [PLAN.md](PLAN.md).

## Proje yapısı

| Klasör | İçerik |
|---|---|
| `crates/peerdesk-proto` | Protokol mesajları, ALPN, sürüm |
| `crates/peerdesk-net` | Iroh ağ katmanı |
| `crates/peerdesk-capture` | Ekran, imleç, ses yakalama |
| `crates/peerdesk-codec` | Video encoder'lar |
| `crates/peerdesk-input` | Fare / klavye enjeksiyonu |
| `crates/peerdesk-transfer` | Dosya aktarımı |
| `crates/peerdesk-stream` | Ekran yayını (paylaşan ve izleyen taraf) |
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

### Ekran yayını

Karşı tarafın ekranını izlemek için (o tarafta `listen` açık olmalı):

```powershell
cargo run --release -p peerdesk-cli -- connect <ID> --view
```

Saniyede bir FPS, bit hızı ve gecikme bilgisi yazılır. Seçenekler: `--fps 30`, `--max-res 1920x1080`, `--bitrate 20000` (kbit/s), `--monitor 2`, `--snapshot ekran.png`, `--record kayit.h264`, `--seconds 30`.

Görüntü penceresi arayüz aşamasında gelecek. Şimdilik doğrulama için `--snapshot` ile PNG alınabilir.

### Uzaktan kontrol

İzleyen taraf, bağlantı açıkken karşı bilgisayara fare ve klavye olayı gönderebilir (arayüzde bu olaylar görüntü penceresinden otomatik gelecek):

| Komut | Etki |
|---|---|
| `/move 0.5 0.5` | İmleci paylaşılan monitörde oransal konuma taşır (0..1) |
| `/click left`, `right`, `middle` | Tıklama |
| `/scroll 3` | Tekerlek (pozitif = yukarı) |
| `/key ControlLeft+KeyC` | Tuş veya kısayol (`KeyboardEvent.code` adlarıyla) |
| `/type merhaba` | a-z, 0-9 ve boşluk yazar |

- Klavye **scancode** ile gönderilir: fiziksel tuş iletilir, karşı tarafın klavye düzeni (Türkçe Q/F) ve AltGr doğru çalışır.
- Koordinatlar oransal gider, farklı çözünürlük ve DPI ölçeklemesinde (125%, 150%) doğru yere düşer.
- Bağlantı koparsa basılı kalan tüm tuş ve fare düğmeleri bırakılır.
- Sınır: Windows, yönetici olarak çalışan pencerelere ve UAC / kilit ekranına girdi gönderilmesine izin vermez. Bunun için servis modu ileride (Aşama 8).

### Dosya aktarımı

Bağlantı açıkken `/send <dosya veya klasör>` yaz. Karşı tarafta `/accept <n>` ile kabul edilir, dosyalar `İndirilenler\PeerDesk` klasörüne kaydedilir.

- BLAKE3 ile parça parça doğrulanır, bozuk veri diske yazılmaz.
- Bağlantı koparsa aynı dosyayı tekrar gönder: kaldığı yerden devam eder.
- Sadece teklif edilen kişi, sadece teklif edilen dosyaları çekebilir.
- `--limit-mbps 40` ile gönderme hızı sınırlanır (ekran paylaşımına yer bırakmak için).

Doğrudan göndermek için: `peerdesk connect <ID> --send <yol>`.

Diğer seçenekler: `peerdesk id --regenerate` (yeni ID), `--relay <URL>` (kendi relay sunucun), `--no-relay`. `--downloads <klasör>` (indirme yeri).

## Gizlilik ve ağ

Varsayılan olarak Iroh'un ücretsiz public relay ve discovery sunucuları kullanılır. Bu sunucular yalnızca meta veri (IP, Node ID, zaman) görür, içerik göremez. İleride ayarlardan kendi relay sunucunuzu tanımlayabileceksiniz.

## Lisans

[AGPL-3.0-or-later](LICENSE)
