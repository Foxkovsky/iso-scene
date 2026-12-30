//! Smooth "maquette" rendering style for the isometric backend.
//!
//! The pixel style draws flat faces with a z-buffer and hard one-pixel inks.
//! This style draws the same faces at `supersample × scale`, shades every
//! sample with a soft key light, a cool sky term, ray traced ambient occlusion
//! and a ray traced soft sun shadow, then area-filters the result back to the
//! requested pixel scale. The outline pass is intentionally skipped.
//!
//! The style is opt-in through [`MaquetteOptions`]; the pixel renderer is
//! untouched and stays the default.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::struct_excessive_bools,
    clippy::module_name_repetitions
)]

mod gbuffer;
mod loft;
pub use gbuffer::{
    FrozenAssets, render_filter_base_gbuffer, render_filtered, render_filtered_layers,
    render_filtered_sprite, render_gbuffer, render_gbuffer_with_assets,
};
pub use loft::{loft_layers, render_loft, render_loft_with_origin};

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use rayon::prelude::*;

use scene_core::{CompiledObject, PartFrame, Primitive, SceneGraph, rotate_xy};
use scene_render::material::Light;
use scene_render::{Image, MeshFace, Palette, Texture, TextureSpace};
use scene_syntax::Diagnostic;
use scene_syntax::ast::{Background, RenderKind};

use super::{MARGIN, MAX_OUTPUT_PIXELS, MAX_OUTPUT_SIDE, error, project_point, view_depth};

/// Largest supersampling multiplier the style accepts.
pub const MAX_SUPERSAMPLE: u32 = 4;
/// Most pixels in the intermediate supersampled buffers.
const MAX_GBUFFER_PIXELS: usize = 8_000_000;
/// Longest side of an intermediate supersampled buffer.
const MAX_GBUFFER_SIDE: usize = 8_192;

const SUN_SAMPLES: usize = 8;
const AO_SAMPLES: usize = 12;
const AO_RADIUS: f64 = 12.0;
const AO_STRENGTH: f64 = 0.70;
const SKY_RADIUS: f64 = 200.0;
const SKY_SAMPLES: usize = 10;
const SKY_FLOOR: f64 = 0.12;
const SUN_SOFTNESS_DEGREES: f64 = 5.5;
const SUN_STRENGTH: f64 = 0.52;
const SKY_BASE: f64 = 0.44;
const SKY_ANGLE: f64 = 0.22;
const EXPOSURE: f64 = 1.0;
const SKY_TINT: [f64; 3] = [0.90, 0.945, 1.0];
const SUN_TINT: [f64; 3] = [1.0, 0.965, 0.90];
const GOLDEN_ANGLE: f64 = 2.399_963_229_728_653;
/// Coplanar decals are lifted by this much, like the pixel renderer.
const DECAL_BIAS: f64 = 0.01;

const BACKGROUND: u32 = u32::MAX;

/// Options of the smooth maquette style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MaquetteOptions {
    /// Geometry is rendered at this multiple of the scene scale and then
    /// area-filtered back. `4` is the intended quality; `1` turns the
    /// supersampling off but keeps the soft shading.
    pub supersample: u32,
}

impl Default for MaquetteOptions {
    fn default() -> Self {
        Self { supersample: 4 }
    }
}

/// Render a whole scene in the smooth maquette style.
///
/// # Errors
///
/// Returns `E0604` for a non-isometric scene, `E0606` for an invalid
/// supersample factor, and `E0602` when the intermediate image is too large.
pub fn render_maquette(scene: &SceneGraph, options: MaquetteOptions) -> Result<Image, Diagnostic> {
    render_maquette_with_origin(scene, options).map(|(image, _)| image)
}

/// Render a whole scene in the smooth maquette style, returning the image and its pixel origin.
///
/// # Errors
///
/// Returns the same diagnostics as [`render_maquette`].
pub fn render_maquette_with_origin(
    scene: &SceneGraph,
    options: MaquetteOptions,
) -> Result<(Image, [f64; 2]), Diagnostic> {
    let prepared = prepare(scene)?;
    render_prepared(scene, &prepared, options, None)
}

/// Render a whole scene as a voxel model in the smooth maquette style.
///
/// The scene is sampled into voxels first; each visible voxel face becomes a
/// flat quad. Lighting, ambient occlusion, soft sun shadows, the frame and
/// the optional floor are the same as [`render_maquette`], so the two styles
/// differ only in the geometry resolution.
///
/// # Errors
///
/// Returns the voxelizer diagnostics for an empty scene or a grid over the
/// limits, plus the same errors as [`render_maquette`].
pub fn render_voxel_maquette(
    scene: &SceneGraph,
    voxels_per_block: f64,
    options: MaquetteOptions,
) -> Result<Image, Diagnostic> {
    let prepared = prepare_voxel(scene, voxels_per_block)?;
    let (image, _) = render_prepared(scene, &prepared, options, None)?;
    Ok(image)
}

/// Render one object into a transparent sprite in the smooth maquette style.
///
/// The frame, the anchor and the optional contact shadow follow
/// [`super::render_object_sprite_with_light`], so a maquette sprite can replace
/// a pixel sprite in an existing sheet without moving it.
///
/// # Errors
///
/// Returns the same diagnostics as [`render_maquette`].
#[allow(clippy::too_many_arguments)]
pub fn render_maquette_sprite(
    object: &CompiledObject,
    rotation: u16,
    angle: f64,
    scale: u32,
    materials: &BTreeMap<String, PathBuf>,
    shadow: bool,
    light: Light,
    contact_shadow: scene_core::Shadow,
    options: MaquetteOptions,
) -> Result<super::Sprite, Diagnostic> {
    render_lit_sprite(
        object,
        rotation,
        angle,
        scale,
        materials,
        shadow,
        light,
        contact_shadow,
        options,
        None,
    )
}

/// Render a maquette sprite, optionally applying a pixel palette before its shadow.
/// # Errors
/// Returns the same diagnostics as [`render_maquette`].
#[allow(clippy::too_many_arguments)]
pub fn render_lit_sprite(
    object: &CompiledObject,
    rotation: u16,
    angle: f64,
    scale: u32,
    materials: &BTreeMap<String, PathBuf>,
    shadow: bool,
    light: Light,
    contact_shadow: scene_core::Shadow,
    options: MaquetteOptions,
    palette: Option<super::PixelPalette>,
) -> Result<super::Sprite, Diagnostic> {
    lit_sprite(
        object,
        rotation,
        angle,
        scale,
        materials,
        shadow,
        light,
        contact_shadow,
        options,
        palette,
        false,
    )
}

/// Render a transparent Loft sprite with a stable anchor and optional shadow.
/// # Errors
/// Returns the same diagnostics as [`render_maquette`].
#[allow(clippy::too_many_arguments)]
pub fn render_loft_sprite(
    object: &CompiledObject,
    rotation: u16,
    angle: f64,
    scale: u32,
    materials: &BTreeMap<String, PathBuf>,
    shadow: bool,
    light: Light,
    contact_shadow: scene_core::Shadow,
    options: MaquetteOptions,
) -> Result<super::Sprite, Diagnostic> {
    lit_sprite(
        object,
        rotation,
        angle,
        scale,
        materials,
        shadow,
        light,
        contact_shadow,
        options,
        None,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn lit_sprite(
    object: &CompiledObject,
    rotation: u16,
    angle: f64,
    scale: u32,
    materials: &BTreeMap<String, PathBuf>,
    shadow: bool,
    light: Light,
    contact_shadow: scene_core::Shadow,
    options: MaquetteOptions,
    palette: Option<super::PixelPalette>,
    loft: bool,
) -> Result<super::Sprite, Diagnostic> {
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
    let prepared = prepare_with(&graph, loft)?;
    let mut normals = Image {
        width: 0,
        height: 0,
        rgba: Vec::new(),
    };
    let (mut image, origin) =
        render_prepared(&graph, &prepared, options, palette.map(|_| &mut normals))?;
    if let Some(colors) = palette {
        super::pixelart::paint(&mut image, &normals, colors, Background::Transparent);
    }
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
    Ok(super::Sprite {
        image,
        anchor: [screen[0] - origin[0], screen[1] - origin[1]],
    })
}

// ---------------------------------------------------------------------------
// Geometry collection
// ---------------------------------------------------------------------------

const NO_LOCAL_FRAME: u32 = u32::MAX;

struct Surface {
    points: Vec<[f64; 3]>,
    normal: [f64; 3],
    albedo: [u8; 3],
    texture: Option<Texture>,
    /// Index into [`Prepared::occluders`], or `None` for decals.
    occluder: Option<usize>,
    emissive: bool,
    /// Optional index into [`Prepared::local_frames`] (only set for `space = "local"`).
    local_frame: u32,
    decal: Option<DecalSurface>,
}

struct DecalSurface {
    image: Arc<Image>,
    uv: [[f64; 2]; 4],
}

#[derive(Clone, Copy)]
struct Aabb {
    min: [f64; 3],
    max: [f64; 3],
}

struct Prepared {
    loft: bool,
    surfaces: Vec<Surface>,
    local_frames: Vec<(PartFrame, [f64; 3])>,
    occluders: Vec<Aabb>,
    bvh: Bvh,
}

fn prepare(scene: &SceneGraph) -> Result<Prepared, Diagnostic> {
    prepare_with(scene, false)
}

fn prepare_with(scene: &SceneGraph, loft: bool) -> Result<Prepared, Diagnostic> {
    let palettes = super::load_palettes(scene)?;
    let mut images = BTreeMap::new();
    super::preload_decals(scene, &mut images)?;
    let mut surfaces = Vec::new();
    let mut local_frames = Vec::new();
    let mut occluders = Vec::new();
    let mut solids = Vec::new();

    for (_, instance) in scene.ordered_instances() {
        for part in &instance.object.parts {
            if let Primitive::Decal {
                corners,
                path,
                animation,
                ..
            } = &part.primitive
            {
                let image = images.get(path).cloned().ok_or_else(|| {
                    error(
                        "E0601",
                        format!("decal `{}` was not loaded", path.display()),
                    )
                })?;
                let (frame, frames) = super::decal_frame(scene, animation.as_deref());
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
                let points: Vec<[f64; 3]> = corners
                    .iter()
                    .map(|point| instance.to_world(*point))
                    .collect();
                let normal = face_normal(&points);
                surfaces.push(Surface {
                    normal,
                    points,
                    albedo: [255, 255, 255],
                    texture: None,
                    occluder: None,
                    emissive: false,
                    local_frame: NO_LOCAL_FRAME,
                    decal: Some(DecalSurface {
                        image,
                        uv: [[u0, 0.0], [u1, 0.0], [u1, 1.0], [u0, 1.0]],
                    }),
                });
                continue;
            }

            let palette = super::palette_for(part.material.as_deref(), scene, &palettes)?;
            let glass = loft
                && (part.material.as_deref() == Some("glass")
                    || palette.texture.as_ref().is_some_and(|texture| {
                        texture.kind == scene_render::material::TextureKind::Glass
                    }));
            let occluder = if glass {
                None
            } else {
                let index = occluders.len();
                occluders.push(world_bounds(instance, &part.primitive));
                solids.push(Solid::new(instance, &part.primitive, palette.edge_radius));
                Some(index)
            };
            let albedo = palette.emission.unwrap_or(palette.top);
            let emissive = palette.emission.is_some();
            let needs_local = palette
                .texture
                .as_ref()
                .is_some_and(|texture| texture.space == TextureSpace::Local);
            let world_to_local = needs_local.then(|| instance.world_to_local_frame(part.frame));
            for MeshFace {
                points,
                normal: mesh_normal,
                ..
            } in scene_render::mesh::surface_faces(&part.primitive, palette.edge_radius)
            {
                let local_frame = if let Some(frame) = world_to_local {
                    let idx = u32::try_from(local_frames.len()).unwrap_or(NO_LOCAL_FRAME);
                    if idx != NO_LOCAL_FRAME {
                        local_frames.push((frame, part.frame.to_local_normal(mesh_normal)));
                    }
                    idx
                } else {
                    NO_LOCAL_FRAME
                };
                let points: Vec<[f64; 3]> = points
                    .into_iter()
                    .map(|point| instance.to_world(point))
                    .collect();
                surfaces.push(Surface {
                    normal: face_normal(&points),
                    points,
                    albedo,
                    texture: palette.texture.clone(),
                    occluder,
                    emissive,
                    local_frame,
                    decal: None,
                });
            }
        }
    }

    if let Some(name) = &scene.floor {
        let palette: Palette = super::palette_for(Some(name), scene, &palettes)?;
        let (width, depth) = super::floor_extent(scene)
            .ok_or_else(|| error("E0604", "the scene floor has no extent".to_owned()))?;
        let occluder = occluders.len();
        occluders.push(Aabb {
            min: [-1.0, -1.0, -0.5],
            max: [width + 1.0, depth + 1.0, 0.0],
        });
        surfaces.push(Surface {
            points: vec![
                [0.0, 0.0, 0.0],
                [width, 0.0, 0.0],
                [width, depth, 0.0],
                [0.0, depth, 0.0],
            ],
            normal: [0.0, 0.0, 1.0],
            albedo: palette.emission.unwrap_or(palette.top),
            texture: palette.texture.clone(),
            occluder: Some(occluder),
            emissive: palette.emission.is_some(),
            local_frame: NO_LOCAL_FRAME,
            decal: None,
        });
    }

    let mut bvh = Bvh::build(&occluders);
    bvh.solids = solids;
    Ok(Prepared {
        loft,
        surfaces,
        local_frames,
        occluders,
        bvh,
    })
}

fn prepare_voxel(scene: &SceneGraph, voxels_per_block: f64) -> Result<Prepared, Diagnostic> {
    let model = scene_backend_voxel::voxelize(scene, voxels_per_block)?;
    if model.voxels.is_empty() {
        return Err(error("E0602", "the voxel model has no occupied voxels"));
    }
    let [size_x, size_y, size_z] = model.size;
    let size_x = size_x as usize;
    let size_y = size_y as usize;
    let size_z = size_z as usize;
    let total = size_x
        .checked_mul(size_y)
        .and_then(|value| value.checked_mul(size_z))
        .ok_or_else(|| error("E0602", "voxel grid is too large"))?;
    if total == 0 {
        return Err(error("E0602", "voxel grid is empty"));
    }

    let mut occupied = vec![false; total];
    for voxel in &model.voxels {
        let x = usize::from(voxel.x);
        let y = usize::from(voxel.y);
        let z = usize::from(voxel.z);
        if x >= size_x || y >= size_y || z >= size_z {
            return Err(error("E0602", "voxel coordinates are outside the grid"));
        }
        occupied[x + size_x * (y + size_y * z)] = true;
    }

    let [origin_x, origin_y, origin_z] = model.origin;
    let step = model.step;
    let mut shell = vec![usize::MAX; total];
    let mut occluders = Vec::new();
    for z in 0..size_z {
        for y in 0..size_y {
            for x in 0..size_x {
                let index = x + size_x * (y + size_y * z);
                if !occupied[index] || !voxel_is_shell(&occupied, [size_x, size_y, size_z], x, y, z)
                {
                    continue;
                }
                let occluder = occluders.len();
                shell[index] = occluder;
                let x0 = origin_x + x as f64 * step;
                let y0 = origin_y + y as f64 * step;
                let z0 = origin_z + z as f64 * step;
                occluders.push(Aabb {
                    min: [x0, y0, z0],
                    max: [x0 + step, y0 + step, z0 + step],
                });
            }
        }
    }

    let mut surfaces = Vec::new();
    for voxel in &model.voxels {
        let x = usize::from(voxel.x);
        let y = usize::from(voxel.y);
        let z = usize::from(voxel.z);
        let index = x + size_x * (y + size_y * z);
        let occluder = shell[index];
        if occluder == usize::MAX {
            // Interior voxels are hidden by the shell; they emit no camera-facing
            // faces and need no occluder of their own.
            continue;
        }
        let color = usize::from(voxel.color)
            .checked_sub(1)
            .and_then(|color| model.palette.get(color))
            .copied()
            .ok_or_else(|| error("E0602", "voxel palette index is out of range"))?;
        let x0 = origin_x + x as f64 * step;
        let y0 = origin_y + y as f64 * step;
        let z0 = origin_z + z as f64 * step;
        let x1 = x0 + step;
        let y1 = y0 + step;
        let z1 = z0 + step;

        if x + 1 == size_x || !occupied[index + 1] {
            surfaces.push(Surface {
                points: vec![[x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]],
                normal: [1.0, 0.0, 0.0],
                albedo: color,
                texture: None,
                occluder: Some(occluder),
                emissive: false,
                local_frame: NO_LOCAL_FRAME,
                decal: None,
            });
        }
        if y + 1 == size_y || !occupied[index + size_x] {
            surfaces.push(Surface {
                points: vec![[x0, y1, z0], [x1, y1, z0], [x1, y1, z1], [x0, y1, z1]],
                normal: [0.0, 1.0, 0.0],
                albedo: color,
                texture: None,
                occluder: Some(occluder),
                emissive: false,
                local_frame: NO_LOCAL_FRAME,
                decal: None,
            });
        }
        if z + 1 == size_z || !occupied[index + size_x * size_y] {
            surfaces.push(Surface {
                points: vec![[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]],
                normal: [0.0, 0.0, 1.0],
                albedo: color,
                texture: None,
                occluder: Some(occluder),
                emissive: false,
                local_frame: NO_LOCAL_FRAME,
                decal: None,
            });
        }
    }

    if let Some(name) = &scene.floor {
        let palettes = super::load_palettes(scene)?;
        let palette: Palette = super::palette_for(Some(name), scene, &palettes)?;
        let (width, depth) = super::floor_extent(scene)
            .ok_or_else(|| error("E0604", "the scene floor has no extent".to_owned()))?;
        let occluder = occluders.len();
        occluders.push(Aabb {
            min: [-1.0, -1.0, -0.5],
            max: [width + 1.0, depth + 1.0, 0.0],
        });
        surfaces.push(Surface {
            points: vec![
                [0.0, 0.0, 0.0],
                [width, 0.0, 0.0],
                [width, depth, 0.0],
                [0.0, depth, 0.0],
            ],
            normal: [0.0, 0.0, 1.0],
            albedo: palette.emission.unwrap_or(palette.top),
            texture: palette.texture.clone(),
            occluder: Some(occluder),
            emissive: palette.emission.is_some(),
            local_frame: NO_LOCAL_FRAME,
            decal: None,
        });
    }

    let bvh = Bvh::build(&occluders);
    Ok(Prepared {
        loft: false,
        surfaces,
        local_frames: Vec::new(),
        occluders,
        bvh,
    })
}

fn voxel_is_shell(occupied: &[bool], size: [usize; 3], x: usize, y: usize, z: usize) -> bool {
    let x = i32::try_from(x).unwrap_or(i32::MAX);
    let y = i32::try_from(y).unwrap_or(i32::MAX);
    let z = i32::try_from(z).unwrap_or(i32::MAX);
    !voxel_solid(occupied, size, x - 1, y, z)
        || !voxel_solid(occupied, size, x + 1, y, z)
        || !voxel_solid(occupied, size, x, y - 1, z)
        || !voxel_solid(occupied, size, x, y + 1, z)
        || !voxel_solid(occupied, size, x, y, z - 1)
        || !voxel_solid(occupied, size, x, y, z + 1)
}

fn voxel_solid(occupied: &[bool], size: [usize; 3], x: i32, y: i32, z: i32) -> bool {
    if x < 0 || y < 0 || z < 0 {
        return false;
    }
    let (x, y, z) = (x as usize, y as usize, z as usize);
    if x >= size[0] || y >= size[1] || z >= size[2] {
        return false;
    }
    occupied[x + size[0] * (y + size[1] * z)]
}

pub(super) fn face_normal(points: &[[f64; 3]]) -> [f64; 3] {
    let mut normal = [0.0; 3];
    for index in 0..points.len() {
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        normal[0] += (a[1] - b[1]) * (a[2] + b[2]);
        normal[1] += (a[2] - b[2]) * (a[0] + b[0]);
        normal[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    normalize(normal)
}

fn world_bounds(instance: &scene_core::Instance, primitive: &Primitive) -> Aabb {
    let local = primitive.local_bounds();
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for corner in [
        [local.min[0], local.min[1], local.min[2]],
        [local.max[0], local.min[1], local.min[2]],
        [local.min[0], local.max[1], local.min[2]],
        [local.max[0], local.max[1], local.min[2]],
        [local.min[0], local.min[1], local.max[2]],
        [local.max[0], local.min[1], local.max[2]],
        [local.min[0], local.max[1], local.max[2]],
        [local.max[0], local.max[1], local.max[2]],
    ] {
        let world = instance.to_world(corner);
        for axis in 0..3 {
            min[axis] = min[axis].min(world[axis]);
            max[axis] = max[axis].max(world[axis]);
        }
    }
    Aabb { min, max }
}

// ---------------------------------------------------------------------------
// Bounding volume hierarchy for occlusion queries
// ---------------------------------------------------------------------------

struct Node {
    bounds: Aabb,
    kind: NodeKind,
}

enum NodeKind {
    Leaf { start: u32, count: u32 },
    Branch { left: u32, right: u32 },
}

// Leaf bounds remain a cheap reject. For a curved or tilted solid, trace
// in the unrotated, unsheared frame so empty corners do not cast shadows.
struct Solid {
    base: [f64; 3],
    axis: [f64; 3],
    slope: [f64; 2],
    half: [f64; 3],
    radius: f64,
    cylinder: bool,
}

impl Solid {
    fn new(instance: &scene_core::Instance, primitive: &Primitive, rounding: f64) -> Option<Self> {
        let (at, size, offset, radius, cylinder) = match *primitive {
            Primitive::Box { at, size, bevel } => {
                let r = if bevel > 0.0 { 0.0 } else { rounding };
                if instance.angle == 0.0 && r == 0.0 {
                    return None;
                }
                (at, size, [0.0; 2], r, false)
            }
            Primitive::SlantBox { at, size, offset } => (at, size, offset, rounding, false),
            Primitive::Sphere { at, radius } => (
                [at[0] - radius, at[1] - radius, at[2] - radius],
                [radius * 2.0; 3],
                [0.0; 2],
                radius,
                false,
            ),
            Primitive::Cyl { at, radius, height }
            | Primitive::SlantCyl {
                at, radius, height, ..
            } => {
                let slope = match *primitive {
                    Primitive::SlantCyl { offset, .. } => offset,
                    _ => [0.0; 2],
                };
                (
                    [at[0] - radius, at[1] - radius, at[2]],
                    [radius * 2.0, radius * 2.0, height],
                    slope,
                    radius,
                    true,
                )
            }
            _ => return None,
        };
        let half = size.map(|n| n * 0.5);
        let base = instance.to_world([
            at[0] + half[0] + offset[0] * 0.5,
            at[1] + half[1] + offset[1] * 0.5,
            at[2] + half[2],
        ]);
        Some(Self {
            base,
            axis: instance.world_normal([1., 0., 0.]),
            slope: offset.map(|n| n / size[2]),
            half,
            radius: if cylinder {
                radius
            } else {
                half.into_iter().fold(radius, f64::min)
            },
            cylinder,
        })
    }

    fn local(&self, [x, y, z]: [f64; 3]) -> [f64; 3] {
        let [c, s, _] = self.axis;
        [
            c * x + s * y - z * self.slope[0],
            c * y - s * x - z * self.slope[1],
            z,
        ]
    }

    fn hit(&self, origin: [f64; 3], direction: [f64; 3], start: f64, limit: f64) -> Option<f64> {
        let p = self.local(std::array::from_fn(|k| origin[k] - self.base[k]));
        let d = self.local(direction);
        let bounds = Aabb {
            min: self.half.map(|x| -x),
            max: self.half,
        };
        let mut t = start.max(ray_aabb(p, d, &bounds, limit)?);
        if self.cylinder {
            let a = d[0] * d[0] + d[1] * d[1];
            let b = p[0] * d[0] + p[1] * d[1];
            let c = p[0] * p[0] + p[1] * p[1] - self.radius * self.radius;
            if a < 1e-16 {
                return (c <= 0.0).then_some(t);
            }
            let disc = b * b - a * c;
            if disc < 0.0 {
                return None;
            }
            let delta = disc.sqrt();
            t = t.max((-b - delta) / a);
            return (t <= limit
                && t <= (-b + delta) / a
                && (p[2] + t * d[2]).abs() <= self.half[2] + 1e-9)
                .then_some(t);
        }
        if self.radius == 0.0 {
            return Some(t);
        }
        // Conservative distance steps to the rounded box, measured in local units.
        let speed = d.iter().map(|x| x * x).sum::<f64>().sqrt();
        for _ in 0..12 {
            let mut sq = 0.0;
            for k in 0..3 {
                let x = (p[k] + t * d[k]).abs();
                if x > self.half[k] + 1e-7 {
                    return None;
                }
                sq += (x - (self.half[k] - self.radius)).max(0.0).powi(2);
            }
            let distance = sq.sqrt() - self.radius;
            if distance <= self.radius * 1e-4 {
                return Some(t);
            }
            t += distance / speed;
            if t > limit {
                return None;
            }
        }
        None
    }
}

struct Bvh {
    solids: Vec<Option<Solid>>,
    nodes: Vec<Node>,
    order: Vec<usize>,
}

impl Bvh {
    fn build(aabbs: &[Aabb]) -> Self {
        let mut order: Vec<usize> = (0..aabbs.len()).collect();
        let mut nodes = Vec::new();
        if !aabbs.is_empty() {
            build_node(&mut nodes, &mut order, aabbs, 0, aabbs.len());
        }
        Self {
            nodes,
            order,
            solids: Vec::new(),
        }
    }

    /// Distance to the nearest occluder in `0..=max_t`, skipping `skip`.
    fn nearest(
        &self,
        aabbs: &[Aabb],
        origin: [f64; 3],
        direction: [f64; 3],
        max_t: f64,
        skip: Option<usize>,
    ) -> Option<f64> {
        if self.nodes.is_empty() || max_t <= 0.0 {
            return None;
        }
        let root = &self.nodes[0];
        ray_aabb(origin, direction, &root.bounds, max_t)?;
        let mut best = max_t;
        let mut found = false;
        let mut stack = [0_u32; 64];
        let mut len = 1;
        while len > 0 {
            len -= 1;
            let node = &self.nodes[stack[len] as usize];
            match node.kind {
                NodeKind::Leaf { start, count } => {
                    for &index in &self.order[start as usize..(start + count) as usize] {
                        if Some(index) == skip {
                            continue;
                        }
                        if let Some(t) = ray_aabb(origin, direction, &aabbs[index], best) {
                            let t = if let Some(Some(solid)) = self.solids.get(index) {
                                let Some(hit) = solid.hit(origin, direction, t, best) else {
                                    continue;
                                };
                                hit
                            } else {
                                t
                            };
                            if t < best {
                                best = t;
                                found = true;
                            }
                        }
                    }
                }
                NodeKind::Branch { left, right } => {
                    let left_t =
                        ray_aabb(origin, direction, &self.nodes[left as usize].bounds, best);
                    let right_t =
                        ray_aabb(origin, direction, &self.nodes[right as usize].bounds, best);
                    match (left_t, right_t) {
                        (Some(lt), Some(rt)) => {
                            // Visit the nearer child first so the farther one
                            // is often rejected with a tighter `best`.
                            if lt <= rt {
                                push(&mut stack, &mut len, left);
                                push(&mut stack, &mut len, right);
                            } else {
                                push(&mut stack, &mut len, right);
                                push(&mut stack, &mut len, left);
                            }
                        }
                        (Some(_), None) => push(&mut stack, &mut len, left),
                        (None, Some(_)) => push(&mut stack, &mut len, right),
                        (None, None) => {}
                    }
                }
            }
        }
        found.then_some(best)
    }

    /// Whether any occluder lies within `max_t`, skipping `skip`.
    fn occluded(
        &self,
        aabbs: &[Aabb],
        origin: [f64; 3],
        direction: [f64; 3],
        max_t: f64,
        skip: Option<usize>,
    ) -> bool {
        self.nearest(aabbs, origin, direction, max_t, skip)
            .is_some()
    }
}

fn push(stack: &mut [u32; 64], len: &mut usize, value: u32) {
    if *len < stack.len() {
        stack[*len] = value;
        *len += 1;
    }
}

fn build_node(
    nodes: &mut Vec<Node>,
    order: &mut [usize],
    aabbs: &[Aabb],
    start: usize,
    end: usize,
) -> u32 {
    let index = nodes.len() as u32;
    let mut bounds = aabbs[order[start]];
    for &item in &order[start + 1..end] {
        bounds = union(bounds, aabbs[item]);
    }
    nodes.push(Node {
        bounds,
        kind: NodeKind::Leaf {
            start: start as u32,
            count: (end - start) as u32,
        },
    });
    if end - start <= 4 {
        return index;
    }
    let mut centers_min = [f64::INFINITY; 3];
    let mut centers_max = [f64::NEG_INFINITY; 3];
    for &item in &order[start..end] {
        let center = [
            f64::midpoint(aabbs[item].min[0], aabbs[item].max[0]),
            f64::midpoint(aabbs[item].min[1], aabbs[item].max[1]),
            f64::midpoint(aabbs[item].min[2], aabbs[item].max[2]),
        ];
        for axis in 0..3 {
            centers_min[axis] = centers_min[axis].min(center[axis]);
            centers_max[axis] = centers_max[axis].max(center[axis]);
        }
    }
    let mut axis = 0;
    for candidate in 1..3 {
        if centers_max[candidate] - centers_min[candidate] > centers_max[axis] - centers_min[axis] {
            axis = candidate;
        }
    }
    let mid = start + (end - start) / 2;
    order[start..end].select_nth_unstable_by(mid - start, |&left, &right| {
        let left_center = aabbs[left].min[axis] + aabbs[left].max[axis];
        let right_center = aabbs[right].min[axis] + aabbs[right].max[axis];
        left_center.total_cmp(&right_center)
    });
    let left = build_node(nodes, order, aabbs, start, mid);
    let right = build_node(nodes, order, aabbs, mid, end);
    nodes[index as usize].kind = NodeKind::Branch { left, right };
    index
}

fn union(left: Aabb, right: Aabb) -> Aabb {
    Aabb {
        min: [
            left.min[0].min(right.min[0]),
            left.min[1].min(right.min[1]),
            left.min[2].min(right.min[2]),
        ],
        max: [
            left.max[0].max(right.max[0]),
            left.max[1].max(right.max[1]),
            left.max[2].max(right.max[2]),
        ],
    }
}

/// Enter distance of a ray into an AABB, or `None`.
fn ray_aabb(origin: [f64; 3], direction: [f64; 3], bounds: &Aabb, max_t: f64) -> Option<f64> {
    let mut enter = 0.0_f64;
    let mut exit = max_t;
    for axis in 0..3 {
        let d = direction[axis];
        if d.abs() < 1e-12 {
            if origin[axis] < bounds.min[axis] || origin[axis] > bounds.max[axis] {
                return None;
            }
            continue;
        }
        let inverse = 1.0 / d;
        let mut t0 = (bounds.min[axis] - origin[axis]) * inverse;
        let mut t1 = (bounds.max[axis] - origin[axis]) * inverse;
        if t0 > t1 {
            std::mem::swap(&mut t0, &mut t1);
        }
        enter = enter.max(t0);
        exit = exit.min(t1);
        if enter > exit {
            return None;
        }
    }
    (exit >= 0.0).then_some(enter.max(0.0))
}

// ---------------------------------------------------------------------------
// Frame, rasterization and decals
// ---------------------------------------------------------------------------

struct Gbuffer {
    width: usize,
    height: usize,
    depth: Vec<f32>,
    surface: Vec<u32>,
    decal_depth: Vec<f32>,
    decal_rgb: Vec<[f32; 3]>,
    decal_alpha: Vec<f32>,
}

impl Gbuffer {
    fn new(width: usize, height: usize) -> Self {
        let len = width * height;
        Self {
            width,
            height,
            depth: vec![f32::NEG_INFINITY; len],
            surface: vec![BACKGROUND; len],
            decal_depth: vec![f32::NEG_INFINITY; len],
            decal_rgb: vec![[0.0; 3]; len],
            decal_alpha: vec![0.0; len],
        }
    }
}

/// Render an antialiased base and registered camera normals for the HTML viewer.
/// Background and emissive samples have no normal coverage.
///
/// # Errors
///
/// Returns the same diagnostics as [`render_maquette`].
pub fn maquette_layers(
    scene: &SceneGraph,
    options: MaquetteOptions,
) -> Result<(Image, Image), Diagnostic> {
    maquette_layers_with_origin(scene, options).map(|(base, normals, _)| (base, normals))
}

pub(super) fn maquette_layers_with_origin(
    scene: &SceneGraph,
    options: MaquetteOptions,
) -> Result<(Image, Image, [f64; 2]), Diagnostic> {
    let prepared = prepare(scene)?;
    let mut normals = Image {
        width: 0,
        height: 0,
        rgba: Vec::new(),
    };
    let (base, origin) = render_prepared(scene, &prepared, options, Some(&mut normals))?;
    Ok((base, normals, origin))
}

fn normal_layer(
    prepared: &Prepared,
    buffer: &Gbuffer,
    width: usize,
    height: usize,
    ss: usize,
) -> Image {
    let mut rgba = vec![0; width * height * 4];
    for (index, pixel) in rgba.chunks_exact_mut(4).enumerate() {
        let mut normal = [0.0; 3];
        let mut count = 0;
        for dy in 0..ss {
            let row = (index / width * ss + dy) * width * ss;
            for dx in 0..ss {
                let id = buffer.surface[row + index % width * ss + dx];
                if id == BACKGROUND {
                    continue;
                }
                let face = &prepared.surfaces[id as usize];
                if face.emissive {
                    continue;
                }
                count += 1;
                for (n, value) in normal.iter_mut().zip(face.normal) {
                    *n += value;
                }
            }
        }
        if count > 0 {
            pixel[..3].copy_from_slice(&super::relight::encode(normal));
            pixel[3] = ((255 * count + ss * ss / 2) / (ss * ss)) as u8;
        }
    }
    Image {
        width: width as u32,
        height: height as u32,
        rgba,
    }
}

fn render_prepared(
    scene: &SceneGraph,
    prepared: &Prepared,
    options: MaquetteOptions,
    normals: Option<&mut Image>,
) -> Result<(Image, [f64; 2]), Diagnostic> {
    if scene.render != RenderKind::Iso {
        return Err(error(
            "E0604",
            format!("the maquette style cannot render {:?}", scene.render),
        ));
    }
    if options.supersample == 0 || options.supersample > MAX_SUPERSAMPLE {
        return Err(error(
            "E0606",
            format!("supersample must be in 1..={MAX_SUPERSAMPLE}"),
        ));
    }
    let (base_width, base_height, origin) = frame_of(scene, &prepared.surfaces, MARGIN)?;
    let ss = options.supersample as usize;
    let width = base_width
        .checked_mul(ss)
        .ok_or_else(|| error("E0602", "supersampled image is too large"))?;
    let height = base_height
        .checked_mul(ss)
        .ok_or_else(|| error("E0602", "supersampled image is too large"))?;
    if width > MAX_GBUFFER_SIDE
        || height > MAX_GBUFFER_SIDE
        || width.saturating_mul(height) > MAX_GBUFFER_PIXELS
    {
        return Err(error(
            "E0602",
            format!(
                "supersampled image {width}x{height} exceeds the maquette limit; \
                 lower `--supersample` or the scene scale"
            ),
        ));
    }
    let scale = f64::from(scene.scale) * ss as f64;
    let origin = [origin[0] * ss as f64, origin[1] * ss as f64];
    let mut gbuffer = Gbuffer::new(width, height);
    rasterize(prepared, &mut gbuffer, scale, origin);
    composite_decals(prepared, &mut gbuffer, scale, origin);

    if prepared.loft {
        let image = loft::paint(scene, prepared, &gbuffer, ss, origin, normals);
        return Ok((image, origin.map(|v| v / ss as f64)));
    }

    let background = if let Some(output) = normals {
        *output = normal_layer(prepared, &gbuffer, base_width, base_height, ss);
        [0.0; 4]
    } else {
        match scene.background {
            Background::Transparent => [0.0_f32, 0.0, 0.0, 0.0],
            Background::Color(rgb) => {
                let linear = srgb_to_linear(rgb);
                [linear[0] as f32, linear[1] as f32, linear[2] as f32, 1.0]
            }
        }
    };
    let sun = Light {
        sun: scene.sun,
        ambient: scene.ambient,
    }
    .sun_direction();
    let shadow_strength = scene.shadow.strength;
    let pixels: Vec<[f32; 4]> = (0..width * height)
        .into_par_iter()
        .map(|index| {
            let x = index % width;
            let y = index / width;
            shade(
                prepared,
                &gbuffer,
                index,
                x,
                y,
                scale,
                origin,
                sun,
                shadow_strength,
                background,
            )
        })
        .collect();
    let image = downsample(&pixels, width, height, ss);
    Ok((image, [origin[0] / ss as f64, origin[1] / ss as f64]))
}

fn frame_of(
    scene: &SceneGraph,
    surfaces: &[Surface],
    margin: f64,
) -> Result<(usize, usize, [f64; 2]), Diagnostic> {
    let scale = f64::from(scene.scale);
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for surface in surfaces {
        for point in &surface.points {
            let projected = project_point(*point, scale);
            min_x = min_x.min(projected[0]);
            min_y = min_y.min(projected[1]);
            max_x = max_x.max(projected[0]);
            max_y = max_y.max(projected[1]);
        }
    }
    if let Some(canvas) = scene.canvas {
        for corner in super::box_corners([0.0, 0.0, 0.0], canvas) {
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

fn rasterize(prepared: &Prepared, gbuffer: &mut Gbuffer, scale: f64, origin: [f64; 2]) {
    for (index, surface) in prepared.surfaces.iter().enumerate() {
        if surface.decal.is_some() {
            continue;
        }
        // Closed primitives only: the camera looks along (1, 1, 1).
        if surface.normal[0] + surface.normal[1] + surface.normal[2] <= 1e-9 {
            continue;
        }
        let projected: Vec<[f64; 3]> = surface
            .points
            .iter()
            .map(|point| project_vertex(*point, scale, origin))
            .collect();
        for triangle in 1..projected.len().saturating_sub(1) {
            raster_triangle(
                gbuffer,
                &projected,
                [0, triangle, triangle + 1],
                index as u32,
            );
        }
    }
}

fn composite_decals(prepared: &Prepared, gbuffer: &mut Gbuffer, scale: f64, origin: [f64; 2]) {
    for surface in &prepared.surfaces {
        let Some(decal) = &surface.decal else {
            continue;
        };
        let projected: Vec<[f64; 3]> = surface
            .points
            .iter()
            .map(|point| project_vertex(*point, scale, origin))
            .collect();
        for triangle in 1..projected.len().saturating_sub(1) {
            raster_decal(
                gbuffer,
                &projected,
                [0, triangle, triangle + 1],
                decal,
                [0, triangle, triangle + 1],
            );
        }
    }
}

fn project_vertex(point: [f64; 3], scale: f64, origin: [f64; 2]) -> [f64; 3] {
    let projected = project_point(point, scale);
    [
        projected[0] - origin[0],
        projected[1] - origin[1],
        view_depth(point),
    ]
}

#[allow(clippy::too_many_arguments)]
fn raster_triangle(gbuffer: &mut Gbuffer, points: &[[f64; 3]], indices: [usize; 3], surface: u32) {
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
        .min(gbuffer.width.saturating_sub(1) as f64) as usize;
    let min_y = a[1].min(b[1]).min(c[1]).floor().max(0.0) as usize;
    let max_y = a[1]
        .max(b[1])
        .max(c[1])
        .ceil()
        .min(gbuffer.height.saturating_sub(1) as f64) as usize;
    if min_x > max_x || min_y > max_y {
        return;
    }
    for y in min_y..=max_y {
        let py = y as f64 + 0.5;
        let row = y * gbuffer.width;
        for x in min_x..=max_x {
            let px = x as f64 + 0.5;
            let u = ((b[1] - c[1]) * (px - c[0]) + (c[0] - b[0]) * (py - c[1])) / denominator;
            let v = ((c[1] - a[1]) * (px - c[0]) + (a[0] - c[0]) * (py - c[1])) / denominator;
            let w = 1.0 - u - v;
            if u < -1e-9 || v < -1e-9 || w < -1e-9 {
                continue;
            }
            let depth = (u * a[2] + v * b[2] + w * c[2]) as f32;
            let at = row + x;
            if depth > gbuffer.depth[at] {
                gbuffer.depth[at] = depth;
                gbuffer.surface[at] = surface;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn raster_decal(
    gbuffer: &mut Gbuffer,
    points: &[[f64; 3]],
    indices: [usize; 3],
    decal: &DecalSurface,
    world_indices: [usize; 3],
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
        .min(gbuffer.width.saturating_sub(1) as f64) as usize;
    let min_y = a[1].min(b[1]).min(c[1]).floor().max(0.0) as usize;
    let max_y = a[1]
        .max(b[1])
        .max(c[1])
        .ceil()
        .min(gbuffer.height.saturating_sub(1) as f64) as usize;
    if min_x > max_x || min_y > max_y {
        return;
    }
    let uv0 = decal.uv[world_indices[0]];
    let uv1 = decal.uv[world_indices[1]];
    let uv2 = decal.uv[world_indices[2]];
    for y in min_y..=max_y {
        let py = y as f64 + 0.5;
        let row = y * gbuffer.width;
        for x in min_x..=max_x {
            let px = x as f64 + 0.5;
            let u = ((b[1] - c[1]) * (px - c[0]) + (c[0] - b[0]) * (py - c[1])) / denominator;
            let v = ((c[1] - a[1]) * (px - c[0]) + (a[0] - c[0]) * (py - c[1])) / denominator;
            let w = 1.0 - u - v;
            if u < -1e-9 || v < -1e-9 || w < -1e-9 {
                continue;
            }
            let depth = (u * a[2] + v * b[2] + w * c[2] + DECAL_BIAS) as f32;
            let at = row + x;
            if depth <= gbuffer.depth[at] || depth <= gbuffer.decal_depth[at] {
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
            gbuffer.decal_depth[at] = depth;
            gbuffer.decal_rgb[at] = color;
            gbuffer.decal_alpha[at] = alpha;
        }
    }
}

fn sample_decal(image: &Image, uv: [f64; 2]) -> ([f32; 3], f32) {
    let width = image.width.max(1);
    let height = image.height.max(1);
    let x = uv[0].clamp(0.0, 1.0) * f64::from(width - 1);
    let y = (1.0 - uv[1].clamp(0.0, 1.0)) * f64::from(height - 1);
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let tx = x - f64::from(x0);
    let ty = y - f64::from(y0);
    // Interpolate premultiplied linear colour. Fully transparent texels may
    // have arbitrary RGB, so they must not tint the edge of a decal.
    let mut color = [0.0_f32; 3];
    let mut alpha = 0.0_f32;
    for (index, (px, py)) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)]
        .into_iter()
        .enumerate()
    {
        let pixel = image.pixel(px, py);
        let weight_x = if index % 2 == 0 { 1.0 - tx } else { tx };
        let weight_y = if index < 2 { 1.0 - ty } else { ty };
        let weight = (weight_x * weight_y) as f32 * (f32::from(pixel[3]) / 255.0);
        if weight == 0.0 {
            continue;
        }
        let linear = srgb_to_linear([pixel[0], pixel[1], pixel[2]]);
        for (sum, channel) in color.iter_mut().zip(linear) {
            *sum += channel as f32 * weight;
        }
        alpha += weight;
    }
    // Both shading paths consume straight RGB and apply coverage once.
    if alpha > 0.0 {
        color = color.map(|channel| channel / alpha);
    }
    (color, alpha.clamp(0.0, 1.0))
}

// ---------------------------------------------------------------------------
// Shading
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn shade(
    prepared: &Prepared,
    gbuffer: &Gbuffer,
    index: usize,
    x: usize,
    y: usize,
    scale: f64,
    origin: [f64; 2],
    sun: [f64; 3],
    shadow_strength: f64,
    background: [f32; 4],
) -> [f32; 4] {
    let surface_index = gbuffer.surface[index];
    if surface_index == BACKGROUND {
        return background;
    }
    let surface = &prepared.surfaces[surface_index as usize];
    let depth = f64::from(gbuffer.depth[index]);
    let world = unproject(
        f64::from(x as u32) + 0.5,
        f64::from(y as u32) + 0.5,
        depth,
        scale,
        origin,
    );
    let normal = surface.normal;
    let mut albedo = surface.albedo;
    if let Some(texture) = &surface.texture {
        if texture.space == TextureSpace::World
            && texture.texels_per_block.is_none()
            && texture.image.is_none()
        {
            albedo = texture.shade(albedo, world);
        } else {
            let (local_point, local_normal) =
                if texture.space == TextureSpace::Local && surface.local_frame != NO_LOCAL_FRAME {
                    let (frame, lnorm) = prepared.local_frames[surface.local_frame as usize];
                    (Some(frame.to_local(world)), Some(lnorm))
                } else {
                    (None, None)
                };
            albedo = scene_render::eval_texture_albedo(
                texture,
                albedo,
                world,
                normal,
                local_point,
                local_normal,
            );
        }
    }
    let mut linear = srgb_to_linear(albedo);
    let decal_alpha = gbuffer.decal_alpha[index];
    if decal_alpha > 0.0 {
        let decal = gbuffer.decal_rgb[index];
        for channel in 0..3 {
            linear[channel] = linear[channel] * (1.0 - f64::from(decal_alpha))
                + f64::from(decal[channel]) * f64::from(decal_alpha);
        }
    }
    if surface.emissive {
        return [linear[0] as f32, linear[1] as f32, linear[2] as f32, 1.0];
    }
    let offset = [
        world[0] + normal[0] * 0.02,
        world[1] + normal[1] * 0.02,
        world[2] + normal[2] * 0.02,
    ];
    let hash = hash_pixel(x, y);
    let contact = ambient_occlusion(
        prepared,
        offset,
        normal,
        hash,
        surface.occluder,
        AO_RADIUS,
        AO_STRENGTH,
    );
    let sky_visibility = sky_visibility(prepared, offset, normal, hash, surface.occluder);
    let sky_factor = SKY_FLOOR + (1.0 - SKY_FLOOR) * sky_visibility;
    let ao = contact * sky_factor;
    let ndl = (normal[0] * sun[0] + normal[1] * sun[1] + normal[2] * sun[2]).max(0.0);
    let sunlight = if ndl > 0.0 && shadow_strength > 0.0 {
        let visible = sun_visibility(prepared, offset, sun, hash, surface.occluder);
        // Shadow opacity scales the blocked fraction of the sun disc.
        (1.0 - (1.0 - visible) * shadow_strength).max(0.0)
    } else {
        1.0
    };
    let sky = SKY_BASE + SKY_ANGLE * (0.5 + 0.5 * normal[2]);
    let mut light = [0.0; 3];
    for channel in 0..3 {
        light[channel] =
            SKY_TINT[channel] * sky * ao + SUN_TINT[channel] * SUN_STRENGTH * ndl * sunlight;
    }
    [
        (linear[0] * light[0] * EXPOSURE).clamp(0.0, 1.0) as f32,
        (linear[1] * light[1] * EXPOSURE).clamp(0.0, 1.0) as f32,
        (linear[2] * light[2] * EXPOSURE).clamp(0.0, 1.0) as f32,
        1.0,
    ]
}

fn ambient_occlusion(
    prepared: &Prepared,
    origin: [f64; 3],
    normal: [f64; 3],
    hash: f64,
    skip: Option<usize>,
    radius: f64,
    strength: f64,
) -> f64 {
    ambient_occlusion_bvh(
        &prepared.bvh,
        &prepared.occluders,
        origin,
        normal,
        hash,
        skip,
        radius,
        strength,
    )
}

#[allow(clippy::too_many_arguments)]
fn ambient_occlusion_bvh(
    bvh: &Bvh,
    occluders: &[Aabb],
    origin: [f64; 3],
    normal: [f64; 3],
    hash: f64,
    skip: Option<usize>,
    radius: f64,
    strength: f64,
) -> f64 {
    let (tangent, bitangent) = basis(normal);
    let mut occlusion = 0.0;
    for sample in 0..AO_SAMPLES {
        let stratum = (sample as f64 + 0.5) / AO_SAMPLES as f64;
        let angle = (hash + sample as f64 * GOLDEN_ANGLE).fract() * std::f64::consts::TAU;
        let sample_radius = stratum.sqrt();
        let local = [
            sample_radius * angle.cos(),
            sample_radius * angle.sin(),
            (1.0 - stratum).sqrt(),
        ];
        let direction = normalize([
            tangent[0] * local[0] + bitangent[0] * local[1] + normal[0] * local[2],
            tangent[1] * local[0] + bitangent[1] * local[1] + normal[1] * local[2],
            tangent[2] * local[0] + bitangent[2] * local[1] + normal[2] * local[2],
        ]);
        if let Some(hit) = bvh.nearest(occluders, origin, direction, radius, skip) {
            occlusion += (1.0 - hit / radius).max(0.0);
        }
    }
    (1.0 - strength * occlusion / AO_SAMPLES as f64).clamp(0.0, 1.0)
}

/// Fraction of a cosine-weighted sky hemisphere that is not blocked.
///
/// This is what darkens the floor under a tabletop: the table is far outside
/// a contact-AO radius, but it still hides most of the sky.
fn sky_visibility(
    prepared: &Prepared,
    origin: [f64; 3],
    normal: [f64; 3],
    hash: f64,
    skip: Option<usize>,
) -> f64 {
    sky_visibility_bvh(
        &prepared.bvh,
        &prepared.occluders,
        origin,
        normal,
        hash,
        skip,
    )
}

fn sky_visibility_bvh(
    bvh: &Bvh,
    occluders: &[Aabb],
    origin: [f64; 3],
    normal: [f64; 3],
    hash: f64,
    skip: Option<usize>,
) -> f64 {
    let (tangent, bitangent) = basis(normal);
    let mut visible = 0;
    for sample in 0..SKY_SAMPLES {
        let stratum = (sample as f64 + 0.5) / SKY_SAMPLES as f64;
        let angle = (hash + sample as f64 * GOLDEN_ANGLE).fract() * std::f64::consts::TAU;
        let radius = stratum.sqrt();
        let local = [
            radius * angle.cos(),
            radius * angle.sin(),
            (1.0 - stratum).sqrt(),
        ];
        let direction = normalize([
            tangent[0] * local[0] + bitangent[0] * local[1] + normal[0] * local[2],
            tangent[1] * local[0] + bitangent[1] * local[1] + normal[1] * local[2],
            tangent[2] * local[0] + bitangent[2] * local[1] + normal[2] * local[2],
        ]);
        if !bvh.occluded(occluders, origin, direction, SKY_RADIUS, skip) {
            visible += 1;
        }
    }
    f64::from(visible) / SKY_SAMPLES as f64
}

fn sun_visibility(
    prepared: &Prepared,
    origin: [f64; 3],
    sun: [f64; 3],
    hash: f64,
    skip: Option<usize>,
) -> f64 {
    sun_visibility_bvh(&prepared.bvh, &prepared.occluders, origin, sun, hash, skip)
}

fn sun_visibility_bvh(
    bvh: &Bvh,
    occluders: &[Aabb],
    origin: [f64; 3],
    sun: [f64; 3],
    hash: f64,
    skip: Option<usize>,
) -> f64 {
    let (tangent, bitangent) = basis(sun);
    let spread = (SUN_SOFTNESS_DEGREES * std::f64::consts::PI / 180.0).tan();
    let mut visible = 0;
    for sample in 0..SUN_SAMPLES {
        let stratum = (sample as f64 + 0.5) / SUN_SAMPLES as f64;
        let angle = (hash + sample as f64 * GOLDEN_ANGLE).fract() * std::f64::consts::TAU;
        let radius = stratum.sqrt() * spread;
        let direction = normalize([
            sun[0] + tangent[0] * radius * angle.cos() + bitangent[0] * radius * angle.sin(),
            sun[1] + tangent[1] * radius * angle.cos() + bitangent[1] * radius * angle.sin(),
            sun[2] + tangent[2] * radius * angle.cos() + bitangent[2] * radius * angle.sin(),
        ]);
        if !bvh.occluded(occluders, origin, direction, 1_000.0, skip) {
            visible += 1;
        }
    }
    f64::from(visible) / SUN_SAMPLES as f64
}

fn basis(normal: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let axis = if normal[2].abs() < 0.9 {
        [0.0, 0.0, 1.0]
    } else {
        [0.0, 1.0, 0.0]
    };
    let tangent = normalize(cross(normal, axis));
    let bitangent = cross(normal, tangent);
    (tangent, bitangent)
}

fn cross(left: [f64; 3], right: [f64; 3]) -> [f64; 3] {
    [
        left[1] * right[2] - left[2] * right[1],
        left[2] * right[0] - left[0] * right[2],
        left[0] * right[1] - left[1] * right[0],
    ]
}

fn normalize(vector: [f64; 3]) -> [f64; 3] {
    let length = (vector[0] * vector[0] + vector[1] * vector[1] + vector[2] * vector[2]).sqrt();
    if length < 1e-12 {
        [0.0, 0.0, 1.0]
    } else {
        [vector[0] / length, vector[1] / length, vector[2] / length]
    }
}

fn unproject(px: f64, py: f64, depth: f64, scale: f64, origin: [f64; 2]) -> [f64; 3] {
    let a = (px + origin[0]) / scale;
    let b = (py + origin[1]) / scale;
    let sum = (depth + b) * (2.0 / 3.0);
    let z = sum * 0.5 - b;
    [f64::midpoint(sum, a), f64::midpoint(sum, -a), z]
}

fn hash_pixel(x: usize, y: usize) -> f64 {
    let mut value = (x as u32)
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add((y as u32).wrapping_mul(0x85EB_CA77))
        .wrapping_add(0xC2B2_AE3D);
    value ^= value >> 15;
    value = value.wrapping_mul(0x2C1B_3C6D);
    value ^= value >> 12;
    value = value.wrapping_mul(0x297A_2D39);
    value ^= value >> 15;
    f64::from(value) / (f64::from(u32::MAX) + 1.0)
}

// ---------------------------------------------------------------------------
// Filtering and colour
// ---------------------------------------------------------------------------

fn downsample(pixels: &[[f32; 4]], width: usize, height: usize, factor: usize) -> Image {
    let out_width = width / factor;
    let out_height = height / factor;
    let mut rgba = vec![0_u8; out_width * out_height * 4];
    let samples = (factor * factor) as f32;
    for y in 0..out_height {
        for x in 0..out_width {
            let mut sum = [0.0_f64; 4];
            for sy in 0..factor {
                for sx in 0..factor {
                    let pixel = pixels[(y * factor + sy) * width + x * factor + sx];
                    let alpha = f64::from(pixel[3]);
                    sum[0] += f64::from(pixel[0]) * alpha;
                    sum[1] += f64::from(pixel[1]) * alpha;
                    sum[2] += f64::from(pixel[2]) * alpha;
                    sum[3] += alpha;
                }
            }
            let alpha = sum[3] / f64::from(samples);
            let at = (y * out_width + x) * 4;
            if alpha > 1e-6 {
                let inverse = 1.0 / sum[3];
                for channel in 0..3 {
                    rgba[at + channel] = linear_to_srgb((sum[channel] * inverse) as f32);
                }
            }
            rgba[at + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    Image {
        width: out_width as u32,
        height: out_height as u32,
        rgba,
    }
}

fn srgb_to_linear(color: [u8; 3]) -> [f64; 3] {
    [
        srgb_channel_to_linear(f64::from(color[0]) / 255.0),
        srgb_channel_to_linear(f64::from(color[1]) / 255.0),
        srgb_channel_to_linear(f64::from(color[2]) / 255.0),
    ]
}

fn srgb_channel_to_linear(value: f64) -> f64 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(value: f32) -> u8 {
    let value = f64::from(value.clamp(0.0, 1.0));
    let srgb = if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    };
    (srgb * 255.0).round().clamp(0.0, 255.0) as u8
}

// ---------------------------------------------------------------------------
// Sprite contact shadow
// ---------------------------------------------------------------------------

fn add_contact_shadow(
    image: &mut Image,
    object: &CompiledObject,
    rotation: u16,
    angle: f64,
    scale: u32,
    origin: [f64; 2],
    shadow: scene_core::Shadow,
) {
    if shadow.reach <= 0.0 || shadow.strength <= 0.0 {
        return;
    }
    let reach = (shadow.reach / 0.4).clamp(0.0, 8.0);
    let corners = [
        [0.0, 0.0],
        [object.width, 0.0],
        [0.0, object.depth],
        [object.width, object.depth],
    ];
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    for corner in corners {
        let (x, y) = scene_core::rotate_degrees(corner[0], corner[1], angle);
        let (x, y) = rotate_xy(x, y, object.width, object.depth, rotation);
        let point = project_point([x, y, 0.0], f64::from(scale));
        min[0] = min[0].min(point[0]);
        min[1] = min[1].min(point[1]);
        max[0] = max[0].max(point[0]);
        max[1] = max[1].max(point[1]);
    }
    let center = [
        min[0].midpoint(max[0]) - origin[0],
        min[1].midpoint(max[1]) - origin[1],
    ];
    let radius_x = ((max[0] - min[0]) * 0.5 * 0.92 * reach).max(0.5);
    let radius_y = ((max[1] - min[1]) * 0.5 * 0.92 * reach).max(0.5);
    let low_x = (center[0] - radius_x - 1.0).floor().max(0.0) as u32;
    let high_x = (center[0] + radius_x + 1.0)
        .ceil()
        .min(f64::from(image.width)) as u32;
    let low_y = (center[1] - radius_y - 1.0).floor().max(0.0) as u32;
    let high_y = (center[1] + radius_y + 1.0)
        .ceil()
        .min(f64::from(image.height)) as u32;
    for y in low_y..high_y {
        for x in low_x..high_x {
            let dx = (f64::from(x) + 0.5 - center[0]) / radius_x;
            let dy = (f64::from(y) + 0.5 - center[1]) / radius_y;
            let distance = dx.hypot(dy);
            if distance >= 1.0 {
                continue;
            }
            let t = 1.0 - distance;
            let alpha = 0.30 * shadow.strength * t * t * (3.0 - 2.0 * t);
            if alpha <= 0.002 {
                continue;
            }
            let at = ((y * image.width + x) * 4) as usize;
            if image.rgba[at + 3] != 0 {
                continue;
            }
            image.rgba[at] = 10;
            image.rgba[at + 1] = 12;
            image.rgba[at + 2] = 16;
            image.rgba[at + 3] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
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
    fn decal_filtering_preserves_partial_opacity_and_ignores_transparent_rgb() {
        // A translucent red texel next to a fully transparent blue one.
        let image = Image {
            width: 2,
            height: 1,
            rgba: vec![180, 0, 0, 128, 0, 0, 255, 0],
        };
        for (u, coverage) in [(0.0, 128.0), (0.5, 64.0)] {
            let (rgb, alpha) = sample_decal(&image, [u, 0.5]);
            assert!((alpha - coverage / 255.0).abs() < 1e-6);
            assert_eq!(rgb.map(linear_to_srgb), [180, 0, 0]);
        }
    }

    #[test]
    fn shadow_strength_only_changes_occluded_direct_light() {
        let scene = compile(
            "version 1; object block (2,2) { box at (0,0,0) size (2,2,3) material wood; }
             render iso; scale 4; canvas (8,8,4); sun (180,45); place block at (2,3,0);",
        );
        let options = MaquetteOptions { supersample: 1 };
        let pixel_art = |scene: &SceneGraph, options| {
            crate::render_pixel_art(scene, options, crate::PixelPalette::Classic)
        };
        for render in [render_maquette, render_loft, pixel_art] {
            let draw = |floor, strength| {
                let mut graph = scene.clone();
                if floor {
                    graph.floor = Some("wood".to_owned());
                }
                graph.shadow.strength = strength;
                render(&graph, options).unwrap().rgba
            };
            // An isolated box cannot cast a shadow on itself.
            let unobstructed = draw(false, 1.0);
            assert!(
                draw(false, 0.0) == unobstructed,
                "disabling shadows must keep direct light"
            );
            assert!(
                draw(false, 4.0) == unobstructed,
                "strong shadows must not brighten the sun"
            );
            // With a floor the same box blocks light on one side.
            assert!(
                draw(true, 0.0) != draw(true, 1.0),
                "the box must cast a shadow"
            );
        }
    }

    #[test]
    fn loft_passes_light_through_visible_glass_but_not_its_frame() {
        let scene = compile(
            "version 1; object window (6,1) { box at (0,0,0) size (6,1,6) material glass; box at (3,0,0) size (1,1,6) material wood; } render iso; scale 5; place window at (0,0,0);",
        );
        let hit = |p: &Prepared, x| {
            p.bvh
                .occluded(&p.occluders, [x, 4., 2.], [0., -1., 0.], 10., None)
        };
        let loft = prepare_with(&scene, true).unwrap();
        assert!(!hit(&loft, 1.));
        assert!(hit(&loft, 3.5));
        assert!(hit(&prepare(&scene).unwrap(), 1.));
        let options = MaquetteOptions { supersample: 2 };
        let still = render_loft(&scene, options).unwrap();
        let (base, normals) = loft_layers(&scene, options).unwrap();
        assert_eq!(base.rgba, still.rgba);
        assert!(base.rgba.chunks_exact(4).all(|p| matches!(p[3], 0 | 255)));
        assert!(base.rgba.chunks_exact(4).filter(|p| p[2] > p[0]).count() > 100);
        assert!(
            base.rgba
                .chunks_exact(4)
                .zip(normals.rgba.chunks_exact(4))
                .any(|(px, n)| px[3] == 255 && n[3] == 0)
        );
    }

    #[test]
    fn curved_occluders_leave_their_bounds_corners_clear() {
        let scene = compile(
            "version 1; object item (4,4) { cyl at (2,2,0) radius 2 height 5; } render iso; scale 4; place item at (0,0,0);",
        );
        let prepared = prepare(&scene).unwrap();
        let hits = |x, y| {
            prepared
                .bvh
                .nearest(&prepared.occluders, [x, y, 6.0], [0., 0., -1.], 10., None)
        };
        assert!(hits(0.1, 0.1).is_none());
        assert_eq!(hits(2., 2.), Some(1.));
    }

    #[test]
    fn soft_preview_keeps_matching_silhouettes_on_a_colour_background() {
        let scene = compile(
            "version 1; object item (4,4) { slantbox at (0,0,0) size (2,2,4) offset (2,1); } render iso; scale 6; background #aabbcc; place item at (0,0,0);",
        );
        let (base, normals) = maquette_layers(&scene, MaquetteOptions { supersample: 2 }).unwrap();
        assert_eq!(base.pixel(0, 0)[3], 0);
        assert_eq!((base.width, base.height), (normals.width, normals.height));
        assert!(base.rgba.chunks_exact(4).any(|p| p[3] == 255));
        for (color, normal) in base.rgba.chunks_exact(4).zip(normals.rgba.chunks_exact(4)) {
            assert_eq!(color[3], normal[3]);
        }
    }

    #[test]
    fn supersampling_produces_fractional_edges_and_is_deterministic() {
        let scene = compile(
            r"
            version 1;
            object crate (2, 2) { box at (0, 0, 0) size (2, 2, 2) material wood; }
            render iso;
            scale 8;
            place crate at (0, 0, 0);
            ",
        );
        let object = &scene.instances[0].object;
        let sprite = render_maquette_sprite(
            object,
            0,
            0.0,
            8,
            &scene.materials,
            true,
            Light::default(),
            scene_core::Shadow::default(),
            MaquetteOptions { supersample: 4 },
        )
        .expect("sprite renders");
        let again = render_maquette_sprite(
            object,
            0,
            0.0,
            8,
            &scene.materials,
            true,
            Light::default(),
            scene_core::Shadow::default(),
            MaquetteOptions { supersample: 4 },
        )
        .expect("sprite renders again");
        assert_eq!(sprite.image.rgba, again.image.rgba);
        assert!(
            sprite
                .image
                .rgba
                .chunks_exact(4)
                .any(|pixel| pixel[3] > 0 && pixel[3] < 255),
            "supersampled silhouette should have partial alpha"
        );
        assert!(
            sprite
                .image
                .rgba
                .chunks_exact(4)
                .any(|pixel| pixel[3] == 255),
            "the object body should be opaque"
        );
    }

    #[test]
    fn a_maquette_sprite_keeps_the_pixel_frame_and_anchor() {
        let scene = compile(
            r"
            version 1;
            object crate (2, 2) { box at (0, 0, 0) size (2, 2, 2) material wood; }
            render iso;
            scale 8;
            place crate at (0, 0, 0);
            ",
        );
        let object = &scene.instances[0].object;
        let pixel = crate::render_object_sprite_with(object, 0, 0.0, 8, &scene.materials, true)
            .expect("pixel sprite renders");
        let maquette = render_maquette_sprite(
            object,
            0,
            0.0,
            8,
            &scene.materials,
            true,
            Light::default(),
            scene_core::Shadow::default(),
            MaquetteOptions { supersample: 4 },
        )
        .expect("maquette sprite renders");
        assert_eq!(
            (pixel.image.width, pixel.image.height),
            (maquette.image.width, maquette.image.height)
        );
        assert_eq!(pixel.anchor, maquette.anchor);
    }

    #[test]
    fn voxel_maquette_keeps_the_frame_and_changes_the_surface() {
        let scene = compile(
            r"
            version 1;
            object pillar (2, 2) { cyl at (1, 1, 0) radius 0.9 height 3 material wood; }
            render iso;
            scale 8;
            canvas (6, 6, 3);
            floor wood;
            place pillar at (1, 1, 0);
            ",
        );
        let options = MaquetteOptions { supersample: 2 };
        let smooth = render_maquette(&scene, options).expect("maquette renders");
        let voxel = render_voxel_maquette(&scene, 4.0, options).expect("voxel maquette renders");
        assert_eq!(
            (smooth.width, smooth.height),
            (voxel.width, voxel.height),
            "the frame is shared"
        );
        assert_ne!(smooth.rgba, voxel.rgba, "the surfaces differ");
        assert!(
            voxel
                .rgba
                .chunks_exact(4)
                .any(|pixel| pixel[3] > 0 && pixel[3] < 255),
            "supersampled edges should have partial alpha"
        );
        assert!(
            voxel.rgba.chunks_exact(4).any(|pixel| pixel[3] == 255),
            "the body should be opaque"
        );
        let again = render_voxel_maquette(&scene, 4.0, options).expect("renders again");
        assert_eq!(voxel.rgba, again.rgba, "the render is deterministic");
    }

    #[test]
    fn the_supersample_factor_changes_edges_not_the_frame() {
        let scene = compile(
            r"
            version 1;
            object crate (2, 2) { box at (0, 0, 0) size (2, 2, 2) material wood; }
            render iso;
            scale 8;
            place crate at (0, 0, 0);
            ",
        );
        let object = &scene.instances[0].object;
        let one = render_maquette_sprite(
            object,
            0,
            0.0,
            8,
            &scene.materials,
            false,
            Light::default(),
            scene_core::Shadow::default(),
            MaquetteOptions { supersample: 1 },
        )
        .expect("renders");
        let four = render_maquette_sprite(
            object,
            0,
            0.0,
            8,
            &scene.materials,
            false,
            Light::default(),
            scene_core::Shadow::default(),
            MaquetteOptions { supersample: 4 },
        )
        .expect("renders");
        assert_eq!(
            (one.image.width, one.image.height),
            (four.image.width, four.image.height)
        );
        assert_ne!(one.image.rgba, four.image.rgba);
    }
}
