<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo.png">
    <img src="assets/logo-black.png" alt="clipo" width="230">
  </picture>
</h1>

<p align="center">
  <a href="README.md">English</a> · <b>Türkçe</b>
</p>

<p align="center">
  <b>Windows 10 ve 11 için hızlı ve minik ekran görüntüsü ve ekran kaydı aracı.</b><br>
  <sub>Yerel Rust. Electron yok, web görünümü yok, harici çalışma zamanı yok. Yaklaşık 1,5&nbsp;MB.</sub>
</p>

<p align="center">
  <a href="https://github.com/alper-dev/clipo/releases"><img src="https://img.shields.io/badge/version-0.6.0-black?style=flat-square" alt="Sürüm 0.6.0"></a>
  <a href="https://github.com/alper-dev/clipo"><img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-0078D4?style=flat-square" alt="Windows 10 ve 11"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green?style=flat-square" alt="MIT lisansı"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/built%20with-Rust-dea584?style=flat-square" alt="Rust ile geliştirildi"></a>
</p>

<p align="center">
  <a href="https://github.com/alper-dev/clipo/releases/latest/download/clipo-setup-0.6.0.exe"><img src="https://img.shields.io/badge/Windows%20i%C3%A7in%20%C4%B0ndir-v0.6.0-111111?style=for-the-badge" alt="Windows için İndir"></a>
</p>

<p align="center">
  <img src="docs/screenshots/editor.jpg" alt="clipo hızlı düzenleyici" width="860">
  <br>
  <sub>Arka plan görseli: <a href="https://pinterest.com/pin/1127940669218508601/">Pinterest pin 1127940669218508601</a> (sadece ekran görüntüsü arka planında kullanılır).</sub>
</p>

## Özellikler

- **`F10` ile ekran görüntüsü.** Ekranı dondurun; alan seçmek için sürükleyin, bir pencereye tıklayın ya da tam ekran için sağ tıklayın.
- **`F9` ile ekran kaydı.** Ses, çözünürlük ve 30/60 fps seçin; H.264 + AAC MP4 olarak kaydedin.
- **Hızlı düzenleyici.** Kalem, ok, dikdörtgen, metin ve bulanıklık; alanı taşıyın ve yeniden boyutlandırın.
- **Yerel kayıt.** Panoya veya PNG/JPEG dosyasına kaydedin. Küçük resimli son yakalamalar, boyut toplamları ve isteğe bağlı otomatik silme.
- **Ekran görüntüsü paylaş.** Catbox, 0x0.st, ImgBB veya Imgur'a yükle ve bağlantıyı kopyala. Otomatik yükleme varsayılan olarak kapalıdır.
- **Elle yükle.** Hızlı düzenleyicideki yükle düğmesini kullan (Dosyaya kaydet açıksa bir dosya da kaydeder) ya da son ekran görüntüsüne sağ tıkla.
- **Küçük ve sessiz.** Direct2D panel, boşta yaklaşık 12 MB bellek, ~%0 CPU. Bayrak emojili İngilizce (ABD) ve Türkçe.
- **Basit kurulum.** Kullanıcı başına küçük kurulum, yönetici izni gerekmez, sessiz GitHub güncellemeleri.

<p align="center">
  <img src="docs/screenshots/panel.png" alt="clipo paneli" width="215">
  &nbsp;&nbsp;
  <img src="docs/screenshots/settings.png" alt="clipo ayarları" width="215">
</p>

<p align="center">
  <b>Hızlı tuşlar</b><br>
  <code>F10</code> ekran görüntüsü &nbsp;·&nbsp; <code>Ctrl+F10</code> tam ekran &nbsp;·&nbsp; <code>F9</code> kayıt &nbsp;·&nbsp; <code>Enter</code> başlat / kaydet &nbsp;·&nbsp; <code>Esc</code> iptal &nbsp;·&nbsp; <code>1</code>–<code>5</code> düzenleyici araçları
</p>

<details>
<summary><b>Kısayollar ve varsayılanlar</b></summary>

**Gereksinimler:** Windows 10 sürüm 1803 veya sonrası (Windows 10 2004'te test edildi) ya da Windows 11. Windows Graphics Capture ile monitör yakalama sürüm 1903 veya sonrasını gerektirir; eski sürümler yakalama yedeklerini kullanır.

**Kısayollar**

| Eylem | Varsayılan | Nerede |
|---|---|---|
| Alan seçerek ekran görüntüsü | `F10` | Global |
| Tam ekran görüntüsü, doğrudan | `Ctrl+F10` | Global |
| Paneli aç | Atanmadı | Global; sistem tepsisine sol tıklama da açar |
| Kayıt çubuğunu aç / iptal et veya durdur | `F9` | Global; Başlat'tan önce tekrar basmak iptal eder, kayıt sırasında durdurur |
| Kaydı başlat | `Enter` | Kayıt çubuğu (veya Başlat'a tıklayın) |
| İptal et / kayıt açılır penceresini kapat | `Esc` | Kayıt çubuğu |
| Tüm monitörü yakala | Sağ tıklayın | Alan seçici |
| İmlecin altındaki pencereyi yakala | Tıklayın | Alan seçici |
| Ekran görüntüsünü iptal et | `Esc` | Alan seçici |
| Aracı değiştir (kalem, ok, dikdörtgen, metin, bulanıklık) | `1`–`5` | Hızlı düzenleyici |
| Alanı kaydet | `Enter` veya ✓ | Hızlı düzenleyici |
| En son eklenen şekli kaldır | Sağ tıklayın | Hızlı düzenleyici |
| Alanı taşı | `Boşluk` + sürükleyin | Hızlı düzenleyici |
| Alanı boyutlandır | 8 tutamacı sürükleyin | Hızlı düzenleyici |

Global kısayollar **Ayarlar → Kısayollar** bölümünden değiştirilebilir veya temizlenebilir; kullanımdaki bir tuşu atamak iki eylemin tuşlarını yer değiştirir.

**Varsayılanlar**

| Öğe | Varsayılan |
|---|---|
| Ekran görüntüsü klasörü | `%USERPROFILE%\Pictures\clipo` |
| Kayıt klasörü | `%USERPROFILE%\Videos\clipo` |
| Dosya adı | `clipo_YYYY-MM-DD_HH-MM-SS.png` (kayıtlar: `.mp4`) |
| Görsel biçimi | PNG (JPEG kalite %92) |
| Kayıt çıktısı | Doğal çözünürlük, 30 fps, H.264 + AAC MP4 |
| Kayıt kalitesi | Orta (Düşük ve Yüksek de var) |
| Kayıt sesi | Sistem sesi açık, mikrofon kapalı |
| Bulanıklık biçimi | Bulanık (ayrıca piksel; bulanıklık gücü %50) |
| Deklanşör ses düzeyi | %25 |
| Otomatik silme | açık (7 gün) |
| Geçmiş sınırı | 100 |
| Otomatik yükleme | kapalı (Catbox seçili) |
| Yükleme sitesi | Catbox (0x0.st, ImgBB ve Imgur da var) |
| Ayarlar | `%APPDATA%\clipo\settings.json` |
| Geçmiş | `%APPDATA%\clipo\history.json` |

**Diğer ayarlar**

- İngilizce (ABD) / Türkçe dil seçimi ve bayraklar; vurgu rengi ve arka plan rengi (hazır renkler veya `#RRGGBB`)
- Windows ile başlat, ekran görüntülerinde fare imlecini dahil et (kayıtlar imleci her zaman içerir)
- clipo çalışırken Windows Ekran Alıntısı aracını devre dışı bırak
- Panoya kopyala, dosyaya kaydet, ekran görüntüleri klasörü (salt okunur), dosya adı seçenekleri
- Kayıt kalitesi (Düşük / Orta / Yüksek), Ayarlar → Video bölümünde
- Ekran görüntülerini otomatik yükle (varsayılan kapalı), yükleme sitesi (Catbox, 0x0.st, ImgBB, Imgur), isteğe bağlı Imgur Client-ID
- Bildirimler, ses düzeyi, geçmiş sınırı, otomatik silme
- Ana sayfada klasör kısayolları ve Ayarlar'da Aç düğmeleri; kayıt cihazları, çözünürlük ve kare hızı `F9` çubuğunda seçilir ve hatırlanır
- Güncelleme denetimi ve son denetim durumu; onay isteyerek sıfırlama

</details>

<details>
<summary><b>İndirme, derleme ve kurulum</b></summary>

`clipo-setup-0.6.0.exe` dosyasını [Sürümler](https://github.com/alper-dev/clipo/releases) sayfasından indirin. Kullanıcı başına `%LOCALAPPDATA%\Programs\clipo` konumuna kurar, Başlat menüsü kısayolu ve Uygulamalar ve özellikler girdisi oluşturur. Windows ile başlat ve kurduktan sonra clipo'yu aç seçenekleri varsayılan olarak etkindir. Mevcut bir kurulumda setup'ı çalıştırmak Güncelle veya Onar seçeneği sunar ve ayarlarını korur. Yönetici izni istemez.

<p align="center">
  <img src="docs/screenshots/installer.png" alt="clipo kurulum ekranı" width="330">
</p>

Kaynaktan derleme (Rust edition 2024, MSVC derleme araçları, `rc.exe` içeren Windows SDK, PowerShell):

```powershell
cargo build --release --locked                 # target\release\clipo.exe
cargo test --release --locked
powershell -File scripts\build-installer.ps1   # dist\clipo-setup-<version>.exe
```

Kurulum dosyası kendini `uninstall.exe` kaldırma programı olarak kopyalar. Uygulamayı, kısayolu, otomatik başlatma girdisini ve kayıt defteri girdisini kaldırır. Varsayılan olarak kapalı iki isteğe bağlı onay kutusu, clipo tarafından kaydedilen ayarları, geçmişi, ekran görüntülerini ve kayıtları da siler. İlgisiz dosyalara dokunulmaz.

`scripts\` içindeki geliştirme yardımcıları sürüm derlemesini başlatır ve arayüz ekran görüntülerini `%TEMP%\clipo-dev` klasörüne kaydeder: `dev.ps1 -Action panel|settings|fullscreen|capture` ve `dev-overlay.ps1`. Outfit ve Twemoji yazı tipleri, Lucide simgeleri ile uygulama/kurulum simgelerini üreten betikler de oradadır; ayrıntılar için dosya başlarındaki yorumlara bakın.

</details>

<details>
<summary><b>Teknik notlar ve lisanslar</b></summary>

- **Yakalama:** Windows Graphics Capture + Direct3D 11 (Windows 10 sürüm 1903 veya sonrası); çoklu monitör kırpmaları için tek masaüstü karesine birleştirilir. Windows Graphics Capture başlatılamazsa önce DXGI Desktop Duplication denenir (imleç istenmediğinde ekran görüntüleri için de), son yedek GDI ekran kopyasıdır.
- **Kayıt:** İmlecin altındaki monitörün tamamı H.264 + AAC MP4 olarak kaydedilir. `F9` üzerindeki canlı karartma ve üst çubuk yakalamaya dahil edilmez; kenarlıksız yakalamayı destekleyen Windows 11 sürümlerinde sistemin yakalama kenarlığı da kapatılır. Kareler Media Foundation üzerinden GPU'da kalır, CPU karelerinde donanım dönüşümü ve yazılım kodlama yedekleri vardır. Kayıtlar fare imlecini her zaman içerir. Windows Graphics Capture başlatılamazsa kayıt, fare imlecini DXGI işaretçi verisinden çizerek DXGI Desktop Duplication'a, ardından aynı CPU kodlama yedekleriyle GDI karelerine geçer. WASAPI mikrofon ve sistem sesi geri döngüsü tek bir 48 kHz stereo AAC parçasında birleştirilir.
- **Hızlı düzenleyici:** Ekran dışı arka tampon üzerinde Win32 + GDI, piksel başına kenar yumuşatmalı çizimler.
- **Panel ve kayıt çubuğu:** Piksel başına alfalı, katmanlı pencerede Direct2D; DirectWrite metinleri için paketlenmiş Outfit ve dil menüsü için küçük bir Twemoji bayrak alt kümesi.
- **Yükleme:** WinHTTP çok parçalı yüklemeler arka planda çalışır ve doğrudan bağlantıyı panoya kopyalar. Catbox ve 0x0.st anahtarsız API kullanır; ImgBB anonim web formunu kullanır; Imgur için Ayarlar bölümünde Client-ID gerekir. Yüklemeler herkese açıktır ve 0x0.st bağlantıları dosya boyutuna göre süresi dolar. Şimdilik yalnızca görseller.
- **Kurulum ve güncellemeler:** Kullanıcı başına kuran ve kendini kaldırma programı olarak kopyalayan ayrı, küçük bir Rust exe'sidir. WinHTTP, başlangıçta ve 6 saatte bir GitHub Releases'i denetler; kurulu kopyalar kaldırma programını ve Uygulamalar ve özelliklerdeki sürümü de günceller.
- **Tanılama:** sürüm derlemesi, uygulama sürümü, işletim sistemi, CPU, bellek, GPU ve ekran bilgileriyle başlayan zaman damgalı bir günlüğü `%TEMP%\clipo-trace.log` dosyasına yazar.

Paketlenmiş üçüncü taraf varlıklar:

| Varlık | Kaynak | Lisans |
|---|---|---|
| Outfit yazı tipi | google/fonts | SIL Open Font License 1.1 |
| Lucide simgeleri | lucide.dev | ISC |
| Twemoji Mozilla bayrak glifleri (ABD/TR alt kümesi) | mozilla/twemoji-colr, Twemoji | CC BY 4.0 (görseller), Apache-2.0 (yazı tipi kodu) |
| Deklanşör sesi (camera-shutter-1-shot) | Woven SFX, assets.sfx.woven.video | CC0 1.0 |

clipo MIT lisanslıdır. Bkz. [LICENSE](LICENSE). `assets/icon.png` clipo'nun kendi simgesidir; `.ico` dosyaları `scripts\` içindeki betiklerle bu simgeden veya kurulum görselinden üretilir.

</details>

<p align="center">
  <a href="https://discord.gg/vvUypX7QF7">Discord</a> · <a href="CONTRIBUTING.md">Katkıda bulun</a> · <a href="SECURITY.md">Güvenlik</a> · <a href="CHANGELOG.md">Değişiklikler</a> · <a href="LICENSE">MIT Lisansı</a>
</p>
