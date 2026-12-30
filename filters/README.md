# Blood Pixel-Art Filters for `iso-scene`

This directory contains the shared Blood filter library (`lib/iso_filter.blood`)
and ready-to-use artistic post-processing filters. [Install the CLI](../README.md#install)
and run the examples from the repository root. Active filters require the
Blood compiler in `PATH` or at the path specified by `ISO_SCENE_BLOOD`.
Plain renders work without Blood.

## Built-in filters

- **`patina.blood`** — Model-space paint wear, clustered rust, exposed metal and
  grime anchored in 3D object-local coordinates, combined with view-dependent
  warm/cool shading, glass reflections and a crisp 1 px silhouette contour.
  - Parameters: `rust=0.35`, `wear=0.55`, `grime=0.35`, `metal=0.45`,
    `scale=1.0`, `seed=42`, `outline=1`, `steps=9`, `mode=final|mask|wear|rust|grime`.
- **`outline.blood`** — Screen-space external silhouette contour and internal
  depth/normal/object/material edge lines with thin-detail protection.
  - Parameters: `width=1..3`, `depth_threshold=0.45`, `normal_threshold=0.55`,
    `inner_strength=0.55`, `material_edges=0.30`, `color=#211e23`,
    `preserve_thin=1`.
- **`palette.blood`** — Warm-light / cool-shadow grading, curated 16/32/64/128
  pixel-art palette matching and restrained 4×4 Bayer ordered dithering.
  - Parameters: `colors=64`, `warmth=0.30`, `coolness=0.35`, `dither=0.18`,
    `steps=0`.
- **`console.blood`** — 48-ink print finish with cool shadows, warm lights, 3D
  object-local grain and 4×4 Bayer ordered dithering. The ink pattern is
  anchored to model-local coordinates, so it stays on the part when the scene
  is moved or rotated; the lit colour still follows the light.
  - Palette: 48 fixed inks in six groups of eight — plum/mauve/pink,
    blue-grey/ivory, wine/red/orange/cream, brown/terracotta/sand,
    teal/olive/straw and warm grey/paper. The exact values are in `inks()` in
    [`console.blood`](console.blood).
  - `cells=8` — grain density in cells per block (`яч./бл.` in the editor),
    clamped to `0.125..96`; one cell is `1 / cells` blocks, so larger values
    give finer grain. The editor slider is logarithmic.
  - `dither=0.63` — `0..1` amplitude of the ordered Bayer plus hash-noise
    threshold perturbation. The editor shows `0..100 %` and maps `63 %` to
    `0.63`.
  - `mix=1` — `0..1` blend between the original lit colour (`0`) and the
    nearest of the 48 inks (`1`). The editor shows `0..100 %` and maps `100 %`
    to `1`. At `mix=0` the engine skips the bundled Console stage entirely.
    Other active filters still run and require Blood. With Console as the only
    stage, zero mix reproduces the unfiltered render even without Blood.

## Material `texels_per_block` vs Console `cells`

Both use cells per block, but they act at different stages and belong to
different layers:

- `[texture].texels_per_block` is a **material** setting evaluated **before
  lighting**. It snaps sampling coordinates of a procedural or PNG albedo
  texture to cell centres, `((v * d).floor() + 0.5) / d`, in the texture's
  `space` (`world` by default or `local`), without changing the physical
  `scale`. It sets how coarse the texture detail is (for example
  `texels_per_block = 4` means 4 texels per block), works in ordinary renders
  with no Blood, and an invalid value is a material load error.
- Console `cells` is a **post-lighting filter** setting. It builds a 3D grid in
  object-local coordinates (`floor(local_at * cells)`), then uses each cell in
  a 4×4 Bayer matrix and a deterministic hash to perturb the already shaded
  colour before matching one of the 48 inks. It never changes texture sampling,
  albedo or lighting and has no world-space mode. Changing `cells` changes only
  the grain scale of the Console finish; changing `texels_per_block` changes
  only the material's pre-light texture detail. The two can be used together.

## Filter contract (API v1)

Every `.blood` filter declares a `namespace <name>` and two public functions:

```blood
namespace my_filter

pub fn manifest() -> iso_filter.Manifest {
    iso_filter.Manifest {
        api_version: iso_filter.API_VERSION,
        channels: iso_filter.CH_LIT | iso_filter.CH_LOCAL_POS | iso_filter.CH_ALPHA,
    }
}

pub fn apply(frame: iso_filter.Frame, params: iso_filter.Params, mut out: Vec<u8>) {
    // Write straight RGBA into `out` (`width * height * 4` bytes).
}
```

User filters compile with Blood capability sandboxing (`caps: []`, no `ffi`), so
the Blood compiler rejects filesystem, network, process, environment or unsafe
access at compile time. Unrequested G-buffer channels are neither allocated nor
computed by the Rust rasterizer.

## CLI usage

Run these commands from the repository root:

```sh
# Console on an existing scene in the Maquette style (explicit defaults)
iso-scene render examples/studio/studio.scene --style maquette --supersample 1 \
    --filter filters/console.blood \
    --filter-param cells=8 \
    --filter-param dither=0.63 \
    --filter-param mix=1 \
    -o studio-console.png

# Coarser grain and a 50 % blend with the original lighting
iso-scene render examples/studio/studio.scene --style maquette --supersample 1 \
    --filter filters/console.blood \
    --filter-param cells=4 \
    --filter-param dither=0.63 \
    --filter-param mix=0.5 \
    -o studio-console-soft.png

# Single Patina filter with parameters
iso-scene render examples/studio/studio.scene --style pixel-art \
    --filter filters/patina.blood \
    --filter-param rust=0.35 \
    --filter-param wear=0.65 \
    --filter-param seed=42 \
    -o studio-patina.png

# Sequential filter chain
iso-scene render examples/studio/studio.scene --style pixel-art \
    --filter filters/patina.blood --filter-param outline=0 \
    --filter filters/outline.blood --filter-param width=1 \
    --filter filters/palette.blood --filter-param colors=64 \
    -o studio-chain.png
```
