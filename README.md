# VK Tiny

**Самый лёгкий десктопный плеер для VK Музыки на Windows и Linux** — один портативный файл на чистом Rust, без браузера, Electron и WebView2.

- **~10 МБ ОЗУ** даже на библиотеке из 3 200+ треков — в **50 раз легче**, чем открытая вкладка браузера.
- **~1,2 МБ** — один исполняемый файл (`vktiny.exe`), запускается мгновенно и не требует установки.
- **Почти не трогает процессор** — работает незаметно на фоне игр и любых программ.

| Плеер | ОЗУ | Размер | Установка |
| --- | :---: | :---: | :---: |
| **VK Tiny** | **~10 МБ** | **~1,2 МБ** | **Не нужна** |
| Electron-плееры | ~250–500 МБ | 150–400 МБ | Нужна |
| Вкладка браузера | ~500–700 МБ | — | Браузер |

## Скриншоты

![Полный режим с обложками](screenshots/full.png)

<details>
<summary><b>Другие скриншоты</b> (эквалайзер, компактные режимы и классический вид)</summary>

### Компактные и мини-режимы

| Компактный с очередью | Мини с очередью | Ультра-мини |
| :---: | :---: | :---: |
| ![Компактный режим с очередью](screenshots/queue.png) | ![Мини-режим с очередью](screenshots/mini_queue.png) | ![Ультра-мини плеер с обложкой](screenshots/mini.png) |

### Эквалайзер и DSP

![Эквалайзер VK Tiny](screenshots/eq.png)

### Классический вид (однострочный, без обложек в списках)

![Классический полный режим](screenshots/classic_full.png)

| Классический компактный с очередью |
| :---: |
| ![Классический компактный режим с очередью](screenshots/classic_queue.png) |

</details>

## Возможности

### Управление мышью и ПКМ
- **ПКМ по треку в списке** — поставить следующим в очередь, не сбивая текущий.
- **ПКМ по треку в очереди** — мгновенно удалить; **перетаскивание** — менять порядок с автопрокруткой у краёв.
- **ПКМ по шапке колонок** — скрыть или показать `#` и `Время`.
- **ПКМ по нижней панели\заголовку окна** — сохранить трек в **MP3/AAC**, **Перемешать всё**, **Поверх всех окон**, **Мини / Полный**, **В трей**.

### Интерфейс и адаптивность
- **4 режима окна без тумблеров** — тянете край: полный 3-панельный → компактный с очередью → мини с очередью → ультра-мини карточка с обложкой.
- **Два стиля списков** — современный двухстрочный с чёткими `1:1` округлыми обложками **36×36** (сжатый `.img`-кэш, подшарпивание без мыла на любом DPI) и кэшируемыми обложками плейлистов (`22×22` или векторные SDF-иконки), либо классический однострочный.
- **Удобный сайдбар** — крупная кнопка **«Моя музыка»** сверху, двойной клик по плейлисту сразу запускает воспроизведение.
- **Чёткая векторная графика** — аналитический SDF-антиалиасинг кнопок, иконок и ползунков без мыла на любом DPI.
- **Трёхрежимный повтор** — Выкл / Вся очередь / Один трек (подсветка с `1` и без `1`), плюс кнопка `+`/удалить прямо рядом с громкостью.
- **«Все обложки в ОЗУ»** — опция в `⚙` с точным весом в МБ, чтобы при быстрой прокрутке обложки не догружались на глазах.
- **Живые разделители и колонки** — тянутся границы плейлистов и очереди; в однострочном виде двигаются все 3 колонки (`#`, `Исполнитель`, `Название`, `Время`)
- **Цвет акцента Windows** — кнопки, ползунок и активный трек подстраиваются под вашу тему системы.
- **Бегущая строка и запуск без вспышки** — длинные названия плавно прокручиваются, окно сразу открывается тёмным.

### Встроенный эквалайзер и DSP (Windows)
- **10-полосный параметрический эквалайзер** (`f64`, ±12 дБ) с графиком АЧХ, предусилителем и автопонижением (Auto-headroom).
- **Усиление баса и ВЧ** — многоступенчатый Bass Boost (sub-shelf + punch + анти-бубнёж + мягкая теплота) и плавный Treble-shelf.
- **AutoEQ под наушники** — импорт профилей `ParametricEQ` / `GraphicEQ` из файла или буфера обмена.
- **Кроссфид (BS2B), компрессор и лимитер** — 3 режима компрессии (`Речь` / `Ночь` / `Шумно`), прозрачный лимитер после громкости и мягкий защитный потолок против пампинга Windows.
- **Профили и свои пресеты** — общий профиль, автоматические профили по аудиоустройствам, создание именованных профилей и сохранение своих пресетов.

### Поиск, звук и автономность
- **Двойной поиск** — одна строка сразу фильтрует библиотеку и ищет по всему ВК (`Enter` — мгновенный запрос). У очереди — свой фильтр прямо в шапке.
- **Засыпает в простое** — на паузе и в трее отключает таймеры и сбрасывает лишнюю память (до ~1–3 МБ).
- **Помнит всё** — очередь, историю, позицию в треке, громкость, размеры панелей и колонок, режим окна.

### Вход, система и приватность
- **QR-вход с 6-значным кодом** — прямо в окне плеера без браузера. Зашифрованная сессия не слетает при смене IP; есть запасной вход по кукам.
- **Поверх всех окон** — держится над играми и браузером (в заголовке сразу видно `[Поверх]`).
- **Нативно на Windows и Linux** — на Windows: медиа-виджет Windows 10/11 с обложкой (наушники, Rainmeter, Wallpaper Engine), кнопки в превью панели задач, глобальные медиа-клавиши; на Linux: нативный **GTK4** (**Wayland + X11** без XWayland) и **MPRIS2** (GNOME/KDE/Waybar, `playerctl`, наушники и медиа-клавиши).
- **Статусы, скробблинг и язык** — трансляция в статус VK, **ListenBrainz** (со своим токеном), Discord Rich Presence, **RU / EN** на лету, проверка обновлений по кнопке.
- **Без телеметрии** — ни рекламы, ни серверов автора, запросы идут только напрямую в VK.

## Вход в аккаунт

1. Нажмите **⚙ → Войти / QR-код**.
2. Отсканируйте QR-код приложением VK на телефоне и подтвердите вход.

Данные входа хранятся локально: на Windows в `%LOCALAPPDATA%\VkMusicLite\session.dat` (шифрование DPAPI), на Linux в `~/.config/vktiny/session.dat` (права `0600`). Если телефона нет рядом — нажмите в окне входа **«Нет телефона»** и вставьте куки (`F12 → Network → Doc → F5 → Copy as cURL`).

## Скачать

- **Windows:** `vktiny.exe` (~1,2 МБ, без установки) и `SHA256SUMS.txt`
- **Linux (x86_64):** `vktiny-linux-x86_64` *(П.С.: Linux-версия пока не обновлялась — эквалайзер и последние UI-улучшения сейчас только на Windows)*

**[GitHub Releases](https://github.com/zxc5564/vk-tiny/releases)**

### Запуск на Linux
Нужны системные библиотеки GTK4 и ALSA (OpenSSL не нужен — используется встроенный `rustls`; на Ubuntu/Fedora/GNOME почти всё уже стоит):
- **Arch / CachyOS:** `sudo pacman -S --needed gtk4 alsa-lib`
- **Ubuntu / Debian:** `sudo apt install libgtk-4-1 libasound2`
- **Fedora:** `sudo dnf install gtk4 alsa-lib`

```bash
chmod +x vktiny-linux-x86_64
./vktiny-linux-x86_64
```

## Сборка из исходников

**Windows** (Rust MSVC + Windows SDK):

```powershell
cargo test
cargo build --release
```

Готовый файл появится в `target\release\vktiny.exe`.

**Linux** (Rust + `pkg-config`, `gtk4`, `alsa-lib`):

```bash
cargo test
cargo build --release
```

Готовый файл появится в `target/release/vktiny`.

## English

**VK Tiny** is the lightest native **VK Music desktop player for Windows and Linux** — written in pure Rust with zero Electron, zero WebView2, and zero browser overhead.

- **~10 MB RAM** on Windows even with 3,200+ tracks loaded (**50× lighter** than a browser tab), **~1.2 MB executable**, practically invisible CPU usage in the background of games and apps.
- **Built-in 10-band EQ & DSP (Windows):** `f64` biquads with live FR curve, preamp, optional auto-headroom, multi-stage bass boost, treble shelf, **AutoEQ** import (`ParametricEQ`/`GraphicEQ`), **BS2B crossfeed**, compressor (`Speech`/`Night`/`Loud`), transparent post-volume limiter, per-device & custom named profiles, and custom saved presets.
- **Crisp SDF vector UI & 1:1 covers (Windows):** anti-aliased vector icons and sliders at any DPI, single-pass decoded **36×36** list covers (compressed `.img` cache, adaptive unsharp, zero double-resize blur), persistently cached **22×22** playlist covers with SDF fallback icons, prominent **My Music** button, double-click playlist to play, 3-state Repeat (**Off / Queue / One**), `+`/delete right next to the volume slider, single-instance guard, and flicker-free tray restore.
- **Native Linux (GTK4, Wayland + X11):** full port with **MPRIS2** (GNOME/KDE/Waybar media widgets, `playerctl`, media keys), virtualized lists, rounded covers, QR login, dual search, queue drag-and-drop, MP3/AAC export, ListenBrainz, and Discord Rich Presence over Unix sockets. *(Note: the Linux build has not been updated with the new EQ and latest Windows UI changes yet.)*
- **Right-click & mouse power:** right-click a track to play next, right-click a queue item to remove, drag-and-drop queue reordering, right-click headers to toggle `#` / `Time`, right-click the player for MP3/AAC export, shuffle all, always-on-top, mini mode, and hide-to-tray, plus `+` / delete right in the bar to manage My Music.
- **4 window modes, zero toggles:** drag to morph between full 3-panel, compact queue, mini queue, and ultra-mini cover card; switch between modern two-line view with rounded covers (plus *All covers in RAM* showing exact MB) and classic one-line view with all 3 column dividers resizable.
- **Built for daily comfort:** split local + global VK search plus a separate queue filter, next-track prefetch, auto-reconnect & instant skip of unavailable tracks, live output-device switching, idle sleep (~1–3 MB in tray/pause on Windows), dark launch with zero white flash, and full session persistence.
- **Auth & integrations:** QR login with 6-digit phone confirmation (DPAPI-encrypted on Windows, `0600` on Linux, cookie fallback), Windows media overlay / Linux MPRIS2, global media keys, Windows accent color, scrolling title, **ListenBrainz** scrobbling, VK status broadcast, Discord Rich Presence, RU/EN UI, and zero telemetry.
- Download: **[github.com/zxc5564/vk-tiny/releases](https://github.com/zxc5564/vk-tiny/releases)**.

## Лицензия

[MIT](LICENSE) © 2026 **zxc5564**. Неофициальный клиент, не связан с VK — используется «как есть».
