//! An MCP server over stdio, so agents can check, render and export scenes
//! and read the spec and limits without parsing CLI output.
//!
//! Every path is resolved against the server's working directory (the
//! project root) and must stay inside it, for reading and for writing.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use scene_export_sprites::{Pivot, Projection, SheetObject, SheetOptions};
use scene_filter_blood::{BloodFilterChain, FilterLimits, FilterSpec, TrustMode};

use scene_syntax::Diagnostic;
use scene_syntax::ast::{Program, RenderKind};
use serde_json::{Value, json};

use crate::help::{self, Help};
use crate::rpc::{self, Framing, Incoming};

/// Protocol revisions this server speaks, newest first.
const PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Images larger than this are written but not returned inline.
const MAX_INLINE_PIXELS: u64 = 4_000_000;

const INSTRUCTIONS: &str = "iso-scene compiles .scene/.model files to pixel art. \
Work in a fast loop: call `guide` (or `materials`) to fetch only the syntax/presets you need, \
edit the file, validate with `preview` (`mode: \"check\"`) or `check`, inspect fast with \
`preview` (`mode: \"draft\"` -> returns `snapshot_id`) and `inspect` (pass `snapshot_id`/`label` \
for the exact preview frame, or `x, y` for a compact <=2 KiB pixel pick with source lines), \
use `zoom` (`object` or `object_id` on the same snapshot)/`multiview`/`compare` on demand, \
then finish with `preview` (`mode: \"final\"`).";

/// Configuration options for an MCP stdio session.
#[derive(Clone, Copy, Debug)]
pub struct McpOptions {
    /// Whether Blood custom filters may execute in this session.
    pub trust: TrustMode,
    /// Byte budget for cached preview snapshots and lazy pick maps in this session.
    pub max_session_bytes: usize,
}

impl Default for McpOptions {
    fn default() -> Self {
        Self {
            trust: TrustMode::Untrusted,
            max_session_bytes: crate::mcp_tools::DEFAULT_MAX_SESSION_BYTES,
        }
    }
}

/// Serve MCP requests from `input` until the stream ends (untrusted mode:
/// Blood filters are disabled).
///
/// # Errors
///
/// Returns I/O errors of the streams.
pub fn run(mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let root = std::env::current_dir()?;
    serve_with_trust(&mut input, &mut output, &root, TrustMode::Untrusted)
}

/// [`run`] with an explicit filter [`TrustMode`].
///
/// # Errors
///
/// Returns I/O errors of the streams.
pub fn run_with_trust(
    mut input: impl BufRead,
    mut output: impl Write,
    trust: TrustMode,
) -> io::Result<()> {
    let root = std::env::current_dir()?;
    serve_with_trust(&mut input, &mut output, &root, trust)
}

/// [`run`] with an explicit project root (untrusted mode).
///
/// # Errors
///
/// Returns I/O errors of the streams.
pub fn serve(input: &mut impl BufRead, output: &mut impl Write, root: &Path) -> io::Result<()> {
    serve_with_trust(input, output, root, TrustMode::Untrusted)
}

/// [`serve`] with an explicit filter [`TrustMode`].
///
/// # Errors
///
/// Returns I/O errors of the streams.
pub fn serve_with_trust(
    input: &mut impl BufRead,
    output: &mut impl Write,
    root: &Path,
    trust: TrustMode,
) -> io::Result<()> {
    serve_with_options(
        input,
        output,
        root,
        McpOptions {
            trust,
            ..McpOptions::default()
        },
    )
}

/// [`serve`] with explicit [`McpOptions`] (filter trust mode and session memory budget).
///
/// # Errors
///
/// Returns I/O errors of the streams.
pub fn serve_with_options(
    input: &mut impl BufRead,
    output: &mut impl Write,
    root: &Path,
    options: McpOptions,
) -> io::Result<()> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut session = crate::mcp_tools::McpSession::with_max_bytes(options.max_session_bytes);
    loop {
        let message = match rpc::read(input, Framing::Lines)? {
            Incoming::End => return Ok(()),
            Incoming::Malformed(error) => {
                let reply = rpc::error(&Value::Null, rpc::PARSE_ERROR, error);
                rpc::write(output, Framing::Lines, &reply)?;
                continue;
            }
            Incoming::Message(message) => message,
        };
        let Some(id) = message.get("id") else {
            continue; // notifications need no reply
        };
        let method = message["method"].as_str().unwrap_or_default();
        let params = &message["params"];
        let reply = match method {
            "initialize" => {
                let asked = params["protocolVersion"].as_str().unwrap_or_default();
                let version = PROTOCOL_VERSIONS
                    .iter()
                    .find(|version| **version == asked)
                    .unwrap_or(&PROTOCOL_VERSIONS[0]);
                rpc::response(
                    id,
                    &json!({
                        "protocolVersion": version,
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "iso-scene", "version": env!("CARGO_PKG_VERSION")},
                        "instructions": INSTRUCTIONS
                    }),
                )
            }
            "ping" => rpc::response(id, &json!({})),
            "tools/list" => rpc::response(id, &json!({"tools": tools()})),
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or_default();
                match call(
                    name,
                    &params["arguments"],
                    &root,
                    options.trust,
                    &mut session,
                ) {
                    Some(result) => rpc::response(id, &result),
                    None => rpc::error(id, rpc::INVALID_PARAMS, format!("unknown tool `{name}`")),
                }
            }
            _ => rpc::error(
                id,
                rpc::METHOD_NOT_FOUND,
                format!("unknown method `{method}`"),
            ),
        };
        rpc::write(output, Framing::Lines, &reply)?;
    }
}

#[allow(clippy::too_many_lines)]
fn tools() -> Value {
    let path = json!({"type": "string", "description": "a .scene or .model file, relative to the project root"});
    json!([
        {
            "name": "check",
            "description": "Parse and evaluate a .scene, .model or .walls file. Returns `ok` with a summary, or the first error as `file:line:column: error[CODE]: message`.",
            "inputSchema": {"type": "object", "properties": {"path": path}, "required": ["path"]}
        },
        {
            "name": "render",
            "description": "Render a scene or model to PNG and return the image, so you can look at it. `view` overrides the scene's render (iso, top, front, side).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": path,
                    "view": {"type": "string", "enum": ["iso", "top", "front", "side"]},
                    "rotate": {"type": "integer", "enum": [0, 90, 180, 270], "description": "turn the whole scene before rendering"},
                    "rotations": {"type": "array", "items": {"type": "integer", "enum": [0, 90, 180, 270]}, "description": "several sides in one call: one PNG per angle into `out` (a directory), each returned inline"},
                    "style": {"type": "string", "enum": ["pixel", "pixel-art", "loft", "maquette"], "description": "raster style"},
                    "filters": {"type": "array", "items": {"type": "object", "properties": {"path": {"type": "string"}, "params": {"type": "object"}}}, "description": "Blood filters (requires trusted MCP mode: `iso-scene mcp --trust-filters`)"},
                    "out": {"type": "string", "description": "PNG path; default out/<stem>.png"}
                },
                "required": ["path"]
            }
        },
        {
            "name": "export",
            "description": "Export a scene: `tiled` (isometric Tiled map), `voxel` (MagicaVoxel .vox) or `animate` (the scene's `animation` directives as strips and Tiled tilesets).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": path,
                    "format": {"type": "string", "enum": ["tiled", "voxel", "animate"]},
                    "out": {"type": "string", "description": "output directory (tiled, animate) or .vox file; default under out/"},
                    "walls": {"type": "string", "description": "tiled: a .walls file"},
                    "tile_layer": {"type": "boolean", "description": "tiled: write objects as a tile layer instead of an object layer"},
                    "wall_order": {"type": "string", "enum": ["split", "behind", "front"], "description": "tiled: where the wall layers go relative to the objects"}
                },
                "required": ["path", "format"]
            }
        },
        {
            "name": "sprites",
            "description": "Pack the objects placed by a .scene (or declared by a .model) into a sprite sheet with a JSON manifest and a Tiled tileset.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": path,
                    "views": {"type": "integer", "enum": [1, 2, 4, 8, 16], "description": "directions around the object; default 4"},
                    "angles": {"type": "array", "items": {"type": "number"}, "description": "explicit view angles, overrides `views`"},
                    "scale": {"type": "integer", "minimum": 1, "maximum": 256, "description": "pixels per block; a scene supplies it, a model defaults to 16"},
                    "projection": {"type": "string", "enum": ["iso", "top", "front", "side"]},
                    "pivot": {"type": "string", "enum": ["front", "back", "left", "right", "center"]},
                    "style": {"type": "string", "enum": ["pixel", "pixel-art", "loft", "maquette"], "description": "flat, lit pixel art, warm inked loft or maquette"},
                    "palette": {"type": "integer", "enum": [32,64,128], "description": "pixel-art colours, default 64"},
                    "supersample": {"type": "integer", "minimum": 1, "maximum": 4, "description": "samples per axis, default 4 for maquette or 2 for pixel-art and loft"},
                    "atlas": {"type": "boolean", "description": "also write a Phaser/PixiJS atlas"},
                    "shadow": {"type": "boolean", "description": "bake the contact shadow; default true"},
                    "out": {"type": "string", "description": "output directory; default out/sprites/<stem>"},
                    "name": {"type": "string", "description": "sheet name; default the source stem"},
                    "filters": {"type": "array", "items": {"type": "object", "properties": {"path": {"type": "string"}, "params": {"type": "object"}}}, "description": "Blood filters (requires trusted MCP mode: `iso-scene mcp --trust-filters`)"}
                },
                "required": ["path"]
            }
        },
        {
            "name": "import",
            "description": "Restore a Tiled map as a `.scene`, its wall layout and the `.model` files it references.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "a .tmj or Tiled JSON map, relative to the project root"},
                    "models": {"type": "string", "description": "directory with the .model files the map references"},
                    "layers": {"type": "array", "items": {"type": "string"}, "description": "layers to import; default [\"objects\"]"},
                    "scale": {"type": "integer", "minimum": 1, "maximum": 256, "description": "pixels per block; inferred from the map when omitted"},
                    "cell": {"type": "number", "description": "scene units per Tiled cell; inferred from the map when omitted"},
                    "out": {"type": "string", "description": "output directory; default out/<stem>-scene"},
                    "name": {"type": "string", "description": "scene name; default the map stem"}
                },
                "required": ["path"]
            }
        },
        {
            "name": "help",
            "description": "One section of the language spec. Without `topic`, the list of topics and a minimal scene.",
            "inputSchema": {"type": "object", "properties": {"topic": {"type": "string", "enum": help::names()}}}
        },
        {
            "name": "limits",
            "description": "Every limit of the language and the exporters, with its error code.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "preview",
            "description": "Fast iterative preview with three modes: `check` (validate only, no image), `draft` (fast 1-PNG preview, default), `final` (full lighting, supersampling & optional Blood filters). Returns a stable immutable `snapshot_id` (`snap-1`, ...) for `inspect`, `zoom` and `compare`; optional `label` binds a user alias separate from file paths. Pass `include_image: false` for text metadata only.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": path,
                    "mode": {"type": "string", "enum": ["check", "draft", "final"], "description": "validation/render speed tier; default draft"},
                    "style": {"type": "string", "enum": ["pixel", "pixel-art", "loft", "maquette"]},
                    "rotate": {"type": "integer", "enum": [0, 90, 180, 270]},
                    "filters": {"type": "array", "items": {"type": "object", "properties": {"path": {"type": "string"}, "params": {"type": "object"}}}, "description": "Blood filters (mode=final, requires trusted MCP mode)"},
                    "label": {"type": "string", "description": "optional user label bound to this snapshot (separate from file paths; cannot start with `snap-` or equal `last`)"},
                    "include_image": {"type": "boolean", "description": "include inline PNG image content; default true (set false for text-only JSON)"},
                    "out": {"type": "string", "description": "optional PNG path to also write on disk"}
                },
                "required": ["path"]
            }
        },
        {
            "name": "inspect",
            "description": "Structured scene inspection (no image) aligned to the exact render coordinate system (margins, glow halo, scale, supersampling). Supply one of `snapshot_id`, `label` (immutable saved preview) or `path` (fresh file on disk). Default scene view uses `detail: \"summary\"` (bounds, screen_bbox, visibility, `part_count`, placement/definition source links without primitive lists); pass `detail: \"full\"` or `include_parts: true` for the legacy full per-object `visible_parts` structure. Pass `x` and `y` for a compact pixel pick (<= 2 KiB: instance, `object_id`, material, placement/definition/part source lines; add `detail: \"full\"` to also include full scene objects).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "snapshot_id": {"type": "string", "description": "immutable snapshot ID returned by `preview` (e.g. `snap-1`)"},
                    "label": {"type": "string", "description": "saved preview user label (or `last`)"},
                    "path": path,
                    "mode": {"type": "string", "enum": ["draft", "final"], "description": "for `path`: render tier whose coordinate grid to match; default draft"},
                    "style": {"type": "string", "enum": ["pixel", "pixel-art", "loft", "maquette"], "description": "for `path`: raster style whose coordinate grid to match"},
                    "rotate": {"type": "integer", "enum": [0, 90, 180, 270], "description": "for `path`: scene rotation in degrees"},
                    "object": {"type": "string", "description": "optional object name filter"},
                    "object_id": {"type": "integer", "minimum": 1, "description": "optional stable instance `object_id` filter"},
                    "detail": {"type": "string", "enum": ["summary", "full"], "description": "`summary` (default: concise scene overview without `visible_parts`, or hit-only pixel pick) or `full` (legacy full structure including per-object `visible_parts`)"},
                    "include_parts": {"type": "boolean", "description": "include per-object `visible_parts` list (true by default when `detail: \"full\"`)"},
                    "x": {"type": "integer", "minimum": 0, "description": "optional pixel X coordinate to pick"},
                    "y": {"type": "integer", "minimum": 0, "description": "optional pixel Y coordinate to pick"}
                }
            }
        },
        {
            "name": "multiview",
            "description": "Render multiple angles (default [0, 90, 180, 270]) packed onto a single compact PNG contact sheet with cell rects. Pass `include_image: false` for text metadata only.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": path,
                    "mode": {"type": "string", "enum": ["draft", "final"]},
                    "style": {"type": "string", "enum": ["pixel", "pixel-art", "loft", "maquette"]},
                    "angles": {"type": "array", "items": {"type": "integer", "enum": [0, 90, 180, 270]}, "description": "1..=8 angles; default [0, 90, 180, 270]"},
                    "filters": {"type": "array", "items": {"type": "object", "properties": {"path": {"type": "string"}, "params": {"type": "object"}}}},
                    "include_image": {"type": "boolean", "description": "include inline PNG image content; default true"},
                    "out": {"type": "string", "description": "optional PNG path"}
                },
                "required": ["path"]
            }
        },
        {
            "name": "zoom",
            "description": "Nearest-neighbor pixel-art magnification (1x..8x, zero smoothing) aligned to the exact source PNG. Target one of `snapshot_id`, `label` (immutable saved preview, or `last`), or `path` (fresh render). Crop by `object` (unique name), `object_id` (required for duplicate names like multiple `sprout`s), explicit `(x, y, width, height)`, or `region`. Missing or fully occluded objects return distinct errors instead of cropping the center. Pass `include_image: false` for text metadata only.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "snapshot_id": {"type": "string", "description": "immutable snapshot ID returned by `preview` (e.g. `snap-1`)"},
                    "label": {"type": "string", "description": "cached preview user label (or `last`)"},
                    "path": path,
                    "mode": {"type": "string", "enum": ["draft", "final"]},
                    "style": {"type": "string", "enum": ["pixel", "pixel-art", "loft", "maquette"]},
                    "rotate": {"type": "integer", "enum": [0, 90, 180, 270]},
                    "object": {"type": "string", "description": "auto-crop tightly around this uniquely named placed object"},
                    "object_id": {"type": "integer", "minimum": 1, "description": "auto-crop tightly around this exact instance ID (use when multiple instances share a name)"},
                    "region": {"type": "string", "enum": ["center", "top-left", "top-right", "bottom-left", "bottom-right"]},
                    "x": {"type": "integer", "minimum": 0},
                    "y": {"type": "integer", "minimum": 0},
                    "width": {"type": "integer", "minimum": 1},
                    "height": {"type": "integer", "minimum": 1},
                    "scale": {"type": "integer", "minimum": 1, "maximum": 8, "description": "integer nearest-neighbor zoom factor; default 4"},
                    "filters": {"type": "array", "items": {"type": "object", "properties": {"path": {"type": "string"}, "params": {"type": "object"}}}},
                    "include_image": {"type": "boolean", "description": "include inline PNG image content; default true"}
                }
            }
        },
        {
            "name": "compare",
            "description": "Side-by-side visual before/after comparison PNG (with optional pixel-diff highlight panel) plus quantitative change metrics (`changed_pixels`, `changed_ratio`, `mean_abs_diff`, `changed_bbox`). Prefer explicit selectors (`before_snapshot`/`before_label`/`before_path` and `after_snapshot`/`after_label`/`after_path`); legacy shorthand `before`/`after` also works when unambiguous and reports label-vs-file collisions. File paths always render current disk state; saved snapshots stay immutable. Pass `include_image: false` for metrics JSON only.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "before_snapshot": {"type": "string", "description": "immutable snapshot ID for the `before` side"},
                    "before_label": {"type": "string", "description": "saved preview user label (or `last`) for the `before` side"},
                    "before_path": {"type": "string", "description": "current .scene/.model file on disk for the `before` side"},
                    "after_snapshot": {"type": "string", "description": "immutable snapshot ID for the `after` side"},
                    "after_label": {"type": "string", "description": "saved preview user label (or `last`) for the `after` side"},
                    "after_path": {"type": "string", "description": "current .scene/.model file on disk for the `after` side"},
                    "before": {"type": "string", "description": "shorthand: unambiguous snapshot ID, user label, or file path"},
                    "after": {"type": "string", "description": "shorthand: unambiguous snapshot ID, user label, or file path"},
                    "mode": {"type": "string", "enum": ["draft", "final"]},
                    "style": {"type": "string", "enum": ["pixel", "pixel-art", "loft", "maquette"]},
                    "rotate": {"type": "integer", "enum": [0, 90, 180, 270]},
                    "before_filters": {"type": "array", "items": {"type": "object", "properties": {"path": {"type": "string"}, "params": {"type": "object"}}}},
                    "after_filters": {"type": "array", "items": {"type": "object", "properties": {"path": {"type": "string"}, "params": {"type": "object"}}}},
                    "highlight_diff": {"type": "boolean", "description": "append a 3rd diff-highlight panel; default true"},
                    "include_image": {"type": "boolean", "description": "include inline PNG image content; default true"},
                    "out": {"type": "string", "description": "optional PNG path"}
                }
            }
        },
        {
            "name": "guide",
            "description": "Compact context-saving documentation cards (like `blood guide`) with runnable examples and common error fixes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "topic": {"type": "string", "enum": ["overview", "list", "geometry", "materials", "filters", "animation", "examples", "workflow"]}
                }
            }
        },
        {
            "name": "capabilities",
            "description": "Machine-readable JSON manifest of supported projections, styles, modes, Blood filter status, bundled filters, built-in material presets and future MapSynth/3D seams.",
            "inputSchema": {"type": "object", "properties": {}}
        },
        {
            "name": "materials",
            "description": "Search built-in core materials, semantic presets (e.g. `rusty_steel`, `wood_oak`, `worn_leather`) and project `.toml` materials.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "substring match on name, category or description"},
                    "category": {"type": "string", "description": "filter by category: core, preset, metal, wood, fabric, architecture, industrial, nature, project"}
                }
            }
        }
    ])
}

/// The result of tool `name`, or `None` for an unknown tool.
fn call(
    name: &str,
    arguments: &Value,
    root: &Path,
    trust: TrustMode,
    session: &mut crate::mcp_tools::McpSession,
) -> Option<Value> {
    let result = match name {
        "check" => check(arguments, root),
        "render" => render(arguments, root, trust),
        "export" => export(arguments, root),
        "sprites" => sprites(arguments, root, trust),
        "import" => import_map(arguments, root),
        "help" => match arguments["topic"].as_str() {
            None => Ok(text(help::index())),
            Some(topic) => match help::topic(topic) {
                Ok(Help::Text(body)) => Ok(text(body)),
                Ok(Help::Commands) => Ok(text(
                    "Run `iso-scene --help` for the command-line help.".to_owned(),
                )),
                Err(message) => Err(message),
            },
        },
        "limits" => Ok(text(crate::limits::text())),
        "preview" => crate::mcp_tools::preview(arguments, root, trust, session),
        "inspect" => crate::mcp_tools::inspect(arguments, root, session),
        "multiview" => crate::mcp_tools::multiview(arguments, root, trust, session),
        "zoom" => crate::mcp_tools::zoom(arguments, root, trust, session),
        "compare" => crate::mcp_tools::compare(arguments, root, trust, session),
        "guide" => {
            crate::guide::render(arguments["topic"].as_str().unwrap_or("overview")).map(text)
        }
        "capabilities" => {
            let data = crate::capabilities::report(trust);
            Ok(text(
                serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string()),
            ))
        }
        "materials" => {
            let data = crate::capabilities::search_materials(
                Some(root),
                arguments["query"].as_str(),
                arguments["category"].as_str(),
            );
            Ok(text(
                serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string()),
            ))
        }
        _ => return None,
    };
    Some(result.unwrap_or_else(
        |message| json!({"content": [{"type": "text", "text": message}], "isError": true}),
    ))
}

fn text(body: String) -> Value {
    json!({"content": [{"type": "text", "text": Value::String(body)}]})
}

/// A path argument resolved inside the project root.
pub(crate) fn inside(root: &Path, argument: Option<&str>, what: &str) -> Result<PathBuf, String> {
    let argument = argument.ok_or_else(|| format!("`{what}` is required"))?;
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let path = Path::new(argument);
    let relative = path.strip_prefix(&root).unwrap_or(path);
    if relative.is_absolute()
        || relative.has_root()
        || relative.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::Prefix(_) | Component::RootDir
            )
        })
    {
        return Err(format!(
            "`{argument}` must be inside the project root `{}`",
            root.display()
        ));
    }
    let joined = root.join(relative);
    // A symlink inside the root must not lead outside it. The file itself may
    // not exist yet (an export target), so check its nearest existing ancestor.
    let mut existing = joined.as_path();
    loop {
        match existing.canonicalize() {
            Ok(canonical) => {
                if !canonical.starts_with(&root) {
                    return Err(format!(
                        "`{argument}` resolves outside the project root `{}`",
                        root.display()
                    ));
                }
                break;
            }
            Err(_) => {
                existing = existing
                    .parent()
                    .ok_or_else(|| format!("`{argument}` has no ancestor in the project root"))?;
            }
        }
    }
    Ok(joined)
}

/// Project-relative source links in MCP responses use forward slashes on every
/// platform. Keep the native path for filesystem operations and cache keys.
pub(crate) fn source_link(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let cleaned: PathBuf = relative
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();
    cleaned
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

/// A loaded source file.
pub(crate) struct Source {
    pub(crate) path: PathBuf,
    pub(crate) shown: String,
    pub(crate) text: String,
}

impl Source {
    pub(crate) fn load(root: &Path, arguments: &Value) -> Result<Self, String> {
        Self::load_path(root, arguments["path"].as_str(), "path")
    }

    pub(crate) fn load_path(root: &Path, raw: Option<&str>, what: &str) -> Result<Self, String> {
        let path = inside(root, raw, what)?;
        let text = fs::read_to_string(&path)
            .map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
        let shown = source_link(root, &path);
        Ok(Self { path, shown, text })
    }

    pub(crate) fn directory(&self) -> &Path {
        self.path.parent().unwrap_or_else(|| Path::new("."))
    }

    /// `file:line:column: error[CODE]: message`, as the CLI prints it.
    pub(crate) fn report(&self, diagnostic: &Diagnostic) -> String {
        let offset = (diagnostic.span.start as usize).min(self.text.len());
        let before = self.text.get(..offset).unwrap_or(&self.text);
        let line = before.matches('\n').count() + 1;
        let column = before
            .rsplit('\n')
            .next()
            .map_or(0, |line| line.chars().count())
            + 1;
        format!(
            "{}:{line}:{column}: error[{}]: {}",
            self.shown, diagnostic.code, diagnostic.message
        )
    }

    fn program(&self) -> Result<Program, String> {
        scene_syntax::parse(&self.text).map_err(|error| self.report(&error))
    }

    /// The scene, or a model laid out as a preview scene.
    pub(crate) fn scene(&self, root: &Path) -> Result<scene_core::SceneGraph, String> {
        let program = self.program()?;
        match crate::analysis::FileKind::of(&self.path) {
            crate::analysis::FileKind::Scene => {
                scene_core::compile_scene(&program, self.directory(), root)
                    .map_err(|error| self.report(&error))
            }
            crate::analysis::FileKind::Model => {
                let model = scene_core::compile_model(&program, self.directory())
                    .map_err(|error| self.report(&error))?;
                crate::preview::model_scene(&model)
            }
            _ => Err(format!("`{}` is not a .scene or .model file", self.shown)),
        }
    }

    fn default_output(&self, root: &Path, extension: &str) -> PathBuf {
        let stem = self.path.file_stem().map_or_else(
            || "scene".into(),
            |stem| stem.to_string_lossy().into_owned(),
        );
        let name = if extension.is_empty() {
            stem
        } else {
            format!("{stem}.{extension}")
        };
        root.join("out").join(name)
    }
}

fn check(arguments: &Value, root: &Path) -> Result<Value, String> {
    let source = Source::load(root, arguments)?;
    if crate::analysis::FileKind::of(&source.path) == crate::analysis::FileKind::Walls {
        return scene_walls::parse(&source.text, source.directory(), root)
            .map(|layout| {
                text(format!(
                    "ok: {}x{} cells, {} walls",
                    layout.columns,
                    layout.rows,
                    layout.cells.len()
                ))
            })
            .map_err(|error| source.report(&error));
    }
    let scene = source.scene(root)?;
    let size = scene.bounds.size();
    let animations: Vec<String> = scene
        .animations
        .iter()
        .map(|animation| format!("{} ({} frames)", animation.name, animation.frames))
        .collect();
    Ok(text(format!(
        "ok: {} instances, {:?} render, bounds {:.2} x {:.2} x {:.2} blocks{}",
        scene.instances.len(),
        scene.render,
        size[0],
        size[1],
        size[2],
        if animations.is_empty() {
            String::new()
        } else {
            format!(", animations: {}", animations.join(", "))
        }
    )))
}

fn parse_mcp_filters(
    arguments: &Value,
    root: &Path,
    trust: TrustMode,
) -> Result<Option<BloodFilterChain>, String> {
    let Some(list) = arguments.get("filters").and_then(Value::as_array) else {
        return Ok(None);
    };
    if list.is_empty() {
        return Ok(None);
    }
    if trust != TrustMode::Trusted {
        return Err(
            "Blood filters are disabled in untrusted MCP mode; restart with `iso-scene mcp --trust-filters`"
                .to_owned(),
        );
    }
    let mut specs = Vec::with_capacity(list.len());
    for entry in list {
        let path = inside(root, entry["path"].as_str(), "filters[].path")?;
        let mut params = Vec::new();
        if let Some(map) = entry.get("params").and_then(Value::as_object) {
            for (k, v) in map {
                let s = match v {
                    Value::String(s) => s.clone(),
                    Value::Number(n) => n.to_string(),
                    Value::Bool(b) => b.to_string(),
                    _ => return Err(format!("filter parameter `{k}` must be scalar")),
                };
                params.push((k.clone(), s));
            }
        }
        specs.push(FilterSpec { path, params });
    }
    BloodFilterChain::compile(&specs, trust, &FilterLimits::default()).map(Some)
}

#[allow(clippy::too_many_lines)]
fn render_rotations(
    source: &Source,
    scene: &scene_core::SceneGraph,
    arguments: &Value,
    root: &Path,
    style: scene_backend_iso::Style,
    filter: Option<&BloodFilterChain>,
) -> Result<Value, String> {
    if arguments["rotate"].as_u64().is_some() {
        return Err("use `rotate` for one angle or `rotations` for several, not both".to_owned());
    }
    let rotations = arguments["rotations"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let mut angles = Vec::with_capacity(rotations.len());
    for value in rotations {
        let degrees = value
            .as_u64()
            .and_then(|degrees| u16::try_from(degrees).ok())
            .filter(|degrees| matches!(degrees, 0 | 90 | 180 | 270))
            .ok_or_else(|| "`rotations` takes 0, 90, 180 or 270".to_owned())?;
        if angles.contains(&degrees) {
            return Err(format!("duplicate rotation `{degrees}`"));
        }
        angles.push(degrees);
    }
    if angles.is_empty() {
        return Err("`rotations` is empty".to_owned());
    }
    let stem = source.path.file_stem().map_or_else(
        || "scene".to_owned(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let directory = match arguments["out"].as_str() {
        Some(out) => inside(root, Some(out), "out")?,
        None => root.join("out").join(&stem),
    };
    if directory.is_file() {
        return Err(format!(
            "`out` must be a directory for several rotations, not `{}`",
            directory.display()
        ));
    }
    fs::create_dir_all(&directory)
        .map_err(|error| format!("cannot create `{}`: {error}", directory.display()))?;
    let mut content = Vec::new();
    for degrees in angles {
        let mut turned = scene.clone();
        turned.rotate_z(degrees);
        let image = if let Some(chain) = filter {
            scene_backend_iso::render_filtered(
                &turned,
                style,
                scene_backend_iso::MaquetteOptions {
                    supersample: style.supersample(),
                },
                chain,
            )
            .map(|(img, _)| img)
        } else {
            match turned.render {
                RenderKind::Iso => match style {
                    scene_backend_iso::Style::Pixel => scene_backend_iso::render(&turned),
                    scene_backend_iso::Style::Maquette => scene_backend_iso::render_maquette(
                        &turned,
                        scene_backend_iso::MaquetteOptions {
                            supersample: style.supersample(),
                        },
                    ),
                    scene_backend_iso::Style::PixelArt(p) => scene_backend_iso::render_pixel_art(
                        &turned,
                        scene_backend_iso::MaquetteOptions {
                            supersample: style.supersample(),
                        },
                        p,
                    ),
                    scene_backend_iso::Style::Loft => scene_backend_iso::render_loft(
                        &turned,
                        scene_backend_iso::MaquetteOptions {
                            supersample: style.supersample(),
                        },
                    ),
                },
                _ => scene_backend_ortho::render(&turned),
            }
        }
        .map_err(|error| source.report(&error))?;
        let out = directory.join(format!("{stem}-{degrees}.png"));
        scene_render::write_png(&image, &out)?;
        content.push(json!({
            "type": "text",
            "text": format!(
                "wrote {} ({}x{}, {} instances, {degrees}°)",
                out.strip_prefix(root).unwrap_or(&out).display(),
                image.width,
                image.height,
                turned.instances.len()
            )
        }));
        if u64::from(image.width) * u64::from(image.height) <= MAX_INLINE_PIXELS {
            let png = fs::read(&out)
                .map_err(|error| format!("cannot read `{}`: {error}", out.display()))?;
            content.push(json!({
                "type": "image", "data": base64(&png), "mimeType": "image/png"
            }));
        }
    }
    Ok(json!({"content": content}))
}

fn render(arguments: &Value, root: &Path, trust: TrustMode) -> Result<Value, String> {
    let source = Source::load(root, arguments)?;
    let mut scene = source.scene(root)?;
    let style = match arguments["style"].as_str() {
        Some(name) => scene_backend_iso::Style::parse(name).ok_or_else(|| {
            format!("unknown style `{name}`; use pixel, pixel-art, loft or maquette")
        })?,
        None => scene_backend_iso::Style::Pixel,
    };
    let filter = parse_mcp_filters(arguments, root, trust)?;
    if let Some(view) = arguments["view"].as_str() {
        scene.render = match view {
            "iso" => RenderKind::Iso,
            "top" => RenderKind::Top,
            "front" => RenderKind::Front,
            "side" => RenderKind::Side,
            other => {
                return Err(format!(
                    "unknown view `{other}`; use iso, top, front or side"
                ));
            }
        };
    }
    if (filter.is_some() || style != scene_backend_iso::Style::Pixel)
        && scene.render != RenderKind::Iso
    {
        return Err("Blood filters and lit styles require `render iso`".to_owned());
    }
    if arguments["rotations"].is_array() {
        return render_rotations(&source, &scene, arguments, root, style, filter.as_ref());
    }
    if let Some(rotate) = arguments["rotate"].as_u64() {
        let degrees = u16::try_from(rotate)
            .ok()
            .filter(|degrees| matches!(degrees, 0 | 90 | 180 | 270))
            .ok_or_else(|| "rotate must be 0, 90, 180 or 270".to_owned())?;
        scene.rotate_z(degrees);
    }
    let out = match arguments["out"].as_str() {
        Some(out) => inside(root, Some(out), "out")?,
        None => source.default_output(root, "png"),
    };
    let image = if let Some(chain) = &filter {
        scene_backend_iso::render_filtered(
            &scene,
            style,
            scene_backend_iso::MaquetteOptions {
                supersample: style.supersample(),
            },
            chain,
        )
        .map(|(img, _)| img)
    } else {
        match scene.render {
            RenderKind::Iso => match style {
                scene_backend_iso::Style::Pixel => scene_backend_iso::render(&scene),
                scene_backend_iso::Style::Maquette => scene_backend_iso::render_maquette(
                    &scene,
                    scene_backend_iso::MaquetteOptions {
                        supersample: style.supersample(),
                    },
                ),
                scene_backend_iso::Style::PixelArt(p) => scene_backend_iso::render_pixel_art(
                    &scene,
                    scene_backend_iso::MaquetteOptions {
                        supersample: style.supersample(),
                    },
                    p,
                ),
                scene_backend_iso::Style::Loft => scene_backend_iso::render_loft(
                    &scene,
                    scene_backend_iso::MaquetteOptions {
                        supersample: style.supersample(),
                    },
                ),
            },
            _ => scene_backend_ortho::render(&scene),
        }
    }
    .map_err(|error| source.report(&error))?;
    create_parent(&out)?;
    scene_render::write_png(&image, &out)?;
    let summary = format!(
        "wrote {} ({}x{}, {} instances)",
        out.strip_prefix(root).unwrap_or(&out).display(),
        image.width,
        image.height,
        scene.instances.len()
    );
    if u64::from(image.width) * u64::from(image.height) > MAX_INLINE_PIXELS {
        return Ok(text(format!("{summary}; too large to show inline")));
    }
    let png =
        fs::read(&out).map_err(|error| format!("cannot read `{}`: {error}", out.display()))?;
    Ok(json!({"content": [
        {"type": "text", "text": summary},
        {"type": "image", "data": base64(&png), "mimeType": "image/png"}
    ]}))
}

#[allow(clippy::too_many_lines)]
fn export(arguments: &Value, root: &Path) -> Result<Value, String> {
    let source = Source::load(root, arguments)?;
    let format = arguments["format"].as_str().unwrap_or_default();
    let out = |default: &str| match arguments["out"].as_str() {
        Some(out) => inside(root, Some(out), "out"),
        None => Ok(source.default_output(root, default)),
    };
    let shown = |path: &Path| {
        path.strip_prefix(root)
            .unwrap_or(path)
            .display()
            .to_string()
    };
    match format {
        "tiled" => {
            let scene = source.scene(root)?;
            let walls = match arguments["walls"].as_str() {
                Some(walls) => {
                    let file = inside(root, Some(walls), "walls")?;
                    Some(scene_walls::load(&file, root).map_err(|error| {
                        format!("{}: error[{}]: {}", shown(&file), error.code, error.message)
                    })?)
                }
                None => None,
            };
            let tile_layer = arguments["tile_layer"].as_bool().unwrap_or(false);
            let wall_order = match arguments["wall_order"].as_str() {
                None | Some("split") => scene_export_tiled::WallOrder::default(),
                Some("behind") => scene_export_tiled::WallOrder::Behind,
                Some("front") => scene_export_tiled::WallOrder::Front,
                Some(other) => {
                    return Err(format!(
                        "unknown wall order `{other}`; use split, behind or front"
                    ));
                }
            };
            let directory = out("")?;
            let report = scene_export_tiled::export_with(
                &scene,
                walls.as_ref(),
                tile_layer,
                wall_order,
                &directory,
            )
            .map_err(|error| source.report(&error))?;
            let mut lines = vec![format!(
                "wrote {} ({}x{} cells, {} instances)",
                shown(&report.map),
                report.cells[0],
                report.cells[1],
                report.instances
            )];
            lines.extend(
                report
                    .collisions
                    .iter()
                    .map(|collision| format!("warning: {collision:?}")),
            );
            if let Some(reason) = &report.preview_skipped {
                lines.push(format!("warning: preview skipped: {reason}"));
            }
            Ok(text(lines.join("\n")))
        }
        "voxel" => {
            let scene = source.scene(root)?;
            let size = scene.bounds.size();
            let extent = size[0].max(size[1]).max(size[2]).max(1.0);
            let model = scene_backend_voxel::voxelize(&scene, (128.0 / extent).clamp(0.05, 8.0))
                .map_err(|error| source.report(&error))?;
            let file = out("vox")?;
            create_parent(&file)?;
            scene_backend_voxel::write_vox(&model, &file).map_err(|error| source.report(&error))?;
            Ok(text(format!(
                "wrote {} ({}x{}x{}, {} voxels)",
                shown(&file),
                model.size[0],
                model.size[1],
                model.size[2],
                model.voxels.len()
            )))
        }
        "animate" => {
            let program = source.program()?;
            let scene = source.scene(root)?;
            if scene.animations.is_empty() {
                return Err("the scene declares no `animation`".to_owned());
            }
            let directory = out("")?;
            let mut lines = Vec::new();
            for animation in &scene.animations {
                let frames = (0..animation.frames)
                    .map(|frame| {
                        scene_core::compile_scene_frame(
                            &program,
                            source.directory(),
                            root,
                            &animation.name,
                            frame,
                        )
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|error| source.report(&error))?;
                let report = scene_export_sprites::animate::export_scene_animation(
                    &frames,
                    &animation.name,
                    animation.duration,
                    animation.looped,
                    &directory.join(&animation.name),
                )
                .map_err(|error| format!("error[{}]: {}", error.code, error.message))?;
                lines.push(format!(
                    "wrote {}: {} frames {}x{}",
                    shown(&report.image),
                    report.frames,
                    report.frame_size[0],
                    report.frame_size[1]
                ));
            }
            Ok(text(lines.join("\n")))
        }
        other => Err(format!(
            "unknown format `{other}`; use tiled, voxel or animate"
        )),
    }
}

type SheetInputs = (
    Vec<SheetObject>,
    BTreeMap<String, PathBuf>,
    Option<u32>,
    Option<Projection>,
    Option<scene_render::material::Light>,
    Option<scene_core::Shadow>,
    Option<scene_core::Halo>,
);

/// Objects, materials and defaults of one `.scene` or `.model`.
fn sheet_inputs(source: &Source, root: &Path) -> Result<SheetInputs, String> {
    match crate::analysis::FileKind::of(&source.path) {
        crate::analysis::FileKind::Scene => {
            let scene = source.scene(root)?;
            let mut seen = std::collections::BTreeSet::new();
            let mut objects = Vec::new();
            for instance in &scene.instances {
                if seen.insert(instance.object.name.clone()) {
                    objects.push(SheetObject {
                        name: instance.object.name.clone(),
                        object: Arc::clone(&instance.object),
                        source: Some(source.shown.clone()),
                    });
                }
            }
            let projection = match scene.render {
                RenderKind::Iso => Projection::Iso,
                RenderKind::Top => Projection::Top,
                RenderKind::Front => Projection::Front,
                RenderKind::Side => Projection::Side,
            };
            Ok((
                objects,
                scene.materials.clone(),
                Some(scene.scale),
                Some(projection),
                Some(scene_render::material::Light {
                    sun: scene.sun,
                    ambient: scene.ambient,
                }),
                Some(scene.shadow),
                Some(scene.halo),
            ))
        }
        crate::analysis::FileKind::Model => {
            let program = source.program()?;
            let model = scene_core::compile_model(&program, source.directory())
                .map_err(|error| source.report(&error))?;
            let objects = model
                .objects
                .iter()
                .map(|(name, object)| SheetObject {
                    name: name.clone(),
                    object: Arc::clone(object),
                    source: Some(source.shown.clone()),
                })
                .collect();
            Ok((
                objects,
                model.materials.clone(),
                None,
                None,
                None,
                None,
                None,
            ))
        }
        _ => Err("`sprites` needs a .scene or .model file".to_owned()),
    }
}

#[allow(clippy::too_many_lines)]
fn sprites(arguments: &Value, root: &Path, trust: TrustMode) -> Result<Value, String> {
    let source = Source::load(root, arguments)?;
    let filter = parse_mcp_filters(arguments, root, trust)?;
    let (objects, materials, scene_scale, scene_projection, light, shadow, halo) =
        sheet_inputs(&source, root)?;
    let scale_inferred = arguments["scale"].is_null() && scene_scale.is_none();
    let scale = match arguments["scale"].as_u64() {
        Some(scale) => u32::try_from(scale).map_err(|_| "`scale` is too large".to_owned())?,
        None => scene_scale.unwrap_or(16),
    };
    if !(1..=scene_core::MAX_SCALE).contains(&scale) {
        return Err(format!("`scale` must be in 1..={}", scene_core::MAX_SCALE));
    }
    let projection = match arguments["projection"].as_str() {
        Some(name) => Projection::parse(name)
            .ok_or_else(|| format!("unknown projection `{name}`; use iso, top, front or side"))?,
        None => scene_projection.unwrap_or_default(),
    };
    let views = match arguments["angles"].as_array() {
        Some(angles) => {
            let mut views = Vec::with_capacity(angles.len());
            for angle in angles {
                let angle = angle
                    .as_f64()
                    .filter(|angle| angle.is_finite())
                    .ok_or_else(|| "`angles` must be finite numbers".to_owned())?;
                views.push(angle);
            }
            views
        }
        None => match arguments["views"].as_u64() {
            Some(count) => {
                let count = u32::try_from(count)
                    .ok()
                    .filter(|count| matches!(count, 1 | 2 | 4 | 8 | 16))
                    .ok_or_else(|| format!("`views` must be 1, 2, 4, 8 or 16, got {count}"))?;
                match count {
                    1 => vec![0.0],
                    2 => vec![0.0, 180.0],
                    _ => (0..count)
                        .map(|index| f64::from(index) * 360.0 / f64::from(count))
                        .collect(),
                }
            }
            None => vec![0.0, 90.0, 180.0, 270.0],
        },
    };
    if views.is_empty() {
        return Err("at least one view or angle is required".to_owned());
    }
    let pivot = match arguments["pivot"].as_str() {
        Some(name) => Pivot::parse(name)
            .ok_or_else(|| "`pivot` must be front, back, left, right or center".to_owned())?,
        None => Pivot::default(),
    };
    let style = match arguments["style"].as_str() {
        Some(name) => scene_backend_iso::Style::parse(name).ok_or_else(|| {
            format!("unknown style `{name}`; use pixel, pixel-art, loft or maquette")
        })?,
        None => scene_backend_iso::Style::Pixel,
    };
    let palette = arguments.get("palette").map(ToString::to_string);
    let style = style.with_palette(palette.as_deref())?;
    if style != scene_backend_iso::Style::Pixel && projection != Projection::Iso {
        return Err(
            "pixel-art, loft and maquette are only available for the iso projection".to_owned(),
        );
    }
    let supersample = match arguments["supersample"].as_u64() {
        Some(value) => u32::try_from(value)
            .ok()
            .filter(|value| (1..=scene_backend_iso::MAX_SUPERSAMPLE).contains(value))
            .ok_or_else(|| {
                format!(
                    "`supersample` must be in 1..={}",
                    scene_backend_iso::MAX_SUPERSAMPLE
                )
            })?,
        None => style.supersample(),
    };
    let stem = arguments["name"].as_str().map_or_else(
        || {
            source.path.file_stem().map_or_else(
                || "sheet".to_owned(),
                |stem| stem.to_string_lossy().into_owned(),
            )
        },
        str::to_owned,
    );
    let out = match arguments["out"].as_str() {
        Some(out) => inside(root, Some(out), "out")?,
        None => root.join("out/sprites").join(&stem),
    };
    let options = SheetOptions {
        name: stem,
        scale,
        projection,
        views,
        pivot,
        style,
        supersample,
        shadow: arguments["shadow"].as_bool().unwrap_or(true),
        padding: 0,
        debug_grid: false,
        atlas: arguments["atlas"].as_bool().unwrap_or(false),
        max_rows: None,
        animations: Vec::new(),
        light: light.unwrap_or_default(),
        shadow_style: shadow.unwrap_or_default(),
        halo: halo.unwrap_or_default(),
        tile_width: match projection {
            Projection::Iso => scale.checked_mul(2),
            Projection::Top | Projection::Front | Projection::Side => Some(scale),
        },
    };
    let report = scene_export_sprites::export_with_filter(
        &objects,
        &materials,
        &options,
        filter
            .as_ref()
            .map(|c| c as &dyn scene_render::GbufferFilter),
        &out,
    )
    .map_err(|error| format!("error[{}]: {}", error.code, error.message))?;
    let shown = |path: &Path| {
        path.strip_prefix(root)
            .unwrap_or(path)
            .display()
            .to_string()
    };
    let mut lines = vec![format!(
        "wrote {} ({}x{} cells of {}x{}, {} sprites, {} frames, scale {scale}, projection {})",
        shown(&report.image),
        report.columns,
        report.rows,
        report.cells[0],
        report.cells[1],
        report.sprites,
        report.frames,
        projection.name()
    )];
    for extra in report.debug.iter().chain(&report.atlas) {
        lines.push(format!("wrote {}", shown(extra)));
    }
    if report.pages > 1 {
        lines.push(format!(
            "{} pages; the manifest lists them all: {}",
            report.pages,
            shown(&report.manifest)
        ));
    }
    if scale_inferred {
        lines.push(format!(
            "note: a .model has no scale; used {scale} px per block (pass `scale`)"
        ));
    }
    Ok(text(lines.join("\n")))
}

fn import_map(arguments: &Value, root: &Path) -> Result<Value, String> {
    let map = inside(root, arguments["path"].as_str(), "path")?;
    let models = match arguments["models"].as_str() {
        Some(models) => Some(inside(root, Some(models), "models")?),
        None => None,
    };
    let layers = match arguments["layers"].as_array() {
        Some(layers) => {
            let mut names = Vec::with_capacity(layers.len());
            for layer in layers {
                let name = layer
                    .as_str()
                    .ok_or_else(|| "`layers` must be strings".to_owned())?;
                names.push(name.to_owned());
            }
            if names.is_empty() {
                return Err("`layers` is empty".to_owned());
            }
            Some(names)
        }
        None => None,
    };
    let scale = match arguments["scale"].as_u64() {
        Some(scale) => Some(
            u32::try_from(scale)
                .ok()
                .filter(|scale| (1..=scene_core::MAX_SCALE).contains(scale))
                .ok_or_else(|| format!("`scale` must be in 1..={}", scene_core::MAX_SCALE))?,
        ),
        None => None,
    };
    let cell = match arguments["cell"].as_f64() {
        Some(cell) if cell.is_finite() && cell > 0.0 => Some(cell),
        Some(_) => return Err("`cell` must be a positive number".to_owned()),
        None => None,
    };
    let stem = arguments["name"].as_str().map_or_else(
        || {
            map.file_stem().map_or_else(
                || "scene".to_owned(),
                |stem| stem.to_string_lossy().into_owned(),
            )
        },
        str::to_owned,
    );
    let out = match arguments["out"].as_str() {
        Some(out) => inside(root, Some(out), "out")?,
        None => root.join("out").join(format!("{stem}-scene")),
    };
    let report = scene_export_tiled::import::import(&scene_export_tiled::import::ImportOptions {
        map,
        models,
        layers,
        scale,
        cell,
        output: out,
        name: stem,
    })
    .map_err(|message| format!("error: {message}"))?;
    let shown = |path: &Path| {
        path.strip_prefix(root)
            .unwrap_or(path)
            .display()
            .to_string()
    };
    let mut lines = vec![format!(
        "wrote {} ({} placements, {} models, scale {}, cell {})",
        shown(&report.scene),
        report.placements,
        report.models,
        report.scale,
        report.cell
    )];
    if let (Some(walls), Some(height)) = (&report.walls, report.wall_height) {
        lines.push(format!(
            "restored walls: {} (height {}; see its header for material and gaps)",
            shown(walls),
            height
        ));
    }
    lines.extend(report.notes.iter().map(|note| format!("warning: {note}")));
    Ok(text(lines.join("\n")))
}

pub(crate) fn create_parent(path: &Path) -> Result<(), String> {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create `{}`: {error}", parent.display())),
        _ => Ok(()),
    }
}

/// Standard base64 with padding.
#[must_use]
pub fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let value = chunk
            .iter()
            .enumerate()
            .fold(0_u32, |value, (index, &byte)| {
                value | u32::from(byte) << (16 - 8 * index)
            });
        for index in 0..4 {
            if index <= chunk.len() {
                out.push(char::from(
                    ALPHABET[(value >> (18 - 6 * index) & 63) as usize],
                ));
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{base64, inside};
    use std::fs;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "iso-scene-mcp-inside-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        dir.canonicalize().expect("canonical scratch")
    }

    #[test]
    fn base64_matches_the_rfc_vectors() {
        for (input, expected) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
            ("foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(base64(input.as_bytes()), expected);
        }
    }

    #[test]
    fn a_root_relative_path_is_refused() {
        let root = scratch("root-relative");
        // On Windows `/tmp` has a root but no prefix, so `is_absolute()` is
        // false; it still escapes the project when joined.
        #[cfg(windows)]
        let argument = r"\tmp\elsewhere.png";
        #[cfg(unix)]
        let argument = "/tmp/elsewhere.png";
        assert!(inside(&root, Some(argument), "out").is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn a_parent_component_is_refused() {
        let root = scratch("parent");
        assert!(inside(&root, Some("../outside.png"), "out").is_err());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn an_absolute_path_inside_the_root_is_allowed() {
        let root = scratch("absolute");
        let file = root.join("scene.scene");
        fs::write(&file, "").expect("write");
        let resolved = inside(&root, file.to_str(), "path").expect("inside");
        assert_eq!(resolved, file);
        let _ = fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_outside_the_root_is_refused() {
        use std::os::unix::fs::symlink;
        let root = scratch("symlink-root");
        let outside = scratch("symlink-outside");
        symlink(&outside, root.join("link")).expect("symlink");
        assert!(inside(&root, Some("link/evil.png"), "out").is_err());
        let _ = fs::remove_dir_all(root);
        let _ = fs::remove_dir_all(outside);
    }
}
