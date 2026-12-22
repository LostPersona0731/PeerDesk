# PeerDesk CLI

GUI olmadan bağlantı, yayın, kontrol ve dosya aktarımı denemek için komut satırı aracı (`crates/peerdesk-cli`). Geliştirme ve ölçüm içindir; günlük kullanım için masaüstü uygulamasını kullan.

## Bağlantı testi

İki bilgisayarda:

```powershell
# 1. bilgisayar: ID'yi göster ve bağlantı bekle
cargo run -p peerdesk-cli -- listen

# 2. bilgisayar: 1. bilgisayarın ID'sine bağlan
cargo run -p peerdesk-cli -- connect <ID>
```

Bağlanınca ping süresi ve bağlantı türü (`direct P2P` veya `relay`) yazılır. Sonra yazdığın satırlar karşıya gider. Komutlar: `/ping`, `/path`, `/quit`.

## Ekran yayını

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

## Uzaktan kontrol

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
- Sınır: Windows, yönetici olarak çalışan pencerelere ve UAC / kilit ekranına girdi gönderilmesine izin vermez. Masaüstü uygulamasındaki "Tam erişim" seçeneği yönetici pencerelerini açar; UAC / kilit ekranı için servis modu ileride (Aşama 8).

## Dosya aktarımı

Bağlantı açıkken `/send <dosya veya klasör>` yaz. Karşı tarafta `/accept <n>` ile kabul edilir, dosyalar `İndirilenler\PeerDesk` klasörüne kaydedilir.

- BLAKE3 ile parça parça doğrulanır, bozuk veri diske yazılmaz.
- Bağlantı koparsa aynı dosyayı tekrar gönder: kaldığı yerden devam eder.
- Sadece teklif edilen kişi, sadece teklif edilen dosyaları çekebilir.
- `--limit-mbps 40` ile gönderme hızı sınırlanır (ekran paylaşımına yer bırakmak için).

Doğrudan göndermek için: `peerdesk connect <ID> --send <yol>`.

Diğer seçenekler: `peerdesk id --regenerate` (yeni ID), `--relay <URL>` (kendi relay sunucun), `--no-relay`. `--downloads <klasör>` (indirme yeri).

## Güvenlik seçenekleri

- `listen` her bağlantı isteğinde sorar: `y` tam izin, `v` sadece izleme, `n` ret. Verilecek izinler `--allow view,control,files,clipboard,audio` ile sınırlanır; `--yes` sormadan kabul eder (test için). `--print-input` karşı tarafın fare ve klavye olaylarını uygulamaz, sadece yazdırır: izleyenin tuşlarını bu bilgisayara dokunmadan denemek için.
- `--require-password`: önce parola, sonra onay. Tek kullanımlık parola `listen` çıktısında görünür. Kalıcı parola `peerdesk password` ile belirlenir, `peerdesk password --clear` ile silinir. Bağlanan taraf `connect <ID> --password <parola>` kullanır ya da sorulunca yazar.
- `--private`: her şey relay üzerinden (gizli mod).
- `--relay <URL>`: kendi relay sunucun. `--no-relay`: relay kullanma.
- `peerdesk id --regenerate`: yeni ID.
