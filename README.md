# lintel

Debian / Niri (Wayland) için tamamen saf Rust ile yazılmış, düşük bellekli, olay güdümlü (boşta sıfır yüzey / sıfır uyanma) bildirim yöneticisi.

## Özellikler
- `org.freedesktop.Notifications` v1.2 D-Bus sunucusu (`zbus`)
- Soft-Edge koyu tema, dinamik boyutlu kartlar, Türkçe/Unicode kelime sarma
- `replaces_id`, `synchronous` / `x-canonical-private-synchronous` yerinde güncelleme ve ilerleme çubuğu (`value`)
- Etkileşimli aksiyon düğmeleri, fare üzerine gelince (`hover`) süre duraklatma
- `image-data`, `image-path` ve `Papirus-Dark` SVG/PNG ikon desteği
- Tekrarlayan bildirim birleştirme (`×N` rozeti) ve taşma göstergesi (`+N bildirim daha`)
- `~/.config/lintel/config.toml` üzerinden `[[rules]]` kural motoru ve sıfır-uyanmalı hot-reload
- `ledge` durum çubuğu için canlı JSON akışı (`lintel subscribe`)

## Sık Kullanılan Komutlar

    lintel                     # Arka plan servisini başlatır
    lintel dismiss             # En üstteki bildirimi kapatır
    lintel dismiss-all         # Tüm bildirimleri kapatır
    lintel restore             # Kapatılan son bildirimi geri çağırır
    lintel invoke              # En üstteki bildirimin varsayılan/ilk aksiyonunu tetikler
    lintel list --json         # Ekrandaki aktif bildirimleri listeler
    lintel dnd toggle          # Rahatsız Etme modunu açar/kapatır
    lintel status --json       # Anlık durum (aktif, geçmiş, dnd)
    lintel subscribe           # Değişim oldukça satır bazlı JSON akışı (ledge için)
    lintel history --limit 10  # Geçmişi gösterir (--clear ile temizler)
    lintel reload              # config.toml dosyasını anında yeniden yükler
    lintel init-config         # Varsayılan config.toml dosyasını oluşturur

## Örnek Niri Kısayolları (`~/.config/niri/config.kdl`)

    spawn-at-startup "lintel"

    binds {
        Mod+Shift+N { spawn "lintel" "dismiss"; }
        Mod+Ctrl+N  { spawn "lintel" "restore"; }
        Mod+Alt+N   { spawn "lintel" "dnd" "toggle"; }
    }
