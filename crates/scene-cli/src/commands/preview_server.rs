//! Persistent live preview worker for VS Code (`iso-scene preview-server`).
//!
//! Reads one JSON request per line on stdin and writes one JSON response per
//! line on stdout. Caches prepared base frames / G-buffers (bounded by an LRU
//! byte budget) and warm compiled Blood filter chains so dragging numeric
//! filter sliders (`cells`, `dither`, `mix`) skips scene re-evaluation,
//! base rasterization and Blood recompilation.

use std::collections::{BTreeSet, VecDeque};
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{self, BufRead, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Instant, UNIX_EPOCH};

use scene_backend_iso::{
    MAX_SUPERSAMPLE, MaquetteOptions, Style, render_filter_base_gbuffer, render_style_with_origin,
};
use scene_core::{Primitive, SceneGraph};
use scene_filter_blood::{
    BloodFilterChain, FilterLimits, FilterSpec, TrustMode, is_console_bypassed,
};
use scene_render::gbuffer::GbufferFilter;
use scene_render::{ChannelMask, Gbuffer, Image};
use scene_syntax::ast::{ItemKind, Program, RenderKind};
use serde_json::{Value, json};

use crate::commands::layout::layout_json;
use crate::common::{Args, line_column, project_root, usage};

const DEFAULT_MAX_CACHE_MB: usize = 96;
const MAX_WARM_CHAINS: usize = 6;
const DRAFT_SUBSAMPLE_THRESHOLD: usize = 160_000;

pub(crate) fn preview_server(args: Vec<String>) -> ExitCode {
    let mut trust = TrustMode::Untrusted;
    let mut max_cache_mb = DEFAULT_MAX_CACHE_MB;
    let mut parsed = Args::new(args).hints(&[("--max-cache-mb", "cache memory cap in MiB")]);
    while let Some(arg) = parsed.next() {
        match arg.as_str() {
            "--trust-filters" => trust = TrustMode::Trusted,
            "--max-cache-mb" => match parsed.parse::<usize>(
                "--max-cache-mb",
                |v| (8..=1024).contains(v),
                |v| format!("invalid `--max-cache-mb` `{v}`; use 8..=1024"),
            ) {
                Ok(v) => max_cache_mb = v,
                Err(code) => return code,
            },
            other => {
                return usage(format!(
                    "unexpected argument `{other}` for `preview-server`"
                ));
            }
        }
    }

    let mut state = ServerState::new(trust, max_cache_mb * 1024 * 1024);
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(trimmed) {
            Ok(req) => state.handle(&req),
            Err(err) => json!({
                "id": Value::Null,
                "ok": false,
                "error": format!("invalid JSON request: {err}"),
            }),
        };
        if serde_json::to_writer(&mut out, &reply).is_err()
            || writeln!(out).is_err()
            || out.flush().is_err()
        {
            break;
        }
    }
    ExitCode::SUCCESS
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct BaseKey {
    doc_id: String,
    source_hash: u64,
    ext: String,
    base_dir: PathBuf,
    root_dir: PathBuf,
    style: String,
    palette: Option<String>,
    supersample: u32,
    rotate: u16,
    include_layout: bool,
    channels_bits: u32,
}

struct CachedBase {
    key: BaseKey,
    deps: Vec<(PathBuf, u64, u64)>,
    base_image: Option<Image>,
    gbuffer: Option<Gbuffer>,
    draft_gbuffer: Option<Gbuffer>,
    origin: [f64; 2],
    layout: Option<Value>,
    bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ChainKey {
    files: Vec<(PathBuf, u64, u64)>,
}

struct CachedChain {
    key: ChainKey,
    chain: BloodFilterChain,
}

struct ServerState {
    trust: TrustMode,
    max_cache_bytes: usize,
    cache_bytes: usize,
    bases: VecDeque<CachedBase>,
    chains: VecDeque<CachedChain>,
}

impl ServerState {
    fn new(trust: TrustMode, max_cache_bytes: usize) -> Self {
        Self {
            trust,
            max_cache_bytes,
            cache_bytes: 0,
            bases: VecDeque::new(),
            chains: VecDeque::new(),
        }
    }

    fn handle(&mut self, req: &Value) -> Value {
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let op = req.get("op").and_then(Value::as_str).unwrap_or("render");
        match op {
            "render" => match self.handle_render(req) {
                Ok(mut body) => {
                    if let Some(obj) = body.as_object_mut() {
                        obj.insert("id".to_owned(), id);
                        obj.insert("ok".to_owned(), Value::Bool(true));
                    }
                    body
                }
                Err(message) => json!({
                    "id": id,
                    "ok": false,
                    "error": message,
                }),
            },
            "close_doc" => {
                let doc_id = req.get("doc_id").and_then(Value::as_str).unwrap_or("");
                let evicted = self.evict_doc(doc_id);
                json!({
                    "id": id,
                    "ok": true,
                    "evicted": evicted,
                    "cached_frames": self.bases.len(),
                    "cache_bytes": self.cache_bytes,
                })
            }
            "clear" => {
                let evicted = self.bases.len();
                self.bases.clear();
                self.chains.clear();
                self.cache_bytes = 0;
                json!({
                    "id": id,
                    "ok": true,
                    "evicted": evicted,
                    "cached_frames": 0,
                    "cache_bytes": 0,
                    "cached_chains": 0,
                })
            }
            "status" => json!({
                "id": id,
                "ok": true,
                "trust_filters": self.trust == TrustMode::Trusted,
                "cached_frames": self.bases.len(),
                "cache_bytes": self.cache_bytes,
                "max_cache_bytes": self.max_cache_bytes,
                "cached_chains": self.chains.len(),
            }),
            other => json!({
                "id": id,
                "ok": false,
                "error": format!("unknown preview-server op `{other}`"),
            }),
        }
    }

    fn evict_doc(&mut self, doc_id: &str) -> usize {
        let before = self.bases.len();
        self.bases.retain(|entry| entry.key.doc_id != doc_id);
        self.recompute_bytes();
        before - self.bases.len()
    }

    fn recompute_bytes(&mut self) {
        self.cache_bytes = self.bases.iter().map(|entry| entry.bytes).sum();
    }

    fn insert_base(&mut self, entry: CachedBase) {
        self.bases.retain(|existing| existing.key != entry.key);
        self.bases.push_back(entry);
        self.recompute_bytes();
        while self.cache_bytes > self.max_cache_bytes && self.bases.len() > 1 {
            self.bases.pop_front();
            self.recompute_bytes();
        }
    }

    fn find_valid_base_index(&mut self, key: &BaseKey) -> Option<usize> {
        let idx = self.bases.iter().position(|entry| entry.key == *key)?;
        if deps_unchanged(&self.bases[idx].deps) {
            // Move to back (MRU).
            if let Some(entry) = self.bases.remove(idx) {
                self.bases.push_back(entry);
                return Some(self.bases.len() - 1);
            }
        } else {
            self.bases.remove(idx);
            self.recompute_bytes();
        }
        None
    }

    fn get_or_compile_chain(&mut self, specs: &[FilterSpec]) -> Result<(usize, bool, f64), String> {
        if self.trust != TrustMode::Trusted {
            return Err("refusing to run Blood filters outside trusted mode; \
                 enable workspace trust and `isoScene.trustBloodFilters`"
                .to_owned());
        }
        let files: Result<Vec<(PathBuf, u64, u64)>, String> = specs
            .iter()
            .map(|spec| {
                let canonical = fs::canonicalize(&spec.path).unwrap_or_else(|_| spec.path.clone());
                let (mtime, len) = file_stamp(&canonical)
                    .ok_or_else(|| format!("filter `{}` does not exist", spec.path.display()))?;
                Ok((canonical, mtime, len))
            })
            .collect();
        let key = ChainKey { files: files? };
        if let Some(pos) = self.chains.iter().position(|c| c.key == key) {
            if let Some(entry) = self.chains.remove(pos) {
                self.chains.push_back(entry);
                return Ok((self.chains.len() - 1, true, 0.0));
            }
        }
        let start = Instant::now();
        let limits = FilterLimits::default();
        let chain = BloodFilterChain::compile(specs, TrustMode::Trusted, &limits)?;
        let compile_ms = start.elapsed().as_secs_f64() * 1000.0;
        self.chains.push_back(CachedChain { key, chain });
        while self.chains.len() > MAX_WARM_CHAINS {
            self.chains.pop_front();
        }
        Ok((self.chains.len() - 1, false, compile_ms))
    }

    #[allow(clippy::too_many_lines)]
    fn handle_render(&mut self, req: &Value) -> Result<Value, String> {
        let t_total = Instant::now();
        let doc_id = req
            .get("doc_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let source = req
            .get("source")
            .and_then(Value::as_str)
            .ok_or_else(|| "missing `source`".to_owned())?;
        let ext = req
            .get("ext")
            .and_then(Value::as_str)
            .unwrap_or("scene")
            .to_owned();
        let base_str = req.get("base").and_then(Value::as_str).unwrap_or(".");
        let base_dir = PathBuf::from(base_str);
        let root_dir = req
            .get("root")
            .and_then(Value::as_str)
            .map_or_else(|| project_root(Some(&base_dir)), PathBuf::from);

        let style_name = req.get("style").and_then(Value::as_str).unwrap_or("pixel");
        let palette_name = req
            .get("palette")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let style = Style::parse(style_name)
            .ok_or_else(|| format!("invalid style `{style_name}`"))?
            .with_palette(palette_name.as_deref())
            .map_err(str::to_owned)?;
        let requested_ss = req
            .get("supersample")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or_else(|| style.supersample());
        if !(1..=MAX_SUPERSAMPLE).contains(&requested_ss) {
            return Err(format!(
                "invalid supersample `{requested_ss}`; use 1..={MAX_SUPERSAMPLE}"
            ));
        }
        let rotate = req
            .get("rotate")
            .and_then(Value::as_u64)
            .and_then(|v| u16::try_from(v).ok())
            .unwrap_or(0);
        if !matches!(rotate, 0 | 90 | 180 | 270) {
            return Err(format!("invalid rotate `{rotate}`; use 0, 90, 180 or 270"));
        }
        let include_layout = req
            .get("include_layout")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let bypass_filters = req
            .get("bypass_filters")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let want_draft = req
            .get("quality")
            .and_then(Value::as_str)
            .is_some_and(|q| q == "draft");

        let requested_specs = parse_filter_specs(req.get("filters"))?;
        let mut active_specs = Vec::new();
        let mut active_params: Vec<Vec<(String, String)>> = Vec::new();
        if !bypass_filters {
            for spec in requested_specs {
                if self.trust == TrustMode::Trusted && is_console_bypassed(&spec.path, &spec.params)
                {
                    continue;
                }
                active_params.push(spec.params.clone());
                active_specs.push(spec);
            }
        }

        let (chain_idx, filter_cache_hit, compile_ms, required_channels) =
            if active_specs.is_empty() {
                (None, false, 0.0, ChannelMask::NONE)
            } else {
                let (idx, hit, cms) = self.get_or_compile_chain(&active_specs)?;
                let ch = self.chains[idx]
                    .chain
                    .required_channels()
                    .union(ChannelMask::ALPHA);
                (Some(idx), hit, cms, ch)
            };

        let source_hash = hash_str(source);
        let make_key = |ss: u32, ch: ChannelMask| BaseKey {
            doc_id: doc_id.clone(),
            source_hash,
            ext: ext.clone(),
            base_dir: base_dir.clone(),
            root_dir: root_dir.clone(),
            style: style_name.to_owned(),
            palette: palette_name.clone(),
            supersample: ss,
            rotate,
            include_layout,
            channels_bits: ch.bits(),
        };

        // Prefer an already-cached full-quality base frame even when `quality == "draft"`
        // (so slider drags after initial render run at full quality in ~25 ms!).
        let full_key = make_key(requested_ss, required_channels);
        let mut is_draft = false;
        let mut effective_ss = requested_ss;
        let mut base_idx = self.find_valid_base_index(&full_key);

        // If no filter is active (bypass / mix=0 / hold original), check whether a
        // cached filtered base with the same scene+style+ss already holds `base_image`.
        if base_idx.is_none() && chain_idx.is_none() {
            if let Some(pos) = self.bases.iter().position(|entry| {
                entry.key.doc_id == full_key.doc_id
                    && entry.key.source_hash == full_key.source_hash
                    && entry.key.ext == full_key.ext
                    && entry.key.base_dir == full_key.base_dir
                    && entry.key.root_dir == full_key.root_dir
                    && entry.key.style == full_key.style
                    && entry.key.palette == full_key.palette
                    && entry.key.supersample == full_key.supersample
                    && entry.key.rotate == full_key.rotate
                    && entry.key.include_layout == full_key.include_layout
                    && entry.base_image.is_some()
            }) {
                if deps_unchanged(&self.bases[pos].deps) {
                    if let Some(entry) = self.bases.remove(pos) {
                        self.bases.push_back(entry);
                        base_idx = Some(self.bases.len() - 1);
                    }
                }
            }
        }

        if base_idx.is_none() && want_draft && requested_ss > 1 && style != Style::Pixel {
            let draft_key = make_key(1, required_channels);
            if let Some(pos) = self.find_valid_base_index(&draft_key) {
                base_idx = Some(pos);
                effective_ss = 1;
                is_draft = true;
            } else {
                effective_ss = 1;
                is_draft = true;
            }
        }

        let t_base = Instant::now();
        let base_cache_hit = base_idx.is_some();
        let active_base_idx = if let Some(idx) = base_idx {
            idx
        } else {
            let (mut scene, layout_data, program) =
                compile_for_preview(source, &ext, &base_dir, &root_dir, include_layout)?;
            if include_layout {
                scene.render = RenderKind::Iso;
            }
            if rotate != 0 {
                scene.rotate_z(rotate);
            }
            let deps = collect_deps(&program, &scene, &base_dir);
            let has_image = !scene.instances.is_empty() || scene.floor.is_some();
            let opts = MaquetteOptions {
                supersample: effective_ss,
            };

            let (base_image, gbuffer, origin) = if !has_image && include_layout {
                (None, None, [0.0, 0.0])
            } else if required_channels != ChannelMask::NONE {
                let (gb, origin) =
                    render_filter_base_gbuffer(&scene, style, opts, required_channels)
                        .map_err(|d| format!("error[{}]: {}", d.code, d.message))?;
                // Also derive the unfiltered base image directly from `gb` when `LIT`
                // was captured from the exact style renderer, so hold-Original / mix=0
                // stays instantaneous without a second render pass.
                let base_img = if required_channels.contains(ChannelMask::LIT)
                    && !required_channels.contains(ChannelMask::AO)
                    && !required_channels.contains(ChannelMask::SHADE)
                    && !required_channels.contains(ChannelMask::ALBEDO)
                    && (effective_ss == 1
                        || scene.background == scene_syntax::ast::Background::Transparent)
                {
                    Some(gbuffer_lit_to_image(&gb))
                } else {
                    None
                };
                (base_img, Some(gb), origin)
            } else if scene.render == RenderKind::Iso {
                let (img, origin) = render_style_with_origin(&scene, style, opts)
                    .map_err(|d| format!("error[{}]: {}", d.code, d.message))?;
                (Some(img), None, origin)
            } else {
                let img = scene_backend_ortho::render(&scene)
                    .map_err(|d| format!("error[{}]: {}", d.code, d.message))?;
                (Some(img), None, [0.0, 0.0])
            };

            let layout_origin = origin.map(|v| -v);
            let layout_val = layout_data
                .as_ref()
                .map(|data| layout_json(data, layout_origin, has_image));
            let bytes = base_image.as_ref().map_or(0, |img| img.rgba.len())
                + gbuffer.as_ref().map_or(0, gbuffer_bytes);
            let key = make_key(effective_ss, required_channels);
            self.insert_base(CachedBase {
                key,
                deps,
                base_image,
                gbuffer,
                draft_gbuffer: None,
                origin,
                layout: layout_val,
                bytes,
            });
            self.bases.len() - 1
        };
        let base_ms = t_base.elapsed().as_secs_f64() * 1000.0;

        let t_filter = Instant::now();
        let origin = self.bases[active_base_idx].origin.map(|v| -v);
        let layout_out = self.bases[active_base_idx].layout.clone();

        // For large frames during live slider drags (`quality == "draft"`), run the
        // filter on a 2x2 nearest-subsampled copy of the already-cached G-buffer
        // (preserving exact local coordinates and lit colors with 4x fewer pixels).
        let use_half_draft = want_draft
            && chain_idx.is_some()
            && self.bases[active_base_idx]
                .gbuffer
                .as_ref()
                .is_some_and(|gb| gb.pixel_count() > DRAFT_SUBSAMPLE_THRESHOLD);
        if use_half_draft && self.bases[active_base_idx].draft_gbuffer.is_none() {
            if let Some(gb) = self.bases[active_base_idx].gbuffer.as_ref() {
                let half = downsample_gbuffer_2x(gb);
                let add_bytes = gbuffer_bytes(&half);
                self.bases[active_base_idx].draft_gbuffer = Some(half);
                self.bases[active_base_idx].bytes += add_bytes;
                self.recompute_bytes();
            }
        }

        let entry = &self.bases[active_base_idx];
        let (final_image, display_width, display_height): (Option<Image>, u32, u32) =
            if let Some(cidx) = chain_idx {
                let full_gb = entry
                    .gbuffer
                    .as_ref()
                    .ok_or_else(|| "cached base missing G-buffer".to_owned())?;
                let gb = if use_half_draft {
                    is_draft = true;
                    entry.draft_gbuffer.as_ref().unwrap_or(full_gb)
                } else {
                    full_gb
                };
                let filtered = self.chains[cidx]
                    .chain
                    .apply_with_params(gb, &active_params)?;
                (
                    Some(gb.finish_image(filtered)),
                    full_gb.width,
                    full_gb.height,
                )
            } else {
                let w = entry.base_image.as_ref().map_or(0, |img| img.width);
                let h = entry.base_image.as_ref().map_or(0, |img| img.height);
                (entry.base_image.clone(), w, h)
            };
        let filter_ms = t_filter.elapsed().as_secs_f64() * 1000.0;

        let t_encode = Instant::now();
        let (png_base64, width, height) = if let Some(img) = &final_image {
            let mut png_bytes = Vec::with_capacity(img.rgba.len() / 4);
            if want_draft {
                scene_render::image::encode_png_fast(img, &mut png_bytes)?;
            } else {
                scene_render::image::encode_png(img, &mut png_bytes)?;
            }
            (
                Some(scene_server::mcp::base64(&png_bytes)),
                img.width,
                img.height,
            )
        } else {
            (None, 0, 0)
        };
        let encode_ms = t_encode.elapsed().as_secs_f64() * 1000.0;
        let total_ms = t_total.elapsed().as_secs_f64() * 1000.0;

        let mut resp = json!({
            "png_base64": png_base64,
            "width": width,
            "height": height,
            "display_width": display_width,
            "display_height": display_height,
            "origin": origin,
            "draft": is_draft,
            "supersample": effective_ss,
            "base_cache_hit": base_cache_hit,
            "filter_cache_hit": filter_cache_hit,
            "compile_ms": round2(compile_ms),
            "base_ms": round2(base_ms),
            "filter_ms": round2(filter_ms),
            "encode_ms": round2(encode_ms),
            "total_ms": round2(total_ms),
            "cache_bytes": self.cache_bytes,
        });
        if let Some(layout_v) = layout_out {
            if let Some(obj) = resp.as_object_mut() {
                obj.insert("layout".to_owned(), layout_v);
            }
        }
        Ok(resp)
    }
}

fn compile_for_preview(
    source: &str,
    ext: &str,
    base_dir: &Path,
    root_dir: &Path,
    include_layout: bool,
) -> Result<(SceneGraph, Option<scene_core::SceneLayout>, Program), String> {
    let program = scene_syntax::parse(source).map_err(|d| format_diag(source, &d))?;
    if ext == "model" {
        let model =
            scene_core::compile_model(&program, base_dir).map_err(|d| format_diag(source, &d))?;
        let scene = scene_server::preview::model_scene(&model)?;
        return Ok((scene, None, program));
    }
    if include_layout {
        let layout = scene_core::compile_layout(source, base_dir, root_dir)
            .map_err(|d| format_diag(source, &d))?;
        let scene = layout.scene.clone();
        return Ok((scene, Some(layout), program));
    }
    let scene = scene_core::compile_scene(&program, base_dir, root_dir)
        .map_err(|d| format_diag(source, &d))?;
    Ok((scene, None, program))
}

fn format_diag(source: &str, diag: &scene_syntax::Diagnostic) -> String {
    let (line, col) = line_column(source, diag.span.start);
    format!("{line}:{col}: error[{}]: {}", diag.code, diag.message)
}

fn parse_filter_specs(value: Option<&Value>) -> Result<Vec<FilterSpec>, String> {
    let Some(val) = value else {
        return Ok(Vec::new());
    };
    let Some(arr) = val.as_array() else {
        return Err("`filters` must be an array".to_owned());
    };
    let mut specs = Vec::with_capacity(arr.len());
    for entry in arr {
        let obj = entry
            .as_object()
            .ok_or_else(|| "filter entry must be an object".to_owned())?;
        let path = obj
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| "filter entry missing `path`".to_owned())?;
        let mut params = Vec::new();
        if let Some(p) = obj.get("params") {
            if let Some(pairs) = p.as_array() {
                for pair in pairs {
                    let items = pair
                        .as_array()
                        .ok_or_else(|| "filter param entry must be [key, value]".to_owned())?;
                    if items.len() != 2 {
                        return Err("filter param entry must have 2 elements".to_owned());
                    }
                    let k = items[0]
                        .as_str()
                        .ok_or_else(|| "filter param key must be string".to_owned())?;
                    let v = value_to_param_string(&items[1])?;
                    params.push((k.to_owned(), v));
                }
            } else if let Some(map) = p.as_object() {
                for (k, v) in map {
                    params.push((k.clone(), value_to_param_string(v)?));
                }
            }
        }
        specs.push(FilterSpec {
            path: PathBuf::from(path),
            params,
        });
    }
    Ok(specs)
}

fn value_to_param_string(val: &Value) -> Result<String, String> {
    match val {
        Value::String(s) => Ok(s.clone()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        _ => Err("filter param value must be string, number or bool".to_owned()),
    }
}

fn gbuffer_lit_to_image(gb: &Gbuffer) -> Image {
    let count = gb.pixel_count();
    let mut rgba = vec![0_u8; count * 4];
    for i in 0..count {
        let a = gb.alpha[i];
        if a == 0 {
            continue;
        }
        rgba[i * 4] = gb.lit[i * 3];
        rgba[i * 4 + 1] = gb.lit[i * 3 + 1];
        rgba[i * 4 + 2] = gb.lit[i * 3 + 2];
        rgba[i * 4 + 3] = a;
    }
    gb.finish_image(Image {
        width: gb.width,
        height: gb.height,
        rgba,
    })
}

fn subsample_1<T: Copy>(src: &[T], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<T> {
    if src.len() != sw * sh {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(dw * dh);
    for y in 0..dh {
        let sy = (y * 2).min(sh - 1) * sw;
        for x in 0..dw {
            out.push(src[sy + (x * 2).min(sw - 1)]);
        }
    }
    out
}

fn subsample_3<T: Copy>(src: &[T], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<T> {
    if src.len() != sw * sh * 3 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(dw * dh * 3);
    for y in 0..dh {
        let sy = (y * 2).min(sh - 1) * sw;
        for x in 0..dw {
            let b = (sy + (x * 2).min(sw - 1)) * 3;
            out.extend_from_slice(&src[b..b + 3]);
        }
    }
    out
}

/// Nearest-neighbor 2x2 subsample of a cached G-buffer for interactive slider
/// drafts. Preserves exact local coordinates, lit colors, normals and IDs
/// without blending across geometry boundaries.
fn downsample_gbuffer_2x(gb: &Gbuffer) -> Gbuffer {
    let sw = gb.width as usize;
    let sh = gb.height as usize;
    let dw = sw.div_ceil(2);
    let dh = sh.div_ceil(2);

    Gbuffer {
        width: u32::try_from(dw).unwrap_or(1),
        height: u32::try_from(dh).unwrap_or(1),
        channels: gb.channels,
        scale: gb.scale * 0.5,
        sun: gb.sun,
        background: gb.background,
        materials: gb.materials.clone(),
        albedo: subsample_3(&gb.albedo, sw, sh, dw, dh),
        lit: subsample_3(&gb.lit, sw, sh, dw, dh),
        normal: subsample_3(&gb.normal, sw, sh, dw, dh),
        depth: subsample_1(&gb.depth, sw, sh, dw, dh),
        local_pos: subsample_3(&gb.local_pos, sw, sh, dw, dh),
        world_pos: subsample_3(&gb.world_pos, sw, sh, dw, dh),
        material_id: subsample_1(&gb.material_id, sw, sh, dw, dh),
        material_slot: subsample_1(&gb.material_slot, sw, sh, dw, dh),
        object_id: subsample_1(&gb.object_id, sw, sh, dw, dh),
        primitive_id: subsample_1(&gb.primitive_id, sw, sh, dw, dh),
        alpha: subsample_1(&gb.alpha, sw, sh, dw, dh),
        shade: subsample_1(&gb.shade, sw, sh, dw, dh),
        ao: subsample_1(&gb.ao, sw, sh, dw, dh),
    }
}

fn gbuffer_bytes(gb: &Gbuffer) -> usize {
    gb.albedo.len()
        + gb.lit.len()
        + gb.normal.len() * 4
        + gb.depth.len() * 4
        + gb.local_pos.len() * 4
        + gb.world_pos.len() * 4
        + gb.material_id.len() * 4
        + gb.material_slot.len() * 2
        + gb.object_id.len() * 4
        + gb.primitive_id.len() * 4
        + gb.alpha.len()
        + gb.shade.len() * 4
        + gb.ao.len() * 4
}

fn collect_deps(
    program: &Program,
    scene: &SceneGraph,
    base_dir: &Path,
) -> Vec<(PathBuf, u64, u64)> {
    let mut paths = BTreeSet::new();
    for item in &program.items {
        if let ItemKind::Include(inc) = &item.kind {
            paths.insert(base_dir.join(&inc.path));
        }
    }
    for mat_path in scene.materials.values() {
        paths.insert(mat_path.clone());
        // Track referenced texture PNG inside the material TOML as well.
        if let Ok(text) = fs::read_to_string(mat_path) {
            if let Ok(doc) = text.parse::<toml_edit::DocumentMut>() {
                if let Some(rel) = doc
                    .get("texture")
                    .and_then(toml_edit::Item::as_table_like)
                    .and_then(|t| t.get("image"))
                    .and_then(toml_edit::Item::as_str)
                {
                    if let Some(parent) = mat_path.parent() {
                        paths.insert(parent.join(rel));
                    }
                }
            }
        }
    }
    for inst in &scene.instances {
        if let Some(src) = &inst.object.source {
            if let Some(file) = &src.file {
                paths.insert(file.clone());
            }
        }
        for part in &inst.object.parts {
            if let Primitive::Decal { path, .. } = &part.primitive {
                paths.insert(path.clone());
            }
        }
    }
    paths
        .into_iter()
        .map(|p| {
            let (mtime, len) = file_stamp(&p).unwrap_or((0, 0));
            (p, mtime, len)
        })
        .collect()
}

fn deps_unchanged(deps: &[(PathBuf, u64, u64)]) -> bool {
    deps.iter()
        .all(|(p, mtime, len)| file_stamp(p).unwrap_or((0, 0)) == (*mtime, *len))
}

fn file_stamp(path: &Path) -> Option<(u64, u64)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX));
    Some((mtime, meta.len()))
}

fn hash_str(text: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

fn round2(ms: f64) -> f64 {
    (ms * 100.0).round() / 100.0
}
