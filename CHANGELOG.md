# Değişiklikler

Her sürümün maddeleri, uygulamanın açılışta gösterdiği "Güncelleme geldi"
penceresinde aynen görünür. Kısa tut: madde başına bir cümle, `- ` ile
başlasın. İngilizce arayüz ve GitHub sürüm sayfaları İngilizce notları
CHANGELOG.en.md'den alır; iki dosyayı birlikte güncelle (aynı sürümler, aynı
sayıda madde; bir test bunu denetler).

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
