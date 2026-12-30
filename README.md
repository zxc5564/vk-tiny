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

### Управление мышью и ПКМ
- **ПКМ по треку в списке** — поставить следующим в очередь, не сбивая текущий.
- **ПКМ по треку в очереди** — мгновенно удалить; **перетаскивание** — менять порядок с автопрокруткой у краёв.
- **ПКМ по шапке колонок** — скрыть или показать `#` и `Время`.
- **ПКМ по нижней панели** — сохранить трек в **MP3/AAC**, **Перемешать всё**, **Поверх всех окон**, **Мини / Полный**, **В трей**.
- **ПКМ по заголовку окна** — **Поверх всех окон** и **Мини / Полный** прямо в системном меню.
- **ПКМ по иконке в трее** — пульт управления без разворачивания (при наведении виден текущий трек).
- **Кнопка `+` / корзина в плеере** — добавить чужой трек из поиска ВК или «Для вас» в «Мою музыку» (или удалить свой с подтверждением) в один клик.

### Интерфейс и адаптивность
- **4 режима окна без тумблеров** — тянете край: полный 3-панельный → компактный с очередью → мини с очередью → ультра-мини карточка с обложкой.
- **Два стиля списков** — современный двухстрочный с округлыми обложками или классический однострочный.
- **«Все обложки в ОЗУ»** — опция в `⚙` с точным весом в МБ, чтобы при быстрой прокрутке обложки не догружались на глазах.
- **Живые разделители и колонки** — тянутся границы плейлистов и очереди; в однострочном виде двигаются все 3 колонки (`#`, `Исполнитель`, `Название`, `Время`) с сохранением; `#` сам расширяется только когда на экране треки `1000+`.
- **Скроллбар без срывов** — на 3 000+ треках можно кликнуть в любое место полосы прокрутки и вести мышь в сторону, ползунок не отпрыгивает назад.
- **Цвет акцента Windows** — кнопки, ползунок и активный трек подстраиваются под вашу тему системы.
- **Бегущая строка и запуск без вспышки** — длинные названия плавно прокручиваются, окно сразу открывается тёмным.

### Поиск, звук и автономность
- **Двойной поиск** — одна строка сразу фильтрует библиотеку и ищет по всему ВК (`Enter` — мгновенный запрос). У очереди — свой фильтр прямо в шапке.
- **Плейлисты и подборки ВК** — «Вся музыка», свои и сохранённые чужие плейлисты, *Для вас*, *Новый год*, *Открытия*, *Новинки*.
- **Предзагрузка и живучий поток** — следующий трек качается заранее, при обрыве сети поток сам переподключается, а недоступные в ВК треки пропускаются мгновенно без зависаний.
- **Смена наушников ↔ колонок на лету** — переключили вывод звука в Windows, музыка сама ушла туда без перезапуска.
- **Засыпает в простое** — на паузе и в трее отключает таймеры и сбрасывает лишнюю память (до ~1–3 МБ).
- **Помнит всё** — очередь, историю, позицию в треке, громкость, размеры панелей и колонок, режим окна.

### Вход, Windows и приватность
- **QR-вход с 6-значным кодом** — прямо в окне плеера без браузера (если VK просит код с телефона, поле ввода появляется само). Зашифрованная сессия не слетает при смене IP; есть запасной вход по кукам.
- **Поверх всех окон** — держится над играми и браузером (в заголовке сразу видно `[Поверх]`).
- **Интеграция с Windows** — медиа-виджет Windows 10/11 с обложкой (наушники, Rainmeter, Wallpaper Engine), кнопки в превью панели задач, глобальные медиа-клавиши.
- **Статусы и язык** — трансляция в статус VK, Discord Rich Presence, **RU / EN** на лету, проверка обновлений по кнопке.
- **Без телеметрии** — ни рекламы, ни серверов автора, запросы идут только напрямую в VK.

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
- **Right-click & mouse power:** right-click a track to play next, right-click a queue item to remove, drag-and-drop queue reordering with edge auto-scroll, right-click headers to toggle `#` / `Time`, right-click the player for MP3/AAC export, shuffle all, always-on-top, mini mode, and hide-to-tray, plus `+` / delete right in the bar to manage My Music.
- **4 window modes, zero toggles:** drag to morph between full 3-panel, compact queue, mini queue, and ultra-mini cover card; switch between modern two-line view with rounded covers (plus *All covers in RAM* showing exact MB) and classic one-line view with all 3 column dividers resizable.
- **Built for daily comfort:** split local + global VK search plus a separate queue filter, snap-free scrollbar dragging on 3,000+ tracks, next-track prefetch, auto-reconnect & instant skip of unavailable tracks, live output-device switching, idle sleep (~1–3 MB in tray/pause), dark launch with zero white flash, and full session persistence.
- **Native Windows & auth:** QR login with 6-digit phone confirmation (DPAPI-encrypted, IP-independent, cookie fallback), Windows media overlay with cover, taskbar preview buttons, global media keys, Windows accent color, scrolling title, VK status broadcast, Discord Rich Presence, RU/EN UI, and zero telemetry.
- Download: **[github.com/zxc5564/vk-tiny/releases](https://github.com/zxc5564/vk-tiny/releases)**.

## Лицензия

[MIT](LICENSE) © 2026 **zxc5564**. Неофициальный клиент, не связан с VK — используется «как есть».
