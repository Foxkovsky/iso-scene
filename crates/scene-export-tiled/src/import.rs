//! Turn a Tiled map back into a scene, its wall layout and the model files.
//!
//! Paths are taken as given: the CLI and the MCP server resolve them against
//! their project root before calling in.

use std::collections::BTreeSet;
use std::fmt::Display;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

mod models;

/// What to restore from a Tiled map.
pub struct ImportOptions {
    /// The `.tmj`/Tiled JSON map.
    pub map: PathBuf,
    /// Model library or source `.scene` containing declarations and imports.
    pub models: Option<PathBuf>,
    /// Object/tile layers to import; `None` means `objects`.
    pub layers: Option<Vec<String>>,
    /// Pixels per block; inferred from the map when absent.
    pub scale: Option<u32>,
    /// Scene units per Tiled cell; inferred from the map when absent.
    pub cell: Option<f64>,
    /// Directory for the scene, `.walls` and copied models.
    pub output: PathBuf,
    /// Scene file stem.
    pub name: String,
}

/// Files written by [`import`] and what they contain.
pub struct ImportReport {
    pub scene: PathBuf,
    pub walls: Option<PathBuf>,
    pub wall_height: Option<u32>,
    pub placements: usize,
    pub models: usize,
    pub scale: u32,
    pub cell: f64,
    /// Warnings the caller should show (e.g. walls that do not fit `.walls`).
    pub notes: Vec<String>,
}

type Parsed<T> = Result<T, String>;

fn usage(message: impl Display) -> String {
    message.to_string()
}

fn read(path: &str) -> Parsed<String> {
    fs::read_to_string(path).map_err(|error| format!("cannot read `{path}`: {error}"))
}

/// Restore a map as `<name>.scene`, `<name>.walls` (when it has walls) and the
/// referenced models next to them.
///
/// # Errors
///
/// Returns a readable message for an unreadable map, a missing model or a
/// write failure.
#[allow(clippy::too_many_lines)]
pub fn import(options: &ImportOptions) -> Parsed<ImportReport> {
    let map_path = options.map.to_string_lossy().into_owned();
    let models = options.models.clone();
    let layers = options.layers.clone();
    let scale = options.scale;
    let cell = options.cell;
    let output = options.output.clone();
    let name = options.name.clone();
    if matches!(name.as_str(), "" | "." | "..")
        || name.contains(['/', '\\', ':'])
        || name.chars().any(char::is_control)
    {
        return Err(usage("--name must be a single file stem"));
    }
    let mut notes = Vec::new();

    let source = read(&map_path)?;
    let map: Value = serde_json::from_str(&source)
        .map_err(|error| usage(format!("cannot parse `{map_path}`: {error}")))?;
    if map["type"].as_str() != Some("map") || map["orientation"].as_str() != Some("isometric") {
        return Err(usage("import-tiled expects an isometric Tiled JSON map"));
    }
    let map_dir = Path::new(&map_path)
        .parent()
        .unwrap_or_else(|| Path::new("."));
    let tile_height = map["tileheight"].as_f64().unwrap_or(32.0);
    if tile_height <= 0.0 {
        return Err(usage("map tileheight must be positive"));
    }
    let tilesets = load_tilesets(&map, map_dir)?;
    let selected = layers.unwrap_or_else(|| vec!["objects".to_string()]);
    let blocks = property(&map, "iso_units").and_then(Value::as_str) == Some("blocks");
    let includes = |layer: &Value| {
        let name = layer["name"].as_str().unwrap_or_default();
        let overflow = blocks
            && layer["type"] == "tilelayer"
            && name
                .strip_prefix("objects-")
                .and_then(|n| n.parse::<usize>().ok())
                .is_some_and(|n| (2..=super::MAX_OBJECT_TILE_LAYERS).contains(&n));
        selected
            .iter()
            .any(|key| key == "all" || key == name || (overflow && key == "objects"))
    };
    let origin = map_origin(&map);
    let width = map["width"].as_u64().unwrap_or(1);
    let height = map["height"].as_u64().unwrap_or(1);
    if width == 0 || height == 0 || width.saturating_mul(height) > super::MAX_MAP_CELLS {
        return Err(usage("expected a finite map with 1..1000000 cells"));
    }
    let cells = (width * height) as usize;
    let width = width as usize;
    let has_tile_models = map["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|layer| layer["type"] == "tilelayer")
        .filter(|layer| includes(layer))
        .filter_map(|layer| layer["data"].as_array())
        .flatten()
        .filter_map(Value::as_u64)
        .filter_map(|gid| tile_info(&tilesets, gid as u32))
        .any(|tile| !tile.model.is_empty());
    // A map written by `iso-scene tiled` says so: its tiles reference models
    // in blocks, while a tileset from the university game uses pixel units.
    let map_scale = property(&map, "iso_scale")
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok());
    let object_mode = !has_tile_models;
    let scale = scale.unwrap_or_else(|| {
        if object_mode {
            tile_height as u32
        } else {
            map_scale.unwrap_or(1)
        }
    });
    if !(1..=scene_core::MAX_SCALE).contains(&scale) {
        return Err(usage(format!(
            "cannot infer a scene scale from the map; pass --scale (1..={})",
            scene_core::MAX_SCALE
        )));
    }
    let cell = cell.unwrap_or(if object_mode || blocks {
        1.0
    } else {
        tile_height
    });
    let settings = scene_settings(&map);

    let mut placements = Vec::new();
    let mut used = BTreeSet::new();
    for layer in map["layers"].as_array().into_iter().flatten() {
        let kind = layer["type"].as_str().unwrap_or_default();
        if !includes(layer) {
            continue;
        }
        match kind {
            "objectgroup" => {
                for object in layer["objects"].as_array().into_iter().flatten() {
                    let Some(model) = object_model(object) else {
                        continue;
                    };
                    let Some((x, y, z)) = object_position(object, tile_height, cell) else {
                        continue;
                    };
                    if let Some(gid) = object["gid"].as_u64() {
                        check_transform(gid)?;
                    }
                    check_count(placements.len())?;
                    let rotation = object_rotation(object);
                    let turn = object_turn(object);
                    used.insert(model.clone());
                    placements.push(Placement {
                        model,
                        x: x + f64::from(origin[0]) * cell,
                        y: y + f64::from(origin[1]) * cell,
                        z,
                        rotation,
                        turn,
                    });
                }
            }
            "tilelayer" => {
                let data = layer["data"]
                    .as_array()
                    .filter(|data| data.len() == cells)
                    .ok_or_else(|| {
                        usage("expected a complete JSON tile array for the Tiled layer")
                    })?;
                for (index, gid) in data.iter().enumerate() {
                    let Some(gid) = gid.as_u64().filter(|id| *id != 0) else {
                        continue;
                    };
                    let Some(tile) = tile_info(&tilesets, gid as u32 & GID_MASK) else {
                        continue;
                    };
                    check_transform(gid)?;
                    check_count(placements.len())?;
                    let x = (index % width) as f64 + f64::from(origin[0]) + tile.offset[0];
                    let y = (index / width) as f64 + f64::from(origin[1]) + tile.offset[1];
                    used.insert(tile.model.clone());
                    placements.push(Placement {
                        model: tile.model,
                        x: x * cell,
                        y: y * cell,
                        z: tile.z,
                        rotation: tile.rotation,
                        turn: tile.turn,
                    });
                }
            }
            _ => {}
        }
    }
    let walls = collect_walls(&map, &tilesets)?;
    if walls.is_none() && has_wall_tiles(&map, &tilesets) {
        notes.push(
            "wall layers found, but their height could not be derived; no .walls written"
                .to_owned(),
        );
    }
    if placements.is_empty() && walls.is_none() {
        return Err(usage(format!(
            "no objects or tiles with a model on layers {selected:?}; pass --layers"
        )));
    }
    let comment = map_path.replace(['\n', '\r'], " ");
    let scene_path = output.join(format!("{name}.scene"));
    let library = models::resolve(models.as_deref(), &used, &output, &scene_path)?;
    let scene = render_scene(
        &name,
        &comment,
        scale,
        &placements,
        &library.declarations,
        &settings,
    );
    models::check_destination(&output, Path::new(&format!("{name}.scene")))?;
    if walls.is_some() {
        models::check_destination(&output, Path::new(&format!("{name}.walls")))?;
    }
    if let Some(root) = &library.root {
        models::restore(root, &library.includes, &scene, &output)?;
    }
    fs::create_dir_all(&output)
        .map_err(|error| usage(format!("cannot create `{}`: {error}", output.display())))?;
    fs::write(&scene_path, scene)
        .map_err(|error| usage(format!("cannot write `{}`: {error}", scene_path.display())))?;
    let walls_path = match &walls {
        Some(grid) => {
            let path = output.join(format!("{name}.walls"));
            fs::write(&path, render_walls(&comment, grid))
                .map_err(|error| usage(format!("cannot write `{}`: {error}", path.display())))?;
            Some(path)
        }
        None => None,
    };
    let wall_height = walls.as_ref().map(|grid| grid.height);
    Ok(ImportReport {
        scene: scene_path,
        walls: walls_path,
        wall_height,
        placements: placements.len(),
        models: library.includes.len(),
        scale,
        cell,
        notes,
    })
}

const GID_MASK: u32 = 0x0fff_ffff;

fn check_transform(gid: u64) -> Parsed<()> {
    if gid > u64::from(GID_MASK) {
        return Err(usage(
            "cannot import flipped or transformed Tiled sprites; remove tile flips first",
        ));
    }
    Ok(())
}

fn check_count(count: usize) -> Parsed<()> {
    if count >= scene_core::MAX_INSTANCES {
        return Err(usage(format!(
            "more than {} placements",
            scene_core::MAX_INSTANCES
        )));
    }
    Ok(())
}

fn load_tilesets(map: &Value, map_dir: &Path) -> Parsed<Vec<(u32, Value)>> {
    let mut result = Vec::new();
    for reference in map["tilesets"].as_array().into_iter().flatten() {
        let firstgid = reference["firstgid"].as_u64().unwrap_or(1) as u32;
        let json = if let Some(source) = reference["source"].as_str() {
            let path = map_dir.join(source);
            let text = read(&path.to_string_lossy())?;
            serde_json::from_str(&text)
                .map_err(|error| usage(format!("cannot parse tileset `{source}`: {error}")))?
        } else {
            reference.clone()
        };
        result.push((firstgid, json));
    }
    result.sort_by_key(|(firstgid, _)| *firstgid);
    Ok(result)
}

fn property<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    value["properties"]
        .as_array()?
        .iter()
        .find(|property| property["name"] == name)
        .and_then(|property| property.get("value"))
}

fn tile_json(tilesets: &[(u32, Value)], gid: u32) -> Option<&Value> {
    let (firstgid, tileset) = tilesets
        .iter()
        .rev()
        .find(|(firstgid, _)| *firstgid <= gid)?;
    let tile_id = gid - firstgid;
    tileset["tiles"]
        .as_array()?
        .iter()
        .find(|tile| tile["id"].as_u64() == Some(u64::from(tile_id)))
}

fn map_origin(map: &Value) -> [i32; 2] {
    ["iso_origin_x", "iso_origin_y"].map(|name| {
        property(map, name)
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .unwrap_or_default()
    })
}

struct TileInfo {
    model: String,
    rotation: u16,
    turn: f64,
    offset: [f64; 2],
    z: f64,
}

fn tile_info(tilesets: &[(u32, Value)], gid: u32) -> Option<TileInfo> {
    let tile = tile_json(tilesets, gid)?;
    // An object tile names its model explicitly (the university game) or
    // carries the cell origin that `iso-scene tiled` writes. Floor, shadow and
    // wall tiles have neither and must not become placements.
    let model = if let Some(model) = property(tile, "model").and_then(Value::as_str) {
        model.to_string()
    } else if property(tile, "origin_x").is_some() && property(tile, "origin_y").is_some() {
        tile["type"].as_str()?.to_string()
    } else {
        return None;
    };
    let rotation = property(tile, "rotation")
        .and_then(Value::as_u64)
        .unwrap_or(0) as u16;
    let turn = property(tile, "turn")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let origin = match (
        property(tile, "origin_x").and_then(Value::as_f64),
        property(tile, "origin_y").and_then(Value::as_f64),
    ) {
        (Some(x), Some(y)) => Some([x, y]),
        _ => None,
    };
    Some(TileInfo {
        model,
        rotation,
        turn,
        offset: origin.unwrap_or_default(),
        z: property(tile, "z")
            .and_then(Value::as_f64)
            .unwrap_or_default(),
    })
}

/// Wall cells rebuilt from the wall layers of a Tiled map.
struct WallGrid {
    height: u32,
    /// Layout rows with `#`, `.`, `D` and `W`.
    layout: Vec<String>,
    /// Whether `layout` came from the map's `iso_walls_layout` (so gaps are
    /// exact) or was rebuilt from the wall layers as `#`/`.`.
    exact: bool,
}

/// Layer names `iso-scene tiled` uses for walls.
const WALL_LAYERS: [&str; 5] = [
    "walls",
    "walls-back",
    "walls-front",
    "walls_back",
    "walls_front",
];

/// A wall tile of `iso-scene tiled`: the 16-mask autotile, not a wall model
/// sprite (the university game puts `wall.model` tiles into its wall layers).
fn is_wall_tile(tile: &Value) -> bool {
    property(tile, "mask").is_some()
}

fn has_wall_tiles(map: &Value, tilesets: &[(u32, Value)]) -> bool {
    map["layers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|layer| {
            layer["type"] == "tilelayer"
                && layer["name"]
                    .as_str()
                    .is_some_and(|name| WALL_LAYERS.contains(&name))
        })
        .filter_map(|layer| layer["data"].as_array())
        .flatten()
        .filter_map(Value::as_u64)
        .filter(|gid| *gid > 0)
        .any(|gid| tile_json(tilesets, gid as u32).is_some_and(is_wall_tile))
}

/// Live wall layers are authoritative. Only D and W cannot be recovered
/// from the GIDs, so carry those over where the user left an empty cell.
fn collect_walls(map: &Value, tilesets: &[(u32, Value)]) -> Parsed<Option<WallGrid>> {
    let saved = property(map, "iso_walls_layout")
        .and_then(Value::as_str)
        .and_then(|text| {
            let h = property(map, "iso_walls_height")?.as_u64()?;
            layout_grid(text, u32::try_from(h).ok().filter(|v| *v > 0)?)
        });
    let columns = map["width"].as_u64().unwrap_or(1) as usize;
    let rows = map["height"].as_u64().unwrap_or(1) as usize;
    let [ox, oy] = map_origin(map);
    let mut height = saved.as_ref().map(|grid| grid.height);
    let mut live = false;
    let mut cells = Vec::new();
    let mut w = saved
        .as_ref()
        .and_then(|g| g.layout.first())
        .map_or(0, String::len)
        .min(columns);
    let mut h = saved.as_ref().map_or(0, |g| g.layout.len()).min(rows);
    for layer in map["layers"].as_array().into_iter().flatten() {
        let name = layer["name"].as_str().unwrap_or_default();
        if layer["type"] != "tilelayer" || !WALL_LAYERS.contains(&name) {
            continue;
        }
        let data = layer["data"]
            .as_array()
            .filter(|data| data.len() == columns * rows)
            .ok_or_else(|| usage("expected a complete JSON tile array for the wall layer"))?;
        live = true;
        for (index, gid) in data.iter().enumerate() {
            let gid = gid.as_u64().unwrap_or(0) as u32 & GID_MASK;
            if gid == 0 || !tile_json(tilesets, gid).is_some_and(is_wall_tile) {
                continue;
            }
            let x = (index % columns).checked_add_signed(ox as isize);
            let y = (index / columns).checked_add_signed(oy as isize);
            let (Some(x), Some(y)) = (x, y) else {
                return Err(usage("a wall outside the .walls grid cannot be imported"));
            };
            cells.push((x, y));
            w = w.max(x + 1);
            h = h.max(y + 1);
            if height.is_none() {
                height = wall_height(tilesets, gid, map["tileheight"].as_f64().unwrap_or(32.0));
            }
        }
    }
    if !live {
        return Ok(saved);
    }
    let Some(height) = height else {
        return Ok(None);
    };
    if saved.is_none() {
        w = columns;
        h = rows;
    }
    if w.saturating_mul(h) > super::MAX_MAP_CELLS as usize {
        return Err(usage("wall layout exceeds the cell limit"));
    }
    let mut layout = vec![vec![b'.'; w]; h];
    if let Some(grid) = &saved {
        for (row, old) in layout.iter_mut().zip(&grid.layout) {
            for (dst, gap) in row.iter_mut().zip(old.bytes()) {
                if matches!(gap, b'D' | b'W') {
                    *dst = gap;
                }
            }
        }
    }
    for (x, y) in cells {
        if let Some(dst) = layout.get_mut(y).and_then(|row| row.get_mut(x)) {
            *dst = b'#';
        } else {
            return Err(usage("wall outside the map bounds"));
        }
    }
    let layout = layout
        .into_iter()
        .map(|row| row.into_iter().map(char::from).collect())
        .collect();
    Ok(Some(WallGrid {
        height,
        layout,
        exact: saved.is_some(),
    }))
}

/// A layout stored by `iso-scene tiled`; rejects anything a `.walls` parser
/// would reject instead of writing a broken file.
fn layout_grid(text: &str, height: u32) -> Option<WallGrid> {
    if text.len() > (super::MAX_MAP_CELLS as usize) * 3 {
        return None;
    }
    let layout: Vec<String> = text
        .lines()
        .map(|line| line.trim_end_matches('\r').to_owned())
        .collect();
    let columns = layout.first()?.chars().count();
    if columns == 0
        || layout.iter().any(|row| {
            row.chars().count() != columns
                || !row
                    .chars()
                    .all(|character| matches!(character, '#' | '.' | 'D' | 'W'))
        })
        || columns.saturating_mul(layout.len()) > super::MAX_MAP_CELLS as usize
    {
        return None;
    }
    Some(WallGrid {
        height,
        layout,
        exact: true,
    })
}

fn wall_height(tilesets: &[(u32, Value)], gid: u32, map_height: f64) -> Option<u32> {
    let (firstgid, tileset) = tilesets
        .iter()
        .rev()
        .find(|(firstgid, _)| *firstgid <= gid)?;
    let _ = firstgid;
    let tile_height = tileset["tileheight"].as_f64()?;
    if !map_height.is_finite() || map_height <= 0.0 {
        return None;
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let walls = (tile_height / map_height).round() as i64 - 1;
    u32::try_from(walls).ok().filter(|value| *value >= 1)
}

fn render_walls(map_path: &str, grid: &WallGrid) -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    let _ = writeln!(
        text,
        "// rebuilt from {map_path} by `iso-scene import-tiled`"
    );
    if !grid.exact {
        text.push_str(
            "// Door and window gaps are plain floor: this map does not record which was which,\n",
        );
        text.push_str(
            "// so a re-export can move a wall between the back and the front layer near a gap.\n",
        );
    }
    text.push_str("// The wall palette is baked into the tileset; add `material` to restore it.\n");
    text.push_str("version 1;\n");
    let _ = writeln!(text, "height {};", grid.height);
    text.push_str("layout {\n");
    for row in &grid.layout {
        let _ = writeln!(text, "    \"{row}\"");
    }
    text.push_str("}\n");
    text
}

fn object_model(object: &Value) -> Option<String> {
    let kind = object["type"]
        .as_str()
        .or_else(|| object["name"].as_str())?;
    if matches!(kind, "" | "label" | "footprint") {
        return None;
    }
    Some(kind.to_string())
}

fn object_position(object: &Value, tile_height: f64, cell: f64) -> Option<(f64, f64, f64)> {
    let x = object["x"].as_f64()? / tile_height;
    let y = object["y"].as_f64()? / tile_height;
    let z = object["properties"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|property| property["name"] == "z")
        .and_then(|property| property["value"].as_f64())
        .unwrap_or(0.0);
    // `iso-scene tiled` stores the sprite's near corner. `footprint_x/y` are
    // relative to that corner, so their sum is the placement's back corner in
    // cells; a map without them keeps the old position as written.
    let (x, y) = match (
        property(object, "footprint_x").and_then(Value::as_f64),
        property(object, "footprint_y").and_then(Value::as_f64),
    ) {
        (Some(fx), Some(fy)) => (x + fx, y + fy),
        _ => (x + z, y + z),
    };
    Some((x * cell, y * cell, z))
}

fn object_rotation(object: &Value) -> u16 {
    property(object, "rotation")
        .and_then(Value::as_u64)
        .unwrap_or(0) as u16
}

fn object_turn(object: &Value) -> f64 {
    property(object, "turn")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
}

struct Placement {
    model: String,
    x: f64,
    y: f64,
    z: f64,
    rotation: u16,
    turn: f64,
}

/// Scene-level settings `iso-scene tiled` keeps in map properties.
#[derive(Default)]
struct SceneSettings {
    background: Option<String>,
    sun: Option<[f64; 2]>,
    ambient: Option<f64>,
    canvas: Option<[f64; 3]>,
}

fn scene_settings(map: &Value) -> SceneSettings {
    SceneSettings {
        background: property(map, "iso_background")
            .and_then(Value::as_str)
            .and_then(valid_background),
        sun: property(map, "iso_sun")
            .and_then(Value::as_str)
            .and_then(parse_sun),
        ambient: property(map, "iso_ambient")
            .and_then(Value::as_f64)
            .filter(|value| (0.0..=1.0).contains(value)),
        canvas: property(map, "iso_canvas")
            .and_then(Value::as_str)
            .and_then(parse_canvas),
    }
}

/// A `#RRGGBB` colour or `transparent`; anything else is dropped rather than
/// written into a scene the parser would reject.
fn valid_background(text: &str) -> Option<String> {
    if text == "transparent" {
        return Some(text.to_owned());
    }
    let digits = text.strip_prefix('#')?;
    (digits.len() == 6
        && digits
            .chars()
            .all(|character| character.is_ascii_hexdigit()))
    .then(|| text.to_owned())
}

fn parse_sun(text: &str) -> Option<[f64; 2]> {
    let mut parts = text.split_whitespace();
    let azimuth = parts.next()?.parse::<f64>().ok()?;
    let altitude = parts.next()?.parse::<f64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    ((0.0..=360.0).contains(&azimuth) && (0.0..=90.0).contains(&altitude))
        .then_some([azimuth, altitude])
}

fn parse_canvas(text: &str) -> Option<[f64; 3]> {
    let mut parts = text.split_whitespace();
    let mut size = [0.0; 3];
    for value in &mut size {
        *value = parts.next()?.parse::<f64>().ok()?;
    }
    if parts.next().is_some()
        || !size.iter().all(|value| {
            value.is_finite() && *value > 0.0 && *value <= scene_core::MAX_CANVAS_BLOCKS
        })
    {
        return None;
    }
    Some(size)
}

fn render_scene(
    name: &str,
    map_path: &str,
    scale: u32,
    placements: &[Placement],
    declarations: &str,
    settings: &SceneSettings,
) -> String {
    use std::fmt::Write as _;
    let mut scene = String::new();
    let _ = writeln!(
        scene,
        "// generated from {map_path} by `iso-scene import-tiled`"
    );
    let _ = writeln!(scene, "version 1;\n");
    scene.push_str(declarations);
    let _ = writeln!(scene, "\nrender iso;\nscale {scale};");
    let background = settings.background.as_deref().unwrap_or("transparent");
    let _ = writeln!(scene, "background {background};");
    if let Some([azimuth, altitude]) = settings.sun {
        let _ = writeln!(scene, "sun ({}, {});", number(azimuth), number(altitude));
    }
    if let Some(ambient) = settings.ambient {
        let _ = writeln!(scene, "ambient {};", number(ambient));
    }
    if let Some([width, depth, height]) = settings.canvas {
        let _ = writeln!(
            scene,
            "canvas ({}, {}, {});",
            number(width),
            number(depth),
            number(height)
        );
    }
    let _ = writeln!(scene, "// scene {name}");
    for placement in placements {
        let _ = write!(
            scene,
            "place {} at ({}, {}, {}) rot {}",
            placement.model,
            number(placement.x),
            number(placement.y),
            number(placement.z),
            placement.rotation
        );
        if placement.turn != 0.0 {
            let _ = write!(scene, " turn {}", number(placement.turn));
        }
        scene.push_str(";\n");
    }
    scene
}

fn number(value: f64) -> String {
    // `object.x / tileheight` and the anchor nudge leave values like
    // `1.0000003`; the exported map is a grid, so print them as integers.
    if (value - value.round()).abs() < 1e-6 && value.abs() < 1e15 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.4}")
    }
}
