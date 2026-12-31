# IsoScene

[![IsoScene — Turn code into art. A charcoal and vermilion cover with a real isometric pixel-art repair workshop render over a red circle and a Blood risograph shadow; the code line places the generator](docs/cover.webp)](examples/workshop/workshop.scene)

**Turn code into art**

Describe a scene in a small C-like language — IsoScene compiles it into 2:1 isometric pixel art, orthographic views, sprites and maps.

[![CI](https://github.com/Foxkovsky/iso-scene/actions/workflows/ci.yml/badge.svg)](https://github.com/Foxkovsky/iso-scene/actions/workflows/ci.yml)
![Rust 1.85+](https://img.shields.io/badge/rust-1.85%2B-orange)
![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)

**English** · [Русский](README.ru.md)

> **Status: pre-1.0.** The language is specified (draft v1) and implemented;
> syntax may still change before 1.0, with a converter for any breaking change.

## Contents

- [Gallery](#gallery)
- [A first scene](#a-first-scene)
- [Install](#install)
- [The language at a glance](#the-language-at-a-glance)
- [Materials and Blood filters](#materials-and-blood-filters)
- [Outputs](#outputs)
- [Editors and agents](#editors-and-agents)
- [Guarantees](#guarantees)
- [Documentation](#documentation)
- [Development](#development)
- [Repository layout](#repository-layout)
- [Roadmap](#roadmap)
- [License](#license)

## Gallery

Every illustration on this page is a real render from source files in this repository.
The workshop on the cover is [examples/workshop/workshop.scene](examples/workshop/workshop.scene):
a workbench, pegboard, shelves and a portable generator, built from primitives.
No bitmaps were drawn for the scene.

### 1. One line changes the scene

In [studio.scene](examples/studio/studio.scene) the cat sleeps on the rug. In
[cat-armchair.scene](examples/studio/cat-armchair.scene) one placement moves it
into the armchair; camera, light, style and scale are untouched. The seat
position is checked on the current render.

| Cat on the rug | Cat in the armchair |
| --- | --- |
| [![Home studio with the cat asleep on the rug](examples/studio/studio.webp)](examples/studio/studio.scene) | [![The same home studio with the cat asleep in the armchair](examples/studio/cat-armchair.webp)](examples/studio/cat-armchair.scene) |

```diff
-place cat at (7.5, 10.5, 0) rot 0;
+place cat at (3.50, 10.25, 1.73) rot 90;
```

```bash
iso-scene render examples/studio/studio.scene --style pixel-art --palette 64 -o studio.png
iso-scene render examples/studio/cat-armchair.scene --style pixel-art --palette 64 \
  -o cat-armchair.png
```

### 2. One object, three projections

The portable diesel generator in [generator.model](examples/workshop/generator.model)
is assembled from five parts — roll frame, fuel tank, engine, alternator and
control panel — plus a cable coil. [generator.scene](examples/workshop/generator.scene)
renders the same geometry isometrically, from the top and from the side.

![Isometric, top and side projections of the portable generator](examples/workshop/generator-views.webp)

```bash
iso-scene render examples/workshop/generator.scene --style pixel-art --palette 64 \
  -o generator.png
iso-scene render examples/workshop/generator.scene --view top -o generator-top.png
iso-scene render examples/workshop/generator.scene --view side --rotate 270 \
  -o generator-side.png
```

### 3. One model, different finish

The same close-up ([generator-close.scene](examples/workshop/generator-close.scene),
scale 96, `pixel-art`, palette 64) with and without
[`filters/patina.blood`](filters/patina.blood). Paint chips, rust, grime and
exposed metal are computed in model space from the G-buffer, so the wear stays
attached to the geometry. Style: `pixel-art --palette 64`. Filter:
`filters/patina.blood` with `seed=42`, `scale=3.2`, `rust=0.45`, `wear=0.78`,
`grime=0.16`, `metal=0.75`, `outline=1`.

![Base render and weathered patina render of the generator side by side, with 2x details of the fuel tank and frame](examples/workshop/generator-finish.webp)

> **Blood is optional.** The base render and [first scene](#a-first-scene)
> work with the [CLI alone](#install). For the weathered finish, put `blood`
> on your `PATH` or set `ISO_SCENE_BLOOD` to the compiler executable.
> Run `iso-scene capabilities --json` and check that
> `extensions.blood_filters.available` is `true`.

```bash
iso-scene render examples/workshop/generator-close.scene --style pixel-art --palette 64 \
  -o generator-base.png
iso-scene render examples/workshop/generator-close.scene --style pixel-art --palette 64 \
  --filter filters/patina.blood --filter-param seed=42 --filter-param scale=3.2 \
  --filter-param rust=0.45 --filter-param wear=0.78 --filter-param grime=0.16 \
  --filter-param metal=0.75 --filter-param outline=1 -o generator-patina.png
```

The cover and both gallery plates are generated from these renders by
`python3 tools/cover/build.py`; sources, fonts, seeds and parameters are in
[tools/cover/README.md](tools/cover/README.md).

## A first scene

[`examples/first-scene.scene`](examples/first-scene.scene) defines one crate
and places it twice:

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

<img src="examples/first-scene.webp" width="340" alt="Two oak crates with steel straps rendered in isometric pixel art">

The same scene in other views and styles (still no Blood required):

```bash
iso-scene render examples/first-scene.scene -o crate.png            # default pixel iso
iso-scene render examples/first-scene.scene -o crate.svg            # iso SVG
iso-scene render examples/first-scene.scene --view top -o top.png   # orthographic top
iso-scene render examples/first-scene.scene --rotate 90 -o side.png # another isometric side
iso-scene render examples/first-scene.scene --style loft -o loft.png
iso-scene render examples/first-scene.scene --style maquette -o maquette.png
iso-scene render examples/first-scene.scene --style maquette --voxel 2 -o voxel.png
iso-scene render examples/first-scene.scene -o light.html           # pointer-driven relighting
iso-scene render examples/first-scene.scene --pass albedo -o albedo.png
iso-scene render examples/first-scene.scene --pass normal -o normal.png
```

For dynamic 2D lighting, open the generated HTML in a browser and move the
light with the pointer; click to lock the position. The two PNG passes provide
matching sprite textures for a [game shader](docs/backends.md#sprite-relighting).

## Install

**Linux x64.** Download [IsoScene 0.15.0](https://github.com/Foxkovsky/iso-scene/releases/tag/v0.15.0).
The CLI archive includes examples, materials and four filters. The VS Code
extension includes its own CLI and the Console filter. Only filters require
a separate Blood compiler.

```bash
sha256sum -c SHA256SUMS
tar -xzf iso-scene-0.15.0-linux-x64.tar.gz
./iso-scene-0.15.0-linux-x64/iso-scene --version
code --install-extension ./iso-scene-0.15.0-linux-x64.vsix
```

The first command verifies both downloads. Put them and `SHA256SUMS` in
the same folder. If you only use VS Code, the VSIX alone is enough.

### Build from source

```bash
git clone https://github.com/Foxkovsky/iso-scene
cd iso-scene
cargo install --locked --path crates/scene-cli
```

Requires Rust 1.85 or newer. No Python, Node or GPU is needed for the CLI.
Rebuilding the README images additionally needs Python 3 with Pillow, Chromium,
`cwebp`, the system fonts listed in [tools/cover/README.md](tools/cover/README.md),
the CLI and a Blood compiler in `PATH` or
`ISO_SCENE_BLOOD`.

## The language at a glance

Models (`.model`) define reusable objects; scenes (`.scene`) include models,
place them and choose the projection. Every length is in **blocks**, the cell
of the map; `scale` (pixels per block) belongs to the scene, never to the
model.

```c
// desk.model
version 1;
material oak = "materials/oak.toml";
material steel = "materials/steel.toml";

object desk (5, 2) {                       // footprint w × d in blocks
    let leg = 0.16;
    box at (0.16, 0.16, 0) size (leg, leg, 2.8) material steel;
    mirror x;                              // four legs from one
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
place door at (-3, 2, 0) turn 80 * t;      // hinge at the door's local (0, 0)
```

Solids: `box`, `cyl`, `sphere`, `slantbox`, `slantcyl`, `ramp`. Also `let` /
`var`, `for`, `if`, `mirror`, reusable parts with `use`, and `merge` for
seamless welded surfaces. `decal` puts a flat RGBA PNG on a face, so screen
UI, chalk drawings and logos stay drawings instead of extruded boxes:

```c
decal "textures/atm_screen.png" at (0.2, 2, 3) size (3, 1.6) facing +y glow 0.6;
decal "textures/matrix.png" at (0.2, 2, 4) size (3, 1.6) facing +y animation matrix;
```

A decal can name a scene animation: its PNG is then a horizontal strip of
frames, and `iso-scene animate` renders the matching frame. Materials and
decals can glow: `emission = "#FFD9A0"` plus `glow = 0..1` in TOML, or
`glow 0..1` on a decal. The iso backend adds a deterministic bloom halo around
those pixels; SVG and orthographic views keep the flat image.

`iso-scene help <topic>` prints the relevant section of the spec; the
normative text is [docs/spec.md](docs/spec.md) and
[docs/grammar.ebnf](docs/grammar.ebnf).

## Materials and Blood filters

Materials are TOML files referenced from a model; built-in names (`wood`,
`metal`, `light`, `glass`, `dark`, `red`, `white`) work without files. A
material defines flat tones, `roughness`, `metallic`, `specular`, `outline`,
`inner_outline_strength`, `outline_width`, procedural `wood`, `fabric` and
`glass` textures, a PNG albedo (`[texture].image`), `emission` and `glow`.
[examples/workshop/materials/](examples/workshop/materials) holds the 42
materials used by the workshop and generator; the renderer contract is in
[docs/backends.md](docs/backends.md).

**Blood filters.**

```bash
iso-scene guide filters
iso-scene capabilities --json
iso-scene render examples/workshop/generator-close.scene --style pixel-art --palette 64 \
  --filter filters/patina.blood --filter-param seed=42 -o generator-patina.png
```

The bundled filters in [filters/](filters/README.md) are optional stages of the
same chain:

- `patina.blood` — model-space wear, rust, grime, metal, glass and bevels.
- `outline.blood` — external contour and depth/normal/object/material creases.
- `palette.blood` — 16/32/64/128 colour grading with ordered Bayer dithering.
- `console.blood` — a 48-ink print finish with cool shadows, warm lights,
  3D object-local grain and ordered Bayer dithering. Parameters: `cells=8`
  (grain density in cells per block, 0.125–96), `dither=0.63` (0–1) and
  `mix=1` (0–1; `mix=0` bypasses the Console stage).

One verified Maquette render of the existing studio scene:

```bash
iso-scene render examples/studio/studio.scene --style maquette --supersample 1 \
  --filter filters/console.blood --filter-param cells=8 \
  --filter-param dither=0.63 --filter-param mix=1 -o studio-console.png
```

**Console in VS Code.** Open the folder as a trusted workspace and enable
`isoScene.trustBloodFilters` (off by default). In the preview
(`Scene: открыть предпросмотр`), expand **Эффекты → Console** below the
`Pixel Art` / `Loft` / `Maquette` buttons; it is shown on **Изометрия** and on
**Как на карте**, **Примерка** and **Материалы**. In the scene editor
(`Scene: редактировать сцену`) the same block sits in the right sidebar between
**Модели** and **Объекты**. Tick **Включить Console** for the sliders:
**Плотность зерна** (`яч./бл.`, logarithmic 0.125–96), **Дизеринг** (%) and
**Сила эффекта** (%). Hold **Показать оригинал** (or Space/Enter while focused)
to compare with the frame without Console, and release to return; **Сбросить**
restores 8 / 63 / 100. Dither and mix are shown in percent in the editor
(`63%` = `0.63`, `100%` = `1`).

Filter packages run sandboxed with `caps: []`; compiled binaries are cached,
warm workers are reused across frames, and changing numeric `--filter-param`
values does not recompile. TOML pipelines (`--filter-config`) require
`--trust-filters`; MCP needs `iso-scene mcp --trust-filters`, and VS Code needs
both a trusted workspace and `isoScene.trustBloodFilters`. Ordinary renders work
without Blood; read [docs/blood-filters.md](docs/blood-filters.md) and
[filters/README.md](filters/README.md) for the contract and units.

## Outputs

| Command | Produces |
|---|---|
| `layout room.scene -o view.png` | ISO preview and JSON with models, positions and source ranges |
| `render scene -o out.png` / `out.svg` | iso or orthographic PNG, iso SVG |
| `render scene --style loft` / `maquette` | lighting, palette and supersampling variants |
| `voxel scene -o out.vox` | MagicaVoxel model, split into chunks past 256 per axis |
| `sprites a.model b.scene --views 8 --atlas` | sprite sheet, `sheet.json`, Tiled tilesets, Phaser/PixiJS atlas |
| `animate scene` | each `animation` as a strip, GIF, animated Tiled tile and a map; `--mp4 --mp4-scale 3 --mp4-loops 3` via ffmpeg |
| `tiled scene --walls room.walls` | isometric Tiled map with floor, walls, shadows, objects, collisions |
| `import-tiled map.tmj --models room.scene -o back` | use source declarations and restore placements from Tiled |
| `check` / `eval` | diagnostics / the evaluated scene graph |
| `help [topic]` / `limits` | one section of the spec / every limit with its error code |
| `guide [topic]` / `capabilities --json` | compact field guide and machine-readable feature discovery |

Diagnostics look like ``room.scene:4:1: error[E0301]: unknown object `sofa` ``;
codes are listed in the spec.

## Editors and agents

**Visual scene editor.** Run `Scene: создать сцену` to create a blank scene or
copy a sample scene. For an existing file, open
[studio.scene](examples/studio/studio.scene) and click the pencil. Drag objects,
lift them with the Z handle, rotate them with R, or type exact coordinates in
the inspector. Each edit updates the source and supports undo. Placements from
expressions, loops, branches and anchors can be inspected and copied.
[Try the step-by-step example](examples/studio/README.md).

![Selected chair and its source statement in VS Code](examples/studio/editor.webp)

**VS Code.** `editors/vscode`: live preview (four isometric sides, drawing,
voxels), errors in Problems as you type, hover, go to definition, outline,
completion, build, sprite-sheet and Tiled-import commands. On Linux x64 the
packaging script bundles the matching CLI and checks both versions.

```bash
cargo install --locked --path crates/scene-cli
./tools/package-linux.sh iso-scene.vsix
code --install-extension ./iso-scene.vsix --force
```

**Any LSP editor.** `iso-scene lsp` speaks the Language Server Protocol over
stdio (Neovim and Helix setups in [`docs/servers.md`](docs/servers.md)).

**AI agents (MCP).** `iso-scene mcp` exposes `check`, `render` (returns the
image), `export`, `help` and `limits`. Version 0.15.0 also includes
`preview`, `inspect`, `multiview`, `zoom`, `compare`, `guide`, `capabilities`
and `materials`; Blood filters stay disabled in MCP until `iso-scene mcp
--trust-filters`. For Claude Code:

```bash
claude mcp add iso-scene -- iso-scene mcp
```

**Tiled.** `editors/tiled/iso-scene.js` checks collisions on the current
object positions (Map → Check iso-scene Collisions).

## Guarantees

- **Deterministic output.** The same input gives byte-identical PNG, SVG, VOX
  and JSON on every machine and thread count.
- **Fast.** Parallel, band-split rasterizer and incremental animation frames;
  criterion benchmarks guard every hot path. A classroom of 40 objects renders
  in about 25 ms.
- **Diagnostics, not crashes.** No `unsafe`, no panics on user input; malformed
  or hostile input (deep nesting, huge loops, oversized grids) ends in a
  diagnostic with a span. Every limit is checked before allocation, evaluation
  is bounded by fuel, and the limits are listed by `iso-scene limits` and
  tested against the spec.
- **No surprises on disk.** `include` and `material` paths stay inside the
  project root; so do all paths of the MCP server.

## Documentation

| Document | Covers |
|---|---|
| [`docs/spec.md`](docs/spec.md) | language semantics, limits, diagnostics (normative) |
| [`docs/grammar.ebnf`](docs/grammar.ebnf) | grammar (normative) |
| [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) | pipeline, crates, determinism, performance |
| [`docs/backends.md`](docs/backends.md) | renderers, materials, Tiled export, sprite sheets, animation |
| [`docs/walls.md`](docs/walls.md) | `.walls` format, wall layers and shadows in Tiled |
| [`docs/projections.md`](docs/projections.md) | projection formulas and their tests |
| [`docs/servers.md`](docs/servers.md) | language server and MCP server |
| [`docs/blood-filters.md`](docs/blood-filters.md) | Blood filter pipeline, G-buffer, sandbox and trust model |
| [`filters/README.md`](filters/README.md) | bundled Blood filter parameters and CLI examples |
| [`docs/sprite-sheet.schema.json`](docs/sprite-sheet.schema.json) | the `sheet.json` schema |
| [`tools/cover/README.md`](tools/cover/README.md) | how the README cover, gallery plates and research sheets are generated |

Examples live in [`examples/`](examples): a first scene, the studio and reading
rooms, a repair workshop with a portable generator, a chair, a desk, a
classroom in iso and top view, and an animated door.

## Development

```bash
make fmt          # format
./tools/check-library.py  # after a release build, with ../objects
make ci           # fmt-check, clippy -D warnings, tests, docs
make bench        # criterion benchmarks
make vscode-test  # VS Code extension tests in Node
make vscode-it    # the extension inside VS Code (needs code, xvfb-run)
python3 tools/cover/build.py  # rebuild README cover and gallery assets
```

Read [`CONTRIBUTING.md`](CONTRIBUTING.md) and [`AGENTS.md`](AGENTS.md). Any
change to syntax or semantics updates `docs/spec.md` and `docs/grammar.ebnf`
in the same commit; a change that can affect speed quotes benchmark numbers.
Generated PNGs stay uncommitted; finished README illustrations are lossless
WebP files rebuilt from source by `tools/cover/build.py`.

## Repository layout

```
crates/scene-syntax/          lexer, parser, AST, diagnostics
crates/scene-core/            evaluation, scene graph, limits
crates/scene-render/          rasterizer, images, materials, G-buffer, surface seam
crates/scene-filter-blood/    sandboxed Blood filter worker
crates/scene-backend-iso/     2:1 isometric renderer and SVG
crates/scene-backend-ortho/   top / front / side renderer
crates/scene-backend-voxel/   voxelizer and VOX writer
crates/scene-walls/           .walls format, autotiling, shadows
crates/scene-export-sprites/  sprite sheets and animations
crates/scene-export-tiled/    Tiled maps, footprints, collisions
crates/scene-server/          help topics, limits, LSP and MCP servers
crates/scene-cli/             the `iso-scene` command
editors/vscode/               VS Code extension
editors/tiled/                Tiled extension
filters/                      bundled Blood filters
docs/                         specification, guides and docs/cover.webp
examples/                     models, scenes and rendered WebP previews
tools/cover/                  cover, gallery plates and research sheet generator
```

## Roadmap

| Done | Next |
|---|---|
| language, evaluator, iso/ortho/SVG/voxel backends | formatter |
| sprite sheets, animations in the language | browser navigator with on-device WASM rendering |
| Tiled export with walls, shadows and collisions | parametric objects (`object name (w, d)` overrides) |
| language server, MCP server, VS Code extension | frozen grammar and 1.0 |
| bundled Blood filters, `guide`, `capabilities` | |

## License

Code: **MIT OR Apache-2.0**. Assets and examples: **CC BY 4.0**.
See [`LICENSE-MIT`](LICENSE-MIT), [`LICENSE-APACHE`](LICENSE-APACHE),
[`LICENSE-ASSETS`](LICENSE-ASSETS).

Example scenes and renders in `examples/` and `docs/cover.webp` are
© iso-scene contributors, licensed under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Changes for this
README: added `examples/workshop/`, `examples/first-scene.scene` and
`examples/studio/cat-armchair.scene`; the cat variant moves the cat from the
rug to the armchair; the cover and gallery plates add typography and
Blood-processed layers. Credit the contributors and indicate changes when
reusing the assets.

Русская версия: [`README.ru.md`](README.ru.md).
