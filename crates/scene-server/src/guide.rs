//! Compact, LLM-friendly guide topics modeled on `blood guide`.
//!
//! Each topic stays concise so small local or multimodal models can pull only
//! the exact reference card they need (syntax, runnable example, common mistakes
//! and fixes) without blowing up their context window.

use std::fmt::Write as _;

use serde_json::{Value, json};

/// Metadata for a single guide topic.
#[derive(Clone, Copy, Debug)]
pub struct TopicInfo {
    pub name: &'static str,
    pub summary: &'static str,
}

/// Ordered list of guide topics.
pub const TOPICS: &[TopicInfo] = &[
    TopicInfo {
        name: "overview",
        summary: "Minimal scene, 5 core rules, check/draft/final loop and topic index",
    },
    TopicInfo {
        name: "geometry",
        summary: "Shapes (box/cyl/sphere/slantbox/slantcyl/ramp), mirror, merge, use, origin, anchor",
    },
    TopicInfo {
        name: "materials",
        summary: "Built-in core & semantic presets (rusty_steel, wood_oak, worn_leather) + TOML format",
    },
    TopicInfo {
        name: "filters",
        summary: "Blood custom filters, model-space vs screen-space, CLI & trust mode, writing filters",
    },
    TopicInfo {
        name: "animation",
        summary: "animation directives, turn, sprites --views, rotating parts without texture swimming",
    },
    TopicInfo {
        name: "examples",
        summary: "Four copy-paste runnable scenes: furniture, industrial prop, turret, filtered scene",
    },
    TopicInfo {
        name: "workflow",
        summary: "Fast iterative AI workflow (check -> draft -> inspect -> zoom/compare -> final)",
    },
];

/// Render the topic index (for `iso-scene guide list`).
#[must_use]
pub fn list_text() -> String {
    let mut out = String::from(
        "iso-scene guide topics (run `iso-scene guide <topic>`, `iso-scene guide list`, or add `--json`):\n",
    );
    for info in TOPICS {
        let _ = writeln!(out, "  {:<12} {}", info.name, info.summary);
    }
    out
}

/// Render a guide topic as compact plain text.
///
/// # Errors
///
/// Returns an error naming valid topics when `topic` is unknown.
pub fn render(topic: &str) -> Result<String, String> {
    match topic {
        "" | "overview" => Ok(OVERVIEW.to_owned()),
        "list" => Ok(list_text()),
        "geometry" => Ok(GEOMETRY.to_owned()),
        "materials" => Ok(materials_guide()),
        "filters" => Ok(FILTERS.to_owned()),
        "animation" => Ok(ANIMATION.to_owned()),
        "examples" => Ok(EXAMPLES.to_owned()),
        "workflow" => Ok(WORKFLOW.to_owned()),
        other => {
            let names: Vec<&str> = TOPICS.iter().map(|t| t.name).collect();
            Err(format!(
                "unknown guide topic `{other}`; try one of: {}, list",
                names.join(", ")
            ))
        }
    }
}

/// Render a guide topic (or `list`) as structured JSON for tool-calling LLMs.
///
/// # Errors
///
/// Returns an error naming valid topics when `topic` is unknown.
pub fn render_json(topic: &str) -> Result<Value, String> {
    let key = if topic.is_empty() { "overview" } else { topic };
    let body = render(key)?;
    let topics: Vec<Value> = TOPICS
        .iter()
        .map(|t| json!({"name": t.name, "summary": t.summary}))
        .collect();
    let summary = TOPICS
        .iter()
        .find(|t| t.name == key)
        .map_or("Topic index", |t| t.summary);
    Ok(json!({
        "topic": key,
        "summary": summary,
        "body": body,
        "topics": topics,
    }))
}

fn materials_guide() -> String {
    let mut out = String::from(
        "iso-scene guide materials\n\n\
         Use core materials or semantic presets directly — no TOML file required:\n\
           box at (0, 0, 0) size (2, 1, 1) material rusty_steel;\n\n\
         Built-in presets by category (project `material name = \"...\";` can override presets):\n",
    );
    let categories = [
        ("core", "Core (reserved)"),
        ("metal", "Metals"),
        ("wood", "Woods"),
        ("fabric", "Fabric & leather"),
        ("architecture", "Architecture"),
        ("industrial", "Industrial"),
        ("nature", "Nature"),
    ];
    for (cat, label) in categories {
        let names: Vec<&str> = scene_render::builtin_catalog()
            .iter()
            .filter(|m| m.category == cat)
            .map(|m| m.name)
            .collect();
        if !names.is_empty() {
            let _ = writeln!(out, "  {:<18} {}", format!("{label}:"), names.join(", "));
        }
    }
    out.push_str(
        "\nCustom TOML material:\n\
           // scene or model file:\n\
           material hull_paint = \"materials/hull.toml\";\n\n\
           # materials/hull.toml\n\
           color = \"#f0af4b\"\n\
           outline = \"#211e23\"      # optional\n\
           roughness = 0.65         # 0..=1\n\
           metallic = 0.15          # 0..=1\n\
           specular = 0.25          # 0..=1\n\
           [texture]                # optional: wood | fabric | glass, or image = \"...\"\n\
           type = \"wood\"            # wood | fabric | glass (ignored when `image` is set)\n\
           axis = \"x\"               # x | y | z (wood rings)\n\
           scale = 0.5              # physical pattern size in blocks\n\
           strength = 0.10\n\
           space = \"local\"          # \"world\" (default, keeps legacy & floor) or \"local\"\n\
           texels_per_block = 4.0   # optional cell-center coarsening; preserves `scale`\n\n\
           # Image albedo example (locked to moving/rotated part before lighting):\n\
           # [texture]\n\
           # image = \"textures/insignia.png\"\n\
           # scale = 2.0\n\
           # space = \"local\"\n\
           # texels_per_block = 4.0\n\n\
         Local texture rules (`space = \"local\"`):\n\
         - Evaluated before lighting across pixel, maquette, pixel-art, loft and G-buffer.\n\
         - Fixed 6-face local UV basis: world rotation (`rot`, `turn`), translation, multiple\n\
           instances and animated parts keep identical surface alignment without UV axis flips.\n\
         - `use child at (...) rot R;` preserves child's local basis; direct `mirror` keeps\n\
           continuous object coords (no seam); `floor` always stays in world space.\n\
         - `texels_per_block` coarsens sampling to cell centers independently of output scale\n\
           and post-lighting Blood filters (such as `console.blood` `cells`).\n\n\
         Common mistakes & fixes:\n\
         - E0305 unknown material `oak`: use preset `wood_oak` or declare `material oak = \"...\";`.\n\
         - E0303 collides with built-in: core names (wood/metal/light/glass/dark/red/white) are reserved; use a new name or override a preset like `wood_oak`.\n\
         - E0502 path escapes root: keep TOML paths relative inside the project directory.\n\
         - Invalid `texture.space` / `texture.texels_per_block`: use \"world\" or \"local\", and a positive finite number for density.\n",
    );
    out
}

const OVERVIEW: &str = "\
iso-scene guide (overview)

Minimal runnable scene (save as prop.scene):
  version 1;
  object crate (2, 2) origin center {
      box at (-1, -1, 0) size (2, 2, 1.6) bevel 0.08 material wood_oak;
      box at (-1.04, -1.04, 0.2) size (2.08, 2.08, 0.18) material rusty_steel;
  }
  render iso;
  scale 16;
  background transparent;
  place crate at (0, 0, 0);

5 core rules:
  1. `version 1;` must be the first statement; every simple statement ends with `;`.
  2. `.scene` requires `render iso|top|front|side;` and `scale N;` once; `.model` holds only `material` and `object`.
  3. Inside `object name (w, d) [origin back|center|front] { ... }`, `w` and `d` are pre-bound; `z` points UP.
  4. Use built-in semantic presets (`rusty_steel`, `wood_oak`, `worn_leather`, ...) directly without TOML boilerplate.
  5. Separate stages: geometry (Rust) -> lazy G-buffer -> optional Blood stylization -> PNG / sprites / animation.

Fast loop (CLI / MCP):
  1. check : `iso-scene check prop.scene` (syntax & limits, <1 ms)
  2. draft : MCP `preview` mode=draft or `iso-scene render prop.scene --style pixel -o draft.png`
  3. final : `iso-scene render prop.scene --style pixel-art --filter filters/patina.blood -o final.png`

Topics (`iso-scene guide <topic>` or `iso-scene guide list`):
  geometry   materials   filters   animation   examples   workflow
Check runtime capabilities: `iso-scene capabilities --json`
";

const GEOMETRY: &str = "\
iso-scene guide geometry

Coordinate system: right-handed, +X right-down, +Y left-down (iso), +Z UP. Units = blocks.

Object declaration:
  object bench (3, 1.2) origin center {
      // w=3, d=1.2 are bound; origin center places (0,0) in footprint middle
      box at (-1.5, -0.6, 0.5) size (3, 1.2, 0.15) bevel 0.04 material wood_oak;
      box at (-1.3, -0.45, 0) size (0.18, 0.9, 0.5) material cast_iron;
      mirror x;   // mirrors every part emitted so far across x=0 (center) or x=w/2 (back)
  }

Shapes (all accept optional `material <name>` at the end):
  box      at (x,y,z) size (sx,sy,sz) [bevel r]   |  box from (x0,y0,z0) to (x1,y1,z1) [bevel r]
  cyl      at (cx,cy,z0) radius r height h        // centered on (cx, cy), base at z0
  sphere   at (cx,cy,cz) radius r                 // centered on (cx, cy, cz)
  slantbox at (x,y,z) size (sx,sy,sz) offset (ox,oy)
  slantcyl at (cx,cy,z0) radius r height h offset (ox,oy)
  ramp     at (x,y,z) size (sx,sy) rise (rx,ry)
  decal    \"tex.png\" at (x,y,z) size (su,sv) facing +x|-x|+y|-y|+z|-z [glow 0..1]

Composition & placement:
  use part_name [at (x,y,z)] [rot 0|90|180|270];  // reuse another object inside an object
  merge { ... }                                   // weld touching shapes into one solid silhouette
  for i in 0..4 { ... }  if (cond) { ... }        // let x = 1; (const), var y = 0; (mutable)
  place bench at (2, 2, 0) rot 90 turn 22.5 anchor center;

Common mistakes & fixes:
- E0201 expected `;` after `mirror x`: `mirror x;` is a statement, NOT a block `mirror x { ... }`.
- Floating parts: check `z` bases (`cyl` starts at `z0`, `sphere` is centered at `cz`).
- Rotations: `rot` must be 0/90/180/270; use `turn <degrees>` for arbitrary yaw angles.
- Unintended seams: wrap overlapping same-material boxes in `merge { ... }`.
";

const FILTERS: &str = "\
iso-scene guide filters

Pipeline: Rust geometry & lazy G-buffer -> Blood filter(s) -> PNG / sprites / animation.
Unrequested G-buffer channels are never allocated or computed.

CLI usage (explicit filter paths are trusted; TOML pipelines require --trust-filters):
  iso-scene render prop.scene --style pixel-art \\
      --filter filters/patina.blood \\
      --filter-param rust=0.35 --filter-param wear=0.55 --filter-param seed=42 \\
      -o prop.png

Chaining filters (runs sequentially; warm Blood workers are reused across frames):
  iso-scene render prop.scene --style pixel-art \\
      --filter filters/patina.blood --filter-param outline=0 \\
      --filter filters/outline.blood --filter-param width=1 \\
      --filter filters/palette.blood --filter-param colors=64 -o prop.png

Bundled filters (engine/filters/):
  patina.blood   model-space wear/rust/grime/grain + view-dependent bevels/glass/outline
                 params: rust, wear, grime, metal, scale, seed, outline=0|1, steps, mode=final|mask
  outline.blood  external 1..3px contour + depth/normal/object/material internal edges
                 params: width, depth_threshold, normal_threshold, inner_strength, color, preserve_thin
  palette.blood  nested 16/32/64/128 painterly palette + warm lights / cool shadows + Bayer dither
                 params: colors=16|32|64|128, warmth, coolness, dither, steps
  console.blood  model-space 48-ink console grain + ordered Bayer dither (mix=0 bypasses stage)
                 params: cells=0.125..96 (default 8), dither=0..1 (default 0.63), mix=0..1 (default 1)

Model-space vs screen-space rule:
  - Model-space (wear, rust, grime, grain): compute from `frame.local_at(idx)` + `iso_filter.fbm3d_px(..., px)`.
    Stays rigidly welded to surfaces during 360° rotation and part animation.
  - Screen-space (outlines, specular glints, Bayer dither): compute from screen `(x, y)`, `normal`, `depth`.

Minimal custom Blood filter (sandboxed: caps: [], zero Fs/Net/FFI):
  namespace my_tint
  pub fn manifest() -> iso_filter.Manifest {
      iso_filter.Manifest { api_version: 1u32, channels: iso_filter.CH_LIT | iso_filter.CH_ALPHA }
  }
  pub fn apply(frame: iso_filter.Frame, params: iso_filter.Params, mut out: Vec<u8>) {
      let gain = params.get_f32(\"gain\", 1.1f32)
      for i in 0u64..(frame.width * frame.height) {
          let a = frame.alpha_at(i)
          if a == 0u8 { continue }
          iso_filter.put_rgba(mut out, i, iso_filter.scale_rgb(frame.lit_at(i), gain), a)
      }
  }

Common mistakes & fixes:
- E0607 refused outside trusted mode: pass `--trust-filters` for `--filter-config` or `iso-scene mcp --trust-filters`.
- Texture swimming on rotation: never use screen `(x, y)` for surface wear — use `frame.local_at(idx)`.
- Missing Blood compiler: core iso-scene works unchanged without `--filter` (or pass `--no-filters`).
";

const ANIMATION: &str = "\
iso-scene guide animation

Scene animation directive (in .scene only):
  animation spin (t) frames 16 duration 80;       // looping: t = 0/16 .. 15/16
  animation open (t) frames 8 duration 60 once;   // one-shot: t = 0/7 .. 7/7

Rotating parts with locked model-space textures:
  object hull (3, 3) origin center { box at (-1.5,-1.5,0) size (3,3,1.2) material rusty_steel; }
  object turret (2, 1) origin center { box at (-1,-0.5,0) size (2,1,0.5) material aged_brass; }
  render iso; scale 14;
  animation scan (t) frames 8 duration 90;
  place hull at (0, 0, 0);
  place turret at (0, 0, 1.2) turn t * 360;       // local_pos stays in turret's own coordinates!

Export commands:
  iso-scene animate scene.scene --style pixel-art [--filter filters/patina.blood] -o out/anim
  iso-scene sprites model.model --views 16 --pivot center --scale 12 --style pixel-art -o out/sheet
  iso-scene sprites scene.scene --angles 0,45,90,135,180,225,270,315 --pivot center -o out/sheet

Common mistakes & fixes:
- Wobbling rotation: add `origin center` on the object AND `anchor center` (or `--pivot center`).
- E0602 sheet exceeds limit: reduce `--scale`, use fewer `--views`, or split `--angles` into batches.
- E0301 decal animation not declared: declare `animation <name> ...;` in the `.scene`.
";

const EXAMPLES: &str = "\
iso-scene guide examples

1) Wooden workbench (semantic presets, zero external material files):
  version 1;
  object bench (3, 1.4) origin center {
      box at (-1.5, -0.7, 0.85) size (3, 1.4, 0.14) bevel 0.03 material wood_oak;
      box at (-1.35, -0.58, 0) size (0.16, 0.16, 0.85) material cast_iron;
      box at (-1.35,  0.42, 0) size (0.16, 0.16, 0.85) material cast_iron;
      mirror x;
      box at (-1.2, -0.45, 0.25) size (2.4, 0.9, 0.08) material wood_pine;
  }
  render iso; scale 16; background transparent;
  place bench at (0, 0, 0);

2) Leather armchair with cushions:
  version 1;
  object chair (1.6, 1.6) origin center {
      box at (-0.75, -0.75, 0.15) size (1.5, 1.5, 0.45) bevel 0.06 material worn_leather;
      box at (-0.75, -0.75, 0.60) size (1.5, 0.32, 0.85) bevel 0.06 material worn_leather;
      box at (-0.75, -0.45, 0.55) size (0.24, 1.15, 0.35) bevel 0.04 material worn_leather;
      mirror x;
      box at (-0.45, -0.40, 0.60) size (0.9, 0.45, 0.35) bevel 0.05 material fabric_linen;
  }
  render iso; scale 18; background transparent;
  place chair at (0, 0, 0);

3) Industrial weathered valve barrel (great with patina.blood):
  version 1;
  object tank (2, 2) origin center {
      cyl at (0, 0, 0) radius 0.85 height 1.9 material rusty_steel;
      cyl at (0, 0, 1.9) radius 0.22 height 0.25 material aged_brass;
      cyl at (0, 0, 2.15) radius 0.42 height 0.08 material red;
  }
  render iso; scale 18; background transparent;
  place tank at (0, 0, 0);

4) Render example #3 with Blood patina + palette:
  iso-scene render tank.scene --style pixel-art \\
      --filter filters/patina.blood --filter-param rust=0.45 --filter-param seed=7 \\
      --filter filters/palette.blood --filter-param colors=64 -o tank.png
";

const WORKFLOW: &str = "\
iso-scene guide workflow

Recommended loop for multimodal & local LLMs via `iso-scene mcp`:
  1. Discover once : call `capabilities` + `guide` (only the topic you need) + `materials`.
  2. Validate fast : call `preview` with `mode: \"check\"` (<1 ms, catches syntax/semantic errors).
  3. Draft visually: call `preview` with `mode: \"draft\"` (1 compact PNG, returns stable immutable
                     `snapshot_id` like `snap-1` plus optional user `label` separate from file paths).
  4. Diagnose      : call `inspect` with `snapshot_id` or `label` (same coordinate grid, margins &
                     supersampling as the PNG!) or fresh `path` + `mode`/`style`/`rotate`.
                     - Scene overview defaults to `detail: \"summary\"` (bounds, `screen_bbox`,
                       visibility, `part_count`, placement/definition source links without primitive lists).
                     - Pass `detail: \"full\"` (or `include_parts: true`) for per-object `visible_parts`.
                     - Pass `x, y` for a compact pixel pick (<= 2 KiB: instance, `object_id`, material,
                       placement/definition/part source lines).
  5. Closer look   : call `zoom` (nearest-neighbor 1x..8x) on `snapshot_id`, `label` (or `last`), or
                     fresh `path`, targeting `object` (unique name), `object_id` (for duplicate names),
                     `(x, y, width, height)`, or `region`; missing & occluded objects error distinctly.
                     Or call `multiview` (compact 4-angle contact sheet on 1 PNG).
  6. Verify edits  : call `compare` with explicit `before_snapshot`/`before_label`/`before_path` and
                     `after_snapshot`/`after_label`/`after_path` (or unambiguous shorthand `before`/`after`;
                     label-vs-file collisions error clearly). File paths render current disk state;
                     saved snapshots stay immutable until evicted by the session byte cap (64 MiB default).
  7. Final render  : call `preview` with `mode: \"final\"` (full lighting + optional trusted Blood filters).

Tips for speed & context:
  - Pass `include_image: false` on `preview`, `multiview`, `zoom` or `compare` for text-only JSON.
  - Changing numeric Blood filter params in MCP reuses the warm compiled worker (0 ms compile).
  - Keep `scale` modest (10..16) during draft iterations; raise only for final export.
";
