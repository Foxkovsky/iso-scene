//! AI-ergonomic MCP inspection, multimodal preview and session cache helpers.
//!
//! Keeps long-lived resources (compiled Blood filter workers and immutable render
//! snapshots with lazy compact pick maps) alive across calls inside one
//! `iso-scene mcp` session so iterative LLM editing loops
//! (`check` -> `draft` -> `inspect` -> `zoom` -> `compare` -> `final`)
//! stay fast, coordinate-consistent, and bounded in memory.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use scene_backend_iso::{FrozenAssets, MaquetteOptions, Style};
use scene_core::{SceneGraph, SourceRef, instance_object_id, stable_id};
use scene_filter_blood::{BloodFilterChain, BoundFilterChain, FilterLimits, FilterSpec, TrustMode};
use scene_render::{ChannelMask, Gbuffer, Image, composite_over};
use scene_syntax::Span;
use scene_syntax::ast::RenderKind;
use serde_json::{Value, json};

use crate::mcp::{Source, base64, create_parent, inside};

/// Default byte budget for cached preview snapshots and lazy pick maps in one MCP session.
pub(crate) const DEFAULT_MAX_SESSION_BYTES: usize = 64 * 1024 * 1024;
const MAX_INLINE_PIXELS: u64 = 4_000_000;

struct CachedChain {
    mtimes: Vec<Option<SystemTime>>,
    chain: BloodFilterChain,
}

#[derive(Clone, Debug)]
struct FrozenSourceLoc {
    file: String,
    line: usize,
    column: usize,
    snippet: String,
}

impl FrozenSourceLoc {
    fn to_json(&self) -> Value {
        json!({
            "file": self.file,
            "line": self.line,
            "column": self.column,
            "snippet": self.snippet,
        })
    }

    fn approx_bytes(&self) -> usize {
        std::mem::size_of::<Self>() + self.file.len() + self.snippet.len()
    }
}

#[derive(Clone, Debug)]
struct InstanceMeta {
    index: usize,
    name: String,
    object_id: u32,
    at: [f64; 3],
    rotation: u16,
    angle: f64,
    world_min: [f64; 3],
    world_max: [f64; 3],
    materials: Vec<String>,
    part_count: usize,
    placement_source: Option<FrozenSourceLoc>,
}

impl InstanceMeta {
    fn approx_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.name.len()
            + self
                .materials
                .iter()
                .map(|m| m.len() + std::mem::size_of::<String>())
                .sum::<usize>()
            + self
                .placement_source
                .as_ref()
                .map_or(0, FrozenSourceLoc::approx_bytes)
    }
}

/// Immutable snapshot of compiled scene geometry, preloaded palettes/decals and
/// resolved source code line snippets captured when a frame is rendered.
struct FrozenScene {
    scene: SceneGraph,
    assets: Option<FrozenAssets>,
    instances: Vec<InstanceMeta>,
    definition_sources: BTreeMap<String, Option<FrozenSourceLoc>>,
    part_sources: BTreeMap<String, Vec<Option<FrozenSourceLoc>>>,
    approx_bytes: usize,
}

impl FrozenScene {
    fn build(
        source: &Source,
        root: &Path,
        scene: SceneGraph,
        placement_spans: &[Option<Span>],
    ) -> Result<Self, String> {
        let assets = if scene.render == RenderKind::Iso {
            Some(FrozenAssets::load_geometry(&scene).map_err(|diag| source.report(&diag))?)
        } else {
            None
        };
        let instance_ids = compute_instance_ids(&scene);
        let mut file_cache: BTreeMap<PathBuf, String> = BTreeMap::new();
        let mut definition_sources: BTreeMap<String, Option<FrozenSourceLoc>> = BTreeMap::new();
        let mut part_sources: BTreeMap<String, Vec<Option<FrozenSourceLoc>>> = BTreeMap::new();
        let mut instances = Vec::with_capacity(scene.instances.len());

        for (idx, inst) in scene.instances.iter().enumerate() {
            let bounds = inst.world_bounds();
            let mats: BTreeSet<&str> = inst
                .object
                .parts
                .iter()
                .map(|p| p.material.as_deref().unwrap_or("wood"))
                .collect();
            let placement_source = placement_spans
                .get(idx)
                .and_then(|s| *s)
                .map(|span| span_in_text(&source.shown, &source.text, span));

            if !definition_sources.contains_key(&inst.object.name) {
                let def_src = inst.object.source.as_ref().map(|sr| {
                    span_location_cached(root, &source.shown, &source.text, sr, &mut file_cache)
                });
                definition_sources.insert(inst.object.name.clone(), def_src);
            }
            if !part_sources.contains_key(&inst.object.name) {
                let parts = inst
                    .object
                    .parts
                    .iter()
                    .map(|p| {
                        p.source.as_ref().map(|sr| {
                            span_location_cached(
                                root,
                                &source.shown,
                                &source.text,
                                sr,
                                &mut file_cache,
                            )
                        })
                    })
                    .collect();
                part_sources.insert(inst.object.name.clone(), parts);
            }

            instances.push(InstanceMeta {
                index: idx,
                name: inst.object.name.clone(),
                object_id: instance_ids[idx],
                at: inst.at,
                rotation: inst.rotation,
                angle: inst.angle,
                world_min: bounds.min,
                world_max: bounds.max,
                materials: mats.into_iter().map(str::to_owned).collect(),
                part_count: inst.object.parts.len(),
                placement_source,
            });
        }

        let parts_total: usize = scene.instances.iter().map(|i| i.object.parts.len()).sum();
        let meta_bytes: usize = instances
            .iter()
            .map(InstanceMeta::approx_bytes)
            .sum::<usize>()
            + definition_sources
                .iter()
                .map(|(k, v)| k.len() + v.as_ref().map_or(0, FrozenSourceLoc::approx_bytes) + 32)
                .sum::<usize>()
            + part_sources
                .iter()
                .map(|(k, v)| {
                    k.len()
                        + v.iter()
                            .map(|loc| loc.as_ref().map_or(0, FrozenSourceLoc::approx_bytes) + 16)
                            .sum::<usize>()
                        + 32
                })
                .sum::<usize>();
        let scene_bytes = std::mem::size_of::<SceneGraph>()
            + scene.instances.len() * 128
            + parts_total * 96
            + scene.materials.len() * 96;
        let assets_bytes = assets.as_ref().map_or(0, FrozenAssets::approx_bytes);

        Ok(Self {
            scene,
            assets,
            instances,
            definition_sources,
            part_sources,
            approx_bytes: scene_bytes + assets_bytes + meta_bytes,
        })
    }

    fn build_pick_map(&self, style: Style, supersample: u32) -> Result<CompactPickMap, String> {
        if self.scene.render != RenderKind::Iso {
            return Err("isometric object/pixel inspection requires `render iso`".to_owned());
        }
        let assets = self
            .assets
            .as_ref()
            .ok_or_else(|| "isometric assets were not captured for this frame".to_owned())?;
        let mask = ChannelMask::OBJECT_ID
            .union(ChannelMask::MATERIAL_ID)
            .union(ChannelMask::PRIMITIVE_ID)
            .union(ChannelMask::ALPHA);
        let (gb, _) = scene_backend_iso::render_gbuffer_with_assets(
            &self.scene,
            assets,
            style,
            MaquetteOptions { supersample },
            mask,
        )
        .map_err(|diag| format!("error[{}]: {}", diag.code, diag.message))?;
        Ok(CompactPickMap::from_gbuffer(&gb))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[allow(clippy::struct_field_names)]
struct PickKey {
    object_id: u32,
    primitive_id: u32,
    material_id: u32,
}

enum PickCells {
    /// 0 = empty background; `1..=u16::MAX` indexes `entries[idx - 1]`.
    U16(Vec<u16>),
    /// Fallback when a scene has more than 65,534 distinct visible `(obj, prim, mat)` triples.
    U32(Vec<u32>),
}

impl PickCells {
    fn get(&self, idx: usize) -> u32 {
        match self {
            Self::U16(v) => u32::from(v[idx]),
            Self::U32(v) => v[idx],
        }
    }

    fn approx_bytes(&self) -> usize {
        match self {
            Self::U16(v) => v.len() * std::mem::size_of::<u16>(),
            Self::U32(v) => v.len() * std::mem::size_of::<u32>(),
        }
    }
}

/// Compact per-pixel ID map built lazily on demand (~2 bytes/pixel instead of ~60 bytes/pixel
/// for a full 12-channel G-buffer).
struct CompactPickMap {
    width: u32,
    height: u32,
    cells: PickCells,
    entries: Vec<PickKey>,
    obj_stats: BTreeMap<u32, PixelStats>,
    covered_pixels: u32,
    bytes: usize,
}

impl CompactPickMap {
    fn from_gbuffer(gb: &Gbuffer) -> Self {
        let len = gb.pixel_count();
        let mut table: BTreeMap<PickKey, u32> = BTreeMap::new();
        let mut entries: Vec<PickKey> = Vec::new();
        let mut raw_indices: Vec<u32> = vec![0; len];
        let mut solid_stats: BTreeMap<u32, PixelStats> = BTreeMap::new();
        let mut any_stats: BTreeMap<u32, PixelStats> = BTreeMap::new();
        let mut covered_pixels = 0_u32;

        for y in 0..gb.height {
            for x in 0..gb.width {
                let i = (y * gb.width + x) as usize;
                let alpha = gb.alpha[i];
                if alpha == 0 {
                    continue;
                }
                let key = PickKey {
                    object_id: gb.object_id[i],
                    primitive_id: gb.primitive_id[i],
                    material_id: gb.material_id[i],
                };
                let slot = if let Some(&existing) = table.get(&key) {
                    existing
                } else {
                    entries.push(key);
                    let next = u32::try_from(entries.len()).unwrap_or(u32::MAX);
                    table.insert(key, next);
                    next
                };
                raw_indices[i] = slot;
                any_stats.entry(key.object_id).or_default().record(x, y);
                if alpha >= 128 {
                    covered_pixels += 1;
                    solid_stats.entry(key.object_id).or_default().record(x, y);
                }
            }
        }

        // Preserve tight majority-coverage bboxes for solid objects, while falling
        // back to partial-alpha coverage for thin sub-pixel features so they are
        // never misclassified as occluded.
        for (oid, fallback) in any_stats {
            solid_stats.entry(oid).or_insert(fallback);
        }

        let cells = if entries.len() < usize::from(u16::MAX) {
            PickCells::U16(
                raw_indices
                    .into_iter()
                    .map(|idx| u16::try_from(idx).unwrap_or(0))
                    .collect(),
            )
        } else {
            PickCells::U32(raw_indices)
        };

        let bytes = cells.approx_bytes()
            + entries.len() * std::mem::size_of::<PickKey>()
            + solid_stats.len()
                * (std::mem::size_of::<u32>() + std::mem::size_of::<PixelStats>() + 32);

        Self {
            width: gb.width,
            height: gb.height,
            cells,
            entries,
            obj_stats: solid_stats,
            covered_pixels,
            bytes,
        }
    }

    fn pick(&self, x: u32, y: u32) -> Option<PickKey> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = (y * self.width + x) as usize;
        let slot = self.cells.get(idx);
        if slot == 0 {
            return None;
        }
        self.entries.get((slot - 1) as usize).copied()
    }

    /// Compute per-part screen bounding boxes on demand (only when `detail: "full"`
    /// or `include_parts: true` is requested).
    fn part_stats_for(&self, wanted_oids: &BTreeSet<u32>) -> BTreeMap<(u32, u32), PixelStats> {
        let mut out: BTreeMap<(u32, u32), PixelStats> = BTreeMap::new();
        if wanted_oids.is_empty() {
            return out;
        }
        for y in 0..self.height {
            let row = (y * self.width) as usize;
            for x in 0..self.width {
                let slot = self.cells.get(row + x as usize);
                if slot == 0 {
                    continue;
                }
                if let Some(entry) = self.entries.get((slot - 1) as usize) {
                    if wanted_oids.contains(&entry.object_id) {
                        out.entry((entry.object_id, entry.primitive_id))
                            .or_default()
                            .record(x, y);
                    }
                }
            }
        }
        out
    }
}

struct SnapshotRecord {
    id: String,
    image: Image,
    path_shown: String,
    mode: &'static str,
    style: Style,
    supersample: u32,
    rotate: u16,
    frozen: Option<FrozenScene>,
    pick_map: Option<CompactPickMap>,
    bytes: usize,
}

/// Persistent caches retained for the lifetime of one MCP stdio session.
pub(crate) struct McpSession {
    chains: BTreeMap<Vec<PathBuf>, CachedChain>,
    next_snapshot_seq: u64,
    snapshots: BTreeMap<String, SnapshotRecord>,
    snapshot_order: VecDeque<String>,
    labels: BTreeMap<String, String>,
    evicted_ids: BTreeSet<String>,
    evicted_labels: BTreeMap<String, String>,
    last_snapshot_id: Option<String>,
    max_bytes: usize,
    used_bytes: usize,
}

impl Default for McpSession {
    fn default() -> Self {
        Self::with_max_bytes(DEFAULT_MAX_SESSION_BYTES)
    }
}

/// Timing and cache report for one filter execution.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct FilterRunInfo {
    pub(crate) used: bool,
    pub(crate) reused_worker: bool,
    pub(crate) compile_ms: u64,
    pub(crate) exec_ms: u64,
}

impl McpSession {
    pub(crate) fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            chains: BTreeMap::new(),
            next_snapshot_seq: 0,
            snapshots: BTreeMap::new(),
            snapshot_order: VecDeque::new(),
            labels: BTreeMap::new(),
            evicted_ids: BTreeSet::new(),
            evicted_labels: BTreeMap::new(),
            last_snapshot_id: None,
            max_bytes,
            used_bytes: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn used_bytes(&self) -> usize {
        self.used_bytes
    }

    #[cfg(test)]
    pub(crate) fn snapshot_count(&self) -> usize {
        self.snapshots.len()
    }

    fn validate_label(label: &str) -> Result<(), String> {
        if label.is_empty() {
            return Err("`label` must not be empty".to_owned());
        }
        if label == "last" || label.starts_with("snap-") {
            return Err(format!(
                "`label` `{label}` is reserved; labels cannot be `last` or start with `snap-`"
            ));
        }
        Ok(())
    }

    fn evict_one(&mut self, protect: Option<&str>) -> bool {
        let Some(pos) = self
            .snapshot_order
            .iter()
            .position(|id| protect != Some(id.as_str()))
        else {
            return false;
        };
        let Some(id) = self.snapshot_order.remove(pos) else {
            return false;
        };
        if let Some(record) = self.snapshots.remove(&id) {
            self.used_bytes = self.used_bytes.saturating_sub(record.bytes);
        }
        self.evicted_ids.insert(id.clone());
        let expired_labels: Vec<String> = self
            .labels
            .iter()
            .filter(|(_, target)| target.as_str() == id.as_str())
            .map(|(k, _)| k.clone())
            .collect();
        for lbl in expired_labels {
            self.labels.remove(&lbl);
            self.evicted_labels.insert(lbl, id.clone());
        }
        true
    }

    /// Store an immutable preview snapshot under a fresh session `snapshot_id`,
    /// optionally binding a user `label`, evicting oldest snapshots to stay
    /// within `max_bytes`. Returns `(snapshot_id, cached_in_session)`.
    #[allow(clippy::too_many_arguments)]
    fn save_snapshot(
        &mut self,
        label: Option<&str>,
        image: Image,
        path_shown: String,
        mode: &'static str,
        style: Style,
        supersample: u32,
        rotate: u16,
        frozen: Option<FrozenScene>,
    ) -> Result<(String, bool), String> {
        if let Some(name) = label {
            Self::validate_label(name)?;
        }
        self.next_snapshot_seq += 1;
        let id = format!("snap-{}", self.next_snapshot_seq);
        let bytes = image.rgba.len() + frozen.as_ref().map_or(0, |f| f.approx_bytes);

        while self.used_bytes.saturating_add(bytes) > self.max_bytes {
            if !self.evict_one(None) {
                break;
            }
        }

        if bytes > self.max_bytes {
            self.evicted_ids.insert(id.clone());
            self.last_snapshot_id = Some(id.clone());
            if let Some(name) = label {
                self.labels.remove(name);
                self.evicted_labels.insert(name.to_owned(), id.clone());
            }
            return Ok((id, false));
        }

        let record = SnapshotRecord {
            id: id.clone(),
            image,
            path_shown,
            mode,
            style,
            supersample,
            rotate,
            frozen,
            pick_map: None,
            bytes,
        };
        self.used_bytes = self.used_bytes.saturating_add(bytes);
        self.snapshots.insert(id.clone(), record);
        self.snapshot_order.push_back(id.clone());
        self.last_snapshot_id = Some(id.clone());
        if let Some(name) = label {
            self.evicted_labels.remove(name);
            self.labels.insert(name.to_owned(), id.clone());
        }
        Ok((id, true))
    }

    fn resolve_snapshot_id(&self, id: &str) -> Result<&SnapshotRecord, String> {
        if let Some(rec) = self.snapshots.get(id) {
            return Ok(rec);
        }
        if self.evicted_ids.contains(id) {
            return Err(format!(
                "snapshot `{id}` expired and was evicted from the session memory cache; re-run `preview` to capture a fresh snapshot"
            ));
        }
        Err(format!(
            "unknown snapshot_id `{id}`; pass a `snapshot_id` returned by `preview`"
        ))
    }

    fn resolve_label_id(&self, label: &str) -> Result<String, String> {
        if label == "last" {
            let id = self.last_snapshot_id.as_ref().ok_or_else(|| {
                "no preview snapshot exists in this session yet; call `preview` first".to_owned()
            })?;
            let _ = self.resolve_snapshot_id(id)?;
            return Ok(id.clone());
        }
        if let Some(id) = self.labels.get(label) {
            let _ = self.resolve_snapshot_id(id)?;
            return Ok(id.clone());
        }
        if let Some(evicted_id) = self.evicted_labels.get(label) {
            return Err(format!(
                "snapshot label `{label}` expired because its snapshot `{evicted_id}` was evicted from the session memory cache; re-run `preview`"
            ));
        }
        Err(format!(
            "unknown preview snapshot label `{label}`; pass a `label` set on `preview` or use `path` for a file"
        ))
    }

    fn has_label_or_evicted(&self, name: &str) -> bool {
        name == "last" || self.labels.contains_key(name) || self.evicted_labels.contains_key(name)
    }

    /// Lazily build (and cache when within budget) the compact pick map for `id`.
    /// Returns `Ok(None)` when cached on the snapshot, or `Ok(Some(transient))`
    /// when the session byte cap prevents retaining the pick map in memory.
    fn ensure_pick_map(&mut self, id: &str) -> Result<Option<CompactPickMap>, String> {
        let already = self
            .snapshots
            .get(id)
            .ok_or_else(|| format!("unknown snapshot_id `{id}`"))?
            .pick_map
            .is_some();
        if already {
            return Ok(None);
        }

        let map = {
            let rec = self
                .snapshots
                .get(id)
                .ok_or_else(|| format!("unknown snapshot_id `{id}`"))?;
            let frozen = rec
                .frozen
                .as_ref()
                .ok_or_else(|| "snapshot has no inspectable scene geometry".to_owned())?;
            frozen.build_pick_map(rec.style, rec.supersample)?
        };
        let pick_bytes = map.bytes;

        while self.used_bytes.saturating_add(pick_bytes) > self.max_bytes {
            if !self.evict_one(Some(id)) {
                break;
            }
        }

        if self.used_bytes.saturating_add(pick_bytes) <= self.max_bytes {
            if let Some(rec) = self.snapshots.get_mut(id) {
                rec.bytes = rec.bytes.saturating_add(pick_bytes);
                rec.pick_map = Some(map);
                self.used_bytes = self.used_bytes.saturating_add(pick_bytes);
                return Ok(None);
            }
        }
        Ok(Some(map))
    }

    /// Compile or reuse a warm Blood filter chain keyed by canonical filter paths
    /// and source mtimes. Changing numeric filter params never triggers a recompile.
    pub(crate) fn render_with_filters(
        &mut self,
        scene: &SceneGraph,
        style: Style,
        options: MaquetteOptions,
        specs: &[FilterSpec],
        trust: TrustMode,
    ) -> Result<(Image, FilterRunInfo), String> {
        let key: Vec<PathBuf> = specs.iter().map(|s| s.path.clone()).collect();
        let mtimes: Vec<Option<SystemTime>> = key
            .iter()
            .map(|p| fs::metadata(p).and_then(|m| m.modified()).ok())
            .collect();
        let params: Vec<Vec<(String, String)>> = specs.iter().map(|s| s.params.clone()).collect();

        let reused = self
            .chains
            .get(&key)
            .is_some_and(|cached| cached.mtimes == mtimes);

        let compile_ms = if reused {
            0
        } else {
            let started = Instant::now();
            let chain = BloodFilterChain::compile(specs, trust, &FilterLimits::default())?;
            let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            self.chains
                .insert(key.clone(), CachedChain { mtimes, chain });
            ms
        };

        let chain = &self.chains[&key].chain;
        let bound = BoundFilterChain::new(chain, &params);
        let exec_start = Instant::now();
        let (image, _) = scene_backend_iso::render_filtered(scene, style, options, &bound)
            .map_err(|diag| format!("error[{}]: {}", diag.code, diag.message))?;
        let exec_ms = u64::try_from(exec_start.elapsed().as_millis()).unwrap_or(u64::MAX);

        Ok((
            image,
            FilterRunInfo {
                used: true,
                reused_worker: reused,
                compile_ms,
                exec_ms,
            },
        ))
    }
}

/// Parse an optional `filters` JSON array into `FilterSpec`s, enforcing `TrustMode`.
pub(crate) fn parse_filter_specs(
    field: &Value,
    root: &Path,
    trust: TrustMode,
) -> Result<Vec<FilterSpec>, String> {
    let Some(list) = field.as_array() else {
        return Ok(Vec::new());
    };
    if list.is_empty() {
        return Ok(Vec::new());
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
    Ok(specs)
}

fn parse_include_image(arguments: &Value) -> Result<bool, String> {
    match arguments.get("include_image") {
        None | Some(Value::Null) => Ok(true),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err("`include_image` must be a boolean".to_owned()),
    }
}

fn parse_optional_u32(arguments: &Value, field: &str) -> Result<Option<u32>, String> {
    match arguments.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(val) => {
            let n = val
                .as_u64()
                .ok_or_else(|| format!("`{field}` must be a non-negative integer"))?;
            u32::try_from(n)
                .map(Some)
                .map_err(|_| format!("`{field}` is out of range"))
        }
    }
}

pub(crate) fn image_response_with(
    metadata: &Value,
    image: Option<&Image>,
    include_image: bool,
) -> Result<Value, String> {
    let text = serde_json::to_string_pretty(metadata).unwrap_or_else(|_| metadata.to_string());
    if !include_image {
        return Ok(json!({
            "content": [{"type": "text", "text": text}]
        }));
    }
    let Some(image) = image else {
        return Ok(json!({
            "content": [{"type": "text", "text": text}]
        }));
    };
    if u64::from(image.width) * u64::from(image.height) > MAX_INLINE_PIXELS {
        return Ok(json!({
            "content": [{"type": "text", "text": format!("{text}\n(image too large to inline)")}]
        }));
    }
    let mut png = Vec::new();
    scene_render::image::encode_png(image, &mut png)?;
    Ok(json!({
        "content": [
            {"type": "text", "text": text},
            {"type": "image", "data": base64(&png), "mimeType": "image/png"}
        ]
    }))
}

fn parse_mode(arguments: &Value, default_mode: &str) -> Result<&'static str, String> {
    match arguments.get("mode") {
        None | Some(Value::Null) => match default_mode {
            "check" => Ok("check"),
            "final" => Ok("final"),
            _ => Ok("draft"),
        },
        Some(val) => match val.as_str() {
            Some("check") => Ok("check"),
            Some("draft") => Ok("draft"),
            Some("final") => Ok("final"),
            Some(other) => Err(format!("unknown mode `{other}`; use check, draft or final")),
            None => Err("`mode` must be a string (check, draft or final)".to_owned()),
        },
    }
}

fn parse_rotation(arguments: &Value) -> Result<u16, String> {
    match arguments.get("rotate") {
        None | Some(Value::Null) => Ok(0),
        Some(val) => val
            .as_u64()
            .and_then(|rot| u16::try_from(rot).ok())
            .filter(|d| matches!(d, 0 | 90 | 180 | 270))
            .ok_or_else(|| "rotate must be 0, 90, 180 or 270".to_owned()),
    }
}

fn resolve_style_and_supersample(
    mode: &str,
    style_arg: Option<&str>,
) -> Result<(Style, u32), String> {
    let style = match style_arg {
        Some(name) => Style::parse(name).ok_or_else(|| {
            format!("unknown style `{name}`; use pixel, pixel-art, loft or maquette")
        })?,
        None => {
            if mode == "final" {
                Style::PixelArt(scene_backend_iso::PixelPalette::default())
            } else {
                Style::Pixel
            }
        }
    };
    let supersample = if style == Style::Pixel || mode == "draft" {
        1
    } else {
        style.supersample()
    };
    Ok((style, supersample))
}

fn render_scene_for_mode(
    source: &Source,
    scene: &SceneGraph,
    mode: &str,
    style_arg: Option<&str>,
    specs: &[FilterSpec],
    trust: TrustMode,
    session: &mut McpSession,
) -> Result<(Image, Style, u32, FilterRunInfo), String> {
    let (style, supersample) = resolve_style_and_supersample(mode, style_arg)?;
    let use_filters = mode == "final" && !specs.is_empty();
    if (use_filters || style != Style::Pixel) && scene.render != RenderKind::Iso {
        return Err("lit styles and Blood filters require `render iso`".to_owned());
    }
    let options = MaquetteOptions { supersample };

    if use_filters {
        let (image, info) = session.render_with_filters(scene, style, options, specs, trust)?;
        return Ok((image, style, supersample, info));
    }

    let image = match scene.render {
        RenderKind::Iso => match style {
            Style::Pixel => scene_backend_iso::render(scene),
            Style::Maquette => scene_backend_iso::render_maquette(scene, options),
            Style::PixelArt(pal) => scene_backend_iso::render_pixel_art(scene, options, pal),
            Style::Loft => scene_backend_iso::render_loft(scene, options),
        },
        _ => scene_backend_ortho::render(scene),
    }
    .map_err(|diag| source.report(&diag))?;

    Ok((image, style, supersample, FilterRunInfo::default()))
}

/// `preview`: fast check / draft / final preview with immutable session snapshots
/// and warm Blood filter reuse.
#[allow(clippy::too_many_lines)]
pub(crate) fn preview(
    arguments: &Value,
    root: &Path,
    trust: TrustMode,
    session: &mut McpSession,
) -> Result<Value, String> {
    let started = Instant::now();
    let mode = parse_mode(arguments, "draft")?;
    let include_image = parse_include_image(arguments)?;
    let label = match arguments.get("label") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| "`label` must be a string".to_owned())?;
            McpSession::validate_label(s)?;
            Some(s)
        }
    };

    let source = Source::load(root, arguments)?;
    let (mut scene, placement_spans) = compile_for_inspect(&source, root)?;
    let rotate = parse_rotation(arguments)?;
    if rotate != 0 {
        scene.rotate_z(rotate);
    }
    let size = scene.bounds.size();
    let bounds_json = json!({
        "min": scene.bounds.min,
        "max": scene.bounds.max,
        "size": size,
    });

    if mode == "check" {
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let anims: Vec<Value> = scene
            .animations
            .iter()
            .map(|a| json!({"name": a.name, "frames": a.frames, "duration_ms": a.duration}))
            .collect();
        let meta = json!({
            "ok": true,
            "mode": "check",
            "path": source.shown,
            "render": format!("{:?}", scene.render).to_ascii_lowercase(),
            "scale": scene.scale,
            "instances": scene.instances.len(),
            "bounds": bounds_json,
            "animations": anims,
            "elapsed_ms": elapsed_ms,
        });
        return Ok(json!({
            "content": [{"type": "text", "text": serde_json::to_string_pretty(&meta).unwrap_or_default()}]
        }));
    }

    let specs = parse_filter_specs(&arguments["filters"], root, trust)?;
    let (image, style, supersample, filter_info) = render_scene_for_mode(
        &source,
        &scene,
        mode,
        arguments["style"].as_str(),
        &specs,
        trust,
        session,
    )?;

    if let Some(out_arg) = arguments["out"].as_str() {
        let out = inside(root, Some(out_arg), "out")?;
        create_parent(&out)?;
        scene_render::write_png(&image, &out)?;
    }

    let width = image.width;
    let height = image.height;
    let instance_count = scene.instances.len();
    let frozen = FrozenScene::build(&source, root, scene, &placement_spans)?;

    // Encode PNG before moving `image` into the session cache when inline output is requested.
    let encoded_png = if include_image && u64::from(width) * u64::from(height) <= MAX_INLINE_PIXELS
    {
        let mut png = Vec::new();
        scene_render::image::encode_png(&image, &mut png)?;
        Some(png)
    } else {
        None
    };

    let (snapshot_id, cached) = session.save_snapshot(
        label,
        image,
        source.shown.clone(),
        mode,
        style,
        supersample,
        rotate,
        Some(frozen),
    )?;

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let meta = json!({
        "ok": true,
        "snapshot_id": snapshot_id,
        "cached": cached,
        "label": label,
        "mode": mode,
        "style": style.name(),
        "path": source.shown,
        "rotate": rotate,
        "width": width,
        "height": height,
        "instances": instance_count,
        "bounds": bounds_json,
        "elapsed_ms": elapsed_ms,
        "session_bytes": session.used_bytes,
        "filters": {
            "used": filter_info.used,
            "reused_worker": filter_info.reused_worker,
            "compile_ms": filter_info.compile_ms,
            "exec_ms": filter_info.exec_ms,
        }
    });
    let text = serde_json::to_string_pretty(&meta).unwrap_or_else(|_| meta.to_string());
    if !include_image {
        return Ok(json!({"content": [{"type": "text", "text": text}]}));
    }
    match encoded_png {
        Some(png) => Ok(json!({
            "content": [
                {"type": "text", "text": text},
                {"type": "image", "data": base64(&png), "mimeType": "image/png"}
            ]
        })),
        None => Ok(json!({
            "content": [{"type": "text", "text": format!("{text}\n(image too large to inline)")}]
        })),
    }
}

#[derive(Default, Clone, Copy)]
struct PixelStats {
    pixels: u32,
    min_x: u32,
    min_y: u32,
    max_x: u32,
    max_y: u32,
}

impl PixelStats {
    fn record(&mut self, x: u32, y: u32) {
        if self.pixels == 0 {
            self.min_x = x;
            self.max_x = x;
            self.min_y = y;
            self.max_y = y;
        } else {
            self.min_x = self.min_x.min(x);
            self.max_x = self.max_x.max(x);
            self.min_y = self.min_y.min(y);
            self.max_y = self.max_y.max(y);
        }
        self.pixels += 1;
    }

    fn bbox(&self) -> Option<[u32; 4]> {
        if self.pixels == 0 {
            None
        } else {
            Some([
                self.min_x,
                self.min_y,
                self.max_x - self.min_x + 1,
                self.max_y - self.min_y + 1,
            ])
        }
    }

    fn bbox_json(&self) -> Value {
        match self.bbox() {
            Some([x, y, w, h]) => json!([x, y, w, h]),
            None => Value::Null,
        }
    }
}

fn span_location_cached(
    root: &Path,
    default_file: &str,
    default_text: &str,
    src: &SourceRef,
    file_cache: &mut BTreeMap<PathBuf, String>,
) -> FrozenSourceLoc {
    match &src.file {
        Some(path) => {
            let rel = path.strip_prefix(root).unwrap_or(path);
            let shown = rel.display().to_string();
            let text = file_cache
                .entry(path.clone())
                .or_insert_with(|| fs::read_to_string(path).unwrap_or_default());
            span_in_text(&shown, text, src.span)
        }
        None => span_in_text(default_file, default_text, src.span),
    }
}

fn span_in_text(file: &str, text: &str, span: Span) -> FrozenSourceLoc {
    let offset = (span.start as usize).min(text.len());
    let before = text.get(..offset).unwrap_or(text);
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    let snippet = text
        .lines()
        .nth(line.saturating_sub(1))
        .unwrap_or("")
        .trim()
        .to_owned();
    FrozenSourceLoc {
        file: file.to_owned(),
        line,
        column,
        snippet,
    }
}

fn compile_for_inspect(
    source: &Source,
    root: &Path,
) -> Result<(SceneGraph, Vec<Option<Span>>), String> {
    match crate::analysis::FileKind::of(&source.path) {
        crate::analysis::FileKind::Scene => {
            let layout = scene_core::compile_layout(&source.text, source.directory(), root)
                .map_err(|diag| source.report(&diag))?;
            let spans = layout.placement_spans.into_iter().map(Some).collect();
            Ok((layout.scene, spans))
        }
        crate::analysis::FileKind::Model => {
            let scene = source.scene(root)?;
            let spans = vec![None; scene.instances.len()];
            Ok((scene, spans))
        }
        _ => Err(format!("`{}` is not a .scene or .model file", source.shown)),
    }
}

fn compute_instance_ids(scene: &SceneGraph) -> Vec<u32> {
    let mut counts: BTreeMap<&str, u32> = BTreeMap::new();
    scene
        .instances
        .iter()
        .map(|inst| {
            let entry = counts.entry(inst.object.name.as_str()).or_insert(0);
            let id = instance_object_id(&inst.object.name, *entry);
            *entry += 1;
            id
        })
        .collect()
}

enum TargetSelector<'a> {
    SnapshotId(&'a str),
    Label(&'a str),
    Path(&'a str),
}

fn parse_target_selector(arguments: &Value) -> Result<Option<TargetSelector<'_>>, String> {
    let snap = arguments.get("snapshot_id").and_then(Value::as_str);
    let label = arguments.get("label").and_then(Value::as_str);
    let path = arguments.get("path").and_then(Value::as_str);
    let count =
        usize::from(snap.is_some()) + usize::from(label.is_some()) + usize::from(path.is_some());
    if count > 1 {
        return Err("specify only one of `snapshot_id`, `label`, or `path`".to_owned());
    }
    if let Some(id) = snap {
        return Ok(Some(TargetSelector::SnapshotId(id)));
    }
    if let Some(lbl) = label {
        return Ok(Some(TargetSelector::Label(lbl)));
    }
    if let Some(p) = path {
        return Ok(Some(TargetSelector::Path(p)));
    }
    Ok(None)
}

fn reject_conflicting_snapshot_render_args(
    arguments: &Value,
    rec: &SnapshotRecord,
) -> Result<(), String> {
    if let Some(rot) = arguments.get("rotate").filter(|v| !v.is_null()) {
        let asked = rot
            .as_u64()
            .and_then(|v| u16::try_from(v).ok())
            .filter(|d| matches!(d, 0 | 90 | 180 | 270))
            .ok_or_else(|| "rotate must be 0, 90, 180 or 270".to_owned())?;
        if asked != rec.rotate {
            return Err(format!(
                "snapshot `{}` was captured at rotate={}; cannot override `rotate={asked}` on a saved snapshot (use `path` to re-render)",
                rec.id, rec.rotate
            ));
        }
    }
    if let Some(mode) = arguments.get("mode").and_then(Value::as_str) {
        if mode != rec.mode {
            return Err(format!(
                "snapshot `{}` was captured in mode `{}`; cannot override `mode={mode}` on a saved snapshot (use `path` to re-render)",
                rec.id, rec.mode
            ));
        }
    }
    if let Some(style_name) = arguments.get("style").and_then(Value::as_str) {
        if style_name != rec.style.name() {
            return Err(format!(
                "snapshot `{}` was captured with style `{}`; cannot override `style={style_name}` on a saved snapshot (use `path` to re-render)",
                rec.id,
                rec.style.name()
            ));
        }
    }
    if arguments
        .get("filters")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        return Err(format!(
            "cannot apply `filters` to saved snapshot `{}`; pass `path` to re-render with filters",
            rec.id
        ));
    }
    Ok(())
}

fn build_pick_json(frozen: &FrozenScene, pick_map: &CompactPickMap, x: u32, y: u32) -> Value {
    if x >= pick_map.width || y >= pick_map.height {
        return json!({
            "x": x,
            "y": y,
            "hit": false,
            "reason": "outside image bounds"
        });
    }
    let Some(entry) = pick_map.pick(x, y) else {
        return json!({
            "x": x,
            "y": y,
            "hit": false
        });
    };
    let found = frozen
        .instances
        .iter()
        .find(|inst| inst.object_id == entry.object_id);
    if let Some(inst) = found {
        let part = entry.primitive_id.checked_sub(1).and_then(|pi| {
            frozen.scene.instances[inst.index]
                .object
                .parts
                .get(pi as usize)
        });
        let mat_name = if entry.material_id == stable_id("__decal__") {
            "decal"
        } else {
            part.and_then(|p| p.material.as_deref())
                .or_else(|| {
                    frozen
                        .scene
                        .materials
                        .keys()
                        .find(|k| stable_id(k) == entry.material_id)
                        .map(String::as_str)
                })
                .unwrap_or("wood")
        };
        let place_src = inst.placement_source.as_ref().map(FrozenSourceLoc::to_json);
        let def_src = frozen
            .definition_sources
            .get(&inst.name)
            .and_then(|opt| opt.as_ref())
            .map(FrozenSourceLoc::to_json);
        let part_src = entry
            .primitive_id
            .checked_sub(1)
            .and_then(|pi| frozen.part_sources.get(&inst.name)?.get(pi as usize))
            .and_then(|opt| opt.as_ref())
            .map(FrozenSourceLoc::to_json);
        json!({
            "x": x,
            "y": y,
            "hit": true,
            "object_id": entry.object_id,
            "object_name": inst.name,
            "instance_index": inst.index,
            "primitive_id": entry.primitive_id,
            "material_id": entry.material_id,
            "material": mat_name,
            "placement_source": place_src,
            "definition_source": def_src,
            "part_source": part_src,
        })
    } else if entry.object_id == stable_id("__floor__") {
        json!({
            "x": x,
            "y": y,
            "hit": true,
            "object_id": entry.object_id,
            "object_name": Value::Null,
            "surface": "floor",
            "instance_index": Value::Null,
            "primitive_id": entry.primitive_id,
            "material_id": entry.material_id,
            "material": frozen.scene.floor.as_deref().unwrap_or("floor"),
            "placement_source": Value::Null,
            "definition_source": Value::Null,
            "part_source": Value::Null,
        })
    } else {
        json!({
            "x": x,
            "y": y,
            "hit": true,
            "object_id": entry.object_id,
            "object_name": Value::Null,
            "instance_index": Value::Null,
            "primitive_id": entry.primitive_id,
            "material_id": entry.material_id,
            "material": "unknown",
            "placement_source": Value::Null,
            "definition_source": Value::Null,
            "part_source": Value::Null,
        })
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn build_inspect_response(
    frozen: &FrozenScene,
    pick_map: &CompactPickMap,
    snapshot_id: Option<&str>,
    label: Option<&str>,
    path_shown: &str,
    mode: &str,
    style: Style,
    rotate: u16,
    detail: &str,
    include_parts: bool,
    filter_name: Option<&str>,
    filter_object_id: Option<u32>,
    pick_coords: Option<(u32, u32)>,
) -> Result<Value, String> {
    // Compact pixel-pick path (default when `x, y` provided and `detail != "full"`):
    // returns ONLY hit metadata + short frame header (<< 2 KiB on studio.scene).
    if let Some((x, y)) = pick_coords {
        if detail != "full" {
            let pick = build_pick_json(frozen, pick_map, x, y);
            let mut result = serde_json::Map::new();
            if let Some(id) = snapshot_id {
                result.insert("snapshot_id".to_owned(), json!(id));
            }
            if let Some(lbl) = label {
                result.insert("label".to_owned(), json!(lbl));
            }
            result.insert("path".to_owned(), json!(path_shown));
            result.insert("mode".to_owned(), json!(mode));
            result.insert("style".to_owned(), json!(style.name()));
            result.insert("rotate".to_owned(), json!(rotate));
            result.insert(
                "image_size".to_owned(),
                json!([pick_map.width, pick_map.height]),
            );
            result.insert("pick".to_owned(), pick);
            let compact = serde_json::to_string(&Value::Object(result)).unwrap_or_default();
            return Ok(json!({
                "content": [{"type": "text", "text": compact}]
            }));
        }
    }

    let selected: Vec<&InstanceMeta> = frozen
        .instances
        .iter()
        .filter(|inst| {
            if let Some(wanted_id) = filter_object_id {
                if inst.object_id != wanted_id {
                    return false;
                }
            }
            if let Some(wanted_name) = filter_name {
                if inst.name != wanted_name {
                    return false;
                }
            }
            true
        })
        .collect();

    if selected.is_empty() {
        if let Some(wanted_id) = filter_object_id {
            return Err(format!(
                "object_id `{wanted_id}` is not placed in this scene"
            ));
        }
        if let Some(wanted_name) = filter_name {
            return Err(format!(
                "object `{wanted_name}` is not placed in this scene"
            ));
        }
    }

    let part_stats = if include_parts {
        let wanted_oids: BTreeSet<u32> = selected.iter().map(|i| i.object_id).collect();
        Some(pick_map.part_stats_for(&wanted_oids))
    } else {
        None
    };

    let mut objects_json = Vec::with_capacity(selected.len());
    for inst in &selected {
        let stats = pick_map.obj_stats.get(&inst.object_id);
        let vis_px = stats.map_or(0, |s| s.pixels);
        let vis_ratio = if pick_map.covered_pixels > 0 {
            f64::from(vis_px) / f64::from(pick_map.covered_pixels)
        } else {
            0.0
        };
        let size = [
            inst.world_max[0] - inst.world_min[0],
            inst.world_max[1] - inst.world_min[1],
            inst.world_max[2] - inst.world_min[2],
        ];
        let placement_src = inst.placement_source.as_ref().map(FrozenSourceLoc::to_json);
        let def_src = frozen
            .definition_sources
            .get(&inst.name)
            .and_then(|o| o.as_ref())
            .map(FrozenSourceLoc::to_json);

        let mut obj = serde_json::Map::new();
        obj.insert("index".to_owned(), json!(inst.index));
        obj.insert("name".to_owned(), json!(inst.name));
        obj.insert("object_id".to_owned(), json!(inst.object_id));
        obj.insert("at".to_owned(), json!(inst.at));
        obj.insert("rotation".to_owned(), json!(inst.rotation));
        obj.insert("turn".to_owned(), json!(inst.angle));
        obj.insert(
            "world_bounds".to_owned(),
            json!({
                "min": inst.world_min,
                "max": inst.world_max,
                "size": size,
            }),
        );
        obj.insert("visible_pixels".to_owned(), json!(vis_px));
        obj.insert(
            "visibility_ratio".to_owned(),
            json!((vis_ratio * 10000.0).round() / 10000.0),
        );
        obj.insert("occluded".to_owned(), json!(vis_px == 0));
        obj.insert(
            "screen_bbox".to_owned(),
            stats.map_or(Value::Null, PixelStats::bbox_json),
        );
        obj.insert("materials".to_owned(), json!(inst.materials));
        obj.insert("part_count".to_owned(), json!(inst.part_count));
        obj.insert(
            "placement_source".to_owned(),
            placement_src.unwrap_or(Value::Null),
        );
        obj.insert(
            "definition_source".to_owned(),
            def_src.unwrap_or(Value::Null),
        );

        if let Some(pstats) = &part_stats {
            let scene_inst = &frozen.scene.instances[inst.index];
            let part_srcs = frozen.part_sources.get(&inst.name);
            let mut visible_parts = Vec::new();
            for (p_idx, part) in scene_inst.object.parts.iter().enumerate() {
                let pid = u32::try_from(p_idx + 1).unwrap_or(u32::MAX);
                if let Some(ps) = pstats.get(&(inst.object_id, pid)) {
                    let p_src = part_srcs
                        .and_then(|v| v.get(p_idx))
                        .and_then(|o| o.as_ref())
                        .map(FrozenSourceLoc::to_json);
                    visible_parts.push(json!({
                        "primitive_id": pid,
                        "material": part.material.as_deref().unwrap_or("wood"),
                        "pixels": ps.pixels,
                        "screen_bbox": ps.bbox_json(),
                        "source": p_src,
                    }));
                }
            }
            visible_parts.sort_by(|a, b| b["pixels"].as_u64().cmp(&a["pixels"].as_u64()));
            visible_parts.truncate(24);
            obj.insert("visible_parts".to_owned(), Value::Array(visible_parts));
        }

        objects_json.push(Value::Object(obj));
    }

    let pick_json = pick_coords.map_or(Value::Null, |(x, y)| {
        build_pick_json(frozen, pick_map, x, y)
    });

    let mut result = serde_json::Map::new();
    if let Some(id) = snapshot_id {
        result.insert("snapshot_id".to_owned(), json!(id));
    }
    if let Some(lbl) = label {
        result.insert("label".to_owned(), json!(lbl));
    }
    result.insert("path".to_owned(), json!(path_shown));
    result.insert("mode".to_owned(), json!(mode));
    result.insert("style".to_owned(), json!(style.name()));
    result.insert("rotate".to_owned(), json!(rotate));
    result.insert("detail".to_owned(), json!(detail));
    result.insert(
        "image_size".to_owned(),
        json!([pick_map.width, pick_map.height]),
    );
    result.insert("covered_pixels".to_owned(), json!(pick_map.covered_pixels));
    result.insert(
        "scene_bounds".to_owned(),
        json!({
            "min": frozen.scene.bounds.min,
            "max": frozen.scene.bounds.max,
            "size": frozen.scene.bounds.size(),
        }),
    );
    result.insert("objects".to_owned(), Value::Array(objects_json));
    result.insert("pick".to_owned(), pick_json);

    let text = serde_json::to_string(&Value::Object(result)).unwrap_or_default();
    Ok(json!({
        "content": [{"type": "text", "text": text}]
    }))
}

/// `inspect`: dimensions, placements, stable IDs, screen visibility, source code
/// links and compact pixel picking `(x, y)` aligned to the exact preview grid.
#[allow(clippy::too_many_lines)]
pub(crate) fn inspect(
    arguments: &Value,
    root: &Path,
    session: &mut McpSession,
) -> Result<Value, String> {
    let target = parse_target_selector(arguments)?
        .ok_or_else(|| "supply one of `snapshot_id`, `label`, or `path`".to_owned())?;

    let detail = match arguments.get("detail") {
        None | Some(Value::Null) => "summary",
        Some(v) => match v.as_str() {
            Some("summary") => "summary",
            Some("full") => "full",
            Some(other) => {
                return Err(format!("unknown detail `{other}`; use `summary` or `full`"));
            }
            None => return Err("`detail` must be `summary` or `full`".to_owned()),
        },
    };
    let include_parts = match arguments.get("include_parts") {
        None | Some(Value::Null) => detail == "full",
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err("`include_parts` must be a boolean".to_owned()),
    };

    let x_opt = parse_optional_u32(arguments, "x")?;
    let y_opt = parse_optional_u32(arguments, "y")?;
    let pick_coords = match (x_opt, y_opt) {
        (Some(x), Some(y)) => Some((x, y)),
        (None, None) => None,
        _ => return Err("pass both `x` and `y` to pick a pixel".to_owned()),
    };

    let filter_name = arguments.get("object").and_then(Value::as_str);
    let filter_object_id = parse_optional_u32(arguments, "object_id")?;

    match target {
        TargetSelector::SnapshotId(id) => {
            {
                let rec = session.resolve_snapshot_id(id)?;
                reject_conflicting_snapshot_render_args(arguments, rec)?;
            }
            let transient = session.ensure_pick_map(id)?;
            let rec = session.resolve_snapshot_id(id)?;
            let frozen = rec
                .frozen
                .as_ref()
                .ok_or_else(|| "snapshot has no inspectable scene geometry".to_owned())?;
            let pick_map = transient
                .as_ref()
                .or(rec.pick_map.as_ref())
                .ok_or_else(|| "failed to build snapshot pick map".to_owned())?;
            build_inspect_response(
                frozen,
                pick_map,
                Some(&rec.id),
                None,
                &rec.path_shown,
                rec.mode,
                rec.style,
                rec.rotate,
                detail,
                include_parts,
                filter_name,
                filter_object_id,
                pick_coords,
            )
        }
        TargetSelector::Label(lbl) => {
            let id = session.resolve_label_id(lbl)?;
            {
                let rec = session.resolve_snapshot_id(&id)?;
                reject_conflicting_snapshot_render_args(arguments, rec)?;
            }
            let transient = session.ensure_pick_map(&id)?;
            let rec = session.resolve_snapshot_id(&id)?;
            let frozen = rec
                .frozen
                .as_ref()
                .ok_or_else(|| "snapshot has no inspectable scene geometry".to_owned())?;
            let pick_map = transient
                .as_ref()
                .or(rec.pick_map.as_ref())
                .ok_or_else(|| "failed to build snapshot pick map".to_owned())?;
            build_inspect_response(
                frozen,
                pick_map,
                Some(&rec.id),
                Some(lbl),
                &rec.path_shown,
                rec.mode,
                rec.style,
                rec.rotate,
                detail,
                include_parts,
                filter_name,
                filter_object_id,
                pick_coords,
            )
        }
        TargetSelector::Path(raw_path) => {
            let source = Source::load_path(root, Some(raw_path), "path")?;
            let (mut scene, placement_spans) = compile_for_inspect(&source, root)?;
            let rotate = parse_rotation(arguments)?;
            if rotate != 0 {
                scene.rotate_z(rotate);
            }
            if scene.render != RenderKind::Iso {
                return Err(
                    "`inspect` requires an isometric (`render iso`) scene or `.model`".to_owned(),
                );
            }
            let mode = parse_mode(arguments, "draft")?;
            if mode == "check" {
                return Err("`inspect` requires mode `draft` or `final`".to_owned());
            }
            let (style, supersample) =
                resolve_style_and_supersample(mode, arguments["style"].as_str())?;
            let frozen = FrozenScene::build(&source, root, scene, &placement_spans)?;
            let pick_map = frozen.build_pick_map(style, supersample)?;
            build_inspect_response(
                &frozen,
                &pick_map,
                None,
                None,
                &source.shown,
                mode,
                style,
                rotate,
                detail,
                include_parts,
                filter_name,
                filter_object_id,
                pick_coords,
            )
        }
    }
}

/// `multiview`: several angles packed onto one compact PNG contact sheet.
pub(crate) fn multiview(
    arguments: &Value,
    root: &Path,
    trust: TrustMode,
    session: &mut McpSession,
) -> Result<Value, String> {
    let source = Source::load(root, arguments)?;
    let scene = source.scene(root)?;
    let mode = parse_mode(arguments, "draft")?;
    if mode == "check" {
        return Err("`multiview` requires mode `draft` or `final`".to_owned());
    }
    let include_image = parse_include_image(arguments)?;
    let specs = parse_filter_specs(&arguments["filters"], root, trust)?;

    let angles: Vec<u16> = if let Some(arr) = arguments["angles"].as_array() {
        let mut out = Vec::with_capacity(arr.len());
        for v in arr {
            let deg = v
                .as_u64()
                .and_then(|d| u16::try_from(d).ok())
                .filter(|d| matches!(d, 0 | 90 | 180 | 270))
                .ok_or_else(|| "`angles` entries must be 0, 90, 180 or 270".to_owned())?;
            out.push(deg);
        }
        if out.is_empty() || out.len() > 8 {
            return Err("`angles` must contain 1..=8 angles".to_owned());
        }
        out
    } else {
        vec![0, 90, 180, 270]
    };

    let mut frames = Vec::with_capacity(angles.len());
    for &deg in &angles {
        let mut turned = scene.clone();
        turned.rotate_z(deg);
        let (img, _, _, _) = render_scene_for_mode(
            &source,
            &turned,
            mode,
            arguments["style"].as_str(),
            &specs,
            trust,
            session,
        )?;
        frames.push((deg, img));
    }

    let cell_w = frames.iter().map(|(_, i)| i.width).max().unwrap_or(1);
    let cell_h = frames.iter().map(|(_, i)| i.height).max().unwrap_or(1);
    let pad = 6_u32;
    let cols = if frames.len() <= 2 {
        u32::try_from(frames.len()).unwrap_or(1)
    } else if frames.len() <= 4 {
        2
    } else {
        4
    };
    let rows = u32::try_from(frames.len().div_ceil(cols as usize)).unwrap_or(1);
    let total_w = cols * cell_w + (cols + 1) * pad;
    let total_h = rows * cell_h + (rows + 1) * pad;
    let need_sheet = include_image || arguments["out"].is_string();
    let mut sheet = if need_sheet {
        Some(filled_image(total_w, total_h, [24, 27, 34, 255]))
    } else {
        None
    };

    let mut cells_meta = Vec::with_capacity(frames.len());
    for (idx, (deg, img)) in frames.iter().enumerate() {
        let col = u32::try_from(idx).unwrap_or(0) % cols;
        let row = u32::try_from(idx).unwrap_or(0) / cols;
        let cx = pad + col * (cell_w + pad);
        let cy = pad + row * (cell_h + pad);
        if let Some(canvas) = sheet.as_mut() {
            draw_border(canvas, cx, cy, cell_w, cell_h, [54, 62, 78, 255]);
            let ox = cx + (cell_w - img.width) / 2;
            let oy = cy + (cell_h - img.height) / 2;
            composite_over(
                canvas,
                img,
                i64::from(ox),
                i64::from(oy),
                [cx, cy, cell_w, cell_h],
            );
        }
        cells_meta.push(json!({
            "angle": deg,
            "rect": [cx, cy, cell_w, cell_h],
            "size": [img.width, img.height],
        }));
    }

    if let (Some(out_arg), Some(canvas)) = (arguments["out"].as_str(), sheet.as_ref()) {
        let out = inside(root, Some(out_arg), "out")?;
        create_parent(&out)?;
        scene_render::write_png(canvas, &out)?;
    }

    let meta = json!({
        "path": source.shown,
        "mode": mode,
        "width": total_w,
        "height": total_h,
        "views": cells_meta,
    });
    image_response_with(&meta, sheet.as_ref(), include_image)
}

struct SelectedObjectCrop {
    bbox: [u32; 4],
    object_name: String,
    object_id: u32,
    instance_index: usize,
}

fn select_object_bbox(
    frozen: &FrozenScene,
    pick_map: &CompactPickMap,
    object_name: Option<&str>,
    object_id: Option<u32>,
) -> Result<SelectedObjectCrop, String> {
    let inst = if let Some(wanted_id) = object_id {
        let found = frozen
            .instances
            .iter()
            .find(|i| i.object_id == wanted_id)
            .ok_or_else(|| {
                format!(
                    "object_id `{wanted_id}` is not placed in this frame; call `inspect` to list placed object_ids"
                )
            })?;
        if let Some(wanted_name) = object_name {
            if found.name != wanted_name {
                return Err(format!(
                    "object_id `{wanted_id}` belongs to `{}` rather than `{wanted_name}`",
                    found.name
                ));
            }
        }
        found
    } else if let Some(wanted_name) = object_name {
        let matches: Vec<&InstanceMeta> = frozen
            .instances
            .iter()
            .filter(|i| i.name == wanted_name)
            .collect();
        if matches.is_empty() {
            return Err(format!(
                "object `{wanted_name}` is not placed in this scene"
            ));
        }
        if matches.len() > 1 {
            let candidates: Vec<String> = matches
                .iter()
                .map(|m| {
                    let vis = pick_map.obj_stats.get(&m.object_id).map_or(0, |s| s.pixels);
                    let status = if vis > 0 {
                        format!("{vis} px")
                    } else {
                        "occluded".to_owned()
                    };
                    format!("object_id={} (index {}, {status})", m.object_id, m.index)
                })
                .collect();
            return Err(format!(
                "object `{wanted_name}` has {} instances in this scene; pass `object_id` to pick one ({})",
                matches.len(),
                candidates.join(", ")
            ));
        }
        matches[0]
    } else {
        return Err("missing `object` or `object_id`".to_owned());
    };

    let Some(bbox) = pick_map
        .obj_stats
        .get(&inst.object_id)
        .and_then(PixelStats::bbox)
    else {
        return Err(format!(
            "object `{}` (object_id {}) is completely occluded (0 visible pixels) in this view; try another rotation or `multiview`",
            inst.name, inst.object_id
        ));
    };
    Ok(SelectedObjectCrop {
        bbox,
        object_name: inst.name.clone(),
        object_id: inst.object_id,
        instance_index: inst.index,
    })
}

/// `zoom`: nearest-neighbor crop and magnification without smoothing, always
/// aligned to the exact target PNG and its own visibility/ID map.
#[allow(clippy::too_many_lines)]
pub(crate) fn zoom(
    arguments: &Value,
    root: &Path,
    trust: TrustMode,
    session: &mut McpSession,
) -> Result<Value, String> {
    let scale = arguments["scale"]
        .as_u64()
        .map_or(4_u32, |v| u32::try_from(v).unwrap_or(4))
        .clamp(1, 8);
    let include_image = parse_include_image(arguments)?;

    let object_name = arguments.get("object").and_then(Value::as_str);
    let object_id = parse_optional_u32(arguments, "object_id")?;
    let want_object = object_name.is_some() || object_id.is_some();

    let rect_x = parse_optional_u32(arguments, "x")?;
    let rect_y = parse_optional_u32(arguments, "y")?;
    let rect_w = parse_optional_u32(arguments, "width")?;
    let rect_h = parse_optional_u32(arguments, "height")?;
    let rect_count = usize::from(rect_x.is_some())
        + usize::from(rect_y.is_some())
        + usize::from(rect_w.is_some())
        + usize::from(rect_h.is_some());
    if rect_count != 0 && rect_count != 4 {
        return Err(
            "specify all four of `x`, `y`, `width`, and `height` for a crop rect".to_owned(),
        );
    }
    let has_rect = rect_count == 4;
    let region_arg = arguments.get("region").and_then(Value::as_str);
    if usize::from(want_object) + usize::from(has_rect) + usize::from(region_arg.is_some()) > 1 {
        return Err(
            "choose only one crop selector: `object`/`object_id`, `(x, y, width, height)`, or `region`"
                .to_owned(),
        );
    }

    let target = parse_target_selector(arguments)?;
    let (snapshot_id_meta, base_image, selected_object) = match target {
        Some(TargetSelector::SnapshotId(id)) => {
            {
                let rec = session.resolve_snapshot_id(id)?;
                reject_conflicting_snapshot_render_args(arguments, rec)?;
            }
            let selected = if want_object {
                let transient = session.ensure_pick_map(id)?;
                let rec = session.resolve_snapshot_id(id)?;
                let frozen = rec
                    .frozen
                    .as_ref()
                    .ok_or_else(|| "snapshot has no inspectable scene geometry".to_owned())?;
                let pick_map = transient
                    .as_ref()
                    .or(rec.pick_map.as_ref())
                    .ok_or_else(|| "failed to build snapshot pick map".to_owned())?;
                Some(select_object_bbox(
                    frozen,
                    pick_map,
                    object_name,
                    object_id,
                )?)
            } else {
                None
            };
            let rec = session.resolve_snapshot_id(id)?;
            (Some(rec.id.clone()), rec.image.clone(), selected)
        }
        Some(TargetSelector::Label(lbl)) => {
            let id = session.resolve_label_id(lbl)?;
            {
                let rec = session.resolve_snapshot_id(&id)?;
                reject_conflicting_snapshot_render_args(arguments, rec)?;
            }
            let selected = if want_object {
                let transient = session.ensure_pick_map(&id)?;
                let rec = session.resolve_snapshot_id(&id)?;
                let frozen = rec
                    .frozen
                    .as_ref()
                    .ok_or_else(|| "snapshot has no inspectable scene geometry".to_owned())?;
                let pick_map = transient
                    .as_ref()
                    .or(rec.pick_map.as_ref())
                    .ok_or_else(|| "failed to build snapshot pick map".to_owned())?;
                Some(select_object_bbox(
                    frozen,
                    pick_map,
                    object_name,
                    object_id,
                )?)
            } else {
                None
            };
            let rec = session.resolve_snapshot_id(&id)?;
            (Some(rec.id.clone()), rec.image.clone(), selected)
        }
        Some(TargetSelector::Path(raw_path)) => {
            let source = Source::load_path(root, Some(raw_path), "path")?;
            let (mut scene, placement_spans) = compile_for_inspect(&source, root)?;
            let rotate = parse_rotation(arguments)?;
            if rotate != 0 {
                scene.rotate_z(rotate);
            }
            let mode = parse_mode(arguments, "draft")?;
            if mode == "check" {
                return Err("`zoom` requires mode `draft` or `final`".to_owned());
            }
            let specs = parse_filter_specs(&arguments["filters"], root, trust)?;
            let (img, style, supersample, _) = render_scene_for_mode(
                &source,
                &scene,
                mode,
                arguments["style"].as_str(),
                &specs,
                trust,
                session,
            )?;
            let selected = if want_object {
                let frozen = FrozenScene::build(&source, root, scene, &placement_spans)?;
                let pick_map = frozen.build_pick_map(style, supersample)?;
                Some(select_object_bbox(
                    &frozen,
                    &pick_map,
                    object_name,
                    object_id,
                )?)
            } else {
                None
            };
            (None, img, selected)
        }
        None => {
            let id = session.resolve_label_id("last")?;
            {
                let rec = session.resolve_snapshot_id(&id)?;
                reject_conflicting_snapshot_render_args(arguments, rec)?;
            }
            let selected = if want_object {
                let transient = session.ensure_pick_map(&id)?;
                let rec = session.resolve_snapshot_id(&id)?;
                let frozen = rec
                    .frozen
                    .as_ref()
                    .ok_or_else(|| "snapshot has no inspectable scene geometry".to_owned())?;
                let pick_map = transient
                    .as_ref()
                    .or(rec.pick_map.as_ref())
                    .ok_or_else(|| "failed to build snapshot pick map".to_owned())?;
                Some(select_object_bbox(
                    frozen,
                    pick_map,
                    object_name,
                    object_id,
                )?)
            } else {
                None
            };
            let rec = session.resolve_snapshot_id(&id)?;
            (Some(rec.id.clone()), rec.image.clone(), selected)
        }
    };

    let (cx, cy, cw, ch) = if let Some(sel) = &selected_object {
        let [ox, oy, ow, oh] = sel.bbox;
        let pad = 6_u32;
        let x0 = ox.saturating_sub(pad);
        let y0 = oy.saturating_sub(pad);
        let x1 = (ox + ow + pad).min(base_image.width);
        let y1 = (oy + oh + pad).min(base_image.height);
        (
            x0,
            y0,
            x1.saturating_sub(x0).max(1),
            y1.saturating_sub(y0).max(1),
        )
    } else if let (Some(x), Some(y), Some(w), Some(h)) = (rect_x, rect_y, rect_w, rect_h) {
        let x = x.min(base_image.width.saturating_sub(1));
        let y = y.min(base_image.height.saturating_sub(1));
        let w = w.max(1).min(base_image.width.saturating_sub(x));
        let h = h.max(1).min(base_image.height.saturating_sub(y));
        (x, y, w, h)
    } else {
        let half_w = (base_image.width / 2).max(1);
        let half_h = (base_image.height / 2).max(1);
        match region_arg.unwrap_or("center") {
            "top-left" => (0, 0, half_w, half_h),
            "top-right" => (base_image.width - half_w, 0, half_w, half_h),
            "bottom-left" => (0, base_image.height - half_h, half_w, half_h),
            "bottom-right" => (
                base_image.width - half_w,
                base_image.height - half_h,
                half_w,
                half_h,
            ),
            "center" => (
                (base_image.width - half_w) / 2,
                (base_image.height - half_h) / 2,
                half_w,
                half_h,
            ),
            other => {
                return Err(format!(
                    "unknown region `{other}`; use center, top-left, top-right, bottom-left or bottom-right"
                ));
            }
        }
    };

    let out_w = cw.saturating_mul(scale);
    let out_h = ch.saturating_mul(scale);
    if include_image && u64::from(out_w) * u64::from(out_h) > MAX_INLINE_PIXELS {
        return Err(format!(
            "zoomed region {out_w}x{out_h} exceeds inline limit; use a smaller crop or lower `scale`"
        ));
    }

    let zoomed = if include_image {
        Some(nearest_crop_zoom(&base_image, cx, cy, cw, ch, scale))
    } else {
        None
    };

    let mut meta = serde_json::Map::new();
    if let Some(id) = snapshot_id_meta {
        meta.insert("snapshot_id".to_owned(), json!(id));
    }
    if let Some(sel) = &selected_object {
        meta.insert("object".to_owned(), json!(sel.object_name));
        meta.insert("object_id".to_owned(), json!(sel.object_id));
        meta.insert("instance_index".to_owned(), json!(sel.instance_index));
        meta.insert("object_bbox".to_owned(), json!(sel.bbox));
    }
    meta.insert(
        "source_size".to_owned(),
        json!([base_image.width, base_image.height]),
    );
    meta.insert("crop".to_owned(), json!([cx, cy, cw, ch]));
    meta.insert("scale".to_owned(), json!(scale));
    meta.insert("nearest_neighbor".to_owned(), json!(true));
    meta.insert("output_size".to_owned(), json!([out_w, out_h]));

    image_response_with(&Value::Object(meta), zoomed.as_ref(), include_image)
}

#[derive(Clone, Copy)]
enum CompareSideSelector<'a> {
    Snapshot(&'a str),
    Label(&'a str),
    Path(&'a str),
    Shorthand(&'a str),
}

fn parse_compare_side<'a>(
    arguments: &'a Value,
    side: &str,
) -> Result<CompareSideSelector<'a>, String> {
    let snap_key = format!("{side}_snapshot");
    let label_key = format!("{side}_label");
    let path_key = format!("{side}_path");

    let snap = arguments.get(&snap_key).and_then(Value::as_str);
    let lbl = arguments.get(&label_key).and_then(Value::as_str);
    let path = arguments.get(&path_key).and_then(Value::as_str);
    let short = arguments.get(side).and_then(Value::as_str);

    let count = usize::from(snap.is_some())
        + usize::from(lbl.is_some())
        + usize::from(path.is_some())
        + usize::from(short.is_some());
    if count == 0 {
        return Err(format!(
            "specify one of `{snap_key}`, `{label_key}`, `{path_key}`, or `{side}`"
        ));
    }
    if count > 1 {
        return Err(format!(
            "specify only one selector for `{side}` (choose among `{snap_key}`, `{label_key}`, `{path_key}`, or `{side}`)"
        ));
    }
    if let Some(s) = snap {
        return Ok(CompareSideSelector::Snapshot(s));
    }
    if let Some(l) = lbl {
        return Ok(CompareSideSelector::Label(l));
    }
    if let Some(p) = path {
        return Ok(CompareSideSelector::Path(p));
    }
    Ok(CompareSideSelector::Shorthand(short.unwrap_or_default()))
}

struct ResolvedCompareSide {
    image: Image,
    descriptor: String,
    kind: &'static str,
    snapshot_id: Option<String>,
}

#[allow(clippy::too_many_arguments)]
fn resolve_compare_side(
    selector: CompareSideSelector<'_>,
    side: &str,
    mode: &str,
    style: Option<&str>,
    rotate: u16,
    specs: &[FilterSpec],
    root: &Path,
    trust: TrustMode,
    session: &mut McpSession,
) -> Result<ResolvedCompareSide, String> {
    let render_file =
        |raw_path: &str, session: &mut McpSession| -> Result<ResolvedCompareSide, String> {
            let source = Source::load_path(root, Some(raw_path), &format!("{side}_path"))?;
            let mut scene = source.scene(root)?;
            if rotate != 0 {
                scene.rotate_z(rotate);
            }
            let (img, _, _, _) =
                render_scene_for_mode(&source, &scene, mode, style, specs, trust, session)?;
            Ok(ResolvedCompareSide {
                image: img,
                descriptor: source.shown,
                kind: "path",
                snapshot_id: None,
            })
        };

    match selector {
        CompareSideSelector::Snapshot(id) => {
            if !specs.is_empty() {
                return Err(format!(
                    "cannot apply `{side}_filters` to saved snapshot `{id}`; use `{side}_path` instead"
                ));
            }
            let rec = session.resolve_snapshot_id(id)?;
            Ok(ResolvedCompareSide {
                image: rec.image.clone(),
                descriptor: rec.id.clone(),
                kind: "snapshot",
                snapshot_id: Some(rec.id.clone()),
            })
        }
        CompareSideSelector::Label(lbl) => {
            if !specs.is_empty() {
                return Err(format!(
                    "cannot apply `{side}_filters` to saved snapshot label `{lbl}`; use `{side}_path` instead"
                ));
            }
            let id = session.resolve_label_id(lbl)?;
            let rec = session.resolve_snapshot_id(&id)?;
            Ok(ResolvedCompareSide {
                image: rec.image.clone(),
                descriptor: lbl.to_owned(),
                kind: "label",
                snapshot_id: Some(rec.id.clone()),
            })
        }
        CompareSideSelector::Path(raw_path) => render_file(raw_path, session),
        CompareSideSelector::Shorthand(key) => {
            let is_snap_id = key.starts_with("snap-");
            let is_label = session.has_label_or_evicted(key);
            let file_check = inside(root, Some(key), side);
            let is_file = file_check.as_ref().is_ok_and(|p| p.is_file());

            if is_label && is_file {
                return Err(format!(
                    "`{key}` matches both a saved snapshot label and a file on disk; disambiguate with `{side}_label` or `{side}_path`"
                ));
            }
            if is_snap_id && is_file {
                return Err(format!(
                    "`{key}` matches both a snapshot ID and a file on disk; disambiguate with `{side}_snapshot` or `{side}_path`"
                ));
            }
            if is_snap_id {
                if !specs.is_empty() {
                    return Err(format!(
                        "cannot apply `{side}_filters` to saved snapshot `{key}`; use `{side}_path` instead"
                    ));
                }
                let rec = session.resolve_snapshot_id(key)?;
                return Ok(ResolvedCompareSide {
                    image: rec.image.clone(),
                    descriptor: rec.id.clone(),
                    kind: "snapshot",
                    snapshot_id: Some(rec.id.clone()),
                });
            }
            if is_label {
                if !specs.is_empty() {
                    return Err(format!(
                        "cannot apply `{side}_filters` to saved snapshot label `{key}`; use `{side}_path` instead"
                    ));
                }
                let id = session.resolve_label_id(key)?;
                let rec = session.resolve_snapshot_id(&id)?;
                return Ok(ResolvedCompareSide {
                    image: rec.image.clone(),
                    descriptor: key.to_owned(),
                    kind: "label",
                    snapshot_id: Some(rec.id.clone()),
                });
            }
            if is_file {
                return render_file(key, session);
            }
            // Propagate path-escape security errors directly; otherwise report missing reference.
            let _ = file_check?;
            Err(format!(
                "`{key}` is neither a saved snapshot/label nor an existing file in the project root"
            ))
        }
    }
}

/// `compare`: side-by-side visual before/after comparison + pixel diff metrics.
#[allow(clippy::too_many_lines)]
pub(crate) fn compare(
    arguments: &Value,
    root: &Path,
    trust: TrustMode,
    session: &mut McpSession,
) -> Result<Value, String> {
    let mode = parse_mode(arguments, "draft")?;
    if mode == "check" {
        return Err("`compare` requires mode `draft` or `final`".to_owned());
    }
    let rotate = parse_rotation(arguments)?;
    let style = arguments["style"].as_str();
    let include_image = parse_include_image(arguments)?;
    let before_specs = parse_filter_specs(&arguments["before_filters"], root, trust)?;
    let after_specs = parse_filter_specs(&arguments["after_filters"], root, trust)?;

    let before_sel = parse_compare_side(arguments, "before")?;
    let after_sel = parse_compare_side(arguments, "after")?;

    let before = resolve_compare_side(
        before_sel,
        "before",
        mode,
        style,
        rotate,
        &before_specs,
        root,
        trust,
        session,
    )?;
    let after = resolve_compare_side(
        after_sel,
        "after",
        mode,
        style,
        rotate,
        &after_specs,
        root,
        trust,
        session,
    )?;

    let highlight_diff = arguments["highlight_diff"].as_bool().unwrap_or(true);
    let cell_w = before.image.width.max(after.image.width);
    let cell_h = before.image.height.max(after.image.height);
    let need_composite = include_image || arguments["out"].is_string();
    let (diff_img, metrics) = compute_diff(
        &before.image,
        &after.image,
        cell_w,
        cell_h,
        need_composite && highlight_diff,
    );

    let composite = if need_composite {
        let mut panels: Vec<&Image> = vec![&before.image, &after.image];
        if let Some(d) = diff_img.as_ref() {
            panels.push(d);
        }
        let pad = 6_u32;
        let count = u32::try_from(panels.len()).unwrap_or(2);
        let total_w = count * cell_w + (count + 1) * pad;
        let total_h = cell_h + 2 * pad;
        let mut canvas = filled_image(total_w, total_h, [24, 27, 34, 255]);
        for (idx, img) in panels.iter().enumerate() {
            let cx = pad + u32::try_from(idx).unwrap_or(0) * (cell_w + pad);
            draw_border(&mut canvas, cx, pad, cell_w, cell_h, [54, 62, 78, 255]);
            composite_over(
                &mut canvas,
                img,
                i64::from(cx),
                i64::from(pad),
                [cx, pad, cell_w, cell_h],
            );
        }
        if let Some(out_arg) = arguments["out"].as_str() {
            let out = inside(root, Some(out_arg), "out")?;
            create_parent(&out)?;
            scene_render::write_png(&canvas, &out)?;
        }
        Some(canvas)
    } else {
        None
    };

    let meta = json!({
        "before": before.descriptor,
        "before_kind": before.kind,
        "before_snapshot_id": before.snapshot_id,
        "after": after.descriptor,
        "after_kind": after.kind,
        "after_snapshot_id": after.snapshot_id,
        "panels": if highlight_diff { ["before", "after", "diff"].as_slice() } else { ["before", "after"].as_slice() },
        "before_size": [before.image.width, before.image.height],
        "after_size": [after.image.width, after.image.height],
        "metrics": metrics,
    });
    image_response_with(&meta, composite.as_ref(), include_image)
}

#[allow(clippy::cast_precision_loss)]
fn compute_diff(
    before: &Image,
    after: &Image,
    width: u32,
    height: u32,
    build_image: bool,
) -> (Option<Image>, Value) {
    let mut diff = if build_image {
        Some(Image {
            width,
            height,
            rgba: vec![0; (width as usize) * (height as usize) * 4],
        })
    } else {
        None
    };
    let mut changed = 0_u32;
    let mut sum_abs = 0_u64;
    let mut max_diff = 0_u8;
    let mut bbox = PixelStats::default();

    for y in 0..height {
        for x in 0..width {
            let pa = if x < before.width && y < before.height {
                before.pixel(x, y)
            } else {
                [0; 4]
            };
            let pb = if x < after.width && y < after.height {
                after.pixel(x, y)
            } else {
                [0; 4]
            };
            let delta = (0..4).map(|ch| pa[ch].abs_diff(pb[ch])).max().unwrap_or(0);
            if delta > 0 {
                changed += 1;
                sum_abs += u64::from(delta);
                max_diff = max_diff.max(delta);
                bbox.record(x, y);
                if let Some(img) = diff.as_mut() {
                    let idx = (y as usize * width as usize + x as usize) * 4;
                    let boost = u16::from(delta).saturating_mul(2).min(255) as u8;
                    img.rgba[idx..idx + 4].copy_from_slice(&[255, 64, boost.max(140), 255]);
                }
            } else if pb[3] > 0 {
                if let Some(img) = diff.as_mut() {
                    let idx = (y as usize * width as usize + x as usize) * 4;
                    img.rgba[idx..idx + 4].copy_from_slice(&[
                        pb[0] / 3,
                        pb[1] / 3,
                        pb[2] / 3,
                        pb[3],
                    ]);
                }
            }
        }
    }
    let total = u64::from(width) * u64::from(height);
    let ratio = if total > 0 {
        f64::from(changed) / total as f64
    } else {
        0.0
    };
    let mean = if changed > 0 {
        sum_abs as f64 / f64::from(changed)
    } else {
        0.0
    };
    let metrics = json!({
        "same_dimensions": before.width == after.width && before.height == after.height,
        "changed_pixels": changed,
        "total_pixels": total,
        "changed_ratio": (ratio * 10000.0).round() / 10000.0,
        "mean_abs_diff": (mean * 100.0).round() / 100.0,
        "max_diff": max_diff,
        "changed_bbox": bbox.bbox_json(),
    });
    (diff, metrics)
}

fn nearest_crop_zoom(src: &Image, cx: u32, cy: u32, cw: u32, ch: u32, scale: u32) -> Image {
    let out_w = cw * scale;
    let out_h = ch * scale;
    let mut rgba = vec![0_u8; (out_w as usize) * (out_h as usize) * 4];
    for sy in 0..ch {
        for sx in 0..cw {
            let p = src.pixel(cx + sx, cy + sy);
            for dy in 0..scale {
                let row = ((sy * scale + dy) as usize) * (out_w as usize);
                for dx in 0..scale {
                    let off = (row + (sx * scale + dx) as usize) * 4;
                    rgba[off..off + 4].copy_from_slice(&p);
                }
            }
        }
    }
    Image {
        width: out_w,
        height: out_h,
        rgba,
    }
}

fn filled_image(width: u32, height: u32, color: [u8; 4]) -> Image {
    let mut rgba = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for _ in 0..(width as usize * height as usize) {
        rgba.extend_from_slice(&color);
    }
    Image {
        width,
        height,
        rgba,
    }
}

fn draw_border(img: &mut Image, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
    let x0 = x.saturating_sub(1);
    let y0 = y.saturating_sub(1);
    let x1 = (x + w).min(img.width.saturating_sub(1));
    let y1 = (y + h).min(img.height.saturating_sub(1));
    for px in x0..=x1 {
        set_pixel(img, px, y0, color);
        set_pixel(img, px, y1, color);
    }
    for py in y0..=y1 {
        set_pixel(img, x0, py, color);
        set_pixel(img, x1, py, color);
    }
}

fn set_pixel(img: &mut Image, x: u32, y: u32, color: [u8; 4]) {
    if x < img.width && y < img.height {
        let off = (y as usize * img.width as usize + x as usize) * 4;
        img.rgba[off..off + 4].copy_from_slice(&color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_image(w: u32, h: u32) -> Image {
        Image {
            width: w,
            height: h,
            rgba: vec![255; (w as usize) * (h as usize) * 4],
        }
    }

    #[test]
    fn session_byte_budget_evicts_oldest_snapshots_and_distinguishes_expired_ids() {
        // Each 64x64 RGBA image is 16 KiB; budget 40 KiB fits at most 2 snapshots.
        let mut session = McpSession::with_max_bytes(40 * 1024);
        let (s1, c1) = session
            .save_snapshot(
                Some("first"),
                dummy_image(64, 64),
                "a.scene".to_owned(),
                "draft",
                Style::Pixel,
                1,
                0,
                None,
            )
            .expect("s1");
        let (s2, c2) = session
            .save_snapshot(
                Some("second"),
                dummy_image(64, 64),
                "a.scene".to_owned(),
                "draft",
                Style::Pixel,
                1,
                90,
                None,
            )
            .expect("s2");
        assert!(c1 && c2);
        assert_eq!(session.snapshot_count(), 2);
        assert_eq!(session.used_bytes(), 32 * 1024);

        // Adding a 3rd 16 KiB snapshot must evict `snap-1` and stay <= 40 KiB.
        let (s3, c3) = session
            .save_snapshot(
                Some("third"),
                dummy_image(64, 64),
                "a.scene".to_owned(),
                "draft",
                Style::Pixel,
                1,
                180,
                None,
            )
            .expect("s3");
        assert!(c3);
        assert_eq!(session.snapshot_count(), 2);
        assert!(session.used_bytes() <= 40 * 1024);
        assert!(session.resolve_snapshot_id(&s2).is_ok());
        assert!(session.resolve_snapshot_id(&s3).is_ok());

        let expired_err = session
            .resolve_snapshot_id(&s1)
            .map(|_| ())
            .expect_err("s1 evicted");
        assert!(expired_err.contains("evicted"), "{expired_err}");

        let unknown_err = session
            .resolve_snapshot_id("snap-999")
            .map(|_| ())
            .expect_err("unknown");
        assert!(unknown_err.contains("unknown snapshot_id"), "{unknown_err}");

        let expired_lbl = session
            .resolve_label_id("first")
            .expect_err("first label expired");
        assert!(expired_lbl.contains("evicted"), "{expired_lbl}");
    }

    #[test]
    fn reserved_labels_are_rejected() {
        assert!(McpSession::validate_label("").is_err());
        assert!(McpSession::validate_label("last").is_err());
        assert!(McpSession::validate_label("snap-1").is_err());
        assert!(McpSession::validate_label("initial").is_ok());
    }
}
