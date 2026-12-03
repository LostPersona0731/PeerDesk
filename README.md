# PeerDesk

Açık kaynaklı, sunucusuz (P2P) uzak masaüstü ve büyük dosya aktarım uygulaması.

- **P2P**: [Iroh](https://iroh.computer) ile doğrudan QUIC bağlantı, hole punching, gerekirse relay.
- **Uçtan uca şifreli**: QUIC + TLS 1.3. Relay içeriği göremez.
- **Düşük gecikme, yüksek kalite**: H.264 (CPU varsayılan, NVENC opsiyonel), WebCodecs donanım decode.
- **Büyük dosya aktarımı**: BLAKE3 doğrulamalı, kaldığı yerden devam eden aktarım.
- **Hafif**: Rust + Tauri.

> Durum: **Aşama 7** — masaüstü uygulaması: ID ile bağlanma, onay penceresi, izleme ve kontrol, ses, dosya sürükle-bırak, pano, çoklu ekran, rehber. Ayrıntılı yol haritası için [PLAN.md](PLAN.md).

## Kurulum ve güncelleme

Kurulum dosyası: [PeerDesk-releases](https://github.com/shadow-lo/PeerDesk-releases/releases/latest). Uygulama her açılışta yeni sürümü kontrol eder; varsa sağ altta "Güncelle" çıkar, tek tıkla indirir, kurar ve yeniden açılır. Bağlantı sırasında güncelleme yapılmaz. Güncellemeler imzalıdır, imzası tutmayan dosya kurulmaz.

### Yeni sürüm yayınlamak

1. `Cargo.toml` (workspace) ve `app/package.json` içindeki sürümü artır, commit'le.
2. Aynı sürümle etiket gönder: `git tag v0.2.1; git push origin v0.2.1`.
3. GitHub Actions (`.github/workflows/release.yml`) derler, imzalar ve PeerDesk-releases'e yükler (`latest.json` dahil).

Gerekli repo gizli değerleri: `TAURI_SIGNING_PRIVATE_KEY` (imza anahtarı) ve `RELEASES_TOKEN` (PeerDesk-releases'e yazma izni olan token). İmza anahtarı kaybolursa kurulu uygulamalar yeni sürümü kabul etmez: yedeği saklanmalı.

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

## Uygulama

- **Bu cihaz**: ID her zaman görünür; karşı tarafa bu verilir. IP adresi hiçbir yerde gösterilmez.
- **Bağlan**: karşı tarafın ID'sini yapıştır. Karşı tarafta onay penceresi açılır; ekran her zaman paylaşılır; fare/klavye, dosya, pano ve ses izinlerini o seçer. Parola açıksa önce parola sorulur.
- **Paylaşan taraf**: bağlantı kabul edilince pencere ekranın üstünde, her zaman önde duran küçük bir çubuğa dönüşür. Fare/klavye, dosya, pano ve ses buradan anında açılıp kapatılır; kapatılan şey hemen durur (basılı tuşlar bırakılır). Karşı tarafın istemediği izin açılamaz. Büyüt düğmesi tam pencereye döner.
- **PeerDesk penceresi karşıya görünmez ve dokunulamaz**: bağlantı süresince PeerDesk penceresi paylaşılan görüntüden çıkarılır (karşı taraf arkasındaki pencereyi görür). Karşıdan gelen tıklama, tekerlek ve tuşlar PeerDesk penceresine ulaşmaz; sürükleyip üstüne bırakmak da engellenir. İzinleri ve bağlantıyı sadece bilgisayarın başındaki kişi yönetir.
- **İmleç**: karşı taraf fare/klavye ile kontrol ederken paylaşanın imleci görüntüye çizilmez, sadece kendi imlecini görür. Sadece izlerken paylaşanın imleci görünür.
- **İzleme**: görüntü WebCodecs ile çözülür. Üstte kendiliğinden gizlenen araç çubuğu: bağlantı kalitesi ışığı ve gecikme, karşı tarafın verdiği izinlerin durumu (fare/klavye, ses; değişince bildirim gelir), ekran seçimi, görüntü boyutu (Sığdır: ekranın tamamı, kenarda siyah şerit; Uzat; Gerçek boyut), dosyalar, tam ekran (F11). Üzerine gelince fps, bant genişliği ve doğrudan / röle bilgisi görünür.
- **Dosyalar**: bağlıyken dosyaları pencereye sürükle. Karşı taraf kabul edince gönderilir; inenler `İndirilenler\PeerDesk` klasörüne gider.
- **Pano**: izin verildiyse kopyalanan metin iki yönde eşitlenir (bağlantıdan önceki içerik gönderilmez).
- **Rehber ve ayarlar**: sık bağlanılan ID'ler isimle kaydedilir. Ayarlarda parola, gizli mod, kendi röle sunucusu, GPU kodlama, ses ve indirme klasörü.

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

Saniyede bir istatistik yazılır: FPS, bit hızı, encode/decode süresi, uçtan uca gecikme; paylaşan tarafın CPU, RAM, hedef bitrate değeri ve bağlantı türü; ses paketleri, kayıp ve tampon.

Seçenekler: `--fps 30`, `--max-res 1920x1080`, `--bitrate 20000` (üst sınır, kbit/s), `--monitor 2`, `--snapshot ekran.png`, `--record kayit.h264`, `--seconds 30`.

- **GPU encoder:** `--encoder gpu`. Paylaşan tarafta NVIDIA (NVENC), AMD veya Intel donanım encoder'ı varsa kullanılır, yoksa CPU'ya düşülür. Windows Media Foundation üzerinden çalışır, ek kurulum gerekmez. Çift GPU'lu laptoplarda NVIDIA tercih edilir.
- **Adaptif bitrate:** gecikme artmaya başlayınca bitrate düşer, hat rahatlayınca yavaşça geri çıkar. Görüntü kalitesi düşer ama gecikme birikmez.
- **Ses:** paylaşan bilgisayarın hoparlörden çıkan sesi (Opus, 128 kbit/s, 10 ms paketler) gider ve karşıda çalınır. Kayıp paketler tekrar gönderilmez: her paket bir öncekinin kopyasını da taşır, tek kayıp kopyadan çalınır, daha uzun boşluk Opus ile kapatılır. Çalma tamponu ağa göre kendini ayarlar (kesinti olunca büyür, sakin dönemde küçülür, saat farkı yüzünden birikme olursa fark edilmeden hızlanır). `--no-audio` sesi kapatır, `--mute` sesi alır ama çalmaz, `--record-audio ses.wav` kaydeder.
- **Kopma algılama:** karşı taraf aniden kaybolursa ~10 saniyede fark edilir; basılı tuşlar bırakılır.

Not: n0'ın ücretsiz relay'leri az bant genişliği verir (testte ~1 Mbit/s). Relay üzerinden ve gizli modda görüntü düşük kalitede akar; doğrudan P2P'de bu sınır yoktur.

CLI'de görüntü penceresi yok; görüntüyü doğrulamak için `--snapshot` ile PNG alınabilir. Görüntülü kullanım için masaüstü uygulamasını kullan.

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

## Güvenlik

- **Onay her zaman gerekir.** `listen` her bağlantı isteğinde sorar: `y` tam izin, `v` sadece izleme, `n` ret. Verilecek izinler `--allow view,control,files,clipboard,audio` ile sınırlanır.
- **Parola (isteğe bağlı ek kilit):** `--require-password` ile açılır, önce parola sonra onay istenir.
  - Tek kullanımlık parola: 6 hane, her açılışta ve her başarılı kullanımda değişir. `listen` ekrana yazar.
  - Kalıcı parola: `peerdesk password` ile belirlenir, `peerdesk password --clear` ile silinir. Sadece Argon2id hash'i saklanır.
  - Bağlanan taraf `connect <ID> --password <parola>` kullanır ya da sorulunca yazar.
- **Deneme sınırı:** aynı ID dakikada en fazla 5 istek atabilir. Yanlış parolalar ID'den bağımsız sayılır (dakikada 10), yeni ID üreterek deneme yapılamaz.
- **Kimlik anahtarı** Windows DPAPI ile şifreli saklanır: başka kullanıcı veya başka bilgisayar dosyayı açamaz. Eski şifresiz dosyalar ilk açılışta otomatik şifrelenir.

## Gizlilik ve ağ

Kullanıcıya hiçbir yerde IP adresi gösterilmez, sadece ID görünür.

- **Onaydan önce IP sızmaz.** ID'n (kapı) sadece relay üzerinden çalışır, IP ile bağlantısı hiç yoktur. Bağlantı isteği, parola ve onay bu kanaldan geçer. Tanımadığın biri ID'ni bilse bile IP adresini öğrenemez.
- **Onaydan sonra doğrudan bağlantı.** Onaylayınca, her açılışta yeni anahtar alan ikinci bir uç noktanın adresi tek kullanımlık bir token ile karşıya verilir. Görüntü, kontrol ve dosyalar buradan, mümkünse doğrudan P2P akar.
- **Gizli mod** (`--private`): onaydan sonra da her şey relay üzerinden gider, onayladığın kişi bile IP'ni göremez. Gecikme artar, hız relay ile sınırlıdır.
- Doğrudan bağlantıda karşı taraf teknik araçlarla (ör. Wireshark) IP'ni görebilir. Bu her P2P bağlantıda böyledir. Bunu istemiyorsan gizli modu kullan.

Varsayılan olarak Iroh'un ücretsiz public relay ve discovery sunucuları kullanılır. Bu sunucular yalnızca meta veri (IP, Node ID, zaman) görür, içerik göremez. `--relay <URL>` ile kendi relay sunucun kullanılabilir.

## Lisans

[AGPL-3.0-or-later](LICENSE)
