//! Machine-readable runtime capability discovery and material catalog search.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use scene_filter_blood::{TrustMode, blood_version, find_blood};
use serde_json::{Value, json};

const BUNDLED_FILTERS: [&str; 4] = [
    "patina.blood",
    "outline.blood",
    "palette.blood",
    "console.blood",
];

/// Build a structured JSON capability report describing the engine, optional
/// extensions (Blood filters, future `MapSynth` seam, 3D PBR readiness), modes
/// and available MCP tools.
#[must_use]
pub fn report(trust: TrustMode) -> Value {
    let blood_info = match find_blood() {
        Ok(path) => {
            let ver = blood_version(&path).ok();
            json!({
                "available": true,
                "version": ver,
                "api_version": scene_filter_blood::FILTER_API_VERSION,
                "protocol_version": scene_filter_blood::PROTOCOL_VERSION,
                "trust_mode": match trust {
                    TrustMode::Trusted => "trusted",
                    TrustMode::Untrusted => "untrusted",
                },
                "bundled_filters": BUNDLED_FILTERS,
                "sandbox": "compile-time caps: [] on user filter package (no Fs/Net/Env/Process/FFI), per-frame timeout & RSS limit"
            })
        }
        Err(_) => json!({
            "available": false,
            "version": null,
            "api_version": scene_filter_blood::FILTER_API_VERSION,
            "trust_mode": match trust {
                TrustMode::Trusted => "trusted",
                TrustMode::Untrusted => "untrusted",
            },
            "bundled_filters": BUNDLED_FILTERS,
            "note": "Core iso-scene works without Blood; install Blood only when running --filter."
        }),
    };

    let catalog = scene_render::builtin_catalog();
    let core_count = catalog.iter().filter(|m| m.core).count();
    let preset_count = catalog.iter().filter(|m| !m.core).count();
    let categories: Vec<&str> = catalog
        .iter()
        .map(|m| m.category)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    json!({
        "name": "iso-scene",
        "version": env!("CARGO_PKG_VERSION"),
        "spec_version": scene_syntax::SPEC_VERSION,
        "projections": ["iso", "top", "front", "side"],
        "styles": ["pixel", "pixel-art", "loft", "maquette"],
        "modes": ["check", "draft", "final"],
        "exporters": ["png", "svg", "sprites", "animate", "tiled", "voxel"],
        "gbuffer": {
            "lazy": true,
            "channels": [
                "albedo", "lit", "normal", "depth", "local_pos", "world_pos",
                "material_id", "object_id", "primitive_id", "alpha", "shade", "ao"
            ]
        },
        "materials": {
            "core_count": core_count,
            "preset_count": preset_count,
            "categories": categories
        },
        "extensions": {
            "blood_filters": blood_info,
            "material_providers": {
                "active": ["palette"],
                "seam": "scene_render::SurfaceProvider",
                "mapsynth_ready": true,
                "mapsynth_attached": false,
                "supports": ["local_pos", "local_normal", "half_extents", "pixel_size", "wear", "wet", "burn"]
            },
            "export_3d": {
                "surface_pbr_seam": true,
                "voxel_vox": true,
                "gltf_planned": true
            }
        },
        "guide_topics": crate::guide::TOPICS.iter().map(|t| t.name).collect::<Vec<_>>(),
        "mcp_tools": [
            "check", "render", "export", "sprites", "import", "help", "limits",
            "preview", "inspect", "multiview", "zoom", "compare",
            "guide", "capabilities", "materials"
        ]
    })
}

/// Compact plain-text summary of capabilities (for `iso-scene capabilities` without `--json`).
#[must_use]
pub fn summary_text(trust: TrustMode) -> String {
    let data = report(trust);
    let blood_avail = data["extensions"]["blood_filters"]["available"]
        .as_bool()
        .unwrap_or(false);
    let blood_ver = data["extensions"]["blood_filters"]["version"]
        .as_str()
        .unwrap_or("not installed");
    let core_n = data["materials"]["core_count"].as_u64().unwrap_or(0);
    let preset_n = data["materials"]["preset_count"].as_u64().unwrap_or(0);
    format!(
        "iso-scene {} (spec v{})\n\
         projections : iso, top, front, side\n\
         styles      : pixel, pixel-art, loft, maquette\n\
         modes       : check, draft, final\n\
         exporters   : png, svg, sprites, animate, tiled, voxel\n\
         materials   : {core_n} core built-ins + {preset_n} semantic presets + project TOML\n\
         gbuffer     : lazy 12-channel (albedo, lit, normal, depth, local, world, ids, alpha, shade, ao)\n\
         blood       : {} ({blood_ver})\n\
         surface seam: PaletteSurfaceProvider (MapSynth & 3D PBR seam ready)\n\
         Use `iso-scene capabilities --json` for full machine-readable output.\n",
        env!("CARGO_PKG_VERSION"),
        scene_syntax::SPEC_VERSION,
        if blood_avail { "available" } else { "absent" }
    )
}

/// Search built-in materials, semantic presets, and project `.toml` materials.
#[must_use]
pub fn search_materials(root: Option<&Path>, query: Option<&str>, category: Option<&str>) -> Value {
    let q = query.map(str::to_ascii_lowercase);
    let cat = category.map(str::to_ascii_lowercase);

    let mut matches = Vec::new();
    for info in scene_render::builtin_catalog() {
        if let Some(ref c) = cat {
            let matches_cat = info.category == c
                || (c == "preset" && !info.core)
                || (c == "builtin" && info.core);
            if !matches_cat {
                continue;
            }
        }
        if let Some(ref needle) = q {
            let hay = format!("{} {} {}", info.name, info.category, info.description)
                .to_ascii_lowercase();
            if !hay.contains(needle) {
                continue;
            }
        }
        matches.push(json!({
            "name": info.name,
            "kind": if info.core { "core" } else { "preset" },
            "category": info.category,
            "color": info.color_hex,
            "roughness": info.roughness,
            "metallic": info.metallic,
            "specular": info.specular,
            "description": info.description,
            "usage": format!("material {};", info.name),
        }));
    }

    if let Some(dir) = root {
        let mut found = Vec::new();
        scan_project_materials(dir, dir, 0, &mut found);
        for (rel, pal) in found {
            let stem = Path::new(&rel)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("custom");
            if let Some(ref c) = cat {
                if c != "project" && c != "custom" {
                    continue;
                }
            }
            if let Some(ref needle) = q {
                if !stem.to_ascii_lowercase().contains(needle)
                    && !rel.to_ascii_lowercase().contains(needle)
                {
                    continue;
                }
            }
            let hex = format!("#{:02X}{:02X}{:02X}", pal.top[0], pal.top[1], pal.top[2]);
            matches.push(json!({
                "name": stem,
                "kind": "project",
                "category": "project",
                "path": rel,
                "color": hex,
                "roughness": pal.roughness,
                "metallic": pal.metallic,
                "specular": pal.specular,
                "usage": format!("material {stem} = \"{rel}\";"),
            }));
        }
    }

    json!({
        "count": matches.len(),
        "query": query,
        "category": category,
        "materials": matches,
    })
}

fn scan_project_materials(
    root: &Path,
    dir: &Path,
    depth: usize,
    out: &mut Vec<(String, scene_render::Palette)>,
) {
    if depth > 4 || out.len() >= 128 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if out.len() >= 128 {
            return;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') || matches!(name, "target" | "node_modules" | "out" | "Cargo.toml")
        {
            continue;
        }
        if path.is_dir() {
            scan_project_materials(root, &path, depth + 1, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("toml") {
            if let Ok(pal) = scene_render::material::load(&path) {
                if let Ok(rel) = path.strip_prefix(root) {
                    out.push((rel.to_string_lossy().replace('\\', "/"), pal));
                }
            }
        }
    }
}
