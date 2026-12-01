<div align="center">
  <img src="assets/logo/mark.svg" width="96" height="96" alt="Polynya logosu">
  <h1>Polynya</h1>
  <p><b>Windows 11 görev çubuğunda yaşayan hafif bir başlatıcı</b></p>
  <p>
    Başlatıcı · Saat ve hava durumu · Görselleştiricili müzik çalar · Bildirimler · Modüller
  </p>
  <p>
    <a href="README.md">English</a> · <b>Türkçe</b> ·
    <a href="README.ru.md">Русский</a> ·
    <a href="README.zh.md">简体中文</a> ·
    <a href="README.ja.md">日本語</a>
  </p>
  <p>
    <a href="docs/guide.md">Kullanım kılavuzu (İngilizce)</a> ·
    <a href="docs/module-api.md">Modül API'si (İngilizce)</a> ·
    <a href="https://github.com/lyoraeth/polynya/releases">İndir</a>
  </p>
</div>

---

<p align="center"><img src="assets/screenshots/demo.webp" width="100%" alt="Windows 11 görev çubuğunda Polynya"></p>

Polynya, Windows 11 görev çubuğundaki boş alana yerleşen yerel bir Rust uygulamasıdır. `Alt+Space` ile uygulamaları, dosyaları ve hesaplamaları arayın; saat, hava durumu, medya denetimleri ve bildirimler görev çubuğunda görünür kalır. Uygulama Electron veya WebView kullanmaz; boşta ana iş parçacığı olay bekler ve çizim yalnızca animasyon sırasında yapılır.

Arayüz Türkçesi dahildir. Windows görüntüleme dili Türkçeyse otomatik seçilir; ayrıca Ayarlar'daki **Dil** seçeneğinden **Türkçe**'yi seçebilir veya `config.ini` dosyasına `language = tr` yazabilirsiniz. Dil değişikliği yeniden başlatma sonrasında uygulanır.

Görev çubuğundaki ortalanmış simge grubunun boş alanını ölçen arka plan denetimi artık saniyede bir yerine iki saniyede bir çalışır; böylece bu geometri okumalarının sıklığı yarıya iner.

## Kurulum

**Gereksinim:** Windows 11 (x64 veya ARM64).

```powershell
winget install --id lyoraeth.Polynya --exact --source winget
```

Alternatif olarak [GitHub Releases](https://github.com/lyoraeth/polynya/releases) sayfasından kurulum dosyasını veya taşınabilir paketi indirin. Winget kurulumu, dosya araması için gerekli Everything bağımlılığını da yükler.

## Temel özellikler

- **Başlatıcı:** uygulama arama, Everything üzerinden dosya arama, hesap makinesi ve para birimi dönüştürücü.
- **Saat ve hava durumu:** konuma göre şehir algılama, saatlik ve üç günlük tahmin.
- **Medya oynatıcı:** Windows medya oturumlarıyla uyumlu; görselleştirici yalnızca etkin oynatıcının sesini analiz eder.
- **Bildirim yığını ve modüller:** terminal komutlarının tamamlanması, betikler ve uzantılar için.
- **Erişilebilirlik:** Narrator, NVDA ve JAWS için UI Automation desteği.

## Geliştirme

Rust araç zincirini kurduktan sonra depoyu klonlayıp `cargo build` çalıştırın. Ayrıntılı kullanım ve modül belgeleri şimdilik İngilizcedir: [kullanım kılavuzu](docs/guide.md), [modül API'si](docs/module-api.md) ve [mimari](docs/architecture.md).
