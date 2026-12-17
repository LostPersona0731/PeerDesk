# Değişiklikler

Her sürümün maddeleri, uygulamanın açılışta gösterdiği "Güncelleme geldi"
penceresinde aynen görünür. Kısa tut: madde başına bir cümle, `- ` ile
başlasın. İngilizce arayüz ve GitHub sürüm sayfaları İngilizce notları
CHANGELOG.en.md'den alır; iki dosyayı birlikte güncelle (aynı sürümler, aynı
sayıda madde; bir test bunu denetler).

## 0.8.3

- 0.8.2'de biri bağlanınca paylaşan tarafta PeerDesk'in donması düzeltildi.

## 0.8.2

- Onaysız erişim verdiğin cihazlar istersen PeerDesk'i de görüp kullanabilir (Ayarlar > Güvenlik > Gözetimsiz erişim); o cihaz bağlıyken onaysız erişim verilemez ya da genişletilemez.
- Bağlantı istekleri artık sırayla sorulur; onay penceresi açıkken gelen ikinci istek öncekinin yerine geçmez.
- Tanımadığın cihazlardan gelen çok sayıda istek, listendeki cihazların bağlanmasını engellemez.
- Gelen dosyalar teklif edilen adlar ve boyutlarla karşılaştırılır; uymayan dosya kaydedilmez.
- Bağlantı sırasında değiştirilen ağ ayarları bağlantı bitince uygulanır.

## 0.8.1

- Ekran paylaşılırken duvar kağıdını gizleme artık herkeste kapalı gelir; önceki sürümden açık kalmışsa kapanır, isteyen Ayarlar > Görüntü ve ses'ten açabilir.
- Windows tuşu ve kısayolları artık varsayılan olarak hep karşıya gider; önceki ayar bir kez buna çevrilir, Ayarlar'dan değiştirilebilir.

## 0.8.0

- Renk teması seçebilirsin: Ayarlar > Görünüm'den Mor (varsayılan) ya da Grafit.
- Bağlantı sırasında iki taraf birbirine mesaj yazabilir.
- PeerDesk yeni sürümleri arka planda indirir ve kullanmadığın bir anda kendini günceller; bağlantı sürerken asla. Ayarlar > Hakkında'dan kapatabilirsin.
- Ayarlar > Hakkında'dan güncellemeleri hemen kontrol edebilirsin.
- Bağlantı geçmişi: yaptığın bağlantılar, gelen istekler ve dosya aktarımları bu bilgisayarda listelenir ve istediğin zaman silinebilir.
- Gizli mod artık her açılışta yeni, geçici bir ID ve adla görünür ve hiçbir şey kaydetmez.
- Sorun giderme için günlük dosyası tutabilirsin (Ayarlar > Hakkında, varsayılan kapalı); IP adresleri yazılmaz.
- Aynı yerel ağdaki bir bağlantı, bağlantı bilgisinde "yerel ağ" olarak görünür.
- Ayarlar > Güvenlik'ten doğrudan bağlantıların portunu seçebilirsin; port doluysa PeerDesk çevrimdışı kalır ve nedenini söyler.
- Windows tuşu ve kısayollarının nereye gideceğini seçebilirsin: hep karşıya, sadece tam ekrandayken karşıya (varsayılan) ya da bu bilgisayarda.
- Ekranın paylaşılırken masaüstü duvar kağıdını gizleyebilirsin (Ayarlar > Görüntü ve ses, varsayılan kapalı): karşı taraf daha net görür, daha az veri gider; bağlantı bitince geri gelir, slayt gösterisi de.
- Art arda gelen dosya teklifleri sırayla sorulur; ilk teklif artık kaybolmaz.
- Dizüstünün kapağı kapanınca ya da paylaşılan ekran çıkarılınca görüntü donmaz, ana ekrana geçer.
- Tam ekrandayken üst çubuktan tutup sürükleyince tam ekrandan çıkılır ve pencere ekranın kenarına yaslanabilir.

Sohbet, otomatik güncelleme, bağlantı geçmişi, gizli mod, port seçimi, kısayollar ve duvar kağıdı için LostPersona0731'e teşekkürler.

## 0.7.0

- Arayüz artık İngilizce de olabilir: Ayarlar > Cihaz > Dil'den Otomatik, Türkçe ya da English seçebilirsin; Otomatik, Windows Türkçeyse Türkçe, değilse İngilizce açar.
- Tepsi menüsü, bağlantı çubuğu, güncelleme pencereleri ve kurulum programı da İngilizce olabiliyor.
- Bilgisayarına başka bir uzak masaüstü programıyla bağlıyken ya da tuş değiştirme programı kullanırken de Windows tuşu ve kısayolları karşı bilgisayara gider.

Dil desteği için LostPersona0731'e teşekkürler.

## 0.6.2

- Windows tuşu ve kısayolları artık bağlandığın bilgisayarda çalışır: Win, Win+ok tuşları (pencereyi diğer ekrana taşımak dahil), Win+D, Alt+Tab, Ctrl+Esc gibi tuşlar senin bilgisayarında değil karşıda açılır.

## 0.6.1

- Güvenlik: Bağlandığın bilgisayar değiştirilmiş bir PeerDesk kullansa bile artık senin ekranını göremez ve bilgisayarını kontrol edemez.
- Aynı anda yalnızca bir bağlantı açılabilir; onay penceresi açıkken gelen onaysız bağlantı artık gizli kalamaz.
- Bağlantı başlarken nadiren yaşanan donma giderildi.
- Bağlanmayı beklerken pencereyi kapatınca istek de iptal edilir.
- Kurulum dosyası artık PeerDesk logosuyla geliyor.
- "Windows açılınca başlat", Görev Yöneticisi'ndeki Başlangıç uygulamaları listesiyle uyumlu; oradan da açıp kapatabilirsin.
- Ana sayfadaki etiketlere tıklanabiliyor: ağ durumu, uçtan uca şifreleme açıklaması ve bağlantı yolu ayarı.

## 0.6.0

- Gözetimsiz erişim geldi: seçtiğin cihazlar, sen başında değilken de onay beklemeden bağlanabilir.
- Hangi cihazın onaysız girebileceğini ve neleri kullanabileceğini cihazın kalemine basarak seçersin; Ayarlar > Güvenlik'teki ana anahtar kapalıyken kimse onaysız giremez.
- Onaysız bir bağlantı açıldığında bildirim çıkar ve bağlantı çubuğundan her an kesebilirsin.
- Pencereyi kapatınca PeerDesk saatin yanındaki simgelerde çalışmaya devam eder; istekler yine ulaşır. Tamamen kapatmak için simgeye sağ tıklayıp Çık'a bas.
- PeerDesk ikinci kez açılmaz; zaten çalışıyorsa penceresi öne gelir.
- Bağlanılan taraf klavyede yazarken de karşı tarafın kontrolü kısa süre durur, sadece fareyle değil.
- Süren dosya aktarımları iki taraftan da iptal edilebilir; dosya izni kapatılınca süren aktarımlar da durur.

## 0.5.6

- Bağlanılan taraftaki bar sadeleşti: sadece cihaz adı yazar.
- Bardaki küçült düğmesi barı görev çubuğuna indirir; görev çubuğundaki PeerDesk bağlantısı simgesinden geri açılır.

## 0.5.5

- Kontrol sendeyken karşı taraf faresini kullanırsa imlecini artık görürsün.
- Üstteki barlarda cihaz adı en fazla 5 harf görünür; tamamı üzerine gelince yazar.
- Üstteki bar aşağı gizlenebilir: bardaki ok düğmesine bas, alttaki küçük sekmeden geri aç. Her iki tarafta da var.

## 0.5.0

- Ayarlar > Cihaz'a "Windows açılınca başlat" geldi: açıkken PeerDesk bilgisayar açılınca küçültülmüş olarak başlar.
- PeerDesk küçültülmüşken bağlantı isteği gelirse pencere öne gelir, istek gözden kaçmaz.
- PeerDesk kaldırılınca başlangıç kaydı da silinir.

## 0.4.0

- Cihazlar artık adıyla görünür: bağlantı isteklerinde, geçmişte ve bağlantı çubuğunda uzun ID yerine cihaz adı yazar.
- İlk açılışta cihazına ad verirsin; Windows adı hazır gelir, istersen kendin yazarsın.
- Gizli mod artık sadece cihaz adını gizler.
- Parola kaldırıldı; yerine Kısıtlı istek modu geldi: açıkken sadece tanıdığın cihazlar istek atabilir.
- ID'ni Ayarlar'dan yenileyebilirsin; eski ID tamamen geçersiz olur.
- Ayarlar yeniden tasarlandı.
- Karşı tarafın imleci gerçek fare boyutunda ve yazısız; sen fareyi kullanırken de görünür.
- Güncellemeden sonra yenilikler bir pencerede gösterilir.

## 0.3.0

- Bağlanan kişi sadece izlerken faresi senin ekranında ayrı bir imleç olarak görünür.
- Kontrol açıkken fareyi sen oynatırsan karşı tarafın kontrolü durur, fare 1,5 saniye durunca geri gelir.
- Bağlantı çubuğu artık ayrı küçük bir pencere; uygulamada yaptığın iş yarıda kalmaz.
- Bağlantı varken ana sayfa yeni bağlantıya kapanır ve "Şu an bağlantın var" der.
- Bağlantı isteği karşı taraf vazgeçince kendiliğinden kapanır; bağlanırken "Vazgeç" ile iptal edebilirsin.
- Aktarılan dosyalar kenar çubuğuna taşındı: geçmiş kalıcı, tek tuşla temizlenir.
- Güncelleme penceresi yenilikleri madde madde gösterir.

## 0.2.0

- Bağlantı sırasında PeerDesk penceresi karşı taraftan gizlenir ve uzaktan tıklanamaz.
- Fare/klavye kontrolü verilince iki imleç görünmez.
- Ses kayıplara karşı yedekli gönderilir, tampon ağa göre ayarlanır.
- Görüntü kalitesi ve akıcılık iyileştirildi.
- Otomatik güncelleme.
