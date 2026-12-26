# PeerDesk — Proje Planı ve Durum

Açık kaynaklı, P2P çalışan uzak masaüstü ve büyük dosya aktarım uygulaması.
Farklı şehirlerdeki iki kişinin düşük gecikmeyle, yüksek görüntü kalitesiyle ve uçtan uca şifreli bağlanabilmesi hedeflenir.

> Bu dosya projeyi devralan biri (insan veya yapay zekâ) için tek başına yeterli bağlam olacak şekilde tutulur. Kullanıcıya yönelik anlatım [README.md](README.md) içinde.

- Repo: `github.com/shadow-lo/PeerDesk`, dal `main`. Lisans AGPL-3.0-or-later.
- Platform: şimdilik sadece Windows 10/11 (x64).
- Logo: `logos/peerdesk-1a.svg` (uygulama ikonları buradan üretilir: `npx tauri icon src-tauri/icons/logo.svg`).

---

## 0. Mevcut durum (özet)

**Aşama 0–7 tamamlandı**, son kod commit'i: `a8aaebe` (paylaşan taraf izinleri canlı yönetir). Sıradaki iş: iki farklı şehirde iki bilgisayarla gerçek kullanıcı testi, sonra Aşama 8.

Çalışan özellikler (tek bilgisayarda iki kimlikle uçtan uca test edildi):

- ID ile bağlanma, onay penceresi, kısıtlı istek modu (sadece listedeki cihazlar), deneme sınırı, ID yenileme.
- Cihaz adları: `Hello.name` / `Accepted.name` (gizli modda uydurma bir ad, ör. `PeerDesk-7K3F`), alıcıda `clean_name` ile temizlenir. Geçmişte `remote_name` olarak saklanır.
- Onaydan önce IP sızmaz (kapı uç noktası sadece relay). "IP adresimi hiç gösterme" (`private_mode`): her şey relay üzerinden.
- Ekran yayını: WGC yakalama, H.264 (CPU openh264 veya Media Foundation donanım encoder: NVENC/AMF/QSV), WebCodecs decode. Yerelde doğrudan bağlantıda 46–48 fps ölçüldü.
- Adaptif bitrate, kare onayı (FrameAck) ile gecikme kontrolü, host istatistikleri.
- Uzaktan kontrol: fare + scancode klavye (Türkçe Q/F, AltGr), oransal koordinat, kopunca tuşlar bırakılır.
- Ses: WASAPI loopback, Opus 128 kbit/s, 10 ms paket, QUIC datagram; her pakette bir önceki paketin kopyası; uyarlanan çalma tamponu (30–120 ms) ve saat kayması düzeltmesi.
- Dosya aktarımı: iroh-blobs, BLAKE3, kaldığı yerden devam, sürükle-bırak, iki yön. Art arda gelen teklifler sırayla sorulur (sıradakiler sayıyla belirtilir, yanıttan sonra kısa bir aradan sonra açılır).
- Pano: metin, iki yön, 700 ms yoklama, bağlantıdan önceki içerik gönderilmez. Panoda başka bir şey (resim, dosya) durduktan sonra aynı metin yeniden kopyalanırsa yeniden gönderilir.
- Pano resimleri: bir tarafta kopyalanan resim (ekran görüntüsü, tarayıcıda "resmi kopyala", Paint'te seçim) kopyalanır kopyalanmaz karşı tarafın panosuna konur, orada Ctrl+V ile yapışır; iki yön. Yalnızca pano izni gerekir. En çok 20 MiB (PNG olarak) ve 40 milyon piksel; daha büyüğü gönderilmez, kopyalayan tarafta bildirim çıkar. Resmin yanında metin varsa (hesap tablosu hücreleri) metin gider; yanında dosya varsa dosya panosu geçerlidir.
- Ekran görüntüsü ve kayıt: izleyen, çubuğundaki iki düğmeyle karşı ekranın resmini (PNG, tam boyut) ya da kaydını (MP4) alır. Dosyalar Ayarlar'daki kayıt klasörüne gider (varsayılan Videolar\PeerDesk); pano değişmez. Onayla kurulan bağlantıda ikisi de paylaşan taraf izin verince olur (60 sn cevap yoksa hayır; her ekran görüntüsü ayrı sorulur, kayda izin verilmişken sorulmaz); gözetimsiz bağlantıda sorulmaz. Sorulmadan alınan ekran görüntüsünde paylaşanın çubuğunda 8 sn **Ekran görüntüsü alındı** yazar; ikisi de bağlantı geçmişine işlenir. Kayıt sürdükçe paylaşanın küçük çubuğunda **Kayıt alınıyor** yazar, tıklanınca kayıt durur. İki tarafta da ses açıksa ses de kaydedilir. Karşı taraf bu mesajları tanımayan eski bir sürümse düğmeler hemen bunu söyler, hiçbir şey sorulmaz.
- İzleyenin karşı ekranı gösteren penceresi oturum boyunca başka programların ekran görüntüsü ve kayıtlarında siyah çıkar. Paylaşan bunu Ayarlar'dan kapatabilir ("Ekranımı başka programlardan koru", varsayılan açık); oturum sürerken de geçerli olur.
- Uzaktan açma (Wake on LAN): paylaşan, Ayarlar → Güvenlik → Gözetimsiz erişim altında izin verirse o cihazlar bilgisayarı ana sayfadaki güç düğmesiyle ya da bağlanamayınca çıkan "Bilgisayarı aç" ile açar. Cihaz ayarlarına isteğe bağlı bir dış adres yazılabilir. Kendiliğinden uyanan bilgisayar 10 dakika, gözetimsiz oturum sürdükçe de oturum bitene kadar uyumaz.
- Ortak dosya panosu: bir tarafta kopyalanan ya da kesilen dosyalar öbür tarafta yapıştırılır (Gezgin'de Ctrl+C / Ctrl+X, karşıda Ctrl+V), iki yön. İçerik ancak yapıştırınca aktarılır; kesilenlerin asılları yapıştırma bitince Geri Dönüşüm Kutusu'na gider. Boş dosyalar ve boş klasörler de gider. Dosya yolu isteyen programlara da (tarayıcı, sohbet uygulaması) yapışır. Paylaşılamayan bir şey kopyalanırsa kopyalayana söylenir. Pano izni yeter, dosya izni gerekmez.
- Çoklu monitör seçimi, görüntü boyutu modları (Sığdır / Uzat / Gerçek boyut), tam ekran (F11).
- Paylaşan taraf, bağlantı süresince izinleri anında açıp kapatır (fare/klavye, dosya, pano, ses) — her zaman önde duran ayrı küçük çubuk penceresinden.
- İzleyen sadece izlerken faresi paylaşan ekranda ayrı imleç olarak çizilir; kontrol açıkken paylaşan fareyi oynatırsa uzaktan girdi 1,5 sn durur.
- Bağlantı isteği iptal edilebilir; isteyen vazgeçince onay penceresi kendiliğinden kapanır.
- Sürüm uyuşmazlığı uyarısı: sürümleri uyuşmayan iki taraf bağlanmaya çalışınca ikisinde de ana pencerede aynı sade uyarı çıkar ("…lütfen iki tarafta da en son sürümün kullanıldığından emin olun") ve yanında **Güncellemeleri kontrol et** düğmesi durur. Uyarıda karşı tarafın sürümü, kimliği ya da adı yer almaz.
- Aktarım geçmişi kalıcı (kenar çubuğu → Aktarılan dosyalar), açılışta güncelleme penceresi yenilikleri listeler.
- Cihaz geçmişi (son 5 + sabitlenenler), isimlendirme, ayarlar penceresi, NSIS kurulum dosyası.
- Bağlantı geçmişi (kenar çubuğu → Bağlantı geçmişi): her bağlantı ve istek (bağlandı, reddedildi, cevapsız kaldı, bağlanamadı); izinler, izin değişiklikleri, dosyalar (alan tarafta kaydedildiği yol) ve bitiş nedeniyle. `%LOCALAPPDATA%\PeerDesk\history.json`, süresiz, en fazla 5000 kayıt (en eskisi düşer), tek tuşla silinir.
- Gizli mod (kenar çubuğu → Gizlilik): geçici anahtar ve uydurma ad, her açılışta yenisi. Son bağlantılar ve sabitlenenler gizlenir; bağlantı geçmişi, cihaz listesi, aktarım geçmişi ve günlük yazılmaz; gözetimsiz erişim çalışmaz (herkes sorulur). Aktarım deposu ayrı klasörde (`%LOCALAPPDATA%\PeerDesk\incognito`), gizli mod kapanınca ve her açılışta silinir. Ayarlara kaydedilmez, uygulama hep kapalı başlar; bağlıyken değiştirilemez.
- Sorun giderme günlüğü (Ayarlar → Hakkında, varsayılan kapalı; kullanıcı açarsa yazılır): `%LOCALAPPDATA%\PeerDesk\logs\peerdesk.log`, 5 MB'de `peerdesk.old.log`'a döner. IP adresleri `<ip>` olarak, ID'ler ilk 8 karakteriyle yazılır. Gizli modda hiçbir şey yazılmaz; gizli moda geçiş ve çıkıştaki düğüm yeniden başlatması da yazılmaz.

Doğrulanmamış / riskli: sesin kulakla kontrolü, pano ve kontrolün iki ayrı bilgisayarda denenmesi, gerçek internet (CGNAT, iki şehir) üzerinde hole punching ve relay performansı.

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

## 2. Bağlantı mimarisi

Ağ katmanı: **Iroh 1.5** (QUIC, hole punching, Node ID = public key).

### İki uç nokta (IP gizliliği için)

1. **Kapı (doorbell)**: kalıcı kimlik anahtarı, **sadece relay** (IP transport'u yok), ALPN `peerdesk/2`. Bağlantı isteği (`Hello`), izin listesi kontrolü ve onay buradan geçer. Karşı taraf ID'yi bilse bile IP öğrenemez.
2. **Oturum (session)**: her açılışta yeni anahtar, ALPN `peerdesk-session/2`. Onaydan sonra adresi tek kullanımlık bir `SessionTicket` ile verilir, izleyen `Join` ile bağlanır. Görüntü, kontrol, ses ve dosyalar buradan, mümkünse doğrudan P2P akar. `private_mode` açıkken bu da relay-only.

Dosya aktarımı aynı oturum uç noktasında `iroh-blobs` ALPN'i ile çalışır. Alınan her aktarım kendi deposuna iner (`blobs-recv/<kök hash>`); dosyalar yazılınca depo silinir, böylece İndirilenler'deki dosya taşınsa ya da silinse de aynı içerik yeniden alınabilir. Yarıda kalan aktarımların en yeni üçü, kaldığı yerden devam edebilmek için bir hafta tutulur (yeniden başlatmadan sonra da). `blobs` deposu yalnızca kendi tekliflerimizi sunar ve her açılışta boş başlar.

### Varsayılan altyapı

- n0'ın ücretsiz public relay ve discovery sunucuları. İçeriği göremezler, sadece meta veri (IP, Node ID, zaman).
- Kendi relay: Ayarlar → Ağ → özel relay adresi (`iroh-relay`). Kod değişmez.
- Bağlantı portu: Ayarlar → Güvenlik → Ağ → Bağlantı portu (CLI: `--port`). Boşken oturum uç noktası her açılışta rastgele boş bir UDP portu alır. Sabit port (1024–65535) IPv4'te ve olabiliyorsa IPv6'da açılır; modemde yönlendirmek ya da güvenlik duvarına kural yazmak için. Port doluysa PeerDesk çevrimdışı kalır ve nedenini ana ekrandaki durum düğmesinde ve port satırının altında yazar (`PortInUse` → `node-error` olayı / `node_error` komutu). Az önce kapanan kendi düğümümüz portu bir an daha tutar, bu yüzden bağlamadan önce 2 sn beklenir. Ağ aynı anda tek kez başlatılır (`Core::starting`); yoksa art arda kaydedilen iki ayar aynı port için yarışır. Kapının portu yoktur (sadece relay); gizli modda port kullanılmaz.
- Ağ ayarları (IP gizleme, aktarıcı adresi, bağlantı portu, yükleme sınırı) düğümü yeniden başlatır. Oturum sürerken değişen ayar kaydedilir, düğüm oturum bitince yeniden başlar (`restart_due`); ayarlar sayfası bunu bir bildirimle söyler.
- n0 relay'leri yavaş (testte ~1 Mbit/s): relay üzerinden görüntü düşük kalitede akar.

### Bağlantı sırası

1. LAN / IPv6 doğrudan
2. UPnP / NAT-PMP (Iroh `portmapper`)
3. Hole punching
4. Relay

İki taraf da CGNAT / symmetric NAT arkasındaysa ve IPv6 yoksa relay zorunludur.

İzleme ekranındaki bağlantı bilgisi o an seçili yolu yazar: **yerel ağ** (doğrudan; karşının adresi özel, link-local ya da loopback, veya genel IPv6 ama bizimle aynı /64'te), **doğrudan** (internet üzerinden) ya da **röle**. Karar `Session::path()` içinde (`is_local_path`); CGNAT adresleri (100.64.0.0/10) yerel sayılmaz.

---

## 3. Protokol (`crates/peerdesk-proto`)

- Serileştirme: `serde` + `postcard`. Kontrol mesajları uzunluk önekli çerçevelerle bi-stream üzerinde.
- `PROTOCOL_VERSION = 9` (v9: parola yerine `Hello.name`, `Accepted.name`, `RejectReason::NotAllowed`; v8: `ViewerPointer`, `HostBusy`; v7: ses datagramı `[önceki uzunluk u16][önceki opus][şimdiki opus]`). Sürüm uyuşmazsa bağlantı `incompatible` ile reddedilir; protokol değişince **iki tarafa da yeni sürüm kurulmalı**. 0.9.1: sona eklenen `ReverseRequest`/`ReverseAnswer` sürümü yükseltmez; host onları yalnızca `Hello.app_version` 0.9.1+ ise gönderir (`can_reverse`). 0.9.2: aynı yolla sona eklenen `Cursor(CursorShape)` (`knows_cursor`): izleyen kontrol ederken imleci oradaki şekli alır; programların kendi özel imleçleri ok görünür. `Settings::share_monitor` seçiliyse host yalnızca o monitörü yakalar ve izleyene yalnızca onu bildirir (`CaptureConfig::only`); takılı değilse `stop_reason::MONITOR_AWAY` gider, takılınca görüntü döner. Yine 0.9.2: `InputBlocked(Option<BlockedBy>)` izleyene tuşlarının neden işlemediğini söyler (önde yönetici penceresi ya da PeerDesk'in kendi penceresi; `input_blocked`, yarım saniyede bir bakılır, iki kez üst üste görülünce gider). Çubuğa fareyle tıklanınca odak önceki pencereye döner (`give_focus_back`), yoksa uzaktan gelen tuşlar atılmaya devam ederdi.
- `Permissions { view, control, file_transfer, clipboard, audio }`. Verilen izin = paylaşanın seçtiği ∩ izleyenin istediği (`peerdesk_net::intersect`).
- Önemli `ControlMessage` grupları:
  - El sıkışma: `Hello`, `Accepted`, `Join`, `Joined`, `Rejected`, `Ping/Pong`.
  - Ekran: `StartScreen(ScreenRequest)`, `StopScreen`, `ScreenStarted(ScreenInfo)`, `ScreenStopped`, `RequestKeyframe`, `FrameAck`, `HostStats`.
  - Girdi: `Input(InputEvent)` (fare hareketi oransal 0..1, düğme, tekerlek, scancode tuş, `ReleaseAll`).
  - Dosya: `FileOffer`, `FileAccept`, `FileCancel`, `FileDone`.
  - Dosya panosu (protokol sürümünü yükseltmez, sona eklendi): `ClipboardFiles { seq, cut, files }` (kopyalananların adı ve boyutu; boş liste duyuruyu geri alır, yalnızca son `seq` geçerlidir), `ClipboardFetch { seq }` (karşıda yapıştırıldı, teklif iste), `ClipboardOffer { seq, offer }` (sıradan bir `FileOffer` ya da gönderilemiyorsa `None`; kabul, iptal ve bitiş bilinen dosya mesajlarıyla), `ClipboardPasted { seq }` (kesilen yapıştırıldı). Bir duyuru en çok 500 dosya ve 48 KiB (`MAX_CLIP_FILES`, `MAX_CLIP_MESSAGE`). `/` ile biten ad boş bir klasördür (boyutu 0): teklifte yer almaz, yapıştıran taraf kendisi oluşturur. Bunu yalnızca bilen tarafa göndeririz (`FEATURES` 2, `knows_empty_folders`; izleyen bunu selamdaki `cut` işaretinden öğrenir, `Active::folders_clip`), eski bir sürüm duyurunun tamamını geri çevirirdi.
  - Bu dört mesaj yalnızca tanıyan tarafa gider. Sürüm numarası bunu söyleyemez (yayımdan önceki derleme son sürümün numarasını taşır, arada çıkan bir sürüm de buraya yazılan numarayı alırdı); bu yüzden `Hello.app_version` sürümün ardından dördüncü sayı olarak derlemenin bildiklerini taşır (`peerdesk_proto::FEATURES`, `hello_version`, `features`; örn. `0.9.3.1`, eski sürümler ilk üç sayıyı okur). Paylaşan taraf, bilen izleyene bağlantı başında boş bir `ClipboardFiles` ile selam verir; izleyen karşı tarafın sürümünü görmediği için bu selamı almadan duyuru göndermez (`Active::files_clip`). Yeni bir mesaj türü eklerken, karşı tarafın onu bildiğinden emin olmak gerekiyorsa `FEATURES` artırılır.
  - Pano resmi (sürümü yükseltmez, sona eklendi; duyuru yalnızca dosya panosu mesajlarını tanıyan tarafa gider, `Active::files_clip`): `ClipboardImage { seq, width, height, len }` (bir resim kopyalandı; yalnızca son `seq` geçerlidir). Baytlar kontrol akışından değil **yan akıştan** istenir: alan taraf çift yönlü bir QUIC akışı açar, `SideRequest::ClipboardImage { seq }` yazar (en çok 64 bayt, `MAX_SIDE_REQUEST`) ve yanıt olarak PNG baytlarını sonuna kadar okur (`Session::request` / `accept_request`; verilmeyen istek sıfırlanır). Yan akışın önceliği videodan düşüktür. Sınırlar: `MAX_CLIP_IMAGE` 20 MiB, `MAX_CLIP_IMAGE_PIXELS` 40 milyon, `MAX_CLIP_IMAGE_SIDE` 16 384. Tel biçimi "yapıştırınca getir" düzenine de elverişlidir; bugün duyuru gelir gelmez istenir.
  - Uzaktan açma (sürümü yükseltmez, sona eklendi; yalnızca dosya panosu mesajlarını tanıyan tarafa gider): `WakeInfo { macs }` (H→V).
  - Kayıt (sürümü yükseltmez, sona eklendi; `FEATURES` 3, yalnızca bunları bilen tarafa gider: `knows_recording`, `Active::knows_recording`): `RecordingRequest { id }` (izleyen sorar), `RecordingAnswer { id, allowed }` (paylaşan; evetten sonra gelen hayır izni geri alır), `RecordingStopped { id }` (kayıt bitti ya da istekten vazgeçildi). Ekran görüntüsü için `ScreenshotRequest { id }`, `ScreenshotAnswer { id, allowed }` (evet tek resim içindir), `ScreenshotDropped { id }`. `ProtectView(bool)` (paylaşan; bağlantı başında ve taraflar değişince): izleyenin penceresi başka programlara siyah mı çıksın; haber gelene kadar siyahtır. Paylaşan taraf izleyenin bunları bildiğini sürümünden okur; izleyen, paylaşanın bildiğini ilk `ProtectView` ile öğrenir ve o gelmeden hiçbir şey sormaz ("karşı sürüm bunu henüz yapamıyor" der). 0.9.4 gibi bunları bilmeyen bir sürüm mesajları atlar; yanıtsız kalan istekten izleyen 70 sn sonra vazgeçer ve hiçbir şey kaydetmez.
  - Diğer: `Clipboard(String)`, `Text(String)`, `PermissionsChanged(Permissions)` (v6: paylaşan izinleri oturum içinde değiştirir; `view` hep açık kalır, istenenden fazlası verilemez).
  - İmleç: `ViewerPointer { x, y, visible }` (izleyen kontrolsüzken farenin oransal yeri, ~kare başına bir), `HostBusy(bool)` (paylaşan fareyi kullanıyor, uzaktan girdi bekliyor).
- Tanınmayan kontrol mesajı oturumu bitirmez, atlanır (`Session::recv`). 0.9.3 ve öncesi bitiriyordu; bu yüzden yeni mesajlar yalnızca tanıyan tarafa gönderilir. El sıkışma mesajları katı kalır. Yeni mesajlar `ControlMessage`'ın **sonuna** eklenir (postcard sıra numarasıyla kodlar; `clipboard_messages_come_last` testi).
- Video: her kare ayrı QUIC uni-stream (head-of-line blocking yok). Ses: QUIC datagram.

---

## 4. Güvenlik

- QUIC + TLS 1.3, uçtan uca. Anahtarlar sadece iki uçta.
- Kimlik anahtarı Windows'ta **DPAPI** ile şifreli (`%APPDATA%\PeerDesk\identity.key`).
- **Onay penceresi** her bağlantıda zorunlu. Ekran görme her zaman verilir; fare/klavye, dosya, pano, ses ayrı ayrı seçilir.
- **Paylaşan taraf her şeyi yönetir**: izinler bağlantı süresince küçük çubuktan değiştirilir ve hemen uygulanır. Kontrol kapanınca injector bırakılır (basılı tuşlar serbest kalır), ses paketleri gönderilmez, pano eşitlemesi durur, dosya teklifleri reddedilir. İzleyen taraf izin değiştiremez, sadece durumu görür.
- **PeerDesk penceresi korunur**: paylaşan tarafta oturum boyunca `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` ile pencere görüntüden çıkarılır. `peerdesk-input` Injector, bu sürecin penceresi üzerindeki tıklama/tekerleği, odak ondayken tuşları ve basılı düğmeyle pencereye sürüklemeyi (dosya bırakıp dışarı gönderme) atar. İstisna: tam erişim (aşağıda).
- **Tam erişim** (0.9.3, `Settings::full_access`, Ayarlar > Güvenlik, varsayılan kapalı; `admin.rs`): iki kademelidir (`Settings::full_access_for`): bu seçenek açık **ve** cihazın düzenleme penceresindeki kendi "Tam erişim" tiki (`Device::full_access`) açık olmalı; gözetimsiz erişimle ilgisi yoktur, onayla bağlanan cihaz da alır. Gizli moddayken hiç kimse almaz. İzleyen o zaman PeerDesk'in pencerelerini görür ve kullanır (`Active::full_access`: imleç penceresi dışındakiler yakalamadan çıkarılmaz, `Injector::set_reach_own_windows`), yönetici olarak çalışan pencerelere de girdi gönderebilir. 0.8.2'deki "gözetimsiz cihazlar PeerDesk'i görsün" ayarının yerini alır (0.9.0'da geri alınmıştı); oradaki onaysız erişim verme kilidi yok: tam erişimi olan izleyen ayarları değiştirebilir. Protokol değişmedi. Tam erişimi olan cihaz onay isterse istek penceresi bunu yazar.
  - **Yönetici pencereleri:** PeerDesk normal yetkiyle kalır (yönetici olsa sürükle-bırak çalışmaz, her açılışta UAC sorar). Açarken bir kez UAC sorulur: programın kopyası `Program Files\PeerDesk Admin` içine konur, onu en yüksek yetkiyle ve sormadan başlatan bir zamanlanmış görev yazılır. Oturum açılınca uygulama adlandırılmış boru açar ve görevi başlatır; `peerdesk_input::set_relay` girdiyi yardımcıya aktarır, yardımcı yerel fare/klavye kullanımını geri bildirir (yönetici penceresi öndeyken bizim kancalarımız bir şey görmez). İki taraf birbirinin exe yolunu denetler. Boru kapanınca yardımcı çıkar.
  - Oturum sürerken açılamaz; kapatmak ya da cihazın tikini kaldırmak anında geri alır (`Core::check_full_access`). Kapatırken yardımcıyı silmek için UAC sorulur (bağlantı varken sorulmaz, dosyalar kalır). Kaldırma programı da siler. Yönetici olmayan Windows hesabında yalnız PeerDesk pencereleri açılır.
  - Güncelleme yardımcıyı değiştirmez: uygulama ile yardımcı arasındaki biçim değişirse `admin.rs` içindeki `FORMAT` artırılır, seçenek yeniden açılmalıdır.
  - Bilinen bedel: aynı kullanıcıyla çalışan kötü niyetli bir program, seçenek açıkken görevi kullanıp yönetici pencerelerine girdi göndermeyi deneyebilir. Bu yüzden varsayılan kapalı.
- **İmleç**: izleyen kontrol ederken WGC imleç çizmez (iki imleç görünmesin); izin değişince yakalama aynı kare yuvasına yeniden başlatılır (`Capturer::restart`). İzleyen kontrolsüzken onun faresi paylaşan tarafta `pointer` penceresiyle çizilir (tıklama geçirir, yakalamadan hariç).
- **Paylaşanın önceliği**: `peerdesk_input::LocalInputWatch` (WH_MOUSE_LL ve WH_KEYBOARD_LL kancaları, `INJECTED` olmayan olaylar) paylaşanın fare ve klavye kullanımını izler; kullanırken `Injector` uzaktan girdiyi atar (sadece bırakmalar geçer), izleyene `HostBusy` gider. İzleyen 4 sn sonra hareketle, 2 sn sonra tıklama ya da yeni basılan tuşla geri alır (`LOCAL_PRIORITY`, `TAKE_BACK`; 0.9.2'de 2,5 ve 0,8 sn idi, kısa duraklamada kontrol geri kaçıyordu). Basılı tutulan tuşun tekrarı sayılmaz.
- **İzleme penceresi ayrı** (0.9.3): karşı ekran, çubuğu ve sohbeti `screen` penceresinde açılır (`Core::open_view`, `screen.html` / `screen.ts`); ana pencere arkada olduğu gibi kalır. Pencere oturumla açılıp kapanır, kapatmak bağlantıyı keser; ana pencereyi tepsiye kapatmak kesmez. Geç açıldığı için kaçırdıklarını `session_info`, `view_state` ve `chat_log` ile alır. Dosya listesini ana pencere tutar, bu bağlantınınkileri `transfers` olayıyla yollar. Dosya ve yer değiştirme soruları ana pencerede sorulur, cevaptan sonra izleme penceresi geri öne gelir. Ortak kod: `common.ts`, `transfers.ts`.
- **İzleyenin girdisi yalnız izleme penceresi kullanımdayken gider** (0.9.3, `Core::send_input` → `peerdesk_input::window_takes_input`): pencere önde değilse, küçültülmüşse, tamamen örtülüyse ya da başka bir program (oyun) fareyi başka yerde tutuyorsa fare, tekerlek ve tuş gönderilmez, basılı olanlar bırakılır; klavye bizde kaldıysa kullanılan pencereye verilir.
- Paylaşanın bütün PeerDesk pencereleri (ana, `hostbar`, `pointer`) oturum boyunca yakalamadan hariçtir.
- **Duvar kağıdı** (`wallpaper.rs`, ayar `hide_wallpaper`, varsayılan kapalı): ekran paylaşılan oturum boyunca masaüstü resmi gizlenir. Yalnızca Windows'un bu oturum için bellekte tuttuğu değer değişir (`SPI_SETDESKWALLPAPER`, `SPIF_UPDATEINIFILE` yok); kayıtlı ayar hiç yazılmaz, oturum kapatılıp açılınca resim her durumda geri gelir. Gizliyken `%LOCALAPPDATA%\PeerDesk\wallpaper.json` resmi hatırlar; PeerDesk çökerse bir sonraki açılışta geri koyulur. Bu dosyanın yeri Windows kullanıcısına bağlıdır (`SHGetKnownFolderPath`), `LOCALAPPDATA` değişkenine değil: resim oturumundur, kendi profiliyle çalışan bir test kopyasının bıraktığını da sıradaki PeerDesk geri koyar. Çıkış (tepsi, pencereyi kapatma) resim geri gelene kadar en çok birkaç saniye bekler. Hemen geri konamayan resim (kapalı ağ paylaşımı, çevrimdışı OneDrive dosyası) 10 dakika boyunca yeniden denenir; olmazsa bir sonraki açılışta. Slayt gösterisinde resim yerine arka plan kapatılıp açılır (`IDesktopWallpaper::Enable`): slayt gösterisi ayarları korunur, ama bu kayıtlı ayardır, işaret dosyası (`switched_off`) çökmede geri açmayı sağlar. Spotlight ve ekran başına ayrı resimde dokunulmaz. Oturum ortasında Windows resmi kendisi geri koyarsa (Explorer yeniden başladı, başka sanal masaüstü) yeniden gizlenir; kişi yeni bir arka plan seçerse onunki kalır.
- **Gözetimsiz erişim** (0.6.0): `Settings.unattended` ana anahtarı açıksa ve `Device.unattended = Some(izinler)` ise istek onay penceresine gitmeden kabul edilir; verilen izin `intersect(izinler, istenen)`. Kimlik doğrulama iroh anahtarıyla (ID = açık anahtar), parola yok, protokol değişmedi. İzin verilen cihaz sabitlenir (geçmişten düşmez); listeden silinince izin de gider. Bağlantı açılınca `unattended-session` olayı ile bildirim çıkar, host çubuğu her zamanki gibi açılır.
- **Kısıtlı istek modu** (onaydan önce, isteğe bağlı): sadece `devices` listesindeki ID'ler onay penceresine ulaşır, diğerleri `NotAllowed` ile otomatik reddedilir. Liste değişince (bağlantı, silme, ekleme) izin listesi güncellenir. Parola 0.4.0'da kaldırıldı.
- **ID yenileme**: `identity::regenerate`, düğüm yeniden başlar; eski anahtar silindiği için eski ID'ye hiçbir yoldan ulaşılamaz.
- **Deneme sınırı**: aynı ID dakikada 5 istek; listede olmayan cihazlar hep birlikte dakikada 30. `devices` listesindeki cihazlar ortak sınıra sayılmaz, yabancılar onları kilitleyemez (`Security::set_known`).
- **Bekleyen istekler**: onay penceresi istekleri birer birer sorar; ikinci istek açık pencerenin üstüne yazmaz, sırada bekler. Listede olmayan cihazlardan en çok 8 istek bekler (`MAX_WAITING_STRANGERS`), bir cihazın yeni isteği eskisinin yerini alır, cevaplanmayan istek isteyenin bekleme süresinden 5 sn sonra düşer (`APPROVAL_TIMEOUT` + 5 sn, geçmişe cevapsız olarak yazılır). Oturum başlayınca bekleyen diğer istekler reddedilir.
- **Dosya teklifleri**: en çok 16 teklif bekler (`MAX_WAITING_OFFERS`). Boş, toplamı tutmayan, bekleyen bir id'yi yineleyen ya da kaydedilmeyecek bir ad taşıyan teklif sorulmadan reddedilir (`check_offer`). Adlarda gizli yön ve sıfır genişlik işaretleri, 255 UTF-16 biriminden uzun parça, 32'den derin yol ve 1024 karakterden uzun ad kabul edilmez (`sanitize_relative`). İndirme teklif edilen boyutu aşınca kesilir (`Transfer::download_limit`); gelen dosyaların adları ve boyutları teklifle birebir aynı değilse hiçbir şey yazılmaz (`check_offered`); dosya izni indirme sırasında kapatıldıysa da yazılmaz.
- **Ortak dosya panosu** (`filesclip.rs`, `crates/peerdesk-clipboard`): `clipboard` izni yeter (kullanıcı kararı, 25 Aralık 2026: kopyala/yapıştır için ayrı bir dosya seçeneği olmaz); `file_transfer` yalnızca doğrudan dosya göndermeyi açar. Yapıştırma aktarımları bu yüzden pano iznine bağlıdır (`Active::pasting`, `may_transfer`). İzin kapanınca ya da oturum bitince duyurular unutulur, karşı tarafın panodaki dosyaları kaldırılır, bekleyen yapıştırma başarısız olur. Gelen duyuru panoya konmadan denetlenir (`check_announcement`: en çok 500 dosya, kaydedilebilir adlar, büyük-küçük harf farkıyla aynı ad yok, bir dosyayla bir klasör aynı adı taşımaz). Yapıştırınca gelen teklif sıradan teklifin denetiminden geçer ve duyurulan listeyle birebir aynı olmalıdır; sorulmadan kabul edilir (yapıştıran zaten istedi) ve İndirilenler'e değil geçici `paste` klasörüne iner (oturum bitince ve açılışta silinir). Kendi duyurumuz yalnızca dosyalar panomuzda durdukça geçerlidir: pano değişince geri alınır. Bir duyuru için en çok 3 kez teklif hazırlanır; karşı tarafın duyurularından yalnızca sonuncusu, en sık 250 ms'de bir panoya işlenir. Karşı taraf başka bir şey kopyalarsa içeriği istenmiş bir yapıştırma sürer (`OfferShared::retire`), yalnızca izin kapanınca ya da oturum bitince kesilir (`cancel`); geçici klasörü, o dosyaları kullanan son yapıştırma bitince silinir (`Events::released`). Panoya sanal dosyaların yanında dosya yolları (`CF_HDROP`) da konur, çünkü tarayıcılar ve birçok program yalnızca yolu olan dosyayı alır. Yol istenince dosyalar iner; soran program en çok 20 saniye bekler, yetişmezse kişiye yeniden yapıştırması söylenir. Yol verilmeyenler (`OfferShared::paths`, `asked_without_need`): Gezgin (sanal dosyayı alır, yolu beklerken donardı), Mouse without Borders ve pano değiştikten sonraki ilk 700 ms içinde soranlar (panoyu izleyen programlar; her kopyada boşuna indirme başlatırlardı). Yolu verilen klasör sonraki açılışa kadar durur (`HANDED_OUT`): program dosyayı sonradan okuyabilir. Kendi koyduğumuz dosyalar `PeerDesk Files From Peer` biçimiyle işaretlidir, yerel kopya sanılmaz. Kaydedilemeyecek ya da panoya sığmayan (259 karakteri aşan yol) tek bir ad bile varsa kopyalananların hiçbiri paylaşılmaz ve kopyalayana hangi dosya olduğu söylenir (`refused_name`); önceki duyuru da geri alınır. Kopyalanan dosyaların adları ve boyutları, yapıştırılmasa da karşıya gider (metin panosundaki gibi).
- **Kes ve yapıştır**: asıllar, karşı taraf "yapıştırdım" (`ClipboardPasted`) deyince Geri Dönüşüm Kutusu'na taşınır ve kesen tarafa bildirilir. Bu, karşı tarafın sözüyle yapılan bir silme olduğu için koşullar dardır (`may_recycle`): elimizdeki güncel duyuru, bir kesme, karşı taraf teklifi kabul edip bitirdi (yalnız boş klasörlerde teklif yoktur), bir kez. Taşımadan hemen önce asıllar yeniden listelenir (`still_exactly`): sonradan eklenen, boyutu değişen ya da hiç aktarılmayan bir şey (bağlantı gibi) varsa hepsi yerinde kalır. Hiçbir şey kalıcı silinmez (`peerdesk_clipboard::recycle`): Windows'a "kutuya koy ya da bırak" denemiyor, kutuya sığmayan dosyayı sormadan yok ediyor (8 TiB'lik seyrek dosyayla denendi; ilerleme dinleyicisine gelen bayrak da bunu göstermiyor). Bu yüzden her dosyaya önce yanındaki gizli bir klasörde ikinci bir ad (sabit bağlantı) verilir; kabuk dosyayı kutuya taşımak yerine yok ettiyse dosya yerine geri bağlanır. Sabit yerel sürücüde olmayan, içinde bağlantı ya da kavşak bulunan, 2000'den çok dosyalı ya da sabit bağlantı yapılamayan öğeye hiç dokunulmaz; asıllar yerinde kalır ve kişiye söylenir. Sınırı: yalan söyleyen bir karşı taraf, dosyaları saklamadan da asılları Geri Dönüşüm Kutusu'na yollatabilir; geri alınabilir ve yalnızca iki izni de verdiğin biriyle bağlıyken kesme yaptığında olur.
- **Pano resimleri** (`imageclip.rs`, `crates/peerdesk-clipboard`): yalnızca `clipboard` izni açıkken çalışır; izin kapanınca ya da oturum bitince bekleyen resim unutulur, süren indirme ve yanıtlar kesilir. Karşıya yalnızca pikseller gider: başka bir programın panoya koyduğu PNG olduğu gibi aktarılmaz, çözülüp kendi kodlayıcımızla yeniden kodlanır (dosyanın taşıyabileceği not, tarih, konum gibi ek bilgiler gitmez). Gelen resim güvenilmez sayılır: duyurudaki boyutlar ve uzunluk indirmeden önce, PNG başlığındaki boyutlar çözmeden önce denetlenir; gelen uzunluk ve çözülen boyutlar duyuruyla birebir aynı olmalıdır. Karşı tarafın baytları başka programlara hiç ulaşmaz: panoya yalnızca kendi yeniden kodladığımız PNG ve piksel verisi (`CF_DIBV5`) konur. Aynı anda tek resim çözülür ve karşı tarafın duyurularından yalnızca sonuncusu işlenir (duyuru yağdıran taraf belleği dolduramaz); kopyalanan resimlerden de yalnızca sonuncusu kodlanmayı bekler. Kopyalanan resim kodlanmadan önce 100 ms bekler (`SETTLE`): birçok program resmi panoya iki adımda koyar (önce söz, sonra veri) ve bu iki ayrı kopyalama gibi görünür; bekleme sırasında gelen ikincisi ilkinin yerini alır, tek resim gider. "Çok büyük" bildirimi de aynı nedenle 3 saniyede en çok bir kez çıkar (`NOTICE_GAP`). Kendi resmimiz için aynı anda en çok 2 istek yanıtlanır; yalnızca son duyurduğumuz resim, o da panomuzda durdukça verilir. Karşıdan gelen metin ya da dosya duyurusu, yolda olan resimden yenidir: indirme bırakılır; bu tarafta yeni bir şey kopyalanınca da öyle.
- **Uzaktan açma** (Wake on LAN, `peerdesk-net/src/wake.rs`, paylaşan tarafta `allow_wake`, varsayılan kapalı): ağ kartlarının MAC adresleri yalnızca gözetimsiz erişimi olan cihaza, oturum içinden `WakeInfo { macs }` ile gider. Ayar kapanınca ya da erişim alınınca boş liste gider ve izleyen unutur; bu, dürüst bir PeerDesk için geçerlidir. O sırada bağlı değilse bir sonraki bağlantıda öğrenir. İzleyen adresleri `%APPDATA%\PeerDesk\wake.dat` içinde DPAPI ile şifreli tutar; arayüze hiç gitmez (`wakeable` yalnızca ID verir). Uyandırma sinyalinin kendisi MAC'i açık taşımak zorundadır: gönderildiği ağda görülebilir. Bu yüzden yayın (UDP 9) yalnızca Windows'ta "Özel" olarak işaretli ağlara, o ağın kendi yayın adresine gider (`lan::private_interfaces`); kafe ya da otel ağında hiçbir şey yayınlanmaz. Kullanıcı bir dış adres yazdıysa sinyal her ağdan oraya da gider. Uyanıp uyanmadığı bilinemez; tam kapalıdan açılan bilgisayarda PeerDesk ancak Windows oturumu açılınca başlar. İnternetten açmak için statik adres ya da alan adı ve modemde UDP yönlendirmesi gerekir. Gerçekten uyuyan bir bilgisayarda denenmedi. Uyanan bilgisayarı Windows yaklaşık 2 dakikada geri uyutur; bu yüzden izin verilmiş bir cihaz varken uyanınca güç isteği tutulur (`awake.rs`), başına biri gelince bırakılır. Uyanmayı engelleyen bir ayar varsa ayarlar sayfası söyler (`wake::problem`): yalnızca Wi-Fi, ağ kartında sinyalle uyanma kapalı ya da bilgisayar Modern Bekleme (S0) kullanıyor ve kartın `*ModernStandbyWoLMagicPacket` ayarı açık değil (Windows'ta varsayılanı kapalıdır). BIOS ve modem sorulamaz.
- **Kayıt** (`recorder.rs`, `peerdesk-codec/src/mp4.rs`): izni paylaşan taraf verir; oturumun gözetimsiz olup olmadığına da o karar verir. Evet gelmeden dosya açılmaz. Hayırdan sonraki 5 sn içindeki istek sorulmadan reddedilir. Soru ana pencerede çıkar, odak **Reddet** düğmesindedir; uzaktan gelen girdi kendi pencerelerimize işlemediği için izleyen kendine izin veremez. Bunun tek istisnası tam erişim verilmiş cihazdır: o, PeerDesk'in pencerelerini de kullanabilir (tam erişimin anlamı budur), yani soruyu kendisi de cevaplayabilir. Sınırı: izin, dürüst bir PeerDesk içindir; ekranı gören biri değiştirilmiş bir programla, telefon kamerasıyla ya da görüntü yakalama kartıyla yine kaydedebilir. Sıradan programlara karşı izleyenin izleme penceresi (`VIEW_WINDOW`) oturum boyunca yakalamaya kapalıdır (`SetWindowDisplayAffinity`, `WDA_MONITOR`: siyah pencere; pencere açılır açılmaz, paylaşan başka türlü söyleyene kadar); bunun bedeli, izleyenin o pencereyi başka bir toplantı ya da uzak masaüstü programında da gösterememesidir. Bu yüzden ayarı vardır (`protect_view`), ama yalnızca paylaşan tarafta: izleyen kendi kapatabilseydi koruma olmazdı. Eski sürümdeki bir paylaşan bu haberi hiç göndermez, pencere siyah kalır. Aynı anda tek soru sorulur. Resim, evet geldiği anda alınır; evet gelmeden `save_screenshot` hiçbir şey yazmaz. Art arda gelen ekran görüntüleri geçmişte tek satırdır. Görüntü yeniden kodlanmaz (gelen H.264 olduğu gibi yazılır), ses AAC'ye çevrilir. Ses ve görüntü karşının yakalama saatine göre yerleşir; saat 3 sn'den çok saparsa varış zamanı esas alınır. Görüntü boyutu değişince yeni dosya başlar. Dosya ancak kapanınca oynatılabilir: oturum bitince ve programdan çıkarken kapatılır, program çökerse o kayıt kaybolur. Düğmeler izleme penceresindedir (`screen.html`, `screen.ts`); soru ve ayarlar ana penceredir.
- **Sürüm uyarısı**: uyuşmayan istek ancak onay penceresine düşecek idiyse bildirilir (izin listesi ve hız sınırı denetimini geçiyorsa). "Yalnızca tanıdık cihazlar" açıkken tanınmayan cihazın isteği ve sel halindeki istekler ekranda hiçbir şey göstermez. Uyarı dakikada en çok bir kez çıkar, oturum sürerken çıkmaz.
- **Metin panosu**: yoklama ile karşıdan gelen metnin panoya konması aynı kapıdan geçer (`text_gate`), birbirinin arasına giremez: gelen metin geri gönderilmez, eski metin yeni sanılmaz. Okunabilen ilk yoklama başlangıç noktasıdır ve hiç gönderilmez; pano okunamadıysa (başka program tutuyor) hiçbir şey değişmez.
- **Gözetimsiz oturumda dosya teklifi**: oturum gözetimsiz erişimle başladıysa paylaşan taraftaki dosya teklifleri sorulmadan kabul edilir (başında kimse yok; cihaza dosya izni verilmiş olmalı, teklif aynı denetimlerden geçer). Bekleyenlerle birlikte diskte 5 GiB'den az yer bırakacak teklif reddedilir (`KEEP_FREE`). Sıradan oturumda hep sorulur.
- **Akış**: gönderilmemiş karelerin onayı yok sayılır, istenen bit hızı en çok 100 Mbit/sn'dir, izleyenin anahtar kare isteği en sık 500 ms'de bir karşılanır (istek düşmez, bekler).
- **Taraf değiştirme**: izinler oturumda durur ve oturum taraf değişince sürer; bu yüzden izinler yalnızca hâlâ süren taraf için, yuva kilidi altında değişir (`Core::set_granted`), biten taraf hiçbir izin okumaz (`Active::granted`). Soru ilk saniyede “evet” kabul etmez, basılı tutulan tuş hiç sayılmaz, fare ve klavye kapalı gelir; yanıtsız istek 60 sn sonra “hayır” sayılır, iki “hayır”dan sonra yenisi sorulmaz (`REVERSE_DECLINES`, `REVERSE_WAIT`, `REVERSE_GAP`).
- **Yerel ağ keşfi**: yalnızca Windows'ta “Özel” olarak işaretli ağlarda dinler ve duyurur (`lan::private_interfaces`); öyle bir ağ yokken port bile açılmaz. İnternete yalnızca başka türlü bir ağdan bağlıyken ana sayfa nedenini söyler ve Windows'un ağ ayarını açar (`Networks::only_others`, `lan-blocked`). Duyuru çok noktaya yayın grubuna ve o ağın kendi yayın adresine gider, 255.255.255.255'e gitmez. Gelen paket ancak dinlenen ağlardan birindense okunur; iki duyuru arasında en çok 256 pakete bakılır (`MAX_PACKETS`), bir adres listede en çok 4 yer tutar (`MAX_PER_ADDRESS`). Liste sayfaya saniyede en çok bir kez gider; ad sorusu yanıtlanmadan duyuru yapılmaz. Duyuruda saat yok: eski bir duyuru aynı ağda yinelenebilir, bu yalnızca cihazı “burada” gösterir, bağlantı yine anahtarın sahibine gider.
- **IP hiçbir zaman arayüzde gösterilmez**, her yerde sadece ID görünür (kesin kural).
- Güvenilir ID listesi yok (karar: herkes her seferinde onaylanır).

---

## 5. Teknoloji seçimleri

| Katman | Seçim | Not |
|---|---|---|
| Dil | Rust 2024, MSRV 1.91 | GC yok, düşük kaynak |
| Arayüz | Tauri 2.12 + WebView2, TypeScript + Vite (framework yok) | MSRV 1.91 yüzünden tauri 2.13'e geçilemiyor; npm `@tauri-apps/api` `~2.12.0`'a sabit |
| Ağ | `iroh` 1.5 | Kontrol: bi-stream, video: kare başına uni-stream, ses: datagram |
| Dosya aktarımı | `iroh-blobs` 0.105 | BLAKE3, resume, klasör |
| Ekran yakalama | Windows.Graphics.Capture | Sadece ekran değişince kare; tek "son kare" yuvası |
| Encode (CPU) | `openh264` | Varsayılan |
| Encode (GPU) | Media Foundation donanım MFT (NVENC / AMF / QSV) | Ayarlardan; yoksa CPU'ya düşer |
| Decode | WebCodecs `VideoDecoder` (`avc1.640034`, Annex B) | |
| Rust → UI video | `tauri::ipc::Channel`, ham ikili | Çerçeve: `[key u8][w u32][h u32][captured_us u64][annexb]` |
| Ses | WASAPI loopback + Opus (`unsafe-libopus`) | Çalma Rust tarafında, WebView'de değil |
| Girdi | `SendInput` + scancode | Türkçe Q/F, AltGr doğru |
| Pano | `arboard` | Sadece metin, 60 KB üstü gönderilmez |
| Dosya panosu | `windows` (OLE `IDataObject`, `IFileOperation`) | Sanal dosyalar ve isteyene dosya yolu: içerik yapıştırınca gelir |
| Pano resmi | `png`, `windows` (GDI; pano biçimleri `PNG` ve `CF_DIBV5`) | 20 MiB / 40 MP üstü gönderilmez |
| Kayıt | Media Foundation `IMFSinkWriter` (MP4) | Video olduğu gibi; AAC kodlayıcısı yoksa (Windows N) sessiz |

---

## 6. Proje yapısı

```
PeerDesk/
  crates/
    peerdesk-proto      # mesaj tipleri, ALPN'ler, protokol sürümü, Permissions
    peerdesk-net        # Node (kapı + oturum uç noktaları), Session, kimlik/DPAPI, kısıtlı mod, deneme sınırı
    peerdesk-capture    # WGC ekran yakalama
    peerdesk-codec      # H.264 encoder: openh264 (h264.rs), Media Foundation (mf.rs), ölçekleme
    peerdesk-audio      # WASAPI loopback yakalama/çalma, Opus
    peerdesk-input      # SendInput, scancode eşleme, Injector (Drop'ta release_all)
    peerdesk-transfer   # iroh-blobs sarmalayıcı, hız limiti, dosya adları
    peerdesk-clipboard  # panodaki dosyalar: kopyalananı izler, karşı tarafınkileri sanal dosya olarak sunar, Geri Dönüşüm Kutusu; panodaki resimler (okuma, PNG, yazma)
    peerdesk-stream     # yayın: host.rs (yakala+encode+gönder), viewer.rs, audio.rs, rate.rs (adaptif bitrate)
    peerdesk-cli        # GUI'siz test aracı: `peerdesk listen | connect | id` (`--name` ile cihaz adı)
  app/
    index.html          # tüm arayüz iskeleti (kenar çubuğu, ana sayfa, paylaşım sayfası, diyaloglar)
    screen.html         # izleme penceresi: karşı ekran, çubuğu, sohbet
    src/main.ts         # arayüz mantığı, olay dinleyicileri
    src/viewer.ts       # WebCodecs decode, fare/klavye yakalama, görüntü boyutu modları
    src/history.ts      # bağlantı geçmişi penceresi
    src/icons.ts        # satır içi SVG ikonlar
    src/style.css       # koyu tema
    src-tauri/src/core.rs      # Core: düğüm, oturum, olaylar, ekran/ses/pano/dosya işleri
    src-tauri/src/lib.rs       # Tauri komutları
    src-tauri/src/settings.rs  # settings.json, cihaz geçmişi
    src-tauri/src/history.rs   # bağlantı geçmişi (history.json)
    src-tauri/src/logfile.rs   # sorun giderme günlüğü
  logos/                # logo kaynakları
```

### Uygulama iç yapısı (app/src-tauri)

- `Core` tek bir aktif oturum (`Active`) tutar. Rol: `Host` (paylaşan) veya `Viewer` (izleyen).
- Tauri komutları: `app_info`, `get_settings`, `save_settings`, `update_device`, `remove_device`, `node_info`, `start_node`, `regenerate_id`, `respond_incoming`, `connect`, `cancel_connect`, `session_info`, `show_main`, `send_pointer`, `disconnect`, `start_view`, `request_keyframe`, `set_permissions` (sadece host), `send_input`, `send_key`, `send_files`, `answer_files`, `open_downloads`, `set_incognito`, `get_history` (sayfa sayfa, en yenisi önce), `clear_history`, `open_logs`.
- Arayüze giden olaylar: `incoming`, `incoming-cancelled`, `local-priority`, `host-busy`, `pointer-visible` (sadece pointer penceresine), `session-started` (`{role, peer, granted, requested}`), `session-ended`, `permissions`, `host-watching`, `screen-info`, `screen-stopped`, `host-stats`, `file-*` (offer, sending, accepted, progress, received, delivered, cancelled, failed), `text`, `incognito` (gizli moddaki ad ya da `null`), `history-changed`.
- Ayarlar: `%APPDATA%\PeerDesk\settings.json` (`devices: [{id, name, last_seen, pinned}]`, sabitlenmemiş 30 kayıt tutulur; eski `contacts` alanı sabitlenmiş cihaza taşınır). Veri: `%LOCALAPPDATA%\PeerDesk`.
- Pencereler (Vite çok sayfalı: `index.html`, `screen.html`, `bar.html`, `pointer.html`): ana pencere dekorasyonsuz, 1200x800, en az 720x520. Paylaşan taraf bağlanınca ana pencere simge durumuna küçülür (içindeki iş kalır, ana sayfada "Şu an bağlantın var" görünür) ve Rust tarafı `hostbar` penceresini (360x52, şeffaf, hep önde, görev çubuğunda yok) açar; dosya teklifinde ve bağlantı bitince ana pencere geri gelir. Pencere izinleri `capabilities/default.json` içinde (üç pencere için).
- Aktarım geçmişi arayüzde `localStorage` (`transfers`, en fazla 200) içinde tutulur. Gizli moddaki aktarımlar yazılmaz, gizli mod kapanınca listeden düşer.

---

## 7. Performans stratejisi

- Kare sadece ekran değişince gelir (WGC), boşta CPU ~%0.
- Onay beklenen kare sınırı ölçülen gidiş-dönüş süresine göre 2–6 (`in_flight_limit`): uzak bağlantıda fps düşmez.
- Varsayılan bitrate tavanı piksel·kare başına 0.15 bit (1080p60 ≈ 18.7 Mbit/s, en çok 80 Mbit/s); adaptif kontrol bunun altında çalışır.
- Encoder: B-frame yok, düşük gecikme. Her kare kendi QUIC uni-stream'inde; stream'ler açılış sırasıyla okunur.
- Adaptif bitrate: kare onaylarından ölçülen gecikme artınca bitrate düşer, rahatlayınca yavaşça çıkar.
- İzleyici decoder geride kalırsa delta kareleri atar, gecikme birikmez.
- Ağ önceliği: girdi ve kontrol > ses > video > dosya (dosya için ayarlanabilir hız limiti).

| Metrik | Hedef |
|---|---|
| Glass-to-glass gecikme | ping + 15-40 ms |
| CPU (boşta) | ~%0 |
| CPU (1080p normal kullanım) | %3-8 |
| RAM | 50-150 MB |
| Uygulama boyutu | < 15 MB (kurulum şu an ~5.5 MB) |

| Çözünürlük | H.264 bitrate |
|---|---|
| 1080p60 | 15-25 Mbps |
| 1440p60 | 25-40 Mbps |
| 4K60 | 40-80 Mbps |

---

## 8. Yol haritası

| Aşama | İçerik | Durum |
|---|---|---|
| 0 | Workspace, CI, lisans, README, Tauri iskeleti | Bitti |
| 1 | Iroh bağlantı + CLI: ID, ping, metin, P2P/relay bilgisi | Bitti |
| 2 | Dosya aktarımı (iroh-blobs) + resume | Bitti |
| 3 | Ekran yayını: WGC, encode, frame-stream, WebCodecs | Bitti |
| 4 | Uzaktan kontrol: fare, scancode klavye | Bitti |
| 5 | Güvenlik: onay, kısıtlı istek modu, izinler, deneme sınırı, relay-önce-onay, ID yenileme | Bitti |
| 6 | Kalite: donanım encoder, adaptif bitrate, istatistik, ses | Bitti |
| 7 | Masaüstü uygulaması: arayüz, cihaz geçmişi, sürükle-bırak, pano, çoklu monitör, canlı izin yönetimi | Bitti; iki şehir kullanıcı testi bekliyor |
| 8 | İleri: Windows servisi (UAC / kilit ekranı), kısa ID (DHT ile; kullanıcı henüz karar vermedi), imzalı otomatik güncelleme, özel relay kolaylığı, Linux/macOS | Başlamadı |

---

## 9. Riskler

- **CGNAT / symmetric NAT**: relay gerekir, n0 relay'leri yavaş.
- **n0 bağımlılığı**: özel relay ayarı ile çözülür.
- **4:2:0 renk**: metin bulanıklığı; ileride 4:4:4 araştırılabilir.
- **UAC / güvenli masaüstü / kilit ekranı**: girdi gönderilemez, servis modu gerekir (Aşama 8). Yönetici pencereleri "Tam erişim" ile açılır.
- **Protokol uyumu**: her protokol değişikliğinde iki tarafın da güncellenmesi gerekir.

---

## 10. Devralan için notlar

### Kurallar (kullanıcının kesin istekleri)

- **Commit mesajlarında, PR açıklamalarında ve projedeki hiçbir dosyada yapay zekâ aracının adı, imzası veya `Co-Authored-By` satırı olmaz.** Commit'ler kullanıcının adıyla atılır.
- **IP adresi hiçbir zaman kullanıcıya gösterilmez**, sadece ID.
- Arayüz ve README Türkçe; kod, yorumlar ve commit mesajları İngilizce.
- Güvenlik kararları paylaşan tarafta: izleyen taraf izin açıp kapatamaz, sadece görür.
- Arayüz koyu tema (Notion benzeri), sade, responsive (≤960 px kenar çubuğu kayar, ≤760 px dar düzen).

### Geliştirme

```powershell
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings   # CI bunu ister
cargo test --workspace
cd app; npm install; npm run tauri dev                  # geliştirme
cd app; npm run tauri build                             # target/release/bundle/nsis/PeerDesk_<sürüm>_x64-setup.exe
cargo build --release -p peerdesk-cli                   # target/release/peerdesk.exe
```

### Tek bilgisayarda test yöntemi

- İkinci kimlik: `APPDATA` ve `LOCALAPPDATA` ortam değişkenlerini boş bir klasöre yönlendirip CLI'yi veya uygulamayı çalıştır. Uygulamada ayrıca `PEERDESK_INSTANCE=1` ver, yoksa tek kopya kuralı ikinci kopyayı kapatır.
- Uygulama + CLI: `peerdesk listen --yes --allow view,files` (paylaşan) veya `peerdesk connect <ID>` (izleyen; `/move 0.5 0.5`, `/send <yol>` gibi komutlar stdin'den).
- Arayüzü otomatik sürmek için: `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333` ile başlat, Chrome DevTools Protocol ile `Runtime.evaluate` / `Page.captureScreenshot` kullan. Kullanıcının kendi açık uygulaması varsa ayrıca `WEBVIEW2_USER_DATA_FOLDER` farklı bir klasör olmalı.
- İzleyenin tuşlarını güvenle denemek: paylaşan taraf `peerdesk listen --yes --allow view,control --print-input` (tuşları uygulamaz, yazdırır). Win tuşu yakalamayı sadece gerçek klavye tetikler: kanca sanal (injected) tuşları bilerek yok sayar, aynı bilgisayardaki iki kopya tuşu birbirine geri yollamasın diye.
- Win tuşu / Alt+Tab yakalama (`keygrab.rs`, `peerdesk_input::KeyGrab`) ayrı bir yardımcı süreçte çalışır (`peerdesk-app --key-grab <hwnd>`): Windows, kancanın kendi sürecine ait bir pencere öndeyken alt seviye klavye kancasına hiç tuş vermiyor (denendi). Yardımcı, stdin kapanınca kendiliğinden çıkar. Kısayolların nereye gideceğini izleyen taraf seçer (`system_keys`): hep karşıya (0.8.1'den beri varsayılan), sadece tam ekrandayken karşıya ya da bu bilgisayarda. 0.8.1 eski ayar dosyalarını bir kez yeni varsayılanlara çeker (`Settings::defaults_rev`): kısayollar karşıya, duvar kağıdı gizleme kapalı (0.7.0'da varsayılan açıktı ve dosyada öyle kalmıştı). Bu bilgisayarda kaldıklarında kanca açılmaz, sayfa da aynı tuşları karşıya göndermez (`viewer.ts` `systemShortcut`). Ctrl, Shift ve Alt de o zaman başka bir tuş gelene kadar bekletilir: Alt+Shift+Tab ya da Ctrl+Shift+Esc karşıda dil değiştirmesin, menü açmasın diye. Tek başına basılıp bırakılırsa (Alt'a dokunmak, Alt+Shift, AltGr) yine gider. Araç çubuğundaki seçici kapalıyken bir tuş seçimi değiştirmez; odak ekrana döner, tuş karşıya gider.
- Ortak dosya panosu tek bilgisayarda: iki kopya aynı Windows panosunu paylaştığı için yönler ayrı denenir. `PEERDESK_CLIP=send` kopyası yalnızca kendi kopyaladığını duyurur, `PEERDESK_CLIP=receive` kopyası yalnızca karşıdakini panoya koyar (yalnız `PEERDESK_INSTANCE` varken geçerli; pano değişince duyuruyu geri alma bu iki modda kapalıdır). `cargo run -p peerdesk-clipboard --example clip_tool -- put [--cut] <yol>...` dosyaları Gezgin gibi panoya koyar, `paste <klasör>` yapıştırır, `formats` panodaki biçimleri sayar; `clip_hold` bir klasörü sanal dosya olarak panoda tutar. Gerçek panoyu kullanan testler `cargo test -p peerdesk-clipboard -- --ignored --test-threads=1` ile koşar. Gezgin'in kendi yapıştırmasını bir betikten denerken: kabuğun yapıştırmasını çağıran iş parçacığı önce `OleInitialize` çağırmış olmalı; yoksa OLE yalnızca panodaki düz biçimleri okur, kaynağın nesnesine ulaşamaz ve sanal dosyalar hiç gelmez (ürün hatası gibi görünür, değildir). En güvenilir deneme yapıştırmayı Gezgin'in kendi sürecinde çalıştırmaktır: `Shell.Application` ile açılan klasör penceresinin `Document.Folder.Self.InvokeVerb('paste')` çağrısı. `clip_hold --trace` ve `RUST_LOG=peerdesk_clipboard=trace`, yapıştıran programın nesneye sorduğu her soruyu yazar.
- Pano resimleri tek bilgisayarda aynı iki modla denenir (`PEERDESK_CLIP=send` / `receive`). `clip_tool put-png <dosya>` bir PNG'yi başka bir programın koyacağı gibi panoya koyar, `get-image <çıktı.png>` panodaki resmi kütüphanenin kendi koduyla okur, boyutunu ve piksel özetini yazar, `owner` panonun sahibi olan sürecin numarasını verir (resmin karşı kopyadan geldiği böyle anlaşılır). Gönderen kopya, alanın panoya koyduğu resmi yeni bir kopyalama sanmaz: aynı pikseller aynı baytları verir, parmak izi eşleşir. Sürüm uyarısını denemek için protokol sürümü farklı bir karşı taraf gerekir: önceki protokolle derlenmiş `peerdesk` komut satırı (`--key` ve `--data-dir` ile kendi kimliğinde) `connect` ile isteyen, `listen` ile istenen taraf olur.
- Çalışan bir `peerdesk-app.exe` derlemeyi kilitler: Windows çalışan exe'nin yeniden adlandırılmasına izin verir, derlemeden önce adını değiştir (kullanıcının açık uygulamasını kapatma).

### Sürüm ve otomatik güncelleme

- Sürüm tek yerde: workspace `Cargo.toml` (tauri.conf.json'da sürüm yok, oradan alınır); `app/package.json` aynı tutulur.
- Yenilikler `CHANGELOG.md` içinde, sürüm başlığı `## 0.3.0`, maddeler `- ` ile. İş akışı o bölümü sürüm notu yapar (yoksa yayın durur); uygulama güncelleme penceresinde bu maddeleri listeler.
- `tauri-plugin-updater` + `tauri-plugin-process`. Uç nokta: `https://github.com/shadow-lo/PeerDesk/releases/latest/download/latest.json` (repo herkese açık; sürümler bu reponun GitHub Releases'inde).
- **Otomatik güncelleme** (Ayarlar → Hakkında, varsayılan açık; `app/src-tauri/src/autoupdate.rs`): açılıştan 1 dk sonra ve 6 saatte bir bakar, yeni sürümü arka planda indirir (bağlantı sürerken beklemeye alır; imzayı eklenti doğrular). Uygulama kullanılmıyorken kurar: bağlantı ve bekleyen istek yok, pencere kapalı (tepside) ya da küçültülmüş, ya da 10 dk'dır klavye/fare kullanılmamış. Kurulum sessiz (NSIS `/S`); uygulama yeniden açılınca pencere eski hâline döner (`%APPDATA%\PeerDesk\update-note.json`), Yenilikler penceresi "kendini güncelledi" diyerek pencere açılınca görünür. Ana pencere gizli oluşturulur (`tauri.conf.json` `visible: false`) ve açılışta tek yerde yerleştirilir (`lib.rs`): normalde gösterilir, girişte tepside ya da küçültülmüş, güncellemeden sonra eski hâliyle; tepside açılırken ekranda bir an belirmez, küçültülmüşse odağı almadan görev çubuğuna gelir. Hakkında'da "indirildi" satırı ve "Şimdi kur"; çıkışta (tepsi → Çık) indirilmiş güncelleme yeniden açmadan kurulur. Geliştirme sürümü ve `PEERDESK_INSTANCE` kopyaları kendini güncellemez.
- Kapalıyken (ve geliştirme/test kopyalarında) eskisi gibi: açılışta kontrol eder (`app/src/update.ts`), bağlantı yokken tek tıkla kurar (NSIS passive) ve yeniden açılır.
- **Güncellemeleri kontrol et** (Ayarlar → Hakkında): sonraki bakışı beklemeden hemen bakar. Otomatik güncelleme açıksa `check_update` sorar; yeni sürüm varsa arka plandaki döngüyü uyandırır ve sürüm her zamanki gibi iner ve kurulur. Kapalıysa (ve geliştirme/test kopyalarında) açılıştaki "Güncelleme geldi" sorusu hemen, Ayarlar'ın üstünde açılır (`update.ts` `checkNow`; açılışta bekleyen aynı soru bir daha gelmez). Sonuç düğmenin altında yazar: güncel, yeni sürüm çıkmış, zaten indirildi ya da kontrol edilemedi (30 sn'de yanıt yoksa da).
- Yayın: `v*` etiketi gönderilince `.github/workflows/release.yml` (tauri-action) derler, imzalar, bu reponun Releases'ine yükler. Repo gizli değeri: `TAURI_SIGNING_PRIVATE_KEY` (yükleme için yerleşik `GITHUB_TOKEN` yeter). Kurulum dosyası aynı sürüme `PeerDesk-setup.exe` adıyla da eklenir; site hep onu indirir. Sürüm taslak olarak hazırlanır, bütün dosyalar yüklenince yayınlanır. Ayrı indirme reposu (`PeerDesk-releases`) 0.9.1'de bırakıldı.
- İmza anahtarı repoda değil, kullanıcının bilgisayarında (`%USERPROFILE%\.peerdesk-signing\updater.key`). Kaybolursa kurulu uygulamalar güncellenemez.

### Yapılacaklar (sıradaki sürümler)

1. ~~**Gözetimsiz erişim.**~~ 0.6.0'da yapıldı (parola yerine cihaz anahtarı; bkz. Güvenlik).
2. ~~**Sistem tepsisi simgesi.**~~ 0.6.0'da yapıldı: `tray.rs`, kapatınca gizlenir (`close_to_tray`, varsayılan açık), menü: aç / ID'mi kopyala / çık, ipucu bağlı cihazı gösterir, Windows'la başlatınca gizli açılır. Tek kopya: `tauri-plugin-single-instance` (ikinci açılış penceresi öne getirir).
3. ~~**Klavyede öncelik.**~~ 0.6.0'da yapıldı: `LocalInputWatch` fareyle birlikte `WH_KEYBOARD_LL` de dinler (`LLKHF_INJECTED` olmayan tuşlar).
4. ~~**Dosya aktarımını iptal etme.**~~ 0.6.0'da yapıldı: `cancel_file` komutu, mevcut `FileCancel` mesajı (protokol değişmedi). Teklif numaraları host'ta tek, izleyende çift: iptal yön karışmaz. Dosya izni kapanınca `cancel_all_files`.
5. ~~**Dil desteği: Türkçe + İngilizce.**~~ 0.7.0'da yapıldı. Tasarım:
   - **Seçim:** Ayarlar > Cihaz'da "Dil": Otomatik / Türkçe / English. `Settings.language` (`"auto"` varsayılan). Otomatik: Windows dili Türkçeyse Türkçe, değilse İngilizce (`navigator.language`, Rust'ta `GetUserDefaultUILanguage`). Mevcut kullanıcılarda alan yok = otomatik, Türkçe Windows'ta hiçbir şey değişmez. Değişiklik yeniden başlatmadan anında uygulanır.
   - **Arayüz (kütüphanesiz):** `app/src/i18n/{tr,en}.ts` düz anahtar → metin; `en.ts` `satisfies Record<keyof typeof tr, …>` ile yazılır, eksik anahtar `tsc`'de patlar. `t("key", { name })` yer tutuculu; sayıya bağlı metinler fonksiyon. HTML'de `data-i18n`, `data-i18n-title`, `data-i18n-placeholder`; `applyI18n()` açılışta ve dil değişince. `<html lang>` güncellenir. Tarih/saat `toLocale…("tr-TR")` yerine seçili dil.
   - **Kapsam:** `index.html` (~95 satır), `main.ts` (~90), `bar.html`/`bar.ts`, `update.ts`, `viewer.ts`, `ERRORS` tablosu. Bar ve imleç pencereleri ayrı webview: dil `get_settings`'ten okunur, değişince `language` olayı tüm pencerelere gider.
   - **Rust tarafı:** küçük `i18n.rs` (enum anahtar + `match`, her dil zorunlu): tepsi menüsü ("PeerDesk'i aç", "ID'mi kopyala", "Çık"), tepsi ipucu, bar pencere başlığı. Dil değişince menü metinleri `set_text` ile yenilenir.
   - **Karşıya giden metinler:** `ScreenStopped { reason }` gibi karşı tarafta görünen nedenler düz metin değil kod olarak gönderilir (`not_permitted` …); alan aynı kalır, protokol değişmez. İzleyen bilinen kodları kendi dilinde gösterir, bilinmeyeni olduğu gibi (eski sürümler).
   - **Yenilikler penceresi:** iki changelog `include_str!`; `app_info.notes` seçili dilden, İngilizce yoksa Türkçe.
   - **Güncelleme penceresi:** `latest.json` notları tek metin. Türkçe maddeler `- ` ile kalır, İngilizce maddeler altta `> ` ile. Eski `noteItems` sadece `-`, `*`, `•` ile başlayanları aldığından eski sürümler İngilizceyi görmez; yeni `noteItems` dile göre `- ` ya da `> ` satırlarını alır. `release.yml` buna göre `notes.md` üretir.
   - **Kurulum programı:** `nsis.languages: ["Turkish", "English"]`, `displayLanguageSelector: false` (Windows diline göre seçer).
   - **Doğrulama:** `tsc`; `index.html` ve `.ts` dosyalarında `tr.ts` dışında Türkçe harf kalmadığını arayan bir test/komut; Rust'ta her anahtarın iki dili de olan test. Elle: iki dilde her ekran (ana, ayarlar, istek, izleme, bar, dosya, güncelleme), canlı dil değişimi, iki farklı dilde iki örnek arası bağlantı.
   - **Sonra:** başka dil eklemek = yeni `xx.ts` + `index.ts`'te `LANGS` satırı + `i18n.rs` satırı; notlar o dilde yoksa İngilizce gösterilir. 0.9.1'de 12 dil eklendi (es fr de it pt ru zh ja ko ar hi id); Arapça sağdan sola (`dir="rtl"`).

6. ~~**Hata: dizüstü kapağı kapanınca yayın donuyor.**~~ 0.8.0'da yapıldı. Kapak kapanınca Windows laptop ekranını masaüstünden çıkarıyor, WGC yakalaması kapanıyordu ve host akışı duruyordu. Şimdi `peerdesk-stream` `Watch` 2 sn'de bir (yakalama kapanınca hemen) bakar: yakalanan monitör gittiyse (`Capturer::is_present`, aygıt adıyla) ana ekrana geçer (`Capturer::restart`, aynı slot yeniden açılır), hiç monitör yoksa 60 sn bekler. Monitör listesi değişince izleyene yeni `ScreenStarted` gider. Paylaşılan monitör `Arc<AtomicU32>` ile girdi tarafına iletilir; `Injector` monitör konumunu saniyede bir yeniden okur. Gerçek dizüstünde kapak kapat/aç ve kablo çıkar/tak ile elle denenmeli.
7. ~~**Hata: tam ekranda kontrol çubuğundan sürükleme / yaslama bozuk.**~~ 0.8.0'da yapıldı. Tam ekranda `.pill-peer`'in `data-tauri-drag-region`'ı kaldırılır; tutup 6 px'ten fazla sürükleyince tam ekrandan çıkılır, pencere imlecin altına konur ve `startDragging()` ile Windows'un kendi sürüklemesi sürer (yaslama çalışır). Tek tıklama bir şey yapmaz.
8. **Sorun giderme günlüğü varsayılanı (yeniden değerlendirilecek).** 0.8.0'da varsayılan kapalı (`Settings::log_to_file`); gizlilik için kullanıcı kendisi açar. Destek ihtiyacına göre yeniden bakılacak: varsayılan açık mı olsun, sorun çıkınca uygulama açmayı önersin mi, günlük ne kadar tutulsun.

9. **Android uygulaması (0.9.0, beta): önce sadece izleyen.** Telefondan bilgisayara bağlanıp ekranı görmek ve kontrol etmek. Telefonun ekranını paylaşması (Android host) ayrı ve sonraki iş (aşağıda B).
   - **Neden önce izleyen:** izleyen tarafın işi ağ + çözme + girdi göndermek; çözme zaten WebView'de (WebCodecs), ağ Rust'ta (iroh). Yakalama, kodlama ve girdi basma Windows'a özel ve izleyende gerekmiyor. Android host ise MediaProjection + MediaCodec + Erişilebilirlik servisi ister; Play politikası da zor.
   - **A0. Fizibilite (ilk adım, kod yazmadan önce):** Android SDK/NDK kur, `npx tauri android init`; boş uygulama telefonda açılsın. `cargo check --target aarch64-linux-android -p peerdesk-net -p peerdesk-stream` derlensin. Telefondan bir Windows PeerDesk'e bağlanıp ping (iroh mobil ağda: doğrudan mı, relay mı). Telefon WebView'inde `VideoDecoder.isConfigSupported({codec:"avc1.640034"})` ve gerçek bir kareyi çözme. Bunlardan biri tutmazsa plan burada değişir.
   - **A1. Taşınabilirlik:** `windows` dışında derlenmeyen her şey `cfg(windows)` / `cfg(desktop)` arkasına: tepsi, otomatik başlatma, tek kopya, updater eklentisi, `keygrab`, host çubuğu ve imleç pencereleri, `LocalInputWatch`, host akışının tamamı. Kimlik anahtarı: DPAPI yerine Android'de uygulamanın özel klasöründe (diğer uygulamalar okuyamaz; ileride Keystore). `APPDATA`/`LOCALAPPDATA` yerine Tauri `app_data_dir`. CI'ya `ubuntu-latest` + `cargo check --target aarch64-linux-android` işi.
   - **A2. Mobil arayüz:** aynı TS/HTML, dar ekran düzeni (kenar çubuğu yok): ID gir, son/sabitlenmiş cihazlar, bağlanma bekleme, ayarların izleyene ait olanları (ad, dil, ses, GPU tercihi, indirme klasörü, gizli mod, relay). Paylaşma ile ilgili her şey gizli. Bağlıyken ekran açık kalır (wake lock), yatay/dikey döner.
   - **A3. İzleme:** WebCodecs çözme aynı. İki parmakla yakınlaştır/kaydır, çift dokunma ile sığdır. Çoklu monitör seçimi menüde.
   - **A4. Kontrol:** iki mod. *Dokunmatik fare* (varsayılan): parmak imleci kaydırır, dokunma sol tık, iki parmak dokunma sağ tık, iki parmak sürükleme tekerlek, basılı tutup sürükleme. *Doğrudan dokunma*: dokunulan yere tık. Klavye: Android klavyesi tuş değil karakter verir; yeni `InputEvent::Text(String)` (host `KEYEVENTF_UNICODE` ile yazar, Türkçe karakterler düzen bağımsız çalışır). Bu protokol eklemesi: `PROTOCOL_VERSION` artar, eski host'a `Text` gönderilmez (o zaman karakterler bilinen scancode'lara çevrilir, yalnız ASCII). Özel tuş şeridi: Esc, Tab, Ctrl, Alt, Win, Shift (yapışkan), oklar, Del, F1–F12, Win+D, Alt+Tab.
   - **A5. Ses:** Opus çözme aynı; çalma WASAPI yerine Android'de AAudio (`cpal` veya `oboe`). Tampon/kayma düzeltmesi aynı kod.
   - **A6. Dosya ve pano:** telefondan gönderme: dosya seçici + Android "Paylaş" menüsünde "PeerDesk". Gelenler İndirilenler/PeerDesk (MediaStore). Pano yalnız metin ve yalnız uygulama öndeyken (Android 10+ arka planda panoyu okutmaz).
   - **A7. Dağıtım:** imzalı APK (arm64, ~10–15 MB hedef) GitHub sürümünde `PeerDesk-android.apk`. İmza anahtarı GitHub secret; kaybedilirse güncelleme kurulamaz, yedeği şart. Tauri updater Android'de yok: uygulama açılışta `latest.json`'a bakar, yeni sürümde indirme linki gösterir. Sonra F-Droid (AGPL uygun), Play Store ayrı karar. minSdk 24 (Android 7).
   - **Doğrulama:** gerçek telefonda Wi-Fi ve mobil veride bağlanma; 1080p akışta gecikme ve fps; dokunma modları; Türkçe karakterli yazı; ses; iki yönde dosya; uygulama arka plana gidip dönünce oturum (kopuyorsa net mesaj); pil tüketimi (30 dk).
   - **Riskler:** mobil ağda CGNAT yüzünden çoğu bağlantı relay'den gider (n0 relay'leri yavaş, kendi relay'imiz önemli hale gelir). Bazı telefonların donanım çözücüsü High profil 5.2'yi açmaz; gerekirse izleyen `high_profile` kapalı / düşük çözünürlük ister (`max_res`). Android arka plandaki uygulamanın ağını keser: arka planda oturum yok (kabul). Tauri 2.12 sabit (MSRV) — Android tarafında eksik çıkarsa ilk o görülür (A0).
   - **B. Sonra: Android host** (bilgisayardan telefona bağlanma): MediaProjection yakalama + MediaCodec H.264 + ön plan servisi; kontrol için Erişilebilirlik servisi (Play politikası açıklama ister). Her bağlantıda Android'in kendi "ekran kaydı" onayı çıkar.

10. **Linux uygulaması.** Android'deki A1 taşınabilirlik işi (`cfg(windows)` ayrımı) Linux'un da temeli; ondan sonra.
   - **Önce izleyen:** ağ, çözme (WebKitGTK'da WebCodecs desteği A0 gibi önce denenmeli; yoksa Rust tarafında çözme), ses çalma (`cpal`, PulseAudio/PipeWire), dosya, pano. Tepsi (`libayatana-appindicator`), otomatik başlatma (`.desktop` autostart), tek kopya.
   - **Sonra host:** Wayland'de yakalama `xdg-desktop-portal` ScreenCast + PipeWire (her oturumda portal onayı), X11'de XShm/XComposite. Kodlama: VA-API / NVENC, yoksa openh264. Girdi: Wayland'de portal RemoteDesktop (veya `uinput`, yetki ister), X11'de XTest. Sistem sesi: PipeWire monitor kaynağı.
   - **Dağıtım:** AppImage + `.deb` (tauri-action destekler), Tauri updater AppImage'i günceller. CI'ya `ubuntu-latest` derleme ve sürüm işi.
   - **Riskler:** Wayland/X11 ve masaüstü ortamı (GNOME, KDE) farkları; portal onayı gözetimsiz erişimi zorlaştırır.

11. **Bekleyen PR'lar (24 Aralık 2026'da 19 ve 22 kod okunarak incelendi, çalıştırılmadı).** Sıra: 17, 18, 19, sonra Windows servisi (Aşama 8), en son 22. 20 ve 21 henüz incelenmedi.
   - **17 (sağlamlaştırma):** ilk bu. Birleştirmeden önce iki ayrı bilgisayarda dene; açıklamasında nedeni bulunamamış, bir kez görülen 15 sn'lik donma var.
   - **18 (yerel ağ keşfi yalnızca "Özel" ağlarda):** Windows 11 yeni Wi-Fi ağlarını "Ortak" sayar, cihaz listesi sessizce boşalabilir. Ana sayfaya nedenini söyleyen bir uyarı ekle.
   - **19 (ortak dosya panosu), birleşmeden önce:**
     - Süren yapıştırma, kaynakta başka bir şey kopyalanınca kesiliyor (`OfferShared::cancel`). İndirmesi başlamış teklif yalnızca izin kapanınca ya da oturum bitince iptal edilmeli.
     - Kesmede aktarılmayan dosya da Geri Dönüşüm Kutusu'na gidebiliyor: 259 karakteri aşan yol `layout()` içinde sessizce atlanıyor, klasöre sonradan eklenenler de gidiyor. Böyle adları baştan reddet, taşımadan önce klasörü yeniden listele.
     - İzin metni (`req.clipboardHint`, 14 dil) yalnızca yazıdan söz ediyor. Pano ve dosya izni birlikte açıkken kopyalanan dosyaların içeriğinin de alınabileceğini söylemeli.
     - Karar: gözetimsiz oturumda sorulmadan kabul edilen dosyalara toplam boyut sınırı.
     - Dene: iki bilgisayar, Gezgin'de kopyala/kes iki yönde, ad çakışması (Atla/Değiştir/İptal), OneDrive ve USB, yapıştırırken ağ kesilmesi, 0.9.3 ile karşılıklı.
   - **22 (Wake on LAN), servisten sonra:**
     - Uyanınca bilgisayarı uyanık tut (`SetThreadExecutionState`): Windows kimse yokken yaklaşık 2 dk'da geri uyutuyor.
     - Kilit ekranı ve oturum açılmadan bağlanma servis ister.
     - Ayar metnine Hızlı Başlatma'yı (açıkken tam kapalıdan uyandırma desteklenmez) ve modemin uyuyan bilgisayarın adresini unutabileceğini ekle.
     - Gerçekten uyuyan bir bilgisayarda dene.
   - **Durum (25 Aralık 2026):** 17, 18, 19, 20 ve 22 0.9.4'e alındı, 21 dışarıda bırakıldı. Yukarıdaki kod ve metin maddeleri yapıldı; toplam boyut sınırı yerine diskte 5 GiB boş yer bırakma koşulu kondu. Kalanlar: "Dene" maddeleri, 17'nin iki bilgisayarda denenmesi, kilit ekranı için servis.

12. **Küçük özellikler (sonraki sürümlerin adayı).**
   - **Otomatik yeniden bağlanma:** bağlantı 8 sn kesilince oturum bitiyor. Kısa süre geçerli bir anahtarla, yeniden onay sormadan dönülsün.
   - **Kalite seçimi:** Otomatik / Net yazı / Akıcı / Az veri. `ScreenRequest` içindeki fps, çözünürlük ve bit hızı alanları hazır; uygulama şimdi hep varsayılanı yolluyor.
   - **Oturum içinde ses kapatma düğmesi** (izleyen taraf).
   - **Davet bağlantısı ve QR** (`peerdesk://`).

13. **Kod imzalama:** SmartScreen uyarısını azaltmak için. SignPath'in açık kaynak programına bak.

### Bilinen eksikler / sıradaki küçük işler

- Host çubuğu sabit genişlikte; çok uzun cihaz adları kısaltılır.
- İzleyen taraf sesi kendi ayarından (Ayarlar → Medya) tamamen kapatabilir, oturum içinde ayrı sessize alma düğmesi yok.
- Uygulama tek oturum destekler (aynı anda bir bağlantı).
- Ortak dosya panosu: yapıştırılan dosyalar önce geçici `paste` klasörüne iner, oradan hedefe kopyalanır (yapıştırma sırasında iki kat yer). Boş klasörler taşınmaz. Panodaki dosya içeriğini kendiliğinden okuyan programlar (bazı pano yöneticileri) aktarımı yapıştırmadan başlatabilir. Gözetimsiz oturumda otomatik kabul edilen tekliflerin toplam boyutuna sınır yok. Geri Dönüşüm Kutusu'na taşıma sırasında uygulama çökerse dosyaların yanında gizli bir `.peerdesk-keep-*` klasörü kalabilir (içinde yalnızca aynı dosyaların ikinci adları vardır, silinebilir). Yalnızca Windows.
- Pano resimleri: kopyalanır kopyalanmaz gönderilir, yapıştırılmasa da bant genişliği harcar. Çok büyük resimde bellek kullanımı kısa süre yüzlerce MB'a çıkar (40 MP ≈ 160 MB ham piksel, iki tarafta da). Sıkıştırma hız için seçildi; fotoğraf gibi resimlerde zayıftır, yaklaşık 10 MP üstü fotoğraflar 20 MiB sınırını aşabilir (dosya olarak gönderilir). Yanında metin olan resim metin olarak, yanında dosya olan resim dosya olarak gider. Aynı resim art arda kopyalanırsa yeniden aktarılır. Yalnızca Windows.

---

## 11. Lisans

**AGPL-3.0-or-later.** Türev projelerin açık kalmasını sağlar.
Bağımlılıklar uyumlu: Iroh (MIT/Apache-2.0), openh264 (BSD-2), Tauri (MIT/Apache-2.0), Opus (BSD).
