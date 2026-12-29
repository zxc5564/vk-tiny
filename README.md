# VK Tiny

**Самый лёгкий десктопный плеер для VK Музыки на Windows** — один портативный файл на чистом Rust, без браузера, Electron и WebView2.

- **~10 МБ ОЗУ** даже на библиотеке из 3 200+ треков — в **50 раз легче**, чем открытая вкладка браузера.
- **~2 МБ** — один `.exe`, запускается мгновенно и не требует установки.
- **Почти не трогает процессор** — работает незаметно на фоне игр и любых программ.

| Плеер | ОЗУ | Размер | Установка |
| --- | :---: | :---: | :---: |
| **VK Tiny** | **~10 МБ** | **~2 МБ** | **Не нужна** |
| Electron-плееры | ~250–500 МБ | 150–400 МБ | Нужна |
| Вкладка браузера | ~500–700 МБ | — | Браузер |

## Скриншоты

### Современный вид (двухстрочный с обложками)

![Полный режим с обложками](screenshots/full.png)

| Компактный с очередью | Мини с очередью | Ультра-мини |
| :---: | :---: | :---: |
| ![Компактный режим с очередью](screenshots/queue.png) | ![Мини-режим с очередью](screenshots/mini_queue.png) | ![Ультра-мини плеер с обложкой](screenshots/mini.png) |

### Классический вид (однострочный, без обложек в списках)

![Классический полный режим](screenshots/classic_full.png)

| Классический компактный с очередью |
| :---: |
| ![Классический компактный режим с очередью](screenshots/classic_queue.png) |

## Возможности

- **Два стиля интерфейса.** Включите современный двухстрочный вид со скруглёнными обложками или оставьте классический компактный список — переключается в один клик в **⚙**.
- **Живой адаптивный размер.** Просто тяните край окна: плеер сам переходит из полного 3-панельного вида в компактную очередь, мини-плеер и ультра-мини карточку с обложкой — никаких лишних переключателей.
- **Мгновенный старт и плавный звук.** Треки запускаются без задержек, следующий подгружается заранее, а при переключении наушников или колонок в Windows звук сам переходит на новое устройство без перезапуска.
- **Вся ваша VK Музыка и рекомендации.** «Вся музыка», плейлисты и персональные подборки (*Для вас*, *Новый год*, *Открытия*, *Новинки*). Новые треки подгружаются автоматически при запуске.
- **Двойной поиск.** Ищет сразу и по вашей библиотеке, и по всему ВК. У очереди — свой отдельный фильтр прямо в заголовке.
- **Умная очередь.** История прослушанного, перетаскивание треков мышкой, добавление и удаление по ПКМ, перемешивание и повтор. Очередь, позиция и размер окна запоминаются при закрытии и даже при выключении ПК.
- **Сохранение на ПК.** Любой текущий трек можно сохранить по ПКМ в MP3 (или AAC, если ВК отдаёт такой формат).
- **Встроенный вход по QR.** Отсканируйте код приложением VK на телефоне — и готово. Сессия шифруется средствами Windows и **не слетает** при перезагрузке роутера или смене IP. Если телефона нет под рукой, есть запасной вход по кукам.
- **Всё как в нативном плеере Windows.** Медиа-виджет Windows 10/11 с обложкой и управлением (работает с наушниками, Rainmeter, Wallpaper Engine и бесплатным скробблером Pano Scrobbler → Last.fm), кнопки в превью панели задач, глобальные медиа-клавиши, сворачивание в трей, режим «Поверх всех окон», цвет акцента под вашу тему Windows, плавная бегущая строка для длинных названий.
- **Интеграции и комфорт.** Трансляция играющего трека в статус VK, отображение в Discord (Rich Presence), запись прослушиваний в историю VK, переключение русского и английского языка на лету, проверка обновлений по кнопке.
- **Приватность.** Никаких серверов автора, рекламы и телеметрии — все запросы идут напрямую в VK.

## Вход в аккаунт

1. Нажмите **⚙ → Войти / QR-код**.
2. Отсканируйте QR-код приложением VK на телефоне и подтвердите вход.

Данные входа хранятся локально в `%LOCALAPPDATA%\VkMusicLite\session.dat` в зашифрованном виде. Если телефона нет рядом — нажмите в окне входа **«Нет телефона»** и вставьте куки (`F12 → Network → Doc → F5 → Copy as cURL`).

## Скачать

Готовый `vktiny.exe` (~2 МБ, без установки) и `SHA256SUMS.txt`: **[GitHub Releases](https://github.com/zxc5564/vk-tiny/releases)**.

## Сборка из исходников

Нужны Windows, Rust (MSVC) и Windows SDK (`rc.exe` для иконки):

```powershell
cargo test
cargo build --release
```

Готовый файл появится в `target\release\vktiny.exe`.

## English

**VK Tiny** is the lightest native **VK Music desktop player for Windows** — a single portable executable written in pure Rust with zero Electron, zero WebView2, and zero browser overhead.

- **~10 MB RAM** even with 3,200+ tracks loaded (**50× lighter** than a browser tab), **~2 MB `.exe`**, practically invisible CPU usage in the background of games and apps.
- Switch between a **modern two-line view with rounded covers** and a **classic compact one-line list** in one click.
- **Fluid responsive layout** that automatically morphs from full 3-panel mode to compact queue, mini-player, and ultra-mini cover card as you resize.
- Instant playback with next-track prefetch, seamless output-device switching, personal VK mixes, split local + global VK search, queue history with drag-and-drop & full persistence, and right-click MP3/AAC export.
- Built-in **QR code login** (no browser needed, IP-independent encrypted session, optional cookie fallback), **Windows accent color**, **taskbar controls**, **global media keys**, **tray mode**, **always-on-top**, **scrolling title**, **VK status broadcast**, **Discord Rich Presence**, **RU/EN UI**, and zero telemetry.
- Download: **[github.com/zxc5564/vk-tiny/releases](https://github.com/zxc5564/vk-tiny/releases)**.

## Лицензия

[MIT](LICENSE) © 2026 **zxc5564**. Неофициальный клиент, не связан с VK — используется «как есть».
