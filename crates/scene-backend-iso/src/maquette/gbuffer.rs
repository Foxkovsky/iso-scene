//! Extended G-buffer capture for custom post-processing filters.
//!
//! Rasterizes geometry with exact barycentric interpolation of object-local and
//! world coordinates, stable material/object/primitive IDs, normals, depth,
//! alpha coverage, direct sun shading and ambient occlusion. Unrequested
//! channels are neither allocated nor computed.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use rayon::prelude::*;
use scene_core::{
    CompiledObject, PartFrame, Primitive, SceneGraph, instance_object_id, rotate_xy, stable_id,
};
use scene_render::gbuffer::{
    ChannelMask, Gbuffer as OutputGbuffer, GbufferFilter, MaterialMeta, material_flags,
};
use scene_render::material::{Light, TextureKind};
use scene_render::{Image, MeshFace, Palette, Texture, TextureSpace};
use scene_syntax::Diagnostic;
use scene_syntax::ast::{Background, RenderKind};

use super::super::{Style, project_point};
use super::{
    AO_RADIUS, AO_STRENGTH, Aabb, BACKGROUND, Bvh, DECAL_BIAS, DecalSurface, EXPOSURE, MARGIN,
    MAX_GBUFFER_PIXELS, MAX_GBUFFER_SIDE, MAX_OUTPUT_PIXELS, MAX_OUTPUT_SIDE, MAX_SUPERSAMPLE,
    MaquetteOptions, SKY_ANGLE, SKY_BASE, SKY_FLOOR, SKY_TINT, SUN_STRENGTH, SUN_TINT, Solid,
    add_contact_shadow, ambient_occlusion_bvh, error, face_normal, linear_to_srgb, project_vertex,
    sample_decal, sky_visibility_bvh, srgb_to_linear, sun_visibility_bvh, unproject, world_bounds,
};

/// Fixed hemisphere rotation phase so AO/shadows never drift when an object
/// moves on screen.
const FIXED_HEMISPHERE_PHASE: f64 = 0.37;

/// Preloaded material palettes and decal images captured alongside a scene
/// snapshot so subsequent G-buffer/ID rasterization never touches the disk.
#[derive(Clone)]
pub struct FrozenAssets {
    palettes: BTreeMap<String, Palette>,
    decals: BTreeMap<PathBuf, Arc<Image>>,
}

impl FrozenAssets {
    /// Load palettes and decals required for geometry/ID G-buffer passes,
    /// stripping image textures that do not affect geometry or frame margins.
    ///
    /// # Errors
    ///
    /// Returns `E0601` if a referenced material TOML or decal PNG cannot be read.
    pub fn load_geometry(scene: &SceneGraph) -> Result<Self, Diagnostic> {
        let mut palettes = super::super::load_palettes(scene)?;
        for palette in palettes.values_mut() {
            if let Some(tex) = &mut palette.texture {
                tex.image = None;
            }
        }
        let mut decals = BTreeMap::new();
        super::super::preload_decals(scene, &mut decals)?;
        Ok(Self { palettes, decals })
    }

    /// Approximate heap memory held by the preloaded palettes and decal images.
    #[must_use]
    pub fn approx_bytes(&self) -> usize {
        let palette_bytes: usize = self
            .palettes
            .keys()
            .map(|k| k.len() + std::mem::size_of::<Palette>() + 64)
            .sum();
        let decal_bytes: usize = self
            .decals
            .iter()
            .map(|(p, img)| p.as_os_str().len() + img.rgba.len() + 64)
            .sum();
        palette_bytes + decal_bytes
    }
}

struct RichSurface {
    world_points: Vec<[f64; 3]>,
    local_points: Vec<[f64; 3]>,
    normal: [f64; 3],
    local_normal: [f64; 3],
    world_to_local: Option<PartFrame>,
    albedo: [u8; 3],
    palette: Palette,
    texture: Option<Texture>,
    occluder: Option<usize>,
    emissive: bool,
    glow: u8,
    decal: Option<DecalSurface>,
    material_id: u32,
    material_slot: u16,
    object_id: u32,
    primitive_id: u32,
}

struct PreparedRich {
    surfaces: Vec<RichSurface>,
    materials: Vec<MaterialMeta>,
    occluders: Vec<Aabb>,
    bvh: Option<Bvh>,
}

struct SubBuffer {
    width: usize,
    height: usize,
    depth: Vec<f64>,
    surface: Vec<u32>,
    local_pos: Vec<[f32; 3]>,
    world_pos: Vec<[f32; 3]>,
    decal_depth: Vec<f64>,
    decal_rgb: Vec<[f32; 3]>,
    decal_alpha: Vec<f32>,
}

impl SubBuffer {
    fn new(
        width: usize,
        height: usize,
        need_local: bool,
        need_world: bool,
        has_decals: bool,
    ) -> Self {
        let len = width * height;
        Self {
            width,
            height,
            depth: vec![f64::NEG_INFINITY; len],
            surface: vec![BACKGROUND; len],
            local_pos: if need_local {
                vec![[0.0; 3]; len]
            } else {
                Vec::new()
            },
            world_pos: if need_world {
                vec![[0.0; 3]; len]
            } else {
                Vec::new()
            },
            decal_depth: if has_decals {
                vec![f64::NEG_INFINITY; len]
            } else {
                Vec::new()
            },
            decal_rgb: if has_decals {
                vec![[0.0; 3]; len]
            } else {
                Vec::new()
            },
            decal_alpha: if has_decals {
                vec![0.0; len]
            } else {
                Vec::new()
            },
        }
    }
}

fn material_meta_for(name: &str, palette: &Palette, is_floor: bool) -> MaterialMeta {
    let mut flags = 0_u32;
    if palette.emission.is_some() {
        flags |= material_flags::EMISSIVE;
    }
    let lower = name.to_ascii_lowercase();
    if lower.contains("glass")
        || lower.contains("window")
        || lower.contains("skylight")
        || palette
            .texture
            .as_ref()
            .is_some_and(|t| t.kind == TextureKind::Glass)
    {
        flags |= material_flags::GLASS;
    }
    if lower.contains("wood")
        || lower.contains("oak")
        || lower.contains("pine")
        || lower.contains("walnut")
        || lower.contains("timber")
        || lower.contains("ply")
        || palette
            .texture
            .as_ref()
            .is_some_and(|t| t.kind == TextureKind::Wood)
    {
        flags |= material_flags::WOOD;
    }
    if lower.contains("fabric")
        || lower.contains("cloth")
        || lower.contains("canvas")
        || lower.contains("drape")
        || lower.contains("rug")
        || lower.contains("carpet")
        || lower.contains("leather")
        || lower.contains("linen")
        || palette
            .texture
            .as_ref()
            .is_some_and(|t| t.kind == TextureKind::Fabric)
    {
        flags |= material_flags::FABRIC;
    }
    if is_floor {
        flags |= material_flags::FLOOR;
    }
    if palette.texture.as_ref().is_some_and(|t| t.image.is_some()) {
        flags |= material_flags::IMAGE;
    }
    MaterialMeta {
        id: stable_id(name),
        base_rgb: palette.emission.unwrap_or(palette.top),
        outline_rgb: palette.line,
        roughness: palette.roughness as f32,
        metallic: palette.metallic as f32,
        specular: palette.specular as f32,
        outline_width: palette.outline_width as f32,
        flags,
    }
}

fn prepare_rich_with_assets(
    scene: &SceneGraph,
    palettes: &BTreeMap<String, Palette>,
    images: &BTreeMap<PathBuf, Arc<Image>>,
    style: Style,
    need_bvh: bool,
) -> Result<PreparedRich, Diagnostic> {
    // Assign stable per-instance object IDs in source placement order so scene
    // rotations (`rotate_z`) and position changes never swap or mutate IDs.
    let mut name_counts: BTreeMap<&str, u32> = BTreeMap::new();
    let instance_ids: Vec<u32> = scene
        .instances
        .iter()
        .map(|inst| {
            let entry = name_counts.entry(inst.object.name.as_str()).or_insert(0);
            let id = instance_object_id(&inst.object.name, *entry);
            *entry += 1;
            id
        })
        .collect();

    let mut materials: Vec<MaterialMeta> = Vec::new();
    let mut mat_slots: BTreeMap<(u32, bool), u16> = BTreeMap::new();
    let mut intern_material = |name: &str, palette: &Palette, is_floor: bool| -> (u32, u16) {
        let id = stable_id(name);
        if let Some(&slot) = mat_slots.get(&(id, is_floor)) {
            return (id, slot);
        }
        let slot = u16::try_from(materials.len() + 1).unwrap_or(u16::MAX);
        materials.push(material_meta_for(name, palette, is_floor));
        mat_slots.insert((id, is_floor), slot);
        (id, slot)
    };

    let loft_glass = style == Style::Loft;
    let mut surfaces = Vec::new();
    let mut occluders = Vec::new();
    let mut solids = Vec::new();

    for (orig_index, instance) in scene.ordered_instances() {
        let object_id = instance_ids[orig_index];
        for (part_index, part) in instance.object.parts.iter().enumerate() {
            let primitive_id = u32::try_from(part_index + 1).unwrap_or(u32::MAX);
            let world_to_local = Some(instance.world_to_local_frame(part.frame));
            if let Primitive::Decal {
                corners,
                path,
                glow,
                animation,
            } = &part.primitive
            {
                let image = images.get(path).cloned().ok_or_else(|| {
                    error(
                        "E0601",
                        format!("decal `{}` was not loaded", path.display()),
                    )
                })?;
                let (frame, frames) = super::super::decal_frame(scene, animation.as_deref());
                let u0 = if frames > 1 {
                    f64::from(frame) / f64::from(frames)
                } else {
                    0.0
                };
                let u1 = if frames > 1 {
                    f64::from(frame + 1) / f64::from(frames)
                } else {
                    1.0
                };
                let local_points: Vec<[f64; 3]> =
                    corners.iter().map(|p| part.frame.to_local(*p)).collect();
                let world_points: Vec<[f64; 3]> = corners
                    .iter()
                    .map(|point| instance.to_world(*point))
                    .collect();
                let normal = face_normal(&world_points);
                let local_normal = part.frame.to_local_normal(face_normal(corners));
                let default_pal = scene_render::builtin("white").unwrap_or(Palette {
                    top: [255, 255, 255],
                    right: [255, 255, 255],
                    left: [255, 255, 255],
                    line: [0, 0, 0],
                    texture: None,
                    emission: None,
                    glow: 0,
                    roughness: 0.5,
                    metallic: 0.0,
                    specular: 0.0,
                    outline_width: 0.0,
                    inner_outline_strength: 0.0,
                    edge_radius: 0.0,
                });
                surfaces.push(RichSurface {
                    world_points,
                    local_points,
                    normal,
                    local_normal,
                    world_to_local,
                    albedo: [255, 255, 255],
                    palette: default_pal,
                    texture: None,
                    occluder: None,
                    emissive: false,
                    glow: *glow,
                    decal: Some(DecalSurface {
                        image,
                        uv: [[u0, 0.0], [u1, 0.0], [u1, 1.0], [u0, 1.0]],
                    }),
                    material_id: stable_id("__decal__"),
                    material_slot: 0,
                    object_id,
                    primitive_id,
                });
                continue;
            }

            let mat_name = part.material.as_deref().unwrap_or("wood");
            let palette = super::super::palette_for(part.material.as_deref(), scene, palettes)?;
            let (material_id, material_slot) = intern_material(mat_name, &palette, false);

            let glass = loft_glass
                && (mat_name == "glass"
                    || palette
                        .texture
                        .as_ref()
                        .is_some_and(|texture| texture.kind == TextureKind::Glass));
            let occluder = if !need_bvh || glass {
                None
            } else {
                let index = occluders.len();
                occluders.push(world_bounds(instance, &part.primitive));
                solids.push(Solid::new(instance, &part.primitive, palette.edge_radius));
                Some(index)
            };
            let albedo = palette.emission.unwrap_or(palette.top);
            let emissive = palette.emission.is_some();
            let glow = palette.glow;
            for MeshFace {
                points,
                normal: mesh_normal,
                ..
            } in scene_render::mesh::surface_faces(&part.primitive, palette.edge_radius)
            {
                let local_points: Vec<[f64; 3]> =
                    points.iter().map(|p| part.frame.to_local(*p)).collect();
                let local_normal = part.frame.to_local_normal(mesh_normal);
                let world_points: Vec<[f64; 3]> = points
                    .into_iter()
                    .map(|point| instance.to_world(point))
                    .collect();
                let normal = face_normal(&world_points);
                surfaces.push(RichSurface {
                    world_points,
                    local_points,
                    normal,
                    local_normal,
                    world_to_local,
                    albedo,
                    palette: palette.clone(),
                    texture: palette.texture.clone(),
                    occluder,
                    emissive,
                    glow,
                    decal: None,
                    material_id,
                    material_slot,
                    object_id,
                    primitive_id,
                });
            }
        }
    }

    if let Some(name) = &scene.floor {
        let palette: Palette = super::super::palette_for(Some(name), scene, palettes)?;
        let (width, depth) = super::super::floor_extent(scene)
            .ok_or_else(|| error("E0604", "the scene floor has no extent".to_owned()))?;
        let (material_id, material_slot) = intern_material(name, &palette, true);
        let occluder = if need_bvh {
            let index = occluders.len();
            occluders.push(Aabb {
                min: [-1.0, -1.0, -0.5],
                max: [width + 1.0, depth + 1.0, 0.0],
            });
            solids.push(None);
            Some(index)
        } else {
            None
        };
        let quad = vec![
            [0.0, 0.0, 0.0],
            [width, 0.0, 0.0],
            [width, depth, 0.0],
            [0.0, depth, 0.0],
        ];
        surfaces.push(RichSurface {
            world_points: quad.clone(),
            local_points: quad,
            normal: [0.0, 0.0, 1.0],
            local_normal: [0.0, 0.0, 1.0],
            world_to_local: None,
            albedo: palette.emission.unwrap_or(palette.top),
            palette: palette.clone(),
            texture: palette.texture.clone(),
            occluder,
            emissive: palette.emission.is_some(),
            glow: palette.glow,
            decal: None,
            material_id,
            material_slot,
            object_id: stable_id("__floor__"),
            primitive_id: 1,
        });
    }

    let bvh = if need_bvh {
        let mut tree = Bvh::build(&occluders);
        tree.solids = solids;
        Some(tree)
    } else {
        None
    };

    Ok(PreparedRich {
        surfaces,
        materials,
        occluders,
        bvh,
    })
}

fn frame_of_rich(
    scene: &SceneGraph,
    surfaces: &[RichSurface],
    margin: f64,
) -> Result<(usize, usize, [f64; 2]), Diagnostic> {
    let scale = f64::from(scene.scale);
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for surface in surfaces {
        for point in &surface.world_points {
            let projected = project_point(*point, scale);
            min_x = min_x.min(projected[0]);
            min_y = min_y.min(projected[1]);
            max_x = max_x.max(projected[0]);
            max_y = max_y.max(projected[1]);
        }
    }
    if let Some(canvas) = scene.canvas {
        for corner in super::super::box_corners([0.0, 0.0, 0.0], canvas) {
            let projected = project_point(corner, scale);
            min_x = min_x.min(projected[0]);
            min_y = min_y.min(projected[1]);
            max_x = max_x.max(projected[0]);
            max_y = max_y.max(projected[1]);
        }
    }
    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        min_x = 0.0;
        min_y = 0.0;
        max_x = 0.0;
        max_y = 0.0;
    }
    let left = (min_x.floor() - margin) as isize;
    let top = (min_y.floor() - margin) as isize;
    let right = (max_x.ceil() + margin) as isize;
    let bottom = (max_y.ceil() + margin) as isize;
    let width = usize::try_from(right - left + 1).unwrap_or(0);
    let height = usize::try_from(bottom - top + 1).unwrap_or(0);
    if width == 0
        || height == 0
        || width > MAX_OUTPUT_SIDE
        || height > MAX_OUTPUT_SIDE
        || width.saturating_mul(height) > MAX_OUTPUT_PIXELS
    {
        return Err(error(
            "E0602",
            format!("output image {width}x{height} exceeds the limit"),
        ));
    }
    Ok((width, height, [left as f64, top as f64]))
}

fn rasterize_rich(
    prepared: &PreparedRich,
    sub: &mut SubBuffer,
    scale: f64,
    origin: [f64; 2],
    need_local: bool,
    need_world: bool,
) {
    for (index, surface) in prepared.surfaces.iter().enumerate() {
        if surface.decal.is_some() {
            continue;
        }
        if surface.normal[0] + surface.normal[1] + surface.normal[2] <= 1e-9 {
            continue;
        }
        let projected: Vec<[f64; 3]> = surface
            .world_points
            .iter()
            .map(|point| project_vertex(*point, scale, origin))
            .collect();
        for tri in 1..projected.len().saturating_sub(1) {
            raster_triangle_rich(
                sub,
                &projected,
                &surface.local_points,
                &surface.world_points,
                [0, tri, tri + 1],
                index as u32,
                need_local,
                need_world,
            );
        }
    }

    for (index, surface) in prepared.surfaces.iter().enumerate() {
        let Some(decal) = &surface.decal else {
            continue;
        };
        let projected: Vec<[f64; 3]> = surface
            .world_points
            .iter()
            .map(|point| project_vertex(*point, scale, origin))
            .collect();
        for tri in 1..projected.len().saturating_sub(1) {
            raster_decal_rich(
                sub,
                &projected,
                &surface.local_points,
                &surface.world_points,
                [0, tri, tri + 1],
                decal,
                index as u32,
                need_local,
                need_world,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn raster_triangle_rich(
    sub: &mut SubBuffer,
    points: &[[f64; 3]],
    local_points: &[[f64; 3]],
    world_points: &[[f64; 3]],
    indices: [usize; 3],
    surface: u32,
    need_local: bool,
    need_world: bool,
) {
    let a = points[indices[0]];
    let b = points[indices[1]];
    let c = points[indices[2]];
    let denominator = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
    if denominator.abs() < 1e-12 {
        return;
    }
    let min_x = a[0].min(b[0]).min(c[0]).floor().max(0.0) as usize;
    let max_x = a[0]
        .max(b[0])
        .max(c[0])
        .ceil()
        .min(sub.width.saturating_sub(1) as f64) as usize;
    let min_y = a[1].min(b[1]).min(c[1]).floor().max(0.0) as usize;
    let max_y = a[1]
        .max(b[1])
        .max(c[1])
        .ceil()
        .min(sub.height.saturating_sub(1) as f64) as usize;
    if min_x > max_x || min_y > max_y {
        return;
    }
    let la = local_points[indices[0]];
    let lb = local_points[indices[1]];
    let lc = local_points[indices[2]];
    let wa = world_points[indices[0]];
    let wb = world_points[indices[1]];
    let wc = world_points[indices[2]];
    for y in min_y..=max_y {
        let py = y as f64 + 0.5;
        let row = y * sub.width;
        for x in min_x..=max_x {
            let px = x as f64 + 0.5;
            let u = ((b[1] - c[1]) * (px - c[0]) + (c[0] - b[0]) * (py - c[1])) / denominator;
            let v = ((c[1] - a[1]) * (px - c[0]) + (a[0] - c[0]) * (py - c[1])) / denominator;
            let w = 1.0 - u - v;
            if u < -1e-9 || v < -1e-9 || w < -1e-9 {
                continue;
            }
            let depth = u * a[2] + v * b[2] + w * c[2];
            let at = row + x;
            if depth > sub.depth[at] + 1e-9 {
                sub.depth[at] = depth;
                sub.surface[at] = surface;
                if need_local {
                    sub.local_pos[at] = [
                        (u * la[0] + v * lb[0] + w * lc[0]) as f32,
                        (u * la[1] + v * lb[1] + w * lc[1]) as f32,
                        (u * la[2] + v * lb[2] + w * lc[2]) as f32,
                    ];
                }
                if need_world {
                    sub.world_pos[at] = [
                        (u * wa[0] + v * wb[0] + w * wc[0]) as f32,
                        (u * wa[1] + v * wb[1] + w * wc[1]) as f32,
                        (u * wa[2] + v * wb[2] + w * wc[2]) as f32,
                    ];
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn raster_decal_rich(
    sub: &mut SubBuffer,
    points: &[[f64; 3]],
    local_points: &[[f64; 3]],
    world_points: &[[f64; 3]],
    indices: [usize; 3],
    decal: &DecalSurface,
    surface: u32,
    need_local: bool,
    need_world: bool,
) {
    let a = points[indices[0]];
    let b = points[indices[1]];
    let c = points[indices[2]];
    let denominator = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
    if denominator.abs() < 1e-12 {
        return;
    }
    let min_x = a[0].min(b[0]).min(c[0]).floor().max(0.0) as usize;
    let max_x = a[0]
        .max(b[0])
        .max(c[0])
        .ceil()
        .min(sub.width.saturating_sub(1) as f64) as usize;
    let min_y = a[1].min(b[1]).min(c[1]).floor().max(0.0) as usize;
    let max_y = a[1]
        .max(b[1])
        .max(c[1])
        .ceil()
        .min(sub.height.saturating_sub(1) as f64) as usize;
    if min_x > max_x || min_y > max_y {
        return;
    }
    let uv0 = decal.uv[indices[0]];
    let uv1 = decal.uv[indices[1]];
    let uv2 = decal.uv[indices[2]];
    let la = local_points[indices[0]];
    let lb = local_points[indices[1]];
    let lc = local_points[indices[2]];
    let wa = world_points[indices[0]];
    let wb = world_points[indices[1]];
    let wc = world_points[indices[2]];
    for y in min_y..=max_y {
        let py = y as f64 + 0.5;
        let row = y * sub.width;
        for x in min_x..=max_x {
            let px = x as f64 + 0.5;
            let u = ((b[1] - c[1]) * (px - c[0]) + (c[0] - b[0]) * (py - c[1])) / denominator;
            let v = ((c[1] - a[1]) * (px - c[0]) + (a[0] - c[0]) * (py - c[1])) / denominator;
            let w = 1.0 - u - v;
            if u < -1e-9 || v < -1e-9 || w < -1e-9 {
                continue;
            }
            let depth = u * a[2] + v * b[2] + w * c[2] + DECAL_BIAS;
            let at = row + x;
            if depth <= sub.depth[at] || depth <= sub.decal_depth[at] {
                continue;
            }
            let uv = [
                u * uv0[0] + v * uv1[0] + w * uv2[0],
                u * uv0[1] + v * uv1[1] + w * uv2[1],
            ];
            let (color, alpha) = sample_decal(&decal.image, uv);
            if alpha <= 0.0 {
                continue;
            }
            sub.decal_depth[at] = depth;
            sub.decal_rgb[at] = color;
            sub.decal_alpha[at] = alpha;
            if sub.surface[at] == BACKGROUND {
                sub.depth[at] = depth;
                sub.surface[at] = surface;
                if need_local {
                    sub.local_pos[at] = [
                        (u * la[0] + v * lb[0] + w * lc[0]) as f32,
                        (u * la[1] + v * lb[1] + w * lc[1]) as f32,
                        (u * la[2] + v * lb[2] + w * lc[2]) as f32,
                    ];
                }
                if need_world {
                    sub.world_pos[at] = [
                        (u * wa[0] + v * wb[0] + w * wc[0]) as f32,
                        (u * wa[1] + v * wb[1] + w * wc[1]) as f32,
                        (u * wa[2] + v * wb[2] + w * wc[2]) as f32,
                    ];
                }
            }
        }
    }
}

struct ShadeResult {
    albedo: [u8; 3],
    lit_linear: [f32; 3],
    shade: f32,
    ao: f32,
    alpha: f32,
}

#[allow(clippy::too_many_arguments)]
fn shade_subpixel(
    prepared: &PreparedRich,
    sub: &SubBuffer,
    at: usize,
    scale: f64,
    origin: [f64; 2],
    light: Light,
    sun: [f64; 3],
    shadow_strength: f64,
    style: Style,
    need_lit: bool,
    need_ao: bool,
    need_shade: bool,
) -> Option<ShadeResult> {
    let sid = sub.surface[at];
    if sid == BACKGROUND {
        return None;
    }
    let surface = &prepared.surfaces[sid as usize];
    // Always reconstruct world and local sample coordinates in f64 from the
    // subpixel depth buffer (matching `maquette.rs`), never from the optional
    // f32 `sub.world_pos` / `sub.local_pos` output channels, so material
    // sampling and shading stay identical across every `ChannelMask`.
    let world = unproject(
        (at % sub.width) as f64 + 0.5,
        (at / sub.width) as f64 + 0.5,
        sub.depth[at],
        scale,
        origin,
    );
    let mut albedo = surface.albedo;
    let local_point = if surface
        .texture
        .as_ref()
        .is_some_and(|t| t.space == TextureSpace::Local)
    {
        surface.world_to_local.map(|frame| frame.to_local(world))
    } else {
        None
    };
    if let Some(texture) = &surface.texture {
        albedo = scene_render::eval_texture_albedo(
            texture,
            albedo,
            world,
            surface.normal,
            local_point,
            Some(surface.local_normal),
        );
    }
    let decal_alpha = if sub.decal_alpha.is_empty() {
        0.0
    } else {
        sub.decal_alpha[at]
    };
    let pixel_alpha = if surface.decal.is_some() {
        decal_alpha
    } else {
        1.0
    };
    let mut linear = srgb_to_linear(albedo);
    if decal_alpha > 0.0 {
        let decal = sub.decal_rgb[at];
        if surface.decal.is_some() {
            for ch in 0..3 {
                linear[ch] = f64::from(decal[ch]);
                albedo[ch] = linear_to_srgb(decal[ch]);
            }
        } else {
            for ch in 0..3 {
                linear[ch] = linear[ch] * (1.0 - f64::from(decal_alpha))
                    + f64::from(decal[ch]) * f64::from(decal_alpha);
                albedo[ch] = linear_to_srgb(linear[ch] as f32);
            }
        }
    }
    if surface.emissive {
        return Some(ShadeResult {
            albedo,
            lit_linear: [linear[0] as f32, linear[1] as f32, linear[2] as f32],
            shade: 1.0,
            ao: 1.0,
            alpha: pixel_alpha,
        });
    }

    let normal = surface.normal;
    let ndl = (normal[0] * sun[0] + normal[1] * sun[1] + normal[2] * sun[2]).max(0.0);

    let use_raytraced = style != Style::Pixel || need_ao || need_shade;
    let (ao, sunlight) = if use_raytraced && (need_lit || need_ao || need_shade) {
        let offset = [
            world[0] + normal[0] * 0.02,
            world[1] + normal[1] * 0.02,
            world[2] + normal[2] * 0.02,
        ];
        let ao_val = if need_ao || (need_lit && style != Style::Pixel) {
            if let Some(bvh) = &prepared.bvh {
                let contact = ambient_occlusion_bvh(
                    bvh,
                    &prepared.occluders,
                    offset,
                    normal,
                    FIXED_HEMISPHERE_PHASE,
                    surface.occluder,
                    AO_RADIUS,
                    AO_STRENGTH,
                );
                let sky_vis = sky_visibility_bvh(
                    bvh,
                    &prepared.occluders,
                    offset,
                    normal,
                    FIXED_HEMISPHERE_PHASE,
                    surface.occluder,
                );
                let sky_factor = SKY_FLOOR + (1.0 - SKY_FLOOR) * sky_vis;
                contact * sky_factor
            } else {
                1.0
            }
        } else {
            1.0
        };
        let sun_vis = if (need_shade || (need_lit && style != Style::Pixel))
            && ndl > 0.0
            && shadow_strength > 0.0
        {
            if let Some(bvh) = &prepared.bvh {
                let visible = sun_visibility_bvh(
                    bvh,
                    &prepared.occluders,
                    offset,
                    sun,
                    FIXED_HEMISPHERE_PHASE,
                    surface.occluder,
                );
                (1.0 - (1.0 - visible) * shadow_strength).max(0.0)
            } else {
                1.0
            }
        } else {
            1.0
        };
        (ao_val, sun_vis)
    } else {
        (1.0, 1.0)
    };

    let lit_linear = if !need_lit {
        [0.0; 3]
    } else if style == Style::Pixel {
        let base_tone = if surface.texture.as_ref().is_some_and(|t| t.image.is_some())
            || surface.decal.is_some()
        {
            scene_render::material::apply_light(albedo, normal, &surface.palette, light)
        } else {
            let flat = super::super::iso_color(&normal, &surface.palette, light);
            match &surface.texture {
                Some(texture) if texture.image.is_none() => scene_render::eval_texture_albedo(
                    texture,
                    flat,
                    world,
                    surface.normal,
                    local_point,
                    Some(surface.local_normal),
                ),
                _ => flat,
            }
        };
        let lin = srgb_to_linear(base_tone);
        [lin[0] as f32, lin[1] as f32, lin[2] as f32]
    } else {
        let sky = SKY_BASE + SKY_ANGLE * (0.5 + 0.5 * normal[2]);
        let mut lit = [0.0_f32; 3];
        for ch in 0..3 {
            let l = SKY_TINT[ch] * sky * ao + SUN_TINT[ch] * SUN_STRENGTH * ndl * sunlight;
            lit[ch] = (linear[ch] * l * EXPOSURE).clamp(0.0, 1.0) as f32;
        }
        lit
    };

    Some(ShadeResult {
        albedo,
        lit_linear,
        shade: (ndl * sunlight).clamp(0.0, 1.0) as f32,
        ao: ao.clamp(0.0, 1.0) as f32,
        alpha: pixel_alpha,
    })
}

struct ResolvedPixel {
    albedo: [u8; 3],
    lit: [u8; 3],
    normal: [f32; 3],
    depth: f32,
    local_pos: [f32; 3],
    world_pos: [f32; 3],
    material_id: u32,
    material_slot: u16,
    object_id: u32,
    primitive_id: u32,
    alpha: u8,
    shade: f32,
    ao: f32,
}

/// Capture an extended G-buffer for `scene`, populating only the channels in
/// `channels`. Returns the G-buffer and the scene's pixel origin.
///
/// # Errors
///
/// Returns `E0604` for a non-iso scene, `E0606` for invalid supersampling and
/// `E0602` when dimensions exceed limits.
pub fn render_gbuffer(
    scene: &SceneGraph,
    style: Style,
    options: MaquetteOptions,
    channels: ChannelMask,
) -> Result<(OutputGbuffer, [f64; 2]), Diagnostic> {
    if scene.render != RenderKind::Iso {
        return Err(error(
            "E0604",
            format!(
                "G-buffer filters require `render iso`, got {:?}",
                scene.render
            ),
        ));
    }
    let palettes = super::super::load_palettes(scene)?;
    let mut decals = BTreeMap::new();
    super::super::preload_decals(scene, &mut decals)?;
    render_gbuffer_inner(scene, &palettes, &decals, style, options, channels)
}

/// Capture a G-buffer using preloaded [`FrozenAssets`] without touching the
/// filesystem.
///
/// # Errors
///
/// Returns `E0604` for a non-iso scene, `E0606` for invalid supersampling and
/// `E0602` when dimensions exceed limits.
pub fn render_gbuffer_with_assets(
    scene: &SceneGraph,
    assets: &FrozenAssets,
    style: Style,
    options: MaquetteOptions,
    channels: ChannelMask,
) -> Result<(OutputGbuffer, [f64; 2]), Diagnostic> {
    render_gbuffer_inner(
        scene,
        &assets.palettes,
        &assets.decals,
        style,
        options,
        channels,
    )
}

fn render_gbuffer_inner(
    scene: &SceneGraph,
    palettes: &BTreeMap<String, Palette>,
    decals: &BTreeMap<PathBuf, Arc<Image>>,
    style: Style,
    options: MaquetteOptions,
    channels: ChannelMask,
) -> Result<(OutputGbuffer, [f64; 2]), Diagnostic> {
    if scene.render != RenderKind::Iso {
        return Err(error(
            "E0604",
            format!(
                "G-buffer filters require `render iso`, got {:?}",
                scene.render
            ),
        ));
    }
    let ss = if style == Style::Pixel {
        1_usize
    } else {
        if options.supersample == 0 || options.supersample > MAX_SUPERSAMPLE {
            return Err(error(
                "E0606",
                format!("supersample must be in 1..={MAX_SUPERSAMPLE}"),
            ));
        }
        options.supersample as usize
    };

    let need_lit = channels.contains(ChannelMask::LIT);
    let need_ao = channels.contains(ChannelMask::AO);
    let need_shade = channels.contains(ChannelMask::SHADE);
    let need_local = channels.contains(ChannelMask::LOCAL_POS);
    let need_world = channels.contains(ChannelMask::WORLD_POS);
    let need_bvh = need_ao || need_shade || (need_lit && style != Style::Pixel);

    let prepared = prepare_rich_with_assets(scene, palettes, decals, style, need_bvh)?;
    let glow_margin = if style == Style::Pixel && prepared.surfaces.iter().any(|s| s.glow > 0) {
        scene.halo.radius.max(0.0)
    } else {
        0.0
    };
    let (base_width, base_height, base_origin) =
        frame_of_rich(scene, &prepared.surfaces, MARGIN + glow_margin)?;
    let sub_width = base_width
        .checked_mul(ss)
        .ok_or_else(|| error("E0602", "supersampled image is too large"))?;
    let sub_height = base_height
        .checked_mul(ss)
        .ok_or_else(|| error("E0602", "supersampled image is too large"))?;
    if sub_width > MAX_GBUFFER_SIDE
        || sub_height > MAX_GBUFFER_SIDE
        || sub_width.saturating_mul(sub_height) > MAX_GBUFFER_PIXELS
    {
        return Err(error(
            "E0602",
            format!(
                "supersampled image {sub_width}x{sub_height} exceeds the G-buffer limit; \
                 lower `--supersample` or the scene scale"
            ),
        ));
    }

    let sub_scale = f64::from(scene.scale) * ss as f64;
    let sub_origin = [base_origin[0] * ss as f64, base_origin[1] * ss as f64];
    let has_decals = prepared.surfaces.iter().any(|s| s.decal.is_some());
    let mut sub = SubBuffer::new(sub_width, sub_height, need_local, need_world, has_decals);
    rasterize_rich(
        &prepared, &mut sub, sub_scale, sub_origin, need_local, need_world,
    );

    let light = Light {
        sun: scene.sun,
        ambient: scene.ambient,
    };
    let sun = light.sun_direction();
    let shadow_strength = scene.shadow.strength;
    let background = match scene.background {
        Background::Transparent => [0, 0, 0, 0],
        Background::Color([r, g, b]) => [r, g, b, 255],
    };

    let count = base_width * base_height;
    let need_albedo = channels.contains(ChannelMask::ALBEDO);
    let need_normal = channels.contains(ChannelMask::NORMAL);
    let need_depth = channels.contains(ChannelMask::DEPTH);
    let need_mat = channels.contains(ChannelMask::MATERIAL_ID);
    let need_obj = channels.contains(ChannelMask::OBJECT_ID);
    let need_prim = channels.contains(ChannelMask::PRIMITIVE_ID);
    let need_alpha = channels.contains(ChannelMask::ALPHA);
    let need_any_shade = need_albedo || need_lit || need_ao || need_shade;

    let resolve_one = |pixel_index: usize| -> ResolvedPixel {
        let px = pixel_index % base_width;
        let py = pixel_index / base_width;

        // Collect all covered subpixels inside this pixel cell (at most 16 for ss=4).
        let mut hits: [(usize, u32, f64); 16] = [(0, BACKGROUND, f64::NEG_INFINITY); 16];
        let mut hit_count = 0_usize;
        for sy in 0..ss {
            let row = (py * ss + sy) * sub_width + px * ss;
            for sx in 0..ss {
                let at = row + sx;
                let sid = sub.surface[at];
                if sid != BACKGROUND {
                    hits[hit_count] = (at, sid, sub.depth[at]);
                    hit_count += 1;
                }
            }
        }

        if hit_count == 0 {
            return ResolvedPixel {
                albedo: [0; 3],
                lit: [0; 3],
                normal: [0.0; 3],
                depth: f32::NEG_INFINITY,
                local_pos: [0.0; 3],
                world_pos: [0.0; 3],
                material_id: 0,
                material_slot: 0,
                object_id: 0,
                primitive_id: 0,
                alpha: 0,
                shade: 0.0,
                ao: 0.0,
            };
        }

        // Pick winning surface: highest subpixel vote count inside this pixel,
        // breaking ties by largest (nearest-to-camera) depth. Fully rotation-invariant.
        let mut best_sid = hits[0].1;
        let mut best_votes = 0_usize;
        let mut best_max_depth = f64::NEG_INFINITY;
        for &(_, sid, _) in &hits[..hit_count] {
            let mut votes = 0_usize;
            let mut max_d = f64::NEG_INFINITY;
            for &(_, other_sid, depth) in &hits[..hit_count] {
                if other_sid == sid {
                    votes += 1;
                    if depth > max_d {
                        max_d = depth;
                    }
                }
            }
            if votes > best_votes || (votes == best_votes && max_d > best_max_depth) {
                best_votes = votes;
                best_max_depth = max_d;
                best_sid = sid;
            }
        }

        // Average geometric coordinates strictly across subpixels on the winning
        // surface, so face interiors land on the exact symmetric pixel center and
        // edges never average coordinates across disjoint depths.
        let mut local_sum = [0.0_f64; 3];
        let mut world_sum = [0.0_f64; 3];
        let mut depth_sum = 0.0_f64;
        let mut win_count = 0.0_f64;
        let mut win_first_at = hits[0].0;
        let mut found_first = false;
        for &(at, sid, d) in &hits[..hit_count] {
            if sid == best_sid {
                if !found_first {
                    win_first_at = at;
                    found_first = true;
                }
                depth_sum += d;
                if need_local {
                    for (sum, component) in local_sum.iter_mut().zip(sub.local_pos[at]) {
                        *sum += f64::from(component);
                    }
                }
                if need_world {
                    for (sum, component) in world_sum.iter_mut().zip(sub.world_pos[at]) {
                        *sum += f64::from(component);
                    }
                }
                win_count += 1.0;
            }
        }

        let inv_win = 1.0 / win_count.max(1.0);
        let depth = (depth_sum * inv_win) as f32;
        let local_pos = if need_local {
            [
                (local_sum[0] * inv_win) as f32,
                (local_sum[1] * inv_win) as f32,
                (local_sum[2] * inv_win) as f32,
            ]
        } else {
            [0.0; 3]
        };
        let world_pos = if need_world {
            [
                (world_sum[0] * inv_win) as f32,
                (world_sum[1] * inv_win) as f32,
                (world_sum[2] * inv_win) as f32,
            ]
        } else {
            [0.0; 3]
        };

        let surface = &prepared.surfaces[best_sid as usize];
        let normal = if need_normal {
            [
                surface.normal[0] as f32,
                surface.normal[1] as f32,
                surface.normal[2] as f32,
            ]
        } else {
            [0.0; 3]
        };

        let mut lit_sum = [0.0_f64; 3];
        let mut alpha_sum = 0.0_f64;
        let mut shade_sum = 0.0_f64;
        let mut ao_sum = 0.0_f64;
        let mut shade_count = 0.0_f64;
        let mut albedo = surface.albedo;

        if need_any_shade {
            for &(at, sid, _) in &hits[..hit_count] {
                if let Some(res) = shade_subpixel(
                    &prepared,
                    &sub,
                    at,
                    sub_scale,
                    sub_origin,
                    light,
                    sun,
                    shadow_strength,
                    style,
                    need_lit,
                    need_ao,
                    need_shade,
                ) {
                    let a = f64::from(res.alpha);
                    alpha_sum += a;
                    if need_lit {
                        for (sum, component) in lit_sum.iter_mut().zip(res.lit_linear) {
                            *sum += f64::from(component) * a;
                        }
                    }
                    if sid == best_sid {
                        if at == win_first_at {
                            albedo = res.albedo;
                        }
                        shade_sum += f64::from(res.shade);
                        ao_sum += f64::from(res.ao);
                        shade_count += 1.0;
                    }
                }
            }
        } else {
            for &(at, sid, _) in &hits[..hit_count] {
                let s = &prepared.surfaces[sid as usize];
                alpha_sum += if s.decal.is_some() {
                    f64::from(sub.decal_alpha[at])
                } else {
                    1.0
                };
            }
        }

        let total_samples = (ss * ss) as f64;
        let coverage = (alpha_sum / total_samples).clamp(0.0, 1.0);
        let alpha = (coverage * 255.0).round().clamp(0.0, 255.0) as u8;
        let lit = if need_lit && alpha_sum > 1e-6 {
            let inv = 1.0 / alpha_sum;
            [
                linear_to_srgb((lit_sum[0] * inv) as f32),
                linear_to_srgb((lit_sum[1] * inv) as f32),
                linear_to_srgb((lit_sum[2] * inv) as f32),
            ]
        } else {
            [0; 3]
        };
        let inv_s = 1.0 / shade_count.max(1.0);
        let shade = if need_shade {
            (shade_sum * inv_s) as f32
        } else {
            0.0
        };
        let ao = if need_ao {
            (ao_sum * inv_s) as f32
        } else {
            0.0
        };

        ResolvedPixel {
            albedo,
            lit,
            normal,
            depth,
            local_pos,
            world_pos,
            material_id: surface.material_id,
            material_slot: surface.material_slot,
            object_id: surface.object_id,
            primitive_id: surface.primitive_id,
            alpha,
            shade,
            ao,
        }
    };

    let resolved: Vec<ResolvedPixel> = if count >= 16_384 {
        (0..count).into_par_iter().map(resolve_one).collect()
    } else {
        (0..count).map(resolve_one).collect()
    };

    let mut out = OutputGbuffer::allocate(
        base_width as u32,
        base_height as u32,
        channels,
        scene.scale as f32,
        [sun[0] as f32, sun[1] as f32, sun[2] as f32],
        background,
    );
    out.materials = prepared.materials;

    for (i, px) in resolved.iter().enumerate() {
        if need_albedo {
            out.albedo[i * 3..i * 3 + 3].copy_from_slice(&px.albedo);
        }
        if need_lit {
            out.lit[i * 3..i * 3 + 3].copy_from_slice(&px.lit);
        }
        if need_normal {
            out.normal[i * 3..i * 3 + 3].copy_from_slice(&px.normal);
        }
        if need_depth {
            out.depth[i] = px.depth;
        }
        if need_local {
            out.local_pos[i * 3..i * 3 + 3].copy_from_slice(&px.local_pos);
        }
        if need_world {
            out.world_pos[i * 3..i * 3 + 3].copy_from_slice(&px.world_pos);
        }
        if need_mat {
            out.material_id[i] = px.material_id;
            out.material_slot[i] = px.material_slot;
        }
        if need_obj {
            out.object_id[i] = px.object_id;
        }
        if need_prim {
            out.primitive_id[i] = px.primitive_id;
        }
        if need_alpha {
            out.alpha[i] = px.alpha;
        }
        if need_shade {
            out.shade[i] = px.shade;
        }
        if need_ao {
            out.ao[i] = px.ao;
        }
    }

    Ok((out, base_origin))
}

/// Capture a G-buffer suitable for post-processing filters.
///
/// For post-lighting image filters that read `LIT` (and optional geometry
/// channels like `LOCAL_POS`) without requesting raw `ALBEDO`, `AO` or `SHADE`
/// (such as `console.blood` and `palette.blood`), populates `LIT` and `ALPHA`
/// directly from the exact unfiltered style renderer (`pixel`, `maquette`,
/// `pixel-art`, `loft`) paired with a fast geometry-only pass. This guarantees
/// zero discontinuity near `mix = 0` and preserves each style's native look.
///
/// # Errors
///
/// Returns G-buffer or style rasterization diagnostics.
pub fn render_filter_base_gbuffer(
    scene: &SceneGraph,
    style: Style,
    options: MaquetteOptions,
    channels: ChannelMask,
) -> Result<(OutputGbuffer, [f64; 2]), Diagnostic> {
    let post_lit_only = channels.contains(ChannelMask::LIT)
        && !channels.contains(ChannelMask::ALBEDO)
        && !channels.contains(ChannelMask::AO)
        && !channels.contains(ChannelMask::SHADE);
    if !post_lit_only {
        return render_gbuffer(scene, style, options, channels);
    }

    // Render the exact transparent base for this style so `gb.lit` matches the
    // unfiltered renderer pixel-for-pixel before `finish_image` composites background.
    let mut transparent_scene = scene.clone();
    transparent_scene.background = Background::Transparent;
    let (base, base_origin) =
        super::super::render_style_with_origin(&transparent_scene, style, options)?;

    let geom_mask = channels.without(ChannelMask::LIT).union(ChannelMask::ALPHA);
    let (mut gb, _) = render_gbuffer(scene, style, options, geom_mask)?;
    if gb.width != base.width || gb.height != base.height {
        return render_gbuffer(scene, style, options, channels);
    }

    let count = gb.pixel_count();
    let orig_alpha = gb.alpha.clone();
    gb.lit = vec![0_u8; count * 3];
    gb.channels = gb.channels.union(ChannelMask::LIT);
    for i in 0..count {
        let b = i * 4;
        gb.lit[i * 3] = base.rgba[b];
        gb.lit[i * 3 + 1] = base.rgba[b + 1];
        gb.lit[i * 3 + 2] = base.rgba[b + 2];
        gb.alpha[i] = base.rgba[b + 3];
    }

    // Dilate geometry channels 1px onto exterior ink/halo pixels that exist in
    // `base` (e.g. pixel-art/loft outlines) but were empty in geometry coverage.
    let w = gb.width as usize;
    let h = gb.height as usize;
    let has_local = gb.local_pos.len() == count * 3;
    let has_world = gb.world_pos.len() == count * 3;
    let has_normal = gb.normal.len() == count * 3;
    let has_depth = gb.depth.len() == count;
    let has_mat = gb.material_id.len() == count;
    let has_obj = gb.object_id.len() == count;
    let has_prim = gb.primitive_id.len() == count;
    if has_local || has_world || has_normal || has_depth || has_mat || has_obj || has_prim {
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                if gb.alpha[i] == 0 || orig_alpha[i] > 0 {
                    continue;
                }
                let mut donor = None;
                for (dx, dy) in [(-1_isize, 0), (1, 0), (0, -1), (0, 1)] {
                    let (Some(nx), Some(ny)) = (x.checked_add_signed(dx), y.checked_add_signed(dy))
                    else {
                        continue;
                    };
                    if nx < w && ny < h {
                        let ni = ny * w + nx;
                        if orig_alpha[ni] > 0 {
                            donor = Some(ni);
                            break;
                        }
                    }
                }
                if let Some(ni) = donor {
                    if has_local {
                        let src = [
                            gb.local_pos[ni * 3],
                            gb.local_pos[ni * 3 + 1],
                            gb.local_pos[ni * 3 + 2],
                        ];
                        gb.local_pos[i * 3..i * 3 + 3].copy_from_slice(&src);
                    }
                    if has_world {
                        let src = [
                            gb.world_pos[ni * 3],
                            gb.world_pos[ni * 3 + 1],
                            gb.world_pos[ni * 3 + 2],
                        ];
                        gb.world_pos[i * 3..i * 3 + 3].copy_from_slice(&src);
                    }
                    if has_normal {
                        let src = [
                            gb.normal[ni * 3],
                            gb.normal[ni * 3 + 1],
                            gb.normal[ni * 3 + 2],
                        ];
                        gb.normal[i * 3..i * 3 + 3].copy_from_slice(&src);
                    }
                    if has_depth {
                        gb.depth[i] = gb.depth[ni];
                    }
                    if has_mat {
                        gb.material_id[i] = gb.material_id[ni];
                        gb.material_slot[i] = gb.material_slot[ni];
                    }
                    if has_obj {
                        gb.object_id[i] = gb.object_id[ni];
                    }
                    if has_prim {
                        gb.primitive_id[i] = gb.primitive_id[ni];
                    }
                }
            }
        }
    }

    Ok((gb, base_origin))
}

/// Render a scene through a custom G-buffer filter (or filter chain).
///
/// # Errors
///
/// Returns G-buffer rasterization or filter execution diagnostics.
pub fn render_filtered(
    scene: &SceneGraph,
    style: Style,
    options: MaquetteOptions,
    filter: &dyn GbufferFilter,
) -> Result<(Image, [f64; 2]), Diagnostic> {
    let channels = filter.required_channels().union(ChannelMask::ALPHA);
    let (gb, origin) = render_filter_base_gbuffer(scene, style, options, channels)?;
    let filtered = filter
        .apply(&gb)
        .map_err(|message| error("E0607", message))?;
    Ok((gb.finish_image(filtered), origin))
}

/// Render a transparent filtered base image and aligned camera-space normal map
/// for interactive HTML previews.
///
/// # Errors
///
/// Returns G-buffer rasterization or filter execution diagnostics.
pub fn render_filtered_layers(
    scene: &SceneGraph,
    style: Style,
    options: MaquetteOptions,
    filter: &dyn GbufferFilter,
) -> Result<(Image, Image), Diagnostic> {
    let channels = filter
        .required_channels()
        .union(ChannelMask::ALPHA)
        .union(ChannelMask::NORMAL);
    let (gb, _) = render_filter_base_gbuffer(scene, style, options, channels)?;
    let base = filter
        .apply(&gb)
        .map_err(|message| error("E0607", message))?;
    let normals = gb
        .visualize(scene_render::ChannelView::Normal)
        .unwrap_or_else(|| Image {
            width: base.width,
            height: base.height,
            rgba: vec![0; base.rgba.len()],
        });
    Ok((base, normals))
}

/// Render a single object sprite through a custom G-buffer filter, preserving
/// the exact frame, anchor and optional contact shadow of standard sprites.
///
/// # Errors
///
/// Returns G-buffer rasterization or filter execution diagnostics.
#[allow(clippy::too_many_arguments)]
pub fn render_filtered_sprite(
    object: &CompiledObject,
    rotation: u16,
    angle: f64,
    scale: u32,
    materials: &BTreeMap<String, PathBuf>,
    shadow: bool,
    light: Light,
    contact_shadow: scene_core::Shadow,
    style: Style,
    options: MaquetteOptions,
    filter: &dyn GbufferFilter,
) -> Result<super::super::Sprite, Diagnostic> {
    let graph = SceneGraph {
        render: RenderKind::Iso,
        shadow: contact_shadow,
        halo: scene_core::Halo::default(),
        floor: None,
        scale,
        canvas: None,
        sun: light.sun,
        ambient: light.ambient,
        background: Background::Transparent,
        materials: materials.clone(),
        instances: vec![scene_core::Instance {
            object: Arc::new(object.clone()),
            at: [0.0, 0.0, 0.0],
            rotation,
            angle,
        }],
        bounds: object.local_bounds(),
        animations: Vec::new(),
        animation_frame: None,
    };
    let (mut image, origin) = render_filtered(&graph, style, options, filter)?;
    let (x, y) = rotate_xy(0.0, 0.0, object.width, object.depth, rotation);
    let screen = project_point([x, y, 0.0], f64::from(scale));
    if shadow {
        add_contact_shadow(
            &mut image,
            object,
            rotation,
            angle,
            scale,
            origin,
            contact_shadow,
        );
    }
    Ok(super::super::Sprite {
        image,
        anchor: [screen[0] - origin[0], screen[1] - origin[1]],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn compile(source: &str) -> SceneGraph {
        let program = scene_syntax::parse(source).expect("parses");
        let here = Path::new(".");
        scene_core::compile_scene(&program, here, here).expect("compiles")
    }

    #[test]
    fn lazy_gbuffer_only_populates_requested_channels() {
        let scene = compile(
            "version 1; object c (2, 2) { box at (0, 0, 0) size (2, 2, 2) material wood; }
             render iso; scale 8; place c at (0, 0, 0);",
        );
        let mask = ChannelMask::LOCAL_POS.union(ChannelMask::ALPHA);
        let (gb, _) = render_gbuffer(
            &scene,
            Style::PixelArt(crate::PixelPalette::default()),
            MaquetteOptions { supersample: 2 },
            mask,
        )
        .expect("gbuffer");
        assert_ne!(gb.local_pos.len(), 0);
        assert_ne!(gb.alpha.len(), 0);
        assert_eq!(gb.world_pos.len(), 0);
        assert_eq!(gb.albedo.len(), 0);
        assert_eq!(gb.lit.len(), 0);
        assert_eq!(gb.ao.len(), 0);
        assert_eq!(gb.shade.len(), 0);
    }

    #[test]
    fn local_coordinates_stay_invariant_under_rotation_and_translation() {
        let make = |place: &str| {
            compile(&format!(
                "version 1;
                 object crate (2, 3) origin center {{
                     box at (-1, -1.5, 0) size (2, 3, 2) material wood;
                 }}
                 render iso; scale 10; canvas (16, 16, 4);
                 {place}"
            ))
        };
        let mask = ChannelMask::LOCAL_POS
            .union(ChannelMask::OBJECT_ID)
            .union(ChannelMask::MATERIAL_ID)
            .union(ChannelMask::ALPHA);
        let opts = MaquetteOptions { supersample: 2 };
        let (a, _) = render_gbuffer(
            &make("place crate at (4, 4, 0);"),
            Style::PixelArt(crate::PixelPalette::default()),
            opts,
            mask,
        )
        .unwrap();
        let (b, _) = render_gbuffer(
            &make("place crate at (9, 7, 1) rot 90 turn 35;"),
            Style::PixelArt(crate::PixelPalette::default()),
            opts,
            mask,
        )
        .unwrap();

        // Both views must keep identical object_id, material_id and stay inside
        // authored local bounds [-1..1, -1.5..1.5, 0..2].
        let check_bounds = |gb: &OutputGbuffer| -> (u32, u32, usize) {
            let mut obj = 0;
            let mut mat = 0;
            let mut covered = 0;
            for i in 0..gb.pixel_count() {
                if gb.alpha[i] < 128 {
                    continue;
                }
                covered += 1;
                obj = gb.object_id[i];
                mat = gb.material_id[i];
                let lx = gb.local_pos[i * 3];
                let ly = gb.local_pos[i * 3 + 1];
                let lz = gb.local_pos[i * 3 + 2];
                assert!(
                    (-1.05..=1.05).contains(&lx)
                        && (-1.55..=1.55).contains(&ly)
                        && (-0.05..=2.05).contains(&lz),
                    "local coord out of authored bounds: ({lx}, {ly}, {lz})"
                );
            }
            (obj, mat, covered)
        };
        let (obj_a, mat_a, cov_a) = check_bounds(&a);
        let (obj_b, mat_b, cov_b) = check_bounds(&b);
        assert!(cov_a > 50 && cov_b > 50);
        assert_eq!(obj_a, obj_b);
        assert_eq!(mat_a, mat_b);
    }

    #[test]
    fn pixel_style_gbuffer_matches_render_dimensions_with_glow_halo() {
        let dir =
            std::env::temp_dir().join(format!("iso-scene-gbuffer-glow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(
            dir.join("lamp.toml"),
            "color = \"#fff0ac\"\nemission = \"#ffeab1\"\nglow = 0.5\n",
        )
        .expect("lamp toml");
        let src = "version 1;\n\
                   material lamp = \"lamp.toml\";\n\
                   object bulb (1, 1) { box at (0, 0, 0) size (1, 1, 1) material lamp; }\n\
                   render iso; scale 10; halo (11, 1.6);\n\
                   place bulb at (0, 0, 0);\n";
        let program = scene_syntax::parse(src).expect("parses");
        let scene = scene_core::compile_scene(&program, &dir, &dir).expect("compiles");

        let (pixel_img, pixel_origin) = crate::render_with_origin(&scene).expect("pixel render");
        let assets = FrozenAssets::load_geometry(&scene).expect("freeze assets");
        // Remove the material file from disk to prove FrozenAssets is hermetic.
        let _ = std::fs::remove_dir_all(&dir);

        let mask = ChannelMask::OBJECT_ID.union(ChannelMask::ALPHA);
        let (gb_pixel, gb_pixel_origin) = render_gbuffer_with_assets(
            &scene,
            &assets,
            Style::Pixel,
            MaquetteOptions { supersample: 1 },
            mask,
        )
        .expect("pixel gbuffer");
        assert_eq!(gb_pixel.width, pixel_img.width);
        assert_eq!(gb_pixel.height, pixel_img.height);
        assert_eq!(gb_pixel_origin, pixel_origin);

        // Lit styles (pixel-art / maquette / loft) do not add pixel glow margin.
        let (gb_art, _) = render_gbuffer_with_assets(
            &scene,
            &assets,
            Style::PixelArt(crate::PixelPalette::default()),
            MaquetteOptions { supersample: 2 },
            mask,
        )
        .expect("pixel-art gbuffer");
        assert_eq!(gb_pixel.width, gb_art.width + 22);
        assert_eq!(gb_pixel.height, gb_art.height + 22);
    }
}
