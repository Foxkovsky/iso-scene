# Blood Custom Filters, Lazy G-Buffer & AI Workflow

## Overview

`iso-scene` keeps a strict modular pipeline so every extension remains optional
and one declarative `.model` / `.scene` description can feed stylized pixel art,
sprite sheets, animations, voxels and future 3D PBR exports:

```text
.model / .scene
   ↓
SceneGraph (scene-core: geometry, transforms, SourceRef spans)
   ↓
SurfaceProvider seam (scene-render: PaletteSurfaceProvider; MapSynth / 3D PBR ready)
   ↓
Rust isometric rasterizer → Lazy Extended G-buffer (scene-backend-iso)
   ↓
[Optional] Blood custom filter chain (scene-filter-blood)
   ↓
PNG / Sprite Sheet / Animation / MCP multimodal preview
```

When Blood is not installed (or `--no-filters` is passed), every core feature of
`iso-scene` continues to work with zero runtime dependencies and byte-identical
output.

## Integration Choice

Three Blood integration mechanisms were evaluated on Blood `0.0.26`:

1. **Native shared library (`cdylib` / C FFI)** — rejected because loading a
   dynamic library requires `unsafe` Rust (violating workspace
   `#![forbid(unsafe_code)]`) and a trap or OOM inside user filter code would
   crash the host engine/LSP/MCP process.
2. **WebAssembly (`wasm32-wasip1`)** — currently blocked on hosts without
   `wasm-ld` installed (`blood build --target wasm32-wasip1` fails with
   `could not start wasm-ld`) and would pull a large Wasm runtime into the core
   CLI.
3. **Long-lived sandboxed native Blood worker processes over framed binary IPC
   (`ISBF` v1)** — **selected**:
   - Zero `unsafe` in Rust (`#![forbid(unsafe_code)]` preserved workspace-wide).
   - User filter package compiles with Blood's compile-time capability sandbox
     (`caps: []`, no `ffi`, no `std.Unsafe`) — filesystem, network, process and
     env access are statically rejected by the Blood compiler.
   - Compiled binaries are cached by SHA-256 of `(protocol_v, api_v, blood_version,
     iso_filter.blood, runner, namespace, user_source)` in
     `$ISO_SCENE_FILTER_CACHE` / `$XDG_CACHE_HOME/iso-scene/blood-filters`.
   - Warm workers can serve multiple frames, sprite-sheet views and requests
     within one MCP session. Numeric `--filter-param` values are passed to
     the worker at run time and do not enter the compilation cache key.
   - Each frame is processed in **one** call over binary stdin/stdout pipes
     (never per-pixel, no giant JSON arrays, no Python runtime dependency).
   - Watchdog enforces per-frame wall timeout (`--filter-timeout`) and RSS memory
     cap (`/proc/<pid>/statm` on Linux); traps/hangs return a clean `E0607`
     diagnostic without crashing the engine.

## Extended Lazy G-Buffer

Filters declare the exact bitmask of channels they need in `manifest()`.
Unrequested channels are neither allocated nor computed (e.g., `palette.blood`
skips `local_pos`, `world_pos`, `normal`, `depth` and IDs; `outline.blood` skips
raytraced `ao`/`shade` BVH traversal).

| Channel | Bit | Type | Meaning |
|---|---|---|---|
| `ALBEDO` | `CH_ALBEDO` | `u8[3]` | Unlit surface material albedo |
| `LIT` | `CH_LIT` | `u8[3]` | Shaded RGB (or previous filter output in a chain) |
| `NORMAL` | `CH_NORMAL` | `f32[3]` | World-space surface normal |
| `DEPTH` | `CH_DEPTH` | `f32` | Isometric projection depth |
| `LOCAL_POS` | `CH_LOCAL_POS` | `f32[3]` | Exact authored object-local XYZ (interpolated in `f64` during rasterization) |
| `WORLD_POS` | `CH_WORLD_POS` | `f32[3]` | World-space XYZ |
| `MATERIAL_ID` | `CH_MATERIAL_ID` | `u32` + `u16` slot | Deterministic FNV-1a material ID + metadata table index |
| `OBJECT_ID` | `CH_OBJECT_ID` | `u32` | Deterministic per-instance object ID (invariant to `rotate_z` and position) |
| `PRIMITIVE_ID` | `CH_PRIMITIVE_ID` | `u32` | 1-based primitive index inside the object |
| `ALPHA` | `CH_ALPHA` | `u8` | Coverage / transparency |
| `SHADE` | `CH_SHADE` | `f32` | Direct sun illumination × cast-shadow visibility |
| `AO` | `CH_AO` | `f32` | Hemispherical ambient occlusion (fixed phase, translation-invariant) |

Dump all 12 channels for inspection with:

```sh
iso-scene render scene.scene --style pixel-art --dump-gbuffer out/gb -o out/scene.png
```

## Model-Space vs Screen-Space Effects

- **Model-space** (must stay rigidly attached across camera rotation, translation
  and moving parts): wear, chipped paint, rust, grime, scratches, wood grain,
  material heterogeneity. Compute purely from `frame.local_at(idx)`, vertical
  normal `world_n.z`, material metadata and deterministic `seed`. Use
  `iso_filter.fbm3d_px` / `iso_filter.ridged3d_px` with `px = iso_filter.pixel_footprint(frame.scale)`
  so fine 3D octaves smoothly attenuate below pixel scale instead of shimmering
  on rotation.
- **Screen-space / view-dependent**: external silhouette outlines, depth/normal
  panel creases, bevel rim highlights, glass sky reflections, ordered Bayer
  dithering.

## Security & Trust Model

Arbitrary user code is never executed automatically when opening third-party
scenes or models:

- **CLI**: explicit `--filter <path.blood>` is user-approved; TOML pipelines
  (`--filter-config <file.toml>`) require explicit `--trust-filters`.
- **MCP**: disabled by default (`TrustMode::Untrusted`); enable explicitly via
  `iso-scene mcp --trust-filters`.
- **VS Code**: disabled by default; requires **both** a trusted VS Code
  workspace (`vscode.workspace.isTrusted`) **and** `isoScene.trustBloodFilters: true`.

## Bundled Filters (`filters/`)

- `filters/lib/iso_filter.blood` — API v1 frame reader, parameter parser, RGB/HSV
  helpers, camera-normal transform, pixel-footprint band-limited 3D noise
  (`noise3d`, `fbm3d`, `fbm3d_px`, `ridged3d`, `ridged3d_px`, `worley3d`),
  `bayer4` dithering and neighbor queries.
- `filters/patina.blood` — universal model-space weathering (`rust`, `wear`,
  `grime`, `metal`, `scale`, `seed`, `steps`, `outline`, `mode=final|mask|wear|rust|grime`)
  plus painterly warm-light / cool-shadow shading and glass reflections.
- `filters/outline.blood` — external 1..3 px contour, far-side depth edges,
  normal/object/material creases and `preserve_thin=1` thin-strand protection.
- `filters/palette.blood` — nested 16/32/64/128 painterly palette with warm
  lights, cool shadows and restrained 4×4 Bayer dithering.
- `filters/console.blood` — 48 inks with model-local grain and ordered Bayer
  dithering. The defaults are `cells=8`, `dither=0.63` and `mix=1`.
  Setting `mix=0` bypasses the bundled Console stage while preserving the
  remaining chain. See the [examples](../filters/README.md).

## AI-First Guide, Capabilities & Extended MCP

- Compact context-saving CLI guide modeled on `blood guide`:
  `iso-scene guide [overview|geometry|materials|filters|animation|examples|workflow|list] [--json]`
- Machine-readable capability discovery:
  `iso-scene capabilities --json`
- Extended tools on the existing `iso-scene mcp` server:
  `preview` (`check` / `draft` / `final`, warm Blood worker reuse), `inspect`
  (bounds, IDs, visibility, source `file:line` links and pixel picking `(x, y)`),
  `multiview` (compact contact sheet), `zoom` (nearest-neighbor 1×–8× crop or
  object auto-crop), `compare` (before/after + diff highlight + pixel metrics),
  `guide`, `capabilities` and `materials`.

## Future MapSynth & 3D PBR Seam

`scene_render::surface` defines a minimal zero-dependency `SurfaceProvider`
trait (`SurfaceQuery` with `local_pos`, `local_normal`, `half_extents`, `seed`,
`pixel_size`, `SurfaceFace`, `SurfaceCondition { wear, wet, burn }`, `tint` ->
`SurfaceSample { albedo, normal, roughness, metallic, height, emission }`, plus
`detail_keep(wavelength, pixel_size)` matching MapSynth's anti-aliasing curve).
Future crates can plug in MapSynth solid materials or glTF/PBR 3D exporters
without modifying `scene-syntax` or `scene-core`.
