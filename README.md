# VK Tiny

**Лёгкий десктопный плеер для VK Музыки (ВК Музыка) на ПК с Windows** — написан на чистом Rust (Win32 GDI + WASAPI), чтобы слушать музыку из ВКонтакте без браузера, Electron и WebView2.

- **ОЗУ:** ~2 МБ на старте, ~10–15 МБ при воспроизведении (как в Диспетчере задач).
- **CPU:** ~0% в простое.
- **Размер `.exe`:** ~1.9 МБ — один файл, без установки.
- **Без аудиокэша на диске:** MP3 и HLS идут потоком прямо в ОЗУ, SSD/HDD не расходуется.

| | ОЗУ | Размер |
| --- | :---: | :---: |
| Chrome / Electron | ~500–700 МБ | 150–400 МБ |
| **VK Tiny** | **~2–15 МБ** | **~1.9 МБ** |

## Скриншоты

![Полный режим](screenshots/full.png)

| Компактный с очередью | Мини-режим |
| :---: | :---: |
| ![Компактный режим с очередью](screenshots/queue.png) | ![Мини-режим](screenshots/mini.png) |

## Возможности

- **Воспроизведение:** Direct MP3 и HLS `.m3u8` (AES-128-CBC + MPEG-TS) с предзагрузкой следующего трека и обложками `48×48` (Windows WIC).
- **Библиотека и миксы:** быстрый локальный кэш списка треков (догружает только новые), «Моя музыка», плейлисты и персональные алгоритмические подборки ВК (*Для вас*, *Открытия*, *Новинки*).
- **Поиск:** одновременно ищет по вашей библиотеке и по всему ВК; для очереди есть свой фильтр.
- **Очередь:** история прослушанного, добавление по ПКМ (с сохранением повторов), удаление по ПКМ, перетаскивание треков мышкой, перемешивание (Fisher–Yates) и повтор.
- **Управление:** добавление и удаление треков в «Мою музыку», глобальные медиа-клавиши, режим «Поверх всех окон», сворачивание в трей.
- **Адаптивное окно:** от полного трёхпанельного вида до компактной очереди и мини-плеера.

## Вход в аккаунт

1. Откройте [vk.ru](https://vk.ru) в браузере → `F12` → **Network**.
2. Фильтр **Doc** → `F5` (останется 1 строка).
3. **ПКМ → Copy → Copy as cURL** (`bash` или `cmd`).
4. Вставьте в окно входа и нажмите **«Войти»**.

Сессия шифруется средствами **Windows DPAPI** и хранится локально в `%LOCALAPPDATA%\VkMusicLite\session.dat`.

## Скачать

Готовый `vktiny.exe` (~1.9 МБ, установка не требуется): **[Releases → Latest](https://github.com/zxc5564/vkmusicSUPERLITE/releases/latest)**.

## Сборка из исходников

Нужны Windows, Rust (MSVC) и Windows SDK (`rc.exe` для встраивания иконки):

```powershell
cargo test
cargo build --release
```

Готовый файл: `target\release\vktiny.exe`.

## English

**VK Tiny** is a lightweight native **VK Music desktop player for Windows** (minimal VK audio client) written in pure Rust (Win32 GDI + WASAPI + Windows WIC, no Electron or WebView2). Built as a fast, low-RAM alternative to running VK Music in a browser tab.

- **~2 MB RAM idle**, **~10–15 MB streaming**, **~0% idle CPU**, **~1.9 MB standalone `.exe`**, zero audio disk cache.
- Direct MP3 & HLS `.m3u8` (AES-128-CBC), next-track prefetch, `48×48` album covers, incremental playlist cache, VK algorithmic mixes, split local + global VK search, queue with history and drag-and-drop, add/delete library tracks, adaptive mini-mode, always-on-top, system tray, and global media keys.

## Лицензия

[MIT](LICENSE) © 2026 **zxc5564**. Неофициальный клиент, не связан с VK — используется «как есть».
