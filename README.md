<div align="center">

<img src="logos/peerdesk-1a.svg" width="96" height="96" alt="PeerDesk logosu" />

# PeerDesk

**Sunucusuz, uçtan uca şifreli, açık kaynak uzak masaüstü ve dosya aktarımı.**

Karşı tarafın ID'sini yaz, o onaylasın, bağlan. Arada şirket sunucusu yok, hesap yok, abonelik yok.

[**İndir (Windows)**](https://github.com/shadow-lo/PeerDesk-releases/releases/latest) · [Nasıl çalışır](#nasıl-çalışır) · [Güvenlik](#güvenlik-ve-gizlilik) · [Geliştirme](#geliştirme)

<img src="docs/screenshots/home.png" alt="PeerDesk ana ekranı" width="820" />

</div>

---

## Neden PeerDesk?

- **Doğrudan bağlantı.** Görüntü, fare, klavye ve dosyalar iki bilgisayar arasında doğrudan (P2P) akar. Mümkün olmadığında şifreli bir röle üzerinden geçer; röle içeriği göremez.
- **Kontrol hep sende.** Her bağlantı senin onayınla açılır. Fare/klavye, dosya, pano ve sesi bağlantı sırasında da tek tıkla açıp kapatırsın.
- **IP adresin görünmez.** Uygulama hiçbir yerde IP göstermez, sadece ID. Onay vermeden önce karşı taraf IP'ni öğrenemez; istersen "IP adresimi hiç gösterme" ayarıyla onaydan sonra da öğrenemez.
- **Hızlı ve net.** Donanım H.264 kodlama (NVIDIA, AMD, Intel), tarayıcı motorunun donanım çözücüsü, ağa göre kendini ayarlayan bit hızı. Yerel ağ testinde ~48 fps, ~13 ms gecikme.
- **Büyük dosyalar.** Sürükle-bırak; parça parça BLAKE3 doğrulama, kopunca kaldığı yerden devam.
- **Hafif.** Rust + Tauri. Kurulum dosyası ~6 MB, kendini otomatik günceller.

## Ekranlar

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/request.png" alt="Bağlantı isteği" /></td>
    <td width="50%"><img src="docs/screenshots/viewer.png" alt="Uzak ekranı izleme" /></td>
  </tr>
  <tr>
    <td><b>Bağlantı isteği.</b> Ekran her zaman paylaşılır; gerisine sen karar verirsin.</td>
    <td><b>İzleme.</b> Kendiliğinden gizlenen araç çubuğu: bağlantı kalitesi, izinler, ekran seçimi, boyut, dosyalar, tam ekran.</td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/hosting.png" alt="Paylaşım ekranı" /></td>
    <td><img src="docs/screenshots/settings.png" alt="Ayarlar" /></td>
  </tr>
  <tr>
    <td><b>Paylaşırken.</b> İzinleri istediğin an değiştir, kapattığın şey hemen durur.</td>
    <td><b>Ayarlar.</b> Cihaz adı, Windows açılınca başlatma, arka planda çalışma, gözetimsiz erişim, ID yenileme, kısıtlı istek modu, IP gizleme, kendi röle sunucun, görüntü/ses ve indirme klasörü.</td>
  </tr>
</table>

Bağlantı kabul edilince pencere ekranın üstünde, hep önde duran küçük bir çubuğa dönüşür:

<p align="center"><img src="docs/screenshots/host-bar.png" alt="Paylaşan taraftaki kontrol çubuğu" width="440" /></p>

> İzleme görselindeki masaüstü temsilidir.

## Özellikler

| | |
|---|---|
| **Uzaktan kontrol** | Fare ve klavye; tuşlar fiziksel konumla gider, Türkçe Q/F ve AltGr doğru çalışır. Farklı çözünürlük ve ölçeklemede (125%, 150%) doğru yere tıklar. |
| **Görüntü** | Sığdır (kenarda siyah şerit), Uzat, Gerçek boyut. Çoklu monitörde ekran seçimi. Tam ekran (F11). |
| **Ses** | Karşı bilgisayarın hoparlör sesi (Opus, 128 kbit/s). Kayıp pakete karşı yedekli gönderim, kendini ayarlayan tampon. |
| **Dosyalar** | Pencereye sürükle, karşı taraf kabul etsin. İnenler `İndirilenler\PeerDesk` klasörüne. İki yönde. |
| **Pano** | İzin verilirse kopyalanan metin iki yönde eşitlenir. Bağlantıdan önce kopyalanan gönderilmez. |
| **Cihazlar** | Son bağlantılar ve raptiye ile sabitlenen cihazlar, isim verilebilir. |
| **Güncelleme** | Açılışta yeni sürümü kontrol eder, tek tıkla kurar. Güncellemeler imzalıdır. |

## Nasıl çalışır

1. Her kurulumun kalıcı bir **ID**'si var (bir açık anahtar). Bunu karşı tarafa verirsin.
2. Bağlanmak isteyen, ID'ni yazar. İstek sana **şifreli röle** üzerinden gelir; bu aşamada iki taraf da birbirinin IP'sini görmez.
3. Sende **onay penceresi** çıkar: isteği atan cihazın adını görürsün ve neye izin vereceğini seçersin. Kısıtlı istek modu açıksa tanımadığın cihazların isteği sana sorulmadan reddedilir.
4. Onaylayınca, her açılışta yeni anahtar alan ayrı bir oturum ucuna geçilir ve bağlantı mümkünse **doğrudan P2P** kurulur (NAT delme). Olmazsa röle üzerinden devam eder.

Ağ katmanı [Iroh](https://iroh.computer) (QUIC + TLS 1.3). Varsayılan olarak Iroh'un ücretsiz röle sunucuları kullanılır; ayarlardan kendi röle sunucunu yazabilirsin.

## Güvenlik ve gizlilik

- **Onaysız bağlantı yok.** Her bağlantı ekranda onay ister. Tek istisna, kendin açtığın gözetimsiz erişim.
- **Gözetimsiz erişim.** İstersen seçtiğin cihazlar, sen başında değilken de onay beklemeden bağlanır; her cihaz için neleri kullanabileceğini sen seçersin. Varsayılan kapalı. Cihaz, ID'sinin arkasındaki anahtarla tanınır; başkası onun yerine geçemez.
- **Kısıtlı istek modu.** Açıkken sadece daha önce bağlandığın ya da listene eklediğin cihazlar istek atabilir; diğerleri otomatik reddedilir.
- **ID yenileme.** ID'n başkasının eline geçtiyse Ayarlar'dan yenilersin; eski ID'nin anahtarı silinir ve ona gönderilen istekler hiçbir yere ulaşmaz.
- **Cihaz adı.** Bağlantı isteklerinde ve geçmişte uzun ID yerine cihaz adı görünür. Gizli mod açıkken adın kimseye gönderilmez.
- **Bağlantı sırasında yönetim sende.** Bağlantı süresince PeerDesk penceresi paylaşılan görüntüden çıkarılır ve karşıdan gelen tıklama ve tuşlara kapalıdır. İzinleri ve bağlantıyı sadece bilgisayarın başındaki kişi değiştirebilir.
- **Deneme sınırı.** Aynı ID dakikada en fazla 5, herkes birlikte en fazla 30 istek atabilir.
- **Kimlik anahtarı** Windows DPAPI ile şifreli saklanır; başka kullanıcı veya bilgisayar açamaz.
- **IP adresimi hiç gösterme:** onaydan sonra da her şey röle üzerinden gider, onayladığın kişi bile IP'ni göremez (gecikme biraz artar).
- Doğrudan bağlantıda onayladığın kişi ağ araçlarıyla IP'ni görebilir; bu her P2P bağlantıda böyledir. İstemiyorsan bu ayarı aç.
- Röle sunucuları içeriği göremez, sadece bağlantı meta verisini (IP, ID, zaman) görür.

**Sınırlar:** Windows, yönetici olarak çalışan pencerelere ve UAC / kilit ekranına dışarıdan girdi gönderilmesine izin vermez; bunlar için servis modu ileride gelecek. Şimdilik sadece Windows 10/11 (64 bit).

## Kurulum

1. [Son sürüm](https://github.com/shadow-lo/PeerDesk-releases/releases/latest) sayfasından `PeerDesk-setup.exe` dosyasını indir ve çalıştır.
2. Bağlanacak iki bilgisayarda da PeerDesk kurulu olmalı (aynı sürüm).
3. Sonraki sürümler uygulama açılırken kendiliğinden bulunur: "Güncelle"ye tıklaman yeterli.

## Geliştirme

Gereksinimler: Rust (stable, 1.91+), Node.js 20+, Windows'ta WebView2 (Windows 11'de hazır).

```powershell
cargo test --workspace
cd app
npm install
npm run tauri dev       # geliştirme modunda aç
npm run tauri build     # kurulum dosyası (NSIS)
```

| Klasör | İçerik |
|---|---|
| `crates/peerdesk-proto` | Protokol mesajları, ALPN, sürüm |
| `crates/peerdesk-net` | Iroh ağ katmanı, kimlik, kısıtlı istek modu, deneme sınırı |
| `crates/peerdesk-capture` | Ekran yakalama (Windows.Graphics.Capture) |
| `crates/peerdesk-codec` | H.264 kodlayıcılar (openh264, Media Foundation donanım) |
| `crates/peerdesk-audio` | Sistem sesi yakalama/çalma, Opus |
| `crates/peerdesk-input` | Fare / klavye enjeksiyonu |
| `crates/peerdesk-transfer` | Dosya aktarımı (iroh-blobs) |
| `crates/peerdesk-stream` | Ekran ve ses yayını, uyarlanır bit hızı |
| `crates/peerdesk-cli` | GUI'siz test aracı, bkz. [docs/CLI.md](docs/CLI.md) |
| `app/` | Tauri masaüstü uygulaması |

Mimari, protokol ve yol haritası: [PLAN.md](PLAN.md).

### Yeni sürüm yayınlamak

1. `Cargo.toml` (workspace) ve `app/package.json` içindeki sürümü artır, commit'le.
2. Aynı sürümle etiket gönder: `git tag v0.2.1` ve `git push origin v0.2.1`.
3. GitHub Actions (`.github/workflows/release.yml`) test eder, derler, imzalar ve sürümü bu repoda yayınlar (`latest.json` dahil, kurulu uygulamalar buradan günceller). Kurulum dosyası indirme sayfası olan [PeerDesk-releases](https://github.com/shadow-lo/PeerDesk-releases) reposuna da kopyalanır.

Gerekli repo gizli değerleri: `TAURI_SIGNING_PRIVATE_KEY` ve `RELEASES_TOKEN` (PeerDesk-releases için içerik yazma izinli token). İmza anahtarı kaybolursa kurulu uygulamalar yeni sürümü kabul etmez; yedeği saklanmalı.

## Lisans

[AGPL-3.0-or-later](LICENSE). Değiştirip dağıtırsan ya da ağ üzerinden hizmet olarak sunarsan kaynak kodunu da paylaşman gerekir.
