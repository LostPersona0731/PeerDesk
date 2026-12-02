# PeerDesk — Proje Planı

Açık kaynaklı, P2P çalışan uzak masaüstü ve büyük dosya aktarım uygulaması.
Farklı şehirlerdeki iki kişinin düşük gecikmeyle, yüksek görüntü kalitesiyle ve uçtan uca şifreli bağlanabilmesi hedeflenir.

> Logo: `logos/peerdesk-1a.svg` (uygulama ikonları buradan üretilir: `npx tauri icon src-tauri/icons/logo.svg`).

---

## 1. Hedefler

- İnternet üzerinden iki bilgisayar arasında **doğrudan P2P** bağlantı.
- Kendi sunucumuzu yazmıyoruz; varsayılan olarak Iroh'un ücretsiz altyapısı kullanılır.
- Yüksek görüntü kalitesi, düşük gecikme, düşük kaynak tüketimi.
- **Büyük dosya aktarımı** birinci sınıf özellik (100+ GB, kaldığı yerden devam).
- Uçtan uca şifreleme, sağlam kimlik doğrulama ve izin sistemi.
- Açık kaynak (AGPL-3.0).

### Kullanıcı bağlantıları

| Kişi | Download | Upload |
|---|---|---|
| Kullanıcı A | 1000 Mbps | 80 Mbps |
| Kullanıcı B | 1000 Mbps | 1000 Mbps |

İki tarafta da NVIDIA ekran kartı var. Darboğaz yayın yapan tarafın upload hızı.

---

## 2. Bağlantı Mimarisi

Ağ katmanı: **Iroh** (QUIC, hole punching, Node ID = public key).

### Varsayılan (ücretsiz)

- Iroh varsayılan ayarlar: n0'ın ücretsiz public relay ve discovery sunucuları.
- Relay çoğunlukla sadece bağlantı kurulurken kullanılır; hole punching başarılı olunca trafik doğrudan P2P akar.
- Trafik her durumda **uçtan uca şifreli** (QUIC + TLS 1.3). Relay içeriği göremez.

### Bağımlılık riski ve çözümü

- Iroh kütüphanesi açık kaynak (MIT/Apache), sonsuza kadar ücretsiz.
- n0 sunucuları ileride ücretli olur veya kapanırsa: **Ayarlar → Özel relay adresi** alanına kendi `iroh-relay` adresimiz yazılır. Kod değişmez.
- Kendi relay seçenekleri: Oracle Cloud Always Free VM, kendi VPS, veya port açık bir arkadaş bilgisayarı.
- İleride: Mainline DHT ile discovery (tamamen merkeziyetsiz), web hosting ile sinyal servisi.

### Bağlantı sırası

1. LAN / IPv6 doğrudan
2. UPnP / NAT-PMP port açma (Iroh `portmapper`)
3. Hole punching
4. Relay (n0 veya özel relay)

### Bilinen sınır

İki taraf da CGNAT / symmetric NAT arkasındaysa ve IPv6 yoksa relay zorunludur.

---

## 3. Güvenlik

### Şifreleme
- QUIC + TLS 1.3, uçtan uca. Anahtarlar sadece iki uçta.
- n0 / relay sadece meta veri görür: IP, Node ID, zaman, trafik miktarı.

### Kimlik ve erişim
- Gizli anahtar Windows'ta **DPAPI** ile şifreli saklanır.
- **Onay penceresi**: her bağlantı için zorunlu.
- **Parola** (isteğe bağlı ek kilit, onaydan önce): tek kullanımlık ve/veya kalıcı (Argon2id hash).
- Güvenilir ID listesi: şimdilik yok (karar: herkes her seferinde onaylanır).
- **İzin seviyeleri**: sadece izleme / tam kontrol / dosya aktarımı / pano — ayrı ayrı.
- **Hız sınırı**: aynı ID'den art arda denemeler engellenir.

### IP gizliliği
- **Onaydan önce sadece relay**: kalıcı ID relay-only "kapı" endpoint'inde, IP transport'u yok. Onaydan sonra geçici anahtarlı oturum endpoint'ine tek kullanımlık token ile geçilir (P2P).
- Arayüzde IP hiçbir zaman gösterilmez, sadece ID.
- **Gizli mod** (opsiyonel): her zaman relay, IP kimseye görünmez.
- Discovery'de sadece relay adresi yayınlanır, gerçek IP yayınlanmaz.
- **ID yenileme**: tek tıkla yeni kimlik.

### Dağıtım
- İmzalı güncellemeler (Tauri updater, minisign).

---

## 4. Teknoloji Seçimleri

| Katman | Seçim | Not |
|---|---|---|
| Dil | Rust | GC yok, düşük kaynak |
| Arayüz | Tauri 2 | WebView2, hafif |
| Ağ | `iroh` (QUIC) | Kontrol: bi-stream, video: kare başına uni-stream |
| Dosya aktarımı | `iroh-blobs` | BLAKE3 doğrulama, resume, klasör |
| Ekran yakalama | Windows.Graphics.Capture (`windows-capture`) | İmleç ayrı gönderilir |
| Ses | WASAPI loopback + Opus | |
| Encode (varsayılan) | CPU: x264 (AGPL sayesinde) / openh264 yedek | |
| Encode (opsiyonel) | NVENC, ileride AMF / QuickSync | Donanım algılanırsa önerilir |
| Decode | WebCodecs `VideoDecoder` | Yedek: native (Media Foundation + wgpu) |
| Rust → UI video taşıma | `tauri::ipc::Channel` (binary) | JSON/base64 yok |
| Girdi | `SendInput` + **scancode** | Türkçe Q/F, AltGr doğru çalışır |
| Serileştirme | `serde` + `postcard` | ALPN: `peerdesk/1` |

---

## 5. Performans Stratejisi

### Video
- Kare sadece ekran değişince gelir (WGC), boşta CPU ~%0.
- Dinamik FPS: sabit ekranda 5-15, hareket varsa 30-60.
- Yayın çözünürlüğü ayarlanabilir (4K → 1080p).
- Encoder: B-frame yok, düşük gecikme, CBR/VBV, periyodik intra-refresh.
- Her kare ayrı QUIC uni-stream; yeni kare gelince geciken eski stream `reset` edilir. Head-of-line blocking yok, kayıp parçalar QUIC ile kurtarılır.

### Ağ önceliği
1. Girdi (fare/klavye) ve kontrol mesajları
2. İmleç konumu
3. Ses
4. Video
5. Dosya aktarımı (kalan bant genişliği, ayarlanabilir hız limiti)

### Adaptif bitrate
RTT ve kayıp artınca bitrate düşer, gecikme artmaz.

### Hedefler

| Metrik | Hedef |
|---|---|
| Glass-to-glass gecikme | ping + 15-40 ms |
| CPU (boşta) | ~%0 |
| CPU (1080p normal kullanım) | %3-8 |
| RAM | 50-150 MB |
| Uygulama boyutu | < 15 MB |

### Bitrate referansı (H.264)

| Çözünürlük | Bitrate |
|---|---|
| 1080p60 | 15-25 Mbps |
| 1440p60 | 25-40 Mbps |
| 4K60 | 40-80 Mbps |

### Ölçüm (ilk günden)
Debug panelinde: gecikme, encode süresi/kare, CPU, RAM, Mbps, kare kaybı, P2P/relay durumu.

---

## 6. Proje Yapısı

```
PeerDesk/
  crates/
    peerdesk-proto      # mesaj tipleri, ALPN, protokol sürümü
    peerdesk-net        # iroh endpoint, bağlantı, stream öncelikleri
    peerdesk-capture    # ekran + imleç + ses yakalama
    peerdesk-codec      # Encoder/Decoder trait: x264 | openh264 | nvenc
    peerdesk-input      # SendInput, scancode, koordinat ölçekleme
    peerdesk-transfer   # iroh-blobs sarmalayıcı
    peerdesk-cli        # GUI'siz test aracı
  app/                  # Tauri uygulaması (src-tauri + web UI)
```

---

## 7. Yol Haritası

| Aşama | İçerik | Bitti kriteri |
|---|---|---|
| 0 | Workspace, CI, lisans, README, Tauri iskeleti | `cargo build` ve CI geçer |
| 1 | Iroh bağlantı + CLI: ID, ping, metin, P2P/relay bilgisi | İki şehir arası bağlantı, RTT ölçülür |
| 2 | Dosya aktarımı (iroh-blobs) + resume | 10 GB dosya kesilip devam ettirilerek aktarılır |
| 3 | Ekran yayını: WGC, encode, frame-stream, WebCodecs | 1080p60, gecikme < ping + 40 ms |
| 4 | Uzaktan kontrol: fare, scancode klavye, imleç | Türkçe klavye ve kısayollar doğru |
| 5 | Güvenlik: onay, parola, izinler, güvenilir liste, relay-önce-onay | Onaysız bağlantı reddedilir, IP sızmaz |
| 6 | Kalite: donanım encoder (Media Foundation: NVENC/AMF/QSV), adaptif bitrate, istatistikler, ses (WASAPI + Opus, datagram) | Bant düşünce gecikme artmaz |
| 7 | UI: adres defteri, sürükle-bırak, pano, çoklu monitör, logo (uygulama hazır; iki şehir kullanıcı testi bekliyor) | Kullanıcı testi |
| 8 | İleri: Windows servisi (UAC/kilit ekranı), özel relay UI, DHT, Linux/macOS | — |

---

## 8. Riskler

- **CGNAT / symmetric NAT**: relay gerekir.
- **n0 bağımlılığı**: özel relay ayarı ile çözülür.
- **Fiziksel gecikme**: ping sıfırlanamaz.
- **CPU encode sınırı**: 4K60 hareketli içerikte NVENC veya düşük çözünürlük.
- **4:2:0 renk**: metin bulanıklığı; ileride NVENC 4:4:4 (decode desteği araştırılacak).
- **UAC / güvenli masaüstü**: servis modu gerekir (Aşama 8).
- **WebView IPC bant genişliği**: Aşama 3'te ölçülecek, yetmezse native render.

---

## 9. Lisans

**AGPL-3.0-or-later.** x264 kullanımına izin verir, türev projelerin açık kalmasını sağlar.
Bağımlılıklar uyumlu: Iroh (MIT/Apache-2.0), openh264 (BSD-2), Tauri (MIT/Apache-2.0).
