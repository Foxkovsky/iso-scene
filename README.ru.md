# IsoScene

[![IsoScene — Turn code into art. Обложка на угольном фоне с киноварным кругом и настоящим изометрическим пиксель-арт рендером мастерской поверх сдвинутого Blood-оттиска; строка кода размещает генератор](docs/cover.webp)](examples/workshop/workshop.scene)

**Turn code into art**

Опишите сцену небольшим C-подобным языком — IsoScene соберёт её в изометрический пиксель-арт 2:1, ортогональные виды, спрайты и карты.

[![CI](https://github.com/Foxkovsky/iso-scene/actions/workflows/ci.yml/badge.svg)](https://github.com/Foxkovsky/iso-scene/actions/workflows/ci.yml)
![Rust 1.85+](https://img.shields.io/badge/rust-1.85%2B-orange)
![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)

[English](README.md) · **Русский**

> **Статус: до 1.0.** Язык описан (черновик v1) и реализован полностью;
> синтаксис ещё может измениться до 1.0, ломающие изменения — с конвертером.

## Содержание

- [Галерея](#галерея)
- [Первая сцена](#первая-сцена)
- [Установка](#установка)
- [Язык коротко](#язык-коротко)
- [Материалы и Blood-фильтры](#материалы-и-blood-фильтры)
- [Что можно получить](#что-можно-получить)
- [Редакторы и агенты](#редакторы-и-агенты)
- [Гарантии](#гарантии)
- [Документация](#документация)
- [Разработка](#разработка)
- [Устройство репозитория](#устройство-репозитория)
- [Планы](#планы)
- [Лицензия](#лицензия)

## Галерея

Каждая иллюстрация на этой странице — настоящий рендер из исходников репозитория.
Мастерская на обложке — [examples/workshop/workshop.scene](examples/workshop/workshop.scene):
верстак, перфорированная панель, полки и переносной генератор, собранные из
примитивов. Ни одной растровой картинки для сцены не нарисовано.

### 1. Одна строка меняет сцену

В [studio.scene](examples/studio/studio.scene) кот спит на ковре. В
[cat-armchair.scene](examples/studio/cat-armchair.scene) одно размещение
пересаживает его в кресло; камера, свет, стиль и масштаб не меняются. Посадка
на сиденье проверена на текущем рендере.

| Кот на ковре | Кот в кресле |
| --- | --- |
| [![Кабинет с котом, спящим на ковре](examples/studio/studio.webp)](examples/studio/studio.scene) | [![Тот же кабинет с котом, спящим в кресле](examples/studio/cat-armchair.webp)](examples/studio/cat-armchair.scene) |

```diff
-place cat at (7.5, 10.5, 0) rot 0;
+place cat at (3.50, 10.25, 1.73) rot 90;
```

```bash
iso-scene render examples/studio/studio.scene --style pixel-art --palette 64 -o studio.png
iso-scene render examples/studio/cat-armchair.scene --style pixel-art --palette 64 \
  -o cat-armchair.png
```

### 2. Один объект, несколько проекций

Переносной дизельный генератор из
[generator.model](examples/workshop/generator.model) собран из пяти деталей —
трубчатой рамы, топливного бака, двигателя, генератора переменного тока и
панели управления — плюс бухта кабеля.
[generator.scene](examples/workshop/generator.scene) рендерит одну и ту же
геометрию в изометрии, сверху и сбоку.

![Изометрическая, верхняя и боковая проекции переносного генератора](examples/workshop/generator-views.webp)

```bash
iso-scene render examples/workshop/generator.scene --style pixel-art --palette 64 \
  -o generator.png
iso-scene render examples/workshop/generator.scene --view top -o generator-top.png
iso-scene render examples/workshop/generator.scene --view side --rotate 270 \
  -o generator-side.png
```

### 3. Одна модель, разная отделка

Один и тот же крупный кадр
([generator-close.scene](examples/workshop/generator-close.scene), масштаб 96,
`pixel-art`, палитра 64) без фильтра и с
[`filters/patina.blood`](filters/patina.blood). Сколы краски, ржавчина, грязь
и обнажённый металл считаются в пространстве модели по G-buffer, поэтому
износ остаётся привязан к геометрии. Стиль: `pixel-art --palette 64`. Фильтр:
`filters/patina.blood` с параметрами `seed=42`, `scale=3.2`, `rust=0.45`,
`wear=0.78`, `grime=0.16`, `metal=0.75`, `outline=1`.

![Базовый рендер и постаревший рендер с patina рядом, с увеличенными в 2 раза деталями бака и рамы](examples/workshop/generator-finish.webp)

> **Blood нужен только для фильтров.** Для базового рендера и
> [первой сцены](#первая-сцена) достаточно [установить CLI](#установка).
> Чтобы добавить потёртости, поместите `blood` в `PATH` или укажите путь к
> компилятору в `ISO_SCENE_BLOOD`. Выполните `iso-scene capabilities --json`
> и проверьте, что `extensions.blood_filters.available` равно `true`.

```bash
iso-scene render examples/workshop/generator-close.scene --style pixel-art --palette 64 \
  -o generator-base.png
iso-scene render examples/workshop/generator-close.scene --style pixel-art --palette 64 \
  --filter filters/patina.blood --filter-param seed=42 --filter-param scale=3.2 \
  --filter-param rust=0.45 --filter-param wear=0.78 --filter-param grime=0.16 \
  --filter-param metal=0.75 --filter-param outline=1 -o generator-patina.png
```

Обложка и обе галерейные плашки собраны из этих рендеров командой
`python3 tools/cover/build.py`; исходники, шрифты, seed и параметры —
в [tools/cover/README.md](tools/cover/README.md).

## Первая сцена

[`examples/first-scene.scene`](examples/first-scene.scene) описывает один ящик
и ставит его дважды:

```c
version 1;

material oak = "materials/oak.toml";
material steel = "materials/steel.toml";

object crate (1.4, 1.4) {
    box at (0.06, 0.06, 0) size (1.28, 1.28, 1.1) material oak;
    box at (0, 0, 1.1) size (w, d, 0.14) bevel 0.05 material oak;
    for i in 0..2 {
        box at (0, 0.16 + 1.08 * i, 0.14) size (0.1, 0.16, 0.96) material steel;
        box at (1.3, 0.16 + 1.08 * i, 0.14) size (0.1, 0.16, 0.96) material steel;
    }
    box at (0.14, 1.36, 0.42) size (1.12, 0.06, 0.2) material steel;
}

render iso;
scale 64;
canvas (4.2, 3.9, 3.2);
sun (135, 52);
ambient 0.36;
shadow (0.32, 0.55);
background transparent;

place crate at (0.45, 0.45, 0) rot 0;
place crate at (1.95, 1.4, 0) rot 90;
```

```bash
iso-scene render examples/first-scene.scene --style pixel-art --palette 64 -o crate.png
```

<img src="examples/first-scene.webp" width="340" alt="Два дубовых ящика со стальными полосами в изометрическом пиксель-арте">

Та же сцена в других видах и стилях (Blood по-прежнему не нужен):

```bash
iso-scene render examples/first-scene.scene -o crate.png            # обычная пиксельная изометрия
iso-scene render examples/first-scene.scene -o crate.svg            # изометрический SVG
iso-scene render examples/first-scene.scene --view top -o top.png   # ортогональный вид сверху
iso-scene render examples/first-scene.scene --rotate 90 -o side.png # другой изометрический бок
iso-scene render examples/first-scene.scene --style loft -o loft.png
iso-scene render examples/first-scene.scene --style maquette -o maquette.png
iso-scene render examples/first-scene.scene --style maquette --voxel 2 -o voxel.png
iso-scene render examples/first-scene.scene -o light.html           # интерактивный свет мышью
iso-scene render examples/first-scene.scene --pass albedo -o albedo.png
iso-scene render examples/first-scene.scene --pass normal -o normal.png
```

Для динамического 2D-освещения откройте полученный HTML в браузере и двигайте
источник света мышью; щелчок закрепляет положение. Два слоя PNG подходят для
[игрового шейдера](docs/backends.md#sprite-relighting).

## Установка

**Linux x64.** Скачайте [IsoScene 0.15.0](https://github.com/Foxkovsky/iso-scene/releases/tag/v0.15.0).
Архив CLI включает примеры, материалы и четыре фильтра. Расширение VS Code
содержит собственную копию CLI и фильтр Console. Для фильтров отдельно
установите компилятор Blood. Для обычной отрисовки достаточно CLI.

```bash
sha256sum -c SHA256SUMS
tar -xzf iso-scene-0.15.0-linux-x64.tar.gz
./iso-scene-0.15.0-linux-x64/iso-scene --version
code --install-extension ./iso-scene-0.15.0-linux-x64.vsix
```

Первая команда проверяет обе загрузки. Скачайте их вместе с `SHA256SUMS`
в одну папку. Для работы только в VS Code достаточно файла VSIX.

### Сборка из исходников

```bash
git clone https://github.com/Foxkovsky/iso-scene
cd iso-scene
cargo install --locked --path crates/scene-cli
```

Нужен Rust 1.85 или новее. Для CLI не нужны Python, Node и GPU. Для пересборки
иллюстраций README дополнительно нужны Python 3 с Pillow, Chromium, `cwebp`,
системные шрифты из [tools/cover/README.md](tools/cover/README.md), CLI
и компилятор Blood в `PATH` или `ISO_SCENE_BLOOD`.

## Язык коротко

Модели (`.model`) описывают переиспользуемые объекты; сцены (`.scene`)
подключают модели, расставляют их и выбирают проекцию. Все длины — в
**блоках**, клетках карты; `scale` (пикселей на блок) задаёт сцена, а не
модель.

```c
// desk.model
version 1;
material oak = "materials/oak.toml";
material steel = "materials/steel.toml";

object desk (5, 2) {                       // след w × d в блоках
    let leg = 0.16;
    box at (0.16, 0.16, 0) size (leg, leg, 2.8) material steel;
    mirror x;                              // четыре ножки из одной
    mirror y;
    box at (0, 0, 2.8) size (w, d, 0.16) material oak;
}
```

```c
// door.scene
version 1;
include "desk.model";

object door (2, 0.2) {
    box at (0, 0, 0) size (w, d, 4) material oak;
}

render iso;
scale 24;

animation open (t) frames 7 duration 100 once;

for i in 0..3 {
    place desk at (i * 6, 0, 0) rot 0 anchor back;
}
place door at (-3, 2, 0) turn 80 * t;      // петля — в локальной точке (0, 0) двери
```

Тела: `box`, `cyl`, `sphere`, `slantbox`, `slantcyl`, `ramp`. Ещё `let` /
`var`, `for`, `if`, `mirror`, типовые детали через `use` и `merge` для
бесшовных сварных поверхностей. `decal` кладёт плоский RGBA PNG на грань,
поэтому экраны, меловые рисунки и логотипы остаются рисунками, а не
выдавленными коробками:

```c
decal "textures/atm_screen.png" at (0.2, 2, 3) size (3, 1.6) facing +y glow 0.6;
decal "textures/matrix.png" at (0.2, 2, 4) size (3, 1.6) facing +y animation matrix;
```

Декаль может ссылаться на анимацию сцены: тогда её PNG — горизонтальная лента
кадров, а `iso-scene animate` рендерит нужный кадр. Материалы и декали могут
светиться: `emission = "#FFD9A0"` и `glow = 0..1` в TOML или `glow 0..1` на
декали. Изометрический бэкенд добавляет детерминированное свечение вокруг
таких пикселей; SVG и ортогональные виды сохраняют плоское изображение.

`iso-scene help <тема>` печатает нужный раздел спецификации; нормативный
текст — [docs/spec.md](docs/spec.md) и [docs/grammar.ebnf](docs/grammar.ebnf).

## Материалы и Blood-фильтры

Материалы — TOML-файлы, на которые ссылаются модели; встроенные имена (`wood`,
`metal`, `light`, `glass`, `dark`, `red`, `white`) работают без файлов.
Материал задаёт плоские тона, `roughness`, `metallic`, `specular`, `outline`,
`inner_outline_strength`, `outline_width`, процедурные текстуры `wood`,
`fabric`, `glass`, растровую альбедо-текстуру (`[texture].image`), `emission`
и `glow`. [examples/workshop/materials/](examples/workshop/materials) содержит
42 материала мастерской и генератора; контракт рендерера — в
[docs/backends.md](docs/backends.md).

**Blood-фильтры.**

```bash
iso-scene guide filters
iso-scene capabilities --json
iso-scene render examples/workshop/generator-close.scene --style pixel-art --palette 64 \
  --filter filters/patina.blood --filter-param seed=42 -o generator-patina.png
```

Встроенные фильтры в [filters/](filters/README.md) — необязательные ступени
одной цепочки:

- `patina.blood` — износ краски, ржавчина, грязь, металл, стекло и фаски в
  пространстве модели.
- `outline.blood` — внешний контур и рёбра по глубине, нормали, объекту и
  материалу.
- `palette.blood` — палитры 16/32/64/128 цветов с упорядоченным дизерингом
  Байера.
- `console.blood` — печатная отделка из 48 оттенков с холодными тенями,
  тёплыми светами, трёхмерным зерном в локальных координатах детали и
  упорядоченным дизерингом Байера. Параметры: `cells=8` (плотность зерна в
  ячейках на блок, 0.125–96), `dither=0.63` (0–1) и `mix=1` (0–1; `mix=0`
  полностью обходит ступень Console).

Одна проверенная команда для существующей сцены в стиле Maquette:

```bash
iso-scene render examples/studio/studio.scene --style maquette --supersample 1 \
  --filter filters/console.blood --filter-param cells=8 \
  --filter-param dither=0.63 --filter-param mix=1 -o studio-console.png
```

**Console в VS Code.** Откройте папку как доверенное рабочее пространство и
включите `isoScene.trustBloodFilters` (по умолчанию выключено). В панели
предпросмотра (`Scene: открыть предпросмотр`) раскройте **Эффекты → Console**
под кнопками `Pixel Art` / `Loft` / `Maquette`; блок виден на вкладках
**Изометрия**, **Как на карте**, **Примерка** и **Материалы**. В редакторе
сцены (`Scene: редактировать сцену`) он находится в правой боковой панели
между **Модели** и **Объекты**. Поставьте **Включить Console**, чтобы
появились ползунки: **Плотность зерна** (`яч./бл.`, логарифмическая шкала
0.125–96), **Дизеринг** (%) и **Сила эффекта** (%). Удерживайте **Показать
оригинал** (или Space/Enter, когда кнопка в фокусе), чтобы сравнить с кадром
без Console; отпустите, чтобы вернуться. **Сбросить** возвращает 8 / 63 / 100.
В редакторе дизеринг и сила показаны в процентах (`63%` = `0.63`,
`100%` = `1`).

Пакеты фильтров исполняются в песочнице с `caps: []`; скомпилированные
бинарники кешируются, тёплые воркеры переиспользуются между кадрами, а смена
числовых `--filter-param` не запускает перекомпиляцию. TOML-конвейеры
(`--filter-config`) требуют `--trust-filters`; MCP — `iso-scene mcp
--trust-filters`, а VS Code — одновременно доверенного рабочего пространства и
`isoScene.trustBloodFilters`. Обычный рендер работает без Blood; контракт и
единицы измерения — в [docs/blood-filters.md](docs/blood-filters.md) и
[filters/README.md](filters/README.md).

## Что можно получить

| Команда | Результат |
|---|---|
| `layout room.scene -o view.png` | изометрический PNG и JSON с моделями, координатами и диапазонами в исходнике |
| `render scene -o out.png` / `out.svg` | PNG в изометрии или ортогонально, SVG изометрии |
| `render scene --style loft` / `maquette` | варианты освещения, палитры и суперсэмплинга |
| `voxel scene -o out.vox` | модель MagicaVoxel, больше 256 по оси — чанками |
| `sprites a.model b.scene --views 8 --atlas` | лист спрайтов, `sheet.json`, тайлсеты Tiled, атлас Phaser/PixiJS |
| `animate scene` | каждая `animation` — лента кадров, GIF, анимированный тайл Tiled и карта; `--mp4 --mp4-scale 3 --mp4-loops 3` через ffmpeg |
| `tiled scene --walls room.walls` | изометрическая карта Tiled: пол, стены, тени, объекты, коллизии |
| `import-tiled map.tmj --models room.scene -o back` | взять определения из исходника и позиции из карты Tiled |
| `check` / `eval` | диагностика / вычисленный граф сцены |
| `help [тема]` / `limits` | раздел спецификации / все лимиты с кодами ошибок |
| `guide [тема]` / `capabilities --json` | краткий справочник и машиночитаемое описание возможностей |

Диагностика выглядит так:
``room.scene:4:1: error[E0301]: unknown object `sofa` ``; коды перечислены в спецификации.

## Редакторы и агенты

**Визуальный редактор сцен.** В палитре команд выберите `Scene: создать сцену`
или откройте [studio.scene](examples/studio/studio.scene) и нажмите карандаш.
Перетаскивайте объекты, тяните за маркер Z для подъёма, меняйте угол или
координаты в панели свойств. Каждая правка обновляет соответствующую строку
`place` и поддерживает отмену. Размещения из циклов, условий, выражений и
якорей доступны для просмотра и копирования.
[Управление и установка](examples/studio/README.md).

![Выделенный стул в сцене и соответствующая строка в VS Code](examples/studio/editor.webp)

**VS Code.** `editors/vscode`: живой предпросмотр (изометрия, чертёж,
воксели), ошибки в Problems при наборе, подсказки, переход к объявлению,
структура файла, автодополнение, сборка, лист спрайтов и импорт Tiled.
Скрипт для Linux x64 сверяет версии и включает CLI в пакет расширения.

```bash
cargo install --locked --path crates/scene-cli
./tools/package-linux.sh iso-scene.vsix
code --install-extension ./iso-scene.vsix --force
```

**Любой редактор с LSP.** `iso-scene lsp` работает по Language Server
Protocol через stdio (настройки Neovim и Helix — в
[`docs/servers.md`](docs/servers.md)).

**ИИ-агенты (MCP).** `iso-scene mcp` даёт инструменты `check`, `render`
(возвращает картинку), `export`, `help` и `limits`. Версия 0.15.0 также поддерживает
`preview`, `inspect`, `multiview`, `zoom`, `compare`,
`guide`, `capabilities` и `materials`; Blood-фильтры в MCP выключены до
запуска `iso-scene mcp --trust-filters`. Для Claude Code:

```bash
claude mcp add iso-scene -- iso-scene mcp
```

**Tiled.** `editors/tiled/iso-scene.js` проверяет коллизии по текущим
позициям объектов (Map → Check iso-scene Collisions).

## Гарантии

- **Детерминированный вывод.** Одинаковый вход даёт побайтно одинаковые PNG,
  SVG, VOX и JSON на любой машине и при любом числе потоков.
- **Быстро.** Параллельный растеризатор полосами и инкрементальные кадры
  анимации; бенчмарки criterion на каждом горячем пути. Класс из 40 предметов
  рендерится примерно за 25 мс.
- **Диагностика, а не падение.** Без `unsafe` и паник на пользовательском
  вводе; испорченный или враждебный ввод (глубокая вложенность, огромные
  циклы, гигантские сетки) заканчивается диагностикой с позицией. Каждый
  лимит проверяется до выделения памяти, вычисление ограничено fuel, а
  `iso-scene limits` выводит лимиты, которые тест сверяет со спецификацией.
- **Никаких сюрпризов на диске.** Пути `include` и `material`, как и все
  пути MCP-сервера, не выходят за корень проекта.

## Документация

| Документ | О чём |
|---|---|
| [`docs/spec.md`](docs/spec.md) | семантика языка, лимиты, диагностика (нормативно) |
| [`docs/grammar.ebnf`](docs/grammar.ebnf) | грамматика (нормативно) |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | конвейер, крейты, детерминизм, производительность |
| [`docs/backends.md`](docs/backends.md) | рендереры, материалы, экспорт в Tiled, листы спрайтов, анимация |
| [`docs/walls.md`](docs/walls.md) | формат `.walls`, слои стен и тени в Tiled |
| [`docs/projections.md`](docs/projections.md) | формулы проекций и их проверки |
| [`docs/servers.md`](docs/servers.md) | языковой сервер и MCP-сервер |
| [`docs/blood-filters.md`](docs/blood-filters.md) | конвейер Blood-фильтров, G-buffer, песочница и доверие |
| [`filters/README.md`](filters/README.md) | параметры встроенных Blood-фильтров и примеры CLI |
| [`docs/sprite-sheet.schema.json`](docs/sprite-sheet.schema.json) | схема `sheet.json` |
| [`tools/cover/README.md`](tools/cover/README.md) | как собираются обложка, галерейные плашки и листы поиска |

Примеры — в [`examples/`](examples): первая сцена, студия и комната для чтения,
ремонтная мастерская с переносным генератором, стул, стол, класс в изометрии и
сверху, анимированная дверь.

## Разработка

```bash
make fmt          # форматирование
./tools/check-library.py  # после сборки release с библиотекой ../objects
make ci           # fmt-check, clippy -D warnings, тесты, документация
make bench        # бенчмарки criterion
make vscode-test  # тесты расширения VS Code в Node
make vscode-it    # расширение внутри VS Code (нужны code и xvfb-run)
python3 tools/cover/build.py  # пересобрать обложку и иллюстрации README
```

Прочитай [`CONTRIBUTING.md`](CONTRIBUTING.md) и [`AGENTS.md`](AGENTS.md).
Изменение синтаксиса или семантики обновляет `docs/spec.md` и
`docs/grammar.ebnf` в том же коммите; изменение, способное повлиять на
скорость, приводит цифры бенчмарков. Сгенерированные PNG не коммитятся;
готовые иллюстрации README — lossless WebP, пересобираемые из исходников
командой `tools/cover/build.py`.

## Устройство репозитория

```
crates/scene-syntax/          лексер, парсер, AST, диагностика
crates/scene-core/            вычисление, граф сцены, лимиты
crates/scene-render/          растеризатор, изображения, материалы, G-buffer, шов SurfaceProvider
crates/scene-filter-blood/    воркер Blood-фильтров в песочнице
crates/scene-backend-iso/     изометрия 2:1 и SVG
crates/scene-backend-ortho/   виды сверху, спереди, сбоку
crates/scene-backend-voxel/   вокселизация и запись VOX
crates/scene-walls/           формат .walls, автотайлинг, тени
crates/scene-export-sprites/  листы спрайтов и анимации
crates/scene-export-tiled/    карты Tiled, следы, коллизии
crates/scene-server/          темы справки, лимиты, серверы LSP и MCP
crates/scene-cli/             команда `iso-scene`
editors/vscode/               расширение VS Code
editors/tiled/                расширение Tiled
filters/                      встроенные Blood-фильтры
docs/                         спецификация, руководства и docs/cover.webp
examples/                     модели, сцены и готовые WebP-превью
tools/cover/                  генератор обложки, галерейных плашек и листов поиска
```

## Планы

| Готово | Дальше |
|---|---|
| язык, вычислитель, изометрия, ортогональные виды, SVG, воксели | форматтер |
| листы спрайтов, анимации в языке | браузерный навигатор с WASM-рендером на устройстве |
| экспорт в Tiled со стенами, тенями и коллизиями | параметрические объекты (переопределение `w`, `d`) |
| языковой сервер, MCP-сервер, расширение VS Code | замороженная грамматика и 1.0 |
| встроенные Blood-фильтры, `guide`, `capabilities` | |

## Лицензия

Код: **MIT OR Apache-2.0**. Ассеты и примеры: **CC BY 4.0**.
См. [`LICENSE-MIT`](LICENSE-MIT), [`LICENSE-APACHE`](LICENSE-APACHE),
[`LICENSE-ASSETS`](LICENSE-ASSETS).

Сцены и рендеры в `examples/` и `docs/cover.webp` — © iso-scene contributors,
лицензия [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Изменения
для этого README: добавлены `examples/workshop/`, `examples/first-scene.scene`
и `examples/studio/cat-armchair.scene`; вариант с котом пересаживает его с
ковра в кресло; обложка и галерейные плашки добавляют типографику и слои,
обработанные Blood. Указывайте авторов и изменения при переиспользовании
ассетов.

English version: [`README.md`](README.md).
