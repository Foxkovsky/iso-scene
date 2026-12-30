# Repair workshop and portable generator

| [Repair workshop](workshop.scene) · Pixel Art, 64 colors | [Portable generator](generator.scene) · three projections |
| --- | --- |
| [![Isometric pixel-art repair workshop with a workbench, pegboard, shelves and a portable generator](workshop.webp)](workshop.scene) | [![Isometric, top and side projections of the portable generator](generator-views.webp)](generator.scene) |

One block is 25 cm. The workshop is 12 × 10 blocks (3 × 2.5 m): a workbench,
pegboard, shelves, stool, tool chest, mat, cable coil and a marked work zone.
The portable diesel generator stands in the work zone. Everything is made from
primitives; there are no bitmap textures.

## Files

- [workshop.scene](workshop.scene) places the room, furniture, work zone and
  generator (12 objects).
- [room.model](room.model) — plinth, back wall with pegboard and hand tools,
  left wall with the dusk window and rooftop silhouettes.
- [furniture.model](furniture.model) — workbench with vice, task lamp and parts
  tray, shelving, stool, anti-fatigue mat, floor tool chest, work-zone dashes.
- [generator.model](generator.model) — `roll_frame`, `fuel_tank`, `engine`,
  `alternator`, `control_box`, the assembled `generator` and `cable_coil`.
- [generator.scene](generator.scene) — ISO view at scale 56 with the cable coil.
- [generator-close.scene](generator-close.scene) — close-up at scale 96 for the
  finish comparison (generator only).
- [materials/](materials/) — 42 TOML materials used by the workshop kit.

## Reproduce the images

From the repository root, with a release build of the CLI:

```bash
iso-scene render examples/workshop/workshop.scene --style pixel-art --palette 64 -o workshop.png
iso-scene render examples/workshop/generator.scene --style pixel-art --palette 64 -o generator.png
iso-scene render examples/workshop/generator.scene --view top -o generator-top.png
iso-scene render examples/workshop/generator.scene --view side --rotate 270 -o generator-side.png
iso-scene render examples/workshop/generator-close.scene --style pixel-art --palette 64 -o generator-base.png
```

Weathered finish (Fig. 03 in the README; requires a build from source with
Blood filters, see [docs/blood-filters.md](../../docs/blood-filters.md)):

```bash
iso-scene render examples/workshop/generator-close.scene --style pixel-art --palette 64 \
  --filter filters/patina.blood --filter-param seed=42 --filter-param scale=3.2 \
  --filter-param rust=0.45 --filter-param wear=0.78 --filter-param grime=0.16 \
  --filter-param metal=0.75 --filter-param outline=1 -o generator-patina.png
```

The composed WebP plates (`generator-views.webp`, `generator-finish.webp`) are
rebuilt with `python3 tools/cover/build.py`; see
[tools/cover/README.md](../../tools/cover/README.md).

## Notes

- The workshop and generator were authored for the IsoScene README. The
  generator is split into five parts that `generator` inserts with `use`.
- `generator-close.scene` uses scale 96 so paint, chips, rust and steel wear are
  legible; `patina.blood` computes them in model space.
- The studio scenes in [`../studio/`](../studio/) share the same colour family,
  so the examples sit together in one README.

Assets and scenes: © iso-scene contributors, licensed under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Changes for this
README: workshop, generator, scenes, materials and plates are new; composed
plates add typography and Blood-processed layers. Credit the contributors and
indicate changes when sharing.
