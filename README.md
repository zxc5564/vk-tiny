# VK Tiny

**Лёгкий десктопный плеер для VK Музыки (ВК Музыка) на ПК с Windows** — полностью открытый код на чистом Rust (Win32 GDI + WASAPI), без браузера, Electron и WebView2.

- **ОЗУ:** ~2 МБ на старте, ~7–12 МБ при воспроизведении (как в Диспетчере задач).
- **CPU:** ~0% в простое.
- **Размер `.exe`:** ~1.9 МБ — один файл со встроенной иконкой, без установки.
- **Без аудиокэша на диске:** MP3 и HLS идут потоком прямо в ОЗУ, SSD/HDD не расходуется.

| | ОЗУ | Размер |
| --- | :---: | :---: |
| Chrome / Electron | ~500–700 МБ | 150–400 МБ |
| **VK Tiny** | **~2–12 МБ** | **~1.9 МБ** |

## Скриншоты

![Полный режим](screenshots/full.png)

| Компактный с очередью | Мини-режим |
| :---: | :---: |
| ![Компактный режим с очередью](screenshots/queue.png) | ![Мини-режим](screenshots/mini.png) |

## Возможности

- **Воспроизведение:** Direct MP3 и HLS `.m3u8` (AES-128-CBC + MPEG-TS) с предзагрузкой следующего трека, обложками `48×48` (Windows WIC) и сохранением текущего трека в MP3 по ПКМ.
- **Библиотека и миксы:** быстрый локальный кэш списка треков (догружает только новые), «Моя музыка», плейлисты и персональные подборки ВК (*Для вас*, *Открытия*, *Новинки*).
- **Поиск:** одновременно ищет по вашей библиотеке и по всему ВК; для очереди свой фильтр (в узком режиме переносится в верхнюю строку).
- **Очередь:** история прослушанного, добавление и удаление по ПКМ (повторы сохраняются), drag-and-drop перестановка, перемешивание (Fisher–Yates) и повтор.
- **Интеграция с Windows:** кнопки управления в превью панели задач (`ITaskbarList3`), глобальные медиа-клавиши, акцент цвета темы Windows (переключаемый), бегущая строка для длинных названий, сворачивание в трей, режим «Поверх всех окон».
- **Вход и настройки (⚙):** встроенный вход по QR-коду (без браузера и WebView2, сессия не слетает при смене IP), трансляция в статус VK, Discord Rich Presence (через named pipe, без лишних библиотек), русский и английский интерфейс, запоминание размера окна, восстановление последнего трека и позиции, проверка обновлений на GitHub по запросу.

## Вход в аккаунт

1. Нажмите **⚙ → Войти / QR-код**.
2. Отсканируйте QR-код приложением VK на телефоне и подтвердите вход.

Полученный `access_token` шифруется средствами **Windows DPAPI** и хранится локально в `%LOCALAPPDATA%\VkMusicLite\session.dat`. В отличие от браузерных кук, токен не привязан к IP — не слетает при перезагрузке роутера, смене провайдера или VPN. Если телефона под рукой нет, в окне входа есть запасная кнопка **«Нет телефона»** (вход по кукам `Copy as cURL` из `F12 → Network → Doc → F5`). Никаких серверов автора и телеметрии — все запросы идут напрямую в VK.

## Скачать

Готовый `vktiny.exe` (~1.9 МБ, установка не требуется) и `SHA256SUMS.txt`: **[Releases → Latest](https://github.com/zxc5564/vkmusicSUPERLITE/releases/latest)**.

## Сборка из исходников

Нужны Windows, Rust (MSVC) и Windows SDK (`rc.exe` для встраивания иконки):

```powershell
cargo test
cargo build --release
```

Готовый файл: `target\release\vktiny.exe`.

## English

**VK Tiny** is a lightweight, open-source native **VK Music desktop player for Windows** (minimal VK audio client) written in pure Rust (Win32 GDI + WASAPI + Windows WIC, no Electron or WebView2). Built as a fast, low-RAM alternative to running VK Music in a browser tab.

- **~2 MB RAM idle**, **~7–12 MB streaming**, **~0% idle CPU**, **~1.9 MB standalone `.exe`**, zero audio disk cache.
- Direct MP3 & HLS `.m3u8` (AES-128-CBC), next-track prefetch, `48×48` album covers, native in-window QR login (no WebView2, IP-independent token stored with Windows DPAPI, optional F12 cookie fallback), VK status broadcast & play events, incremental playlist cache, VK algorithmic mixes, split local + global VK search, queue with history & drag-and-drop, add/delete library tracks, MP3 export, taskbar thumbnail controls, Windows accent color, scrolling title, Discord Rich Presence, session & window-size restore, RU/EN interface, on-demand update check, system tray, and global media keys.

## Лицензия

[MIT](LICENSE) © 2026 **zxc5564**. Неофициальный клиент, не связан с VK — используется «как есть».
