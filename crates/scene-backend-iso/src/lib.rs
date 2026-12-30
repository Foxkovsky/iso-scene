//! 2:1 isometric raster backend.
//!
//! The backend turns the scene graph into flat coloured polygons, rasterizes
//! them with a z-buffer and returns an RGBA image. Materials are loaded from
//! built-in palettes or TOML files referenced by the scene graph.

#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rayon::prelude::*;
use scene_core::{CompiledObject, Instance, PartFrame, Primitive, SceneGraph, rotate_xy};
mod maquette;
pub use maquette::{loft_layers, render_loft, render_loft_sprite, render_loft_with_origin};
mod pixelart;
pub use pixelart::{
    PixelPalette, pixel_art_layers, render_pixel_art, render_pixel_art_with_origin,
};
mod relight;
mod shadows;

pub use relight::{RenderPass, render_pass};

pub use maquette::{
    FrozenAssets, MAX_SUPERSAMPLE, MaquetteOptions, maquette_layers, render_filter_base_gbuffer,
    render_filtered, render_filtered_layers, render_filtered_sprite, render_gbuffer,
    render_gbuffer_with_assets, render_lit_sprite, render_maquette, render_maquette_sprite,
    render_maquette_with_origin, render_voxel_maquette,
};

/// Render an isometric scene in any [`Style`], returning both the image and its
/// pixel origin (top-left offset subtracted from projected world points).
///
/// # Errors
///
/// Returns the diagnostics of the selected style renderer.
pub fn render_style_with_origin(
    scene: &SceneGraph,
    style: Style,
    options: MaquetteOptions,
) -> Result<(Image, [f64; 2]), Diagnostic> {
    match style {
        Style::Pixel => render_with_origin(scene),
        Style::Maquette => render_maquette_with_origin(scene, options),
        Style::PixelArt(palette) => render_pixel_art_with_origin(scene, options, palette),
        Style::Loft => render_loft_with_origin(scene, options),
    }
}

use scene_render::{
    Framebuffer, ImageMap, MeshFace, Palette, ShadeMap, Shape, Texture, TextureSpace, builtin,
    read_png, region_of,
};
use scene_syntax::Diagnostic;
use scene_syntax::ast::{Background, RenderKind};

/// Rendered image (shared with the other backends).
pub type IsoImage = scene_render::Image;
use scene_render::Image;

/// Longest side of a rendered image, in pixels (`docs/spec.md` §9).
pub const MAX_OUTPUT_SIDE: usize = 8_192;
/// Most pixels in a rendered image (`docs/spec.md` §9).
pub const MAX_OUTPUT_PIXELS: usize = 16_000_000;
const MARGIN: f64 = 2.0;
/// Depth lift for flat decals, in blocks. The decal sits exactly on its wall;
/// the bias keeps the z-buffer from rejecting it as coplanar.
const DECAL_BIAS: f64 = 0.01;

/// Raster style of the isometric backend.
///
/// [`Style::Pixel`] is the original flat pixel-art renderer and the default.
/// [`Style::Maquette`] is the opt-in smooth renderer in [`render_maquette`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    /// Flat pixel art with hard one-pixel inks.
    #[default]
    Pixel,
    /// Lit pixel art with a fixed set of colour ramps.
    PixelArt(PixelPalette),
    /// Native ink contours and warm, stepped illumination.
    Loft,
    /// Supersampled matte render with soft shadows and ambient occlusion.
    Maquette,
}

impl Style {
    /// Parse a command-line style name.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "pixel" => Some(Self::Pixel),
            "pixel-art" => Some(Self::PixelArt(PixelPalette::default())),
            "loft" => Some(Self::Loft),
            "maquette" => Some(Self::Maquette),
            _ => None,
        }
    }

    /// Apply a palette override after parsing the style, in either flag order.
    /// # Errors
    /// The override is only valid for pixel-art.
    pub fn with_palette(self, palette: Option<&str>) -> Result<Self, &'static str> {
        match (self, palette) {
            (_, None) => Ok(self),
            (Self::PixelArt(_), Some("32")) => Ok(Self::PixelArt(PixelPalette::Compact)),
            (Self::PixelArt(_), Some("64")) => Ok(Self::PixelArt(PixelPalette::Classic)),
            (Self::PixelArt(_), Some("128")) => Ok(Self::PixelArt(PixelPalette::Extended)),
            (Self::PixelArt(_), _) => Err("palette must be 32, 64 or 128"),
            _ => Err("palette requires the pixel-art style"),
        }
    }

    /// Default lighting samples per axis.
    #[must_use]
    pub fn supersample(self) -> u32 {
        if matches!(self, Self::PixelArt(_) | Self::Loft) {
            2
        } else {
            4
        }
    }

    /// Name used on the command line and in the manifest.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Pixel => "pixel",
            Self::PixelArt(_) => "pixel-art",
            Self::Loft => "loft",
            Self::Maquette => "maquette",
        }
    }
}

/// Project a world point to isometric screen coordinates.
///
/// `screen_x = (x - y) * scale`, `screen_y = ((x + y) / 2 - z) * scale`.
#[must_use]
pub fn project_point(point: [f64; 3], scale: f64) -> [f64; 2] {
    [
        (point[0] - point[1]) * scale,
        (point[0].midpoint(point[1]) - point[2]) * scale,
    ]
}

/// View depth for the iso camera: larger is closer.
#[must_use]
pub fn view_depth(point: [f64; 3]) -> f64 {
    point[0] + point[1] + point[2]
}

/// Render a scene and also return the pixel origin of the canvas.
///
/// # Errors
///
/// Returns the same diagnostics as [`render`].
pub fn render_with_origin(scene: &SceneGraph) -> Result<(IsoImage, [f64; 2]), Diagnostic> {
    let rendered = render_internal(scene, MARGIN)?;
    Ok((rendered.image, rendered.origin))
}

/// Render a scene with the 2:1 isometric backend.
///
/// # Errors
///
/// Returns `E0601` for material files (not implemented yet), `E0602` for an
/// oversized image, and `E0604` for a non-iso render kind.
pub fn render(scene: &SceneGraph) -> Result<IsoImage, Diagnostic> {
    Ok(render_internal(scene, MARGIN)?.image)
}

/// A single rendered object with the pixel position of its local origin.
#[derive(Clone, Debug)]
pub struct Sprite {
    pub image: Image,
    pub anchor: [f64; 2],
}

struct Rendered {
    image: Image,
    origin: [f64; 2],
}

/// Render one object (already rotated) into a transparent sprite.
///
/// # Errors
///
/// Returns the same diagnostics as [`render`].
pub fn render_object_sprite(
    object: &CompiledObject,
    rotation: u16,
    scale: u32,
    materials: &BTreeMap<String, PathBuf>,
) -> Result<Sprite, Diagnostic> {
    render_object_sprite_at(object, rotation, 0.0, scale, materials)
}

/// Render one object at a quarter turn plus an extra yaw around its origin.
///
/// The extra yaw is what `animate` uses for a door opening: the hinge stays at
/// the object's local `(0, 0)` while the leaf turns by `angle` degrees.
///
/// # Errors
///
/// Returns the same diagnostics as [`render`].
pub fn render_object_sprite_at(
    object: &CompiledObject,
    rotation: u16,
    angle: f64,
    scale: u32,
    materials: &BTreeMap<String, PathBuf>,
) -> Result<Sprite, Diagnostic> {
    render_object_sprite_with(object, rotation, angle, scale, materials, true)
}

/// [`render_object_sprite_at`] under a scene light instead of the defaults.
///
/// # Errors
///
/// Returns the same diagnostics as [`render`].
#[allow(clippy::too_many_arguments)]
pub fn render_object_sprite_at_light(
    object: &CompiledObject,
    rotation: u16,
    angle: f64,
    scale: u32,
    materials: &BTreeMap<String, PathBuf>,
    light: scene_render::material::Light,
    shadow: scene_core::Shadow,
    halo: scene_core::Halo,
) -> Result<Sprite, Diagnostic> {
    render_object_sprite_with_light(
        object, rotation, angle, scale, materials, true, light, shadow, halo,
    )
}

/// Like [`render_object_sprite_at`], with the baked contact shadow optional
/// (a game that draws its own shadows wants the bare object).
///
/// # Errors
///
/// Returns the same diagnostics as [`render`].
pub fn render_object_sprite_with(
    object: &CompiledObject,
    rotation: u16,
    angle: f64,
    scale: u32,
    materials: &BTreeMap<String, PathBuf>,
    shadow: bool,
) -> Result<Sprite, Diagnostic> {
    render_object_sprite_with_light(
        object,
        rotation,
        angle,
        scale,
        materials,
        shadow,
        scene_render::material::Light::default(),
        scene_core::Shadow::default(),
        scene_core::Halo::default(),
    )
}

/// [`render_object_sprite_with`] under a scene light instead of the defaults.
///
/// # Errors
///
/// Returns the same diagnostics as [`render`].
#[allow(clippy::too_many_arguments)]
pub fn render_object_sprite_with_light(
    object: &CompiledObject,
    rotation: u16,
    angle: f64,
    scale: u32,
    materials: &BTreeMap<String, PathBuf>,
    shadow: bool,
    light: scene_render::material::Light,
    contact_shadow: scene_core::Shadow,
    halo: scene_core::Halo,
) -> Result<Sprite, Diagnostic> {
    let graph = SceneGraph {
        render: RenderKind::Iso,
        shadow: contact_shadow,
        halo,
        floor: None,
        scale,
        canvas: None,
        sun: light.sun,
        ambient: light.ambient,
        background: Background::Transparent,
        materials: materials.clone(),
        instances: vec![Instance {
            object: Arc::new(object.clone()),
            at: [0.0, 0.0, 0.0],
            rotation,
            angle,
        }],
        bounds: object.local_bounds(),
        animations: Vec::new(),
        animation_frame: None,
    };
    let rendered = render_internal(&graph, MARGIN)?;
    // The yaw turns around the local origin, so the origin stays put.
    let (x, y) = rotate_xy(0.0, 0.0, object.width, object.depth, rotation);
    let screen = project_point([x, y, 0.0], f64::from(scale));
    let mut image = rendered.image;
    if shadow {
        add_contact_shadow(
            &mut image,
            object,
            rotation,
            angle,
            scale,
            rendered.origin,
            contact_shadow,
        );
    }
    Ok(Sprite {
        image,
        anchor: [
            screen[0] - rendered.origin[0],
            screen[1] - rendered.origin[1],
        ],
    })
}

/// Bake a soft contact shadow under the object into its sprite.
///
/// Tiled draws the sprite as-is, so the shadow travels with it and costs
/// nothing at runtime. The shadow is drawn only where the sprite is still
/// transparent, which keeps the object itself untouched.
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
    let radius_x = ((max[0] - min[0]) / 2.0 * 0.92 * reach).max(0.5);
    let radius_y = ((max[1] - min[1]) / 2.0 * 0.92 * reach).max(0.5);
    let color = [10.0, 12.0, 16.0];
    // Outside `center ± radius` the L1 distance is at least 1 and nothing is
    // drawn, so only that box (plus a pixel) is visited.
    let span = |center: f64, radius: f64, size: u32| {
        let low = (center - radius - 1.0).floor().max(0.0);
        let high = (center + radius + 1.0).ceil().min(f64::from(size));
        (low as u32, (high as u32).max(low as u32))
    };
    let (left, right) = span(center[0], radius_x, image.width);
    let (top, bottom) = span(center[1], radius_y, image.height);
    for y in top..bottom {
        for x in left..right {
            let dx = (f64::from(x) + 0.5 - center[0]).abs() / radius_x;
            let dy = (f64::from(y) + 0.5 - center[1]).abs() / radius_y;
            // The footprint projects to a diamond, so use an L1 falloff.
            let distance = dx + dy;
            if distance >= 1.0 {
                continue;
            }
            let alpha = 0.36 * shadow.strength * (1.0 - distance).powf(1.2);
            if alpha <= 0.004 {
                continue;
            }
            let index = ((y * image.width + x) * 4) as usize;
            if image.rgba[index + 3] != 0 {
                continue;
            }
            image.rgba[index] = color[0] as u8;
            image.rgba[index + 1] = color[1] as u8;
            image.rgba[index + 2] = color[2] as u8;
            image.rgba[index + 3] = (alpha * 255.0).round() as u8;
        }
    }
}

fn render_internal(scene: &SceneGraph, margin: f64) -> Result<Rendered, Diagnostic> {
    let frame = prepare(scene, margin)?;
    let mut framebuffer = Framebuffer::new(frame.width, frame.height, frame.background);
    framebuffer.draw(&frame.shapes);
    Ok(frame.finish(framebuffer))
}

/// A scene turned into drawing commands, before rasterization.
struct Prepared {
    width: usize,
    height: usize,
    origin: [f64; 2],
    background: [u8; 4],
    shapes: Vec<Shape>,
    /// Instance each shape comes from, parallel to `shapes`.
    owners: Vec<usize>,
    halo: scene_core::Halo,
}

impl Prepared {
    fn finish(&self, framebuffer: Framebuffer) -> Rendered {
        let (rgba, glow) = framebuffer.into_parts();
        let mut image = Image {
            width: u32::try_from(self.width).unwrap_or(0),
            height: u32::try_from(self.height).unwrap_or(0),
            rgba,
        };
        let radius = self.halo.radius.round();
        if radius > 0.0 && self.halo.strength > 0.0 {
            scene_render::bloom::apply(&mut image, &glow, radius as usize, self.halo.strength);
        }
        Rendered {
            image,
            origin: self.origin,
        }
    }

    /// Image size and origin, the key under which frames can share a base.
    fn geometry(&self) -> (usize, usize, [u64; 2]) {
        (
            self.width,
            self.height,
            [self.origin[0].to_bits(), self.origin[1].to_bits()],
        )
    }

    /// Shapes not owned by `instance`, in order.
    fn still(&self, instance: usize) -> Vec<Shape> {
        self.shapes
            .iter()
            .zip(&self.owners)
            .filter(|(_, owner)| **owner != instance)
            .map(|(shape, _)| shape.clone())
            .collect()
    }
}

fn prepare(scene: &SceneGraph, margin: f64) -> Result<Prepared, Diagnostic> {
    let mut images = BTreeMap::new();
    preload_decals(scene, &mut images)?;
    prepare_with(scene, margin, &images, RenderPass::Lit)
}

/// Floor dimensions from the canvas or scene bounds, when a floor is set.
fn floor_extent(scene: &SceneGraph) -> Option<(f64, f64)> {
    scene.floor.as_ref()?;
    let width = scene
        .canvas
        .map_or(scene.bounds.max[0], |canvas| {
            canvas[0].max(scene.bounds.max[0])
        })
        .max(1.0);
    let depth = scene
        .canvas
        .map_or(scene.bounds.max[1], |canvas| {
            canvas[1].max(scene.bounds.max[1])
        })
        .max(1.0);
    Some((width, depth))
}

fn cast_shadow_alpha(scene: &SceneGraph) -> u8 {
    (0.3 * scene.shadow.strength.clamp(0.0, 4.0) * 255.0)
        .round()
        .clamp(0.0, 255.0) as u8
}

#[allow(clippy::too_many_lines)]
fn prepare_with(
    scene: &SceneGraph,
    margin: f64,
    images: &BTreeMap<PathBuf, Arc<Image>>,
    pass: RenderPass,
) -> Result<Prepared, Diagnostic> {
    if scene.render != RenderKind::Iso {
        return Err(error(
            "E0604",
            format!("the iso backend cannot render {:?}", scene.render),
        ));
    }

    let palettes = load_palettes(scene)?;
    let mut faces = collect_faces(scene, &palettes, Some(images), pass)?;
    if pass != RenderPass::Lit {
        for face in &mut faces {
            face.texture_tint = [255; 3];
            if pass == RenderPass::Normal {
                face.texture = None;
                if face.image.is_some() {
                    face.color = relight::encode(maquette::face_normal(&face.points));
                }
                // Ink spans adjacent faces. Give a shared edge one stable normal
                // regardless of which face draws the line first.
                face.line = [128, 128, 255];
                if face.inner_strength > 0.0 {
                    face.inner_strength = 1.0;
                }
            }
        }
    }
    let scale = f64::from(scene.scale);
    let glow_margin = if faces.iter().any(|face| face.glow > 0) {
        scene.halo.radius.max(0.0)
    } else {
        0.0
    };
    let (width, height, origin) = scene_size(scene, &faces, margin + glow_margin)?;

    let background = match scene.background {
        Background::Transparent => [0, 0, 0, 0],
        Background::Color(rgb) => [rgb[0], rgb[1], rgb[2], 255],
    };
    let bias = 1.6 / scale;

    // Fills first, then outlines over them, in face order. Projected points
    // of all faces live in one buffer; `starts` delimits each face.
    let mut buffer: Vec<[f64; 3]> = Vec::new();
    let mut starts = Vec::with_capacity(faces.len() + 1);
    for face in &faces {
        starts.push(buffer.len());
        buffer.extend(
            face.points
                .iter()
                .map(|point| project_vertex(*point, scale, origin)),
        );
    }
    starts.push(buffer.len());
    let projected = starts.windows(2).map(|range| &buffer[range[0]..range[1]]);
    let mut shapes = Vec::with_capacity(buffer.len() * 2);
    let mut owners = Vec::with_capacity(buffer.len() * 2);
    for (face, points) in faces.iter().zip(projected.clone()) {
        for index in 1..points.len().saturating_sub(1) {
            let material_image = face.texture.as_ref().and_then(|texture| {
                texture.image.as_ref().map(|image| {
                    let (p0, p1, p2, normal) = if texture.space == TextureSpace::Local {
                        if let Some((frame, local_normal)) = face.local_frame.as_deref() {
                            (
                                frame.to_local(face.points[0]),
                                frame.to_local(face.points[index]),
                                frame.to_local(face.points[index + 1]),
                                *local_normal,
                            )
                        } else {
                            (
                                face.points[0],
                                face.points[index],
                                face.points[index + 1],
                                face.normal,
                            )
                        }
                    } else {
                        (
                            face.points[0],
                            face.points[index],
                            face.points[index + 1],
                            face.normal,
                        )
                    };
                    let aspect = f64::from(image.height.max(1)) / f64::from(image.width.max(1));
                    Box::new(ImageMap {
                        image: Arc::clone(image),
                        uv: [
                            texture.face_uv(p0, normal, image),
                            texture.face_uv(p1, normal, image),
                            texture.face_uv(p2, normal, image),
                        ],
                        quantize_uv: texture
                            .texels_per_block
                            .map(|d| [d * texture.scale, d * texture.scale * aspect]),
                        repeat: true,
                        tint: face.texture_tint,
                        opaque: true,
                        glow: 0,
                    })
                })
            });
            let procedural = face.image.is_none()
                && face
                    .texture
                    .as_ref()
                    .is_none_or(|texture| texture.image.is_none());
            shapes.push(Shape::Triangle {
                points: [points[0], points[index], points[index + 1]],
                color: face.color,
                shade: procedural
                    .then(|| {
                        face.texture.clone().map(|texture| {
                            let (p0, p1, p2, normal) = if texture.space == TextureSpace::Local {
                                if let Some((frame, local_normal)) = face.local_frame.as_deref() {
                                    (
                                        frame.to_local(face.points[0]),
                                        frame.to_local(face.points[index]),
                                        frame.to_local(face.points[index + 1]),
                                        *local_normal,
                                    )
                                } else {
                                    (
                                        face.points[0],
                                        face.points[index],
                                        face.points[index + 1],
                                        face.normal,
                                    )
                                }
                            } else {
                                (
                                    face.points[0],
                                    face.points[index],
                                    face.points[index + 1],
                                    face.normal,
                                )
                            };
                            ShadeMap {
                                texture,
                                points: [p0, p1, p2],
                                normal: [normal[0] as f32, normal[1] as f32, normal[2] as f32],
                            }
                        })
                    })
                    .flatten(),
                image: face
                    .image
                    .as_ref()
                    .map(|decal| {
                        Box::new(ImageMap {
                            image: Arc::clone(&decal.image),
                            uv: [decal.uv[0], decal.uv[index], decal.uv[index + 1]],
                            quantize_uv: None,
                            repeat: false,
                            tint: face.color,
                            opaque: false,
                            glow: decal.glow,
                        })
                    })
                    .or(material_image),
                alpha: 255,
                bias: if face.image.is_some() {
                    DECAL_BIAS
                } else {
                    0.0
                },
                glow: face.glow,
            });
            owners.push(face.instance);
        }
    }
    let silhouettes = if palettes
        .values()
        .any(|p| p.inner_outline_strength < 1.0 && p.outline_width > 0.0)
    {
        object_silhouettes(&faces, projected.clone(), width, height)
    } else {
        BTreeMap::new()
    };
    for (face, points) in faces.iter().zip(projected) {
        if !face.outline {
            continue;
        }
        let inner = if face.inner_strength < 1.0 {
            silhouettes
                .get(&face.instance)
                .map(|mask| scene_render::raster::InnerInk {
                    silhouette: Arc::clone(mask),
                    color: (face.inner_strength > 0.0).then(|| {
                        std::array::from_fn(|i| {
                            let fill = f64::from(face.color[i]);
                            (fill + (f64::from(face.line[i]) - fill) * face.inner_strength).round()
                                as u8
                        })
                    }),
                })
        } else {
            None
        };
        for index in 0..points.len() {
            if face.hidden.get(index).copied().unwrap_or(false) {
                continue;
            }
            shapes.push(Shape::Line {
                a: points[index],
                b: points[(index + 1) % points.len()],
                color: face.line,
                bias,
                width: face.line_width,
                inner: inner.clone(),
            });
            owners.push(face.instance);
        }
    }
    let shadow_alpha = cast_shadow_alpha(scene);
    if pass == RenderPass::Lit && shadow_alpha > 0 && floor_extent(scene).is_some() {
        for (owner, polygon) in shadows::cast_shadows(scene) {
            let projected: Vec<[f64; 3]> = polygon
                .iter()
                .map(|point| project_vertex([point[0], point[1], 0.01], scale, origin))
                .collect();
            for index in 1..projected.len().saturating_sub(1) {
                shapes.push(Shape::Triangle {
                    points: [projected[0], projected[index], projected[index + 1]],
                    color: [0, 0, 0],
                    shade: None,
                    image: None,
                    alpha: shadow_alpha,
                    bias: 0.0,
                    glow: 0,
                });
                owners.push(owner);
            }
        }
    }
    Ok(Prepared {
        width,
        height,
        origin,
        background,
        shapes,
        owners,
        halo: if pass == RenderPass::Lit {
            scene.halo
        } else {
            scene_core::Halo {
                radius: 0.0,
                strength: 0.0,
            }
        },
    })
}

fn object_silhouettes<'a>(
    faces: &[Face],
    projected: impl Iterator<Item = &'a [[f64; 3]]>,
    width: usize,
    height: usize,
) -> BTreeMap<usize, Arc<scene_render::silhouette::Silhouette>> {
    let mut silhouettes = BTreeMap::new();
    for face in faces {
        if face.outline && face.inner_strength < 1.0 && face.line_width > 0.0 {
            silhouettes
                .entry(face.instance)
                .or_insert_with(scene_render::silhouette::Silhouette::default);
        }
    }
    if !silhouettes.is_empty() {
        for (face, points) in faces.iter().zip(projected) {
            if !face.floor && face.image.is_none() {
                if let Some(mask) = silhouettes.get_mut(&face.instance) {
                    mask.add_face(points, width, height);
                }
            }
        }
    }
    silhouettes
        .into_iter()
        .map(|(owner, mask)| (owner, Arc::new(mask)))
        .collect()
}

/// Frames of an animation, prepared but not yet rasterized: their sizes are
/// known, so a caller can check limits before any pixel is allocated.
pub struct Frames {
    index: usize,
    prepared: Vec<Prepared>,
}

impl Frames {
    /// Pixel origin and size of every frame, in order.
    #[must_use]
    pub fn layout(&self) -> Vec<([f64; 2], [u32; 2])> {
        self.prepared
            .iter()
            .map(|frame| {
                (
                    frame.origin,
                    [
                        u32::try_from(frame.width).unwrap_or(u32::MAX),
                        u32::try_from(frame.height).unwrap_or(u32::MAX),
                    ],
                )
            })
            .collect()
    }

    /// Rasterize every frame; returns each image with its pixel origin.
    ///
    /// A pixel's colour depends only on the shapes that cover it, in order.
    /// So the still part of the scene is drawn once per frame size, and each
    /// frame only redraws, with the full shape list, the region the turning
    /// instance can touch. Frames are identical to rendering each one from
    /// scratch; a frame whose still shapes differ from the shared base (e.g.
    /// welded with the turning part) is simply drawn in full.
    #[must_use]
    pub fn render(&self) -> Vec<(IsoImage, [f64; 2])> {
        let index = self.index;
        // One still base per frame geometry, from the first frame that has it.
        let mut bases: Vec<Base> = Vec::new();
        for frame in &self.prepared {
            if bases.iter().any(|base| base.geometry == frame.geometry()) {
                continue;
            }
            let still = frame.still(index);
            let mut framebuffer = Framebuffer::new(frame.width, frame.height, frame.background);
            framebuffer.draw(&still);
            bases.push(Base {
                geometry: frame.geometry(),
                still,
                framebuffer,
            });
        }
        self.prepared
            .par_iter()
            .map(|frame| {
                let shared = bases.iter().find(|base| {
                    base.geometry == frame.geometry() && base.still == frame.still(index)
                });
                let framebuffer = if let Some(base) = shared {
                    let mut framebuffer = base.framebuffer.clone();
                    let moving = frame
                        .shapes
                        .iter()
                        .zip(&frame.owners)
                        .filter(|(_, owner)| **owner == index)
                        .map(|(shape, _)| shape);
                    if let Some(region) = region_of(moving, frame.width, frame.height) {
                        framebuffer.draw_region(&frame.shapes, region, frame.background);
                    }
                    framebuffer
                } else {
                    let mut framebuffer =
                        Framebuffer::new(frame.width, frame.height, frame.background);
                    framebuffer.draw(&frame.shapes);
                    framebuffer
                };
                let rendered = frame.finish(framebuffer);
                (rendered.image, rendered.origin)
            })
            .collect()
    }
}

/// Prepare `scene` once per angle, turning instance `index` around its local
/// origin by that angle. [`Frames::render`] then rasterizes them.
///
/// # Errors
///
/// Returns the same diagnostics as [`render`] and `E0604` for an instance
/// index outside the scene.
pub fn prepare_frames(
    scene: &SceneGraph,
    index: usize,
    angles: &[f64],
) -> Result<Frames, Diagnostic> {
    if index >= scene.instances.len() {
        return Err(error("E0604", format!("scene has no instance {index}")));
    }
    let mut images = BTreeMap::new();
    preload_decals(scene, &mut images)?;
    let prepared: Vec<Result<Prepared, Diagnostic>> = angles
        .par_iter()
        .map(|angle| {
            let mut frame = scene.clone();
            frame.instances[index].angle = *angle;
            prepare_with(&frame, MARGIN, &images, RenderPass::Lit)
        })
        .collect();
    Ok(Frames {
        index,
        prepared: prepared.into_iter().collect::<Result<Vec<_>, _>>()?,
    })
}

/// The still part of the frames that share one image size and origin.
struct Base {
    geometry: (usize, usize, [u64; 2]),
    still: Vec<Shape>,
    framebuffer: Framebuffer,
}

/// Encode an image as an RGBA PNG.
///
/// # Errors
///
/// Returns `E0603` if the file cannot be written.
pub fn write_png(image: &IsoImage, path: &Path) -> Result<(), Diagnostic> {
    scene_render::write_png(image, path).map_err(|message| error("E0603", message))
}

/// Render a scene as an SVG document.
///
/// The faces are the same ones the raster backend draws. They are painted from
/// far to near; a face lying completely behind another face's plane is always
/// painted before it, so its edges cannot show through.
///
/// # Errors
///
/// Returns `E0604` for a non-iso scene, `E0601`/`E0605` for materials and
/// `E0602` for an output that is too large.
#[allow(clippy::too_many_lines)]
pub fn render_svg(scene: &SceneGraph) -> Result<String, Diagnostic> {
    use std::fmt::Write as _;

    if scene.render != RenderKind::Iso {
        return Err(error(
            "E0604",
            format!("the iso backend cannot render {:?}", scene.render),
        ));
    }

    let palettes = load_palettes(scene)?;
    let faces = collect_faces(scene, &palettes, None, RenderPass::Lit)?;
    let scale = f64::from(scene.scale);
    let (width, height, origin) = scene_size(scene, &faces, MARGIN)?;
    let order = order_faces(&faces, scale);

    let mut svg = String::new();
    let _ = writeln!(
        svg,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">"
    );
    if let Background::Color([red, green, blue]) = scene.background {
        let _ = writeln!(
            svg,
            "<rect width=\"100%\" height=\"100%\" fill=\"#{red:02x}{green:02x}{blue:02x}\"/>"
        );
    }
    for index in order {
        let face = &faces[index];
        if face.image.is_some() {
            continue;
        }
        let mut points = String::new();
        for (position, point) in face.points.iter().enumerate() {
            let projected = project_point(*point, scale);
            if position > 0 {
                points.push(' ');
            }
            let _ = write!(
                points,
                "{:.3},{:.3}",
                projected[0] - origin[0],
                projected[1] - origin[1]
            );
        }
        let fill = format!(
            "#{:02x}{:02x}{:02x}",
            face.color[0], face.color[1], face.color[2]
        );
        let stroke = if face.outline {
            format!(
                "#{:02x}{:02x}{:02x}",
                face.line[0], face.line[1], face.line[2]
            )
        } else {
            "none".to_string()
        };
        let width = if (face.line_width - 1.0).abs() < 1e-9 {
            "1".to_owned()
        } else {
            format!("{:.3}", face.line_width)
                .trim_end_matches('0')
                .trim_end_matches('.')
                .to_owned()
        };
        if face.outline && face.hidden.iter().any(|&hidden| hidden) {
            // Welded faces keep only their outer edges, so the stroke becomes
            // individual lines instead of one polygon outline.
            let _ = writeln!(
                svg,
                "<polygon points=\"{points}\" fill=\"{fill}\" stroke=\"none\"/>"
            );
            for edge in 0..face.points.len() {
                if face.hidden.get(edge).copied().unwrap_or(false) {
                    continue;
                }
                let start = project_point(face.points[edge], scale);
                let end = project_point(face.points[(edge + 1) % face.points.len()], scale);
                let _ = writeln!(
                    svg,
                    "<line x1=\"{:.3}\" y1=\"{:.3}\" x2=\"{:.3}\" y2=\"{:.3}\" stroke=\"{stroke}\" stroke-width=\"{width}\"/>",
                    start[0] - origin[0],
                    start[1] - origin[1],
                    end[0] - origin[0],
                    end[1] - origin[1]
                );
            }
        } else {
            let _ = writeln!(
                svg,
                "<polygon points=\"{points}\" fill=\"{fill}\" stroke=\"{stroke}\" stroke-width=\"{width}\" stroke-linejoin=\"round\"/>"
            );
        }
        if face.floor {
            let alpha = cast_shadow_alpha(scene);
            if alpha > 0 {
                for (_, polygon) in shadows::cast_shadows(scene) {
                    let mut shadow_points = String::new();
                    for (position, point) in polygon.iter().enumerate() {
                        let projected = project_point([point[0], point[1], 0.0], scale);
                        if position > 0 {
                            shadow_points.push(' ');
                        }
                        let _ = write!(
                            shadow_points,
                            "{:.3},{:.3}",
                            projected[0] - origin[0],
                            projected[1] - origin[1]
                        );
                    }
                    let _ = writeln!(
                        svg,
                        "<polygon points=\"{shadow_points}\" fill=\"#000000\" fill-opacity=\"{:.3}\"/>",
                        f64::from(alpha) / 255.0
                    );
                }
            }
        }
    }
    let _ = writeln!(svg, "</svg>");
    Ok(svg)
}

/// Order faces by the visibility the raster backend would produce.
///
/// A depth buffer records which face wins every pixel. Each time two faces meet
/// at a pixel, the one behind gets an ordering constraint before the one in
/// front. A topological sort then turns the pixel-level constraints into a
/// painter order, so the vector output covers exactly what the PNG covers.
///
/// Faces that genuinely interleave (in front at one pixel, behind at another)
/// cannot be ordered this way; a cycle is broken by mean depth.
fn order_faces(faces: &[Face], scale: f64) -> Vec<usize> {
    let count = faces.len();
    if count == 0 {
        return Vec::new();
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for face in faces {
        for point in &face.points {
            let projected = project_point(*point, scale);
            min_x = min_x.min(projected[0]);
            min_y = min_y.min(projected[1]);
            max_x = max_x.max(projected[0]);
            max_y = max_y.max(projected[1]);
        }
    }
    if !min_x.is_finite() || !min_y.is_finite() || !max_x.is_finite() || !max_y.is_finite() {
        return (0..count).collect();
    }
    let origin = [min_x.floor() - 1.0, min_y.floor() - 1.0];
    let width = usize::try_from((max_x.ceil() + 1.0 - origin[0]) as isize).unwrap_or(0);
    let height = usize::try_from((max_y.ceil() + 1.0 - origin[1]) as isize).unwrap_or(0);
    if width == 0 || height == 0 || width.saturating_mul(height) > MAX_OUTPUT_PIXELS {
        return (0..count).collect();
    }

    let mut depths = vec![f64::NEG_INFINITY; width * height];
    let mut owners = vec![usize::MAX; width * height];
    let mut mean_depth = Vec::with_capacity(count);
    let mut after: Vec<Vec<usize>> = vec![Vec::new(); count];

    for (index, face) in faces.iter().enumerate() {
        let mut depth_sum = 0.0;
        for point in &face.points {
            depth_sum += view_depth(*point);
        }
        mean_depth.push(if face.points.is_empty() {
            0.0
        } else {
            depth_sum / face.points.len() as f64
        });

        let projected: Vec<[f64; 3]> = face
            .points
            .iter()
            .map(|point| {
                let screen = project_point(*point, scale);
                [
                    screen[0] - origin[0],
                    screen[1] - origin[1],
                    view_depth(*point),
                ]
            })
            .collect();
        for triangle in 1..projected.len().saturating_sub(1) {
            rasterize_visibility(
                projected[0],
                projected[triangle],
                projected[triangle + 1],
                index,
                width,
                height,
                &mut depths,
                &mut owners,
                &mut after,
            );
        }
    }

    let mut placed = vec![false; count];
    let mut order = Vec::with_capacity(count);
    for _ in 0..count {
        let mut pick: Option<usize> = None;
        for index in 0..count {
            if placed[index] || after[index].iter().any(|&other| !placed[other]) {
                continue;
            }
            if pick.is_none_or(|best| mean_depth[index] < mean_depth[best]) {
                pick = Some(index);
            }
        }
        let index = pick.or_else(|| {
            (0..count)
                .filter(|&index| !placed[index])
                .min_by(|&left, &right| mean_depth[left].total_cmp(&mean_depth[right]))
        });
        let Some(index) = index else {
            break;
        };
        placed[index] = true;
        order.push(index);
    }
    order
}

#[allow(clippy::too_many_arguments)]
fn rasterize_visibility(
    a: [f64; 3],
    b: [f64; 3],
    c: [f64; 3],
    index: usize,
    width: usize,
    height: usize,
    depths: &mut [f64],
    owners: &mut [usize],
    after: &mut [Vec<usize>],
) {
    const EPSILON: f64 = 1e-9;
    let denominator = (b[1] - c[1]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[1] - c[1]);
    if denominator.abs() < 1e-12 {
        return;
    }
    let min_x = a[0].min(b[0]).min(c[0]).floor().max(0.0) as usize;
    let max_x = a[0]
        .max(b[0])
        .max(c[0])
        .ceil()
        .min(width.saturating_sub(1) as f64) as usize;
    let min_y = a[1].min(b[1]).min(c[1]).floor().max(0.0) as usize;
    let max_y = a[1]
        .max(b[1])
        .max(c[1])
        .ceil()
        .min(height.saturating_sub(1) as f64) as usize;
    if min_x > max_x || min_y > max_y || width == 0 || height == 0 {
        return;
    }

    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let px = x as f64 + 0.5;
            let py = y as f64 + 0.5;
            let u = ((b[1] - c[1]) * (px - c[0]) + (c[0] - b[0]) * (py - c[1])) / denominator;
            let v = ((c[1] - a[1]) * (px - c[0]) + (a[0] - c[0]) * (py - c[1])) / denominator;
            let w = 1.0 - u - v;
            if u < -1e-9 || v < -1e-9 || w < -1e-9 {
                continue;
            }
            let z = u * a[2] + v * b[2] + w * c[2];
            let at = y * width + x;
            let owner = owners[at];
            if owner == usize::MAX {
                depths[at] = z;
                owners[at] = index;
            } else if z > depths[at] + EPSILON {
                if owner != index && !after[index].contains(&owner) {
                    after[index].push(owner);
                }
                depths[at] = z;
                owners[at] = index;
            } else if z < depths[at] - EPSILON && owner != index && !after[owner].contains(&index) {
                after[owner].push(index);
            }
        }
    }
}

fn scene_size(
    scene: &SceneGraph,
    faces: &[Face],
    margin: f64,
) -> Result<(usize, usize, [f64; 2]), Diagnostic> {
    let scale = f64::from(scene.scale);
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;

    for face in faces {
        for point in &face.points {
            let projected = project_point(*point, scale);
            min_x = min_x.min(projected[0]);
            min_y = min_y.min(projected[1]);
            max_x = max_x.max(projected[0]);
            max_y = max_y.max(projected[1]);
        }
    }
    if let Some(canvas) = scene.canvas {
        for corner in box_corners([0.0, 0.0, 0.0], canvas) {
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

/// Pixel position and view depth of a world point.
fn project_vertex(point: [f64; 3], scale: f64, origin: [f64; 2]) -> [f64; 3] {
    let projected = project_point(point, scale);
    [
        projected[0] - origin[0],
        projected[1] - origin[1],
        view_depth(point),
    ]
}

#[derive(Clone)]
struct DecalFace {
    image: Arc<Image>,
    uv: [[f64; 2]; 4],
    glow: u8,
}

struct Face {
    points: Vec<[f64; 3]>,
    normal: [f64; 3],
    local_frame: Option<Box<(PartFrame, [f64; 3])>>,
    color: [u8; 3],
    line: [u8; 3],
    line_width: f64,
    inner_strength: f64,
    outline: bool,
    texture: Option<Texture>,
    /// White light response for an albedo image; decals use white.
    texture_tint: [u8; 3],
    image: Option<DecalFace>,
    /// Bloom mask, 0..=255.
    glow: u8,
    /// The scene's ground plane; the SVG inserts cast shadows after it.
    floor: bool,
    /// Parts in one merge group are welded: internal faces and shared seams go.
    group: Option<u32>,
    hidden: Vec<bool>,
    /// Index of the instance the face belongs to.
    instance: usize,
}

fn decal_frame(scene: &SceneGraph, animation: Option<&str>) -> (u32, u32) {
    let Some(name) = animation else {
        return (0, 1);
    };
    let Some(animation) = scene.animations.iter().find(|item| item.name == name) else {
        return (0, 1);
    };
    let frame = scene
        .animation_frame
        .as_ref()
        .filter(|(current, _)| current == name)
        .map_or(0, |(_, frame)| *frame)
        .min(animation.frames.saturating_sub(1));
    (frame, animation.frames)
}

fn preload_decals(
    scene: &SceneGraph,
    cache: &mut BTreeMap<PathBuf, Arc<Image>>,
) -> Result<(), Diagnostic> {
    for instance in &scene.instances {
        for part in &instance.object.parts {
            if let Primitive::Decal { path, .. } = &part.primitive {
                if !cache.contains_key(path) {
                    let image = read_png(path).map_err(|message| error("E0601", message))?;
                    cache.insert(path.clone(), Arc::new(image));
                }
            }
        }
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn collect_faces(
    scene: &SceneGraph,
    palettes: &BTreeMap<String, Palette>,
    images: Option<&BTreeMap<PathBuf, Arc<Image>>>,
    pass: RenderPass,
) -> Result<Vec<Face>, Diagnostic> {
    let light = scene_render::material::Light {
        sun: scene.sun,
        ambient: scene.ambient,
    };
    let mut faces = Vec::new();
    for (owner, instance) in scene.ordered_instances() {
        for part in &instance.object.parts {
            if let Primitive::Decal {
                corners,
                path,
                glow,
                animation,
            } = &part.primitive
            {
                let Some(cache) = images else {
                    continue;
                };
                let Some(image) = cache.get(path) else {
                    return Err(error(
                        "E0601",
                        format!("decal `{}` was not loaded", path.display()),
                    ));
                };
                let image = Arc::clone(image);
                let (frame, frames) = decal_frame(scene, animation.as_deref());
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
                faces.push(Face {
                    points: corners
                        .iter()
                        .map(|point| world_point(*point, instance))
                        .collect(),
                    normal: [0.0, 0.0, 1.0],
                    local_frame: None,
                    color: [255, 255, 255],
                    line: [0, 0, 0],
                    line_width: 1.0,
                    inner_strength: 1.0,
                    outline: false,
                    texture: None,
                    texture_tint: [255, 255, 255],
                    image: Some(DecalFace {
                        image,
                        uv: [[u0, 0.0], [u1, 0.0], [u1, 1.0], [u0, 1.0]],
                        glow: *glow,
                    }),
                    glow: *glow,
                    floor: false,
                    group: None,
                    hidden: vec![false; 4],
                    instance: owner,
                });
                continue;
            }
            let palette = palette_for(part.material.as_deref(), scene, palettes)?;
            let needs_local = palette
                .texture
                .as_ref()
                .is_some_and(|t| t.space == TextureSpace::Local);
            let world_to_local = needs_local.then(|| instance.world_to_local_frame(part.frame));
            for MeshFace {
                points,
                normal: mesh_normal,
                outline,
            } in scene_render::mesh::surface_faces(&part.primitive, palette.edge_radius)
            {
                let local_frame = world_to_local
                    .map(|frame| Box::new((frame, part.frame.to_local_normal(mesh_normal))));
                let normal = instance.world_normal(mesh_normal);
                let points: Vec<[f64; 3]> = points
                    .into_iter()
                    .map(|point| world_point(point, instance))
                    .collect();
                let hidden = vec![false; points.len()];
                faces.push(Face {
                    points,
                    normal,
                    local_frame,
                    color: pass.color(normal, &palette, light),
                    line: palette.line,
                    line_width: palette.outline_width,
                    inner_strength: palette.inner_outline_strength,
                    outline,
                    texture: palette.texture.clone(),
                    texture_tint: scene_render::material::apply_light(
                        [255, 255, 255],
                        normal,
                        &palette,
                        light,
                    ),
                    image: None,
                    glow: palette.glow,
                    floor: false,
                    group: part.group,
                    hidden,
                    instance: owner,
                });
            }
        }
    }
    if let Some(name) = &scene.floor {
        let palette = palette_for(Some(name), scene, palettes)?;
        let width = scene
            .canvas
            .map_or(scene.bounds.max[0], |canvas| {
                canvas[0].max(scene.bounds.max[0])
            })
            .max(1.0);
        let depth = scene
            .canvas
            .map_or(scene.bounds.max[1], |canvas| {
                canvas[1].max(scene.bounds.max[1])
            })
            .max(1.0);
        let normal = [0.0, 0.0, 1.0];
        faces.push(Face {
            points: vec![
                [0.0, 0.0, 0.0],
                [width, 0.0, 0.0],
                [width, depth, 0.0],
                [0.0, depth, 0.0],
            ],
            normal,
            local_frame: None,
            color: pass.color(normal, &palette, light),
            line: palette.line,
            line_width: palette.outline_width,
            inner_strength: palette.inner_outline_strength,
            outline: false,
            texture: palette.texture.clone(),
            texture_tint: scene_render::material::apply_light(
                [255, 255, 255],
                normal,
                &palette,
                light,
            ),
            image: None,
            glow: palette.glow,
            floor: true,
            group: None,
            hidden: vec![false; 4],
            instance: 0,
        });
    }
    weld_groups(&mut faces);
    Ok(faces)
}

type VertexKey = (i64, i64, i64);
type EdgeKey = (VertexKey, VertexKey);

/// Insert vertices of neighbouring group faces into this face's edges.
///
/// Without this, a long edge and a shorter collinear edge that shares only its
/// top part never compare equal, and the seam between them stays visible.
/// Vertices of one merge group, bucketed in a uniform grid so that "which
/// vertices can lie on this edge" looks at a few cells instead of them all.
struct GroupVertices {
    points: Vec<[f64; 3]>,
    /// Grid cell size in blocks.
    cell: f64,
    /// Vertex indices per cell, in original order.
    grid: BTreeMap<[i64; 3], Vec<usize>>,
}

impl GroupVertices {
    /// Tolerance around a segment, larger than the on-segment test's 1e-6.
    const TOLERANCE: f64 = 1e-6;

    fn new(points: Vec<[f64; 3]>, cell: f64) -> Self {
        let mut grid: BTreeMap<[i64; 3], Vec<usize>> = BTreeMap::new();
        for (index, point) in points.iter().enumerate() {
            grid.entry(Self::key(*point, cell)).or_default().push(index);
        }
        Self { points, cell, grid }
    }

    fn key(point: [f64; 3], cell: f64) -> [i64; 3] {
        point.map(|value| (value / cell).floor() as i64)
    }

    fn point(&self, index: usize) -> [f64; 3] {
        self.points[index]
    }

    /// Indices, in their original order, of every vertex inside the segment's
    /// bounding box widened by the tolerance; any vertex on the segment is
    /// among them.
    fn near_segment(&self, a: [f64; 3], b: [f64; 3]) -> Vec<usize> {
        let low = [0, 1, 2].map(|axis| a[axis].min(b[axis]) - Self::TOLERANCE);
        let high = [0, 1, 2].map(|axis| a[axis].max(b[axis]) + Self::TOLERANCE);
        let inside = |point: &[f64; 3]| {
            (0..3).all(|axis| point[axis] >= low[axis] && point[axis] <= high[axis])
        };
        let first = Self::key(low, self.cell);
        let last = Self::key(high, self.cell);
        let cells = (0..3).fold(1_i128, |count, axis| {
            count.saturating_mul(i128::from(last[axis] - first[axis] + 1))
        });
        let mut found: Vec<usize> = if cells > self.points.len() as i128 {
            // A segment spanning more cells than there are vertices: scanning
            // the vertices directly is cheaper.
            (0..self.points.len())
                .filter(|&index| inside(&self.points[index]))
                .collect()
        } else {
            let mut found = Vec::new();
            for x in first[0]..=last[0] {
                for y in first[1]..=last[1] {
                    for z in first[2]..=last[2] {
                        if let Some(indices) = self.grid.get(&[x, y, z]) {
                            found.extend(
                                indices
                                    .iter()
                                    .copied()
                                    .filter(|&index| inside(&self.points[index])),
                            );
                        }
                    }
                }
            }
            found
        };
        found.sort_unstable();
        found
    }
}

/// Vertices of every merge group, indexed for segment queries.
fn group_vertices(faces: &[Face]) -> BTreeMap<u32, GroupVertices> {
    let mut collected: BTreeMap<u32, Vec<[f64; 3]>> = BTreeMap::new();
    for face in faces {
        if let Some(group) = face.group {
            collected
                .entry(group)
                .or_default()
                .extend_from_slice(&face.points);
        }
    }
    // Cells about as large as an average edge keep each lookup to a few cells.
    let mut edge_length: BTreeMap<u32, (f64, usize)> = BTreeMap::new();
    for face in faces {
        if let Some(group) = face.group {
            let entry = edge_length.entry(group).or_insert((0.0, 0));
            let count = face.points.len();
            for index in 0..count {
                let a = face.points[index];
                let b = face.points[(index + 1) % count];
                entry.0 +=
                    ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt();
                entry.1 += 1;
            }
        }
    }
    collected
        .into_iter()
        .map(|(group, points)| {
            let (total, count) = edge_length.get(&group).copied().unwrap_or((1.0, 1));
            let cell = (total / count.max(1) as f64).max(1e-3);
            (group, GroupVertices::new(points, cell))
        })
        .collect()
}

fn split_group_edges(faces: &mut [Face]) {
    let vertices = group_vertices(faces);
    for face in faces.iter_mut() {
        let Some(group) = face.group else {
            continue;
        };
        let Some(group_vertices) = vertices.get(&group) else {
            continue;
        };
        let mut points: Vec<[f64; 3]> = Vec::with_capacity(face.points.len());
        let count = face.points.len();
        for index in 0..count {
            let a = face.points[index];
            let b = face.points[(index + 1) % count];
            points.push(a);
            let direction = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let length = direction[0] * direction[0]
                + direction[1] * direction[1]
                + direction[2] * direction[2];
            if length < 1e-12 {
                continue;
            }
            let mut hits: Vec<(f64, [f64; 3])> = Vec::new();
            for index in group_vertices.near_segment(a, b) {
                let vertex = group_vertices.point(index);
                if (vertex[0] - a[0]).abs() < 1e-9
                    && (vertex[1] - a[1]).abs() < 1e-9
                    && (vertex[2] - a[2]).abs() < 1e-9
                {
                    continue;
                }
                if (vertex[0] - b[0]).abs() < 1e-9
                    && (vertex[1] - b[1]).abs() < 1e-9
                    && (vertex[2] - b[2]).abs() < 1e-9
                {
                    continue;
                }
                let offset = [vertex[0] - a[0], vertex[1] - a[1], vertex[2] - a[2]];
                let t = (offset[0] * direction[0]
                    + offset[1] * direction[1]
                    + offset[2] * direction[2])
                    / length;
                if t <= 1e-9 || t >= 1.0 - 1e-9 {
                    continue;
                }
                let projected = [
                    a[0] + direction[0] * t,
                    a[1] + direction[1] * t,
                    a[2] + direction[2] * t,
                ];
                let dx = vertex[0] - projected[0];
                let dy = vertex[1] - projected[1];
                let dz = vertex[2] - projected[2];
                if dx * dx + dy * dy + dz * dz < 1e-12 {
                    hits.push((t, vertex));
                }
            }
            hits.sort_by(|left, right| left.0.total_cmp(&right.0));
            for (_, vertex) in hits {
                if points.last().is_some_and(|last| {
                    (last[0] - vertex[0]).abs() < 1e-9
                        && (last[1] - vertex[1]).abs() < 1e-9
                        && (last[2] - vertex[2]).abs() < 1e-9
                }) {
                    continue;
                }
                points.push(vertex);
            }
        }
        if points.len() > face.points.len() {
            face.points = points;
            face.hidden = vec![false; face.points.len()];
        }
    }
}

/// Remove internal faces of a merge group and hide seams between coplanar
/// neighbours of the same colour.
#[allow(clippy::too_many_lines)]
fn weld_groups(faces: &mut Vec<Face>) {
    use std::collections::{BTreeMap, BTreeSet};

    fn vertex_key(point: [f64; 3]) -> VertexKey {
        let scale = 1_000_000.0;
        (
            (point[0] * scale).round() as i64,
            (point[1] * scale).round() as i64,
            (point[2] * scale).round() as i64,
        )
    }
    fn face_key(points: &[[f64; 3]]) -> Vec<VertexKey> {
        let mut keys: Vec<_> = points.iter().map(|point| vertex_key(*point)).collect();
        keys.sort_unstable();
        keys
    }
    fn edge_key(a: [f64; 3], b: [f64; 3]) -> EdgeKey {
        let mut first = vertex_key(a);
        let mut second = vertex_key(b);
        if second < first {
            std::mem::swap(&mut first, &mut second);
        }
        (first, second)
    }
    fn normal(points: &[[f64; 3]]) -> [f64; 3] {
        let mut n = [0.0; 3];
        for index in 0..points.len() {
            let a = points[index];
            let b = points[(index + 1) % points.len()];
            n[0] += (a[1] - b[1]) * (a[2] + b[2]);
            n[1] += (a[2] - b[2]) * (a[0] + b[0]);
            n[2] += (a[0] - b[0]) * (a[1] + b[1]);
        }
        let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if length > 0.0 {
            [n[0] / length, n[1] / length, n[2] / length]
        } else {
            n
        }
    }
    fn coplanar(a: &Face, b: &Face) -> bool {
        let n = normal(&a.points);
        let m = normal(&b.points);
        let dot = n[0] * m[0] + n[1] * m[1] + n[2] * m[2];
        if dot.abs() < 0.999 {
            return false;
        }
        let anchor = a.points[0];
        b.points.iter().all(|point| {
            let offset = [
                point[0] - anchor[0],
                point[1] - anchor[1],
                point[2] - anchor[2],
            ];
            (offset[0] * n[0] + offset[1] * n[1] + offset[2] * n[2]).abs() < 1e-6
        })
    }

    // Split group edges at vertices of neighbouring faces, so that a long edge
    // and a short one sharing only part of it become comparable segments.
    split_group_edges(faces);

    // Internal faces: coincident faces in the same group.
    let mut counts: BTreeMap<(u32, Vec<VertexKey>), usize> = BTreeMap::new();
    for face in faces.iter() {
        if let Some(group) = face.group {
            *counts.entry((group, face_key(&face.points))).or_default() += 1;
        }
    }
    faces.retain(|face| match face.group {
        None => true,
        Some(group) => {
            counts
                .get(&(group, face_key(&face.points)))
                .copied()
                .unwrap_or(0)
                == 1
        }
    });

    // Shared seams: hide the edge between coplanar same-colour neighbours.
    let mut edges: BTreeMap<EdgeKey, Vec<(usize, usize)>> = BTreeMap::new();
    for (index, face) in faces.iter().enumerate() {
        if face.group.is_none() {
            continue;
        }
        for edge in 0..face.points.len() {
            let key = edge_key(
                face.points[edge],
                face.points[(edge + 1) % face.points.len()],
            );
            edges.entry(key).or_default().push((index, edge));
        }
    }
    let mut seam: BTreeSet<EdgeKey> = BTreeSet::new();
    for (key, entries) in &edges {
        let mut is_seam = false;
        for first in 0..entries.len() {
            for second in (first + 1)..entries.len() {
                let (face_a, _) = entries[first];
                let (face_b, _) = entries[second];
                if faces[face_a].group == faces[face_b].group
                    && faces[face_a].color == faces[face_b].color
                    && coplanar(&faces[face_a], &faces[face_b])
                {
                    is_seam = true;
                }
            }
        }
        if is_seam {
            seam.insert(*key);
        }
    }
    for (key, entries) in &edges {
        if !seam.contains(key) {
            continue;
        }
        for (face, edge) in entries {
            faces[*face].hidden[*edge] = true;
        }
    }
}

fn iso_color(
    normal: &[f64; 3],
    palette: &Palette,
    light: scene_render::material::Light,
) -> [u8; 3] {
    if let Some(color) = palette.emission {
        return color;
    }
    let base = if normal[2] > normal[0].abs() + normal[1].abs() {
        palette.top
    } else if normal[0] > normal[1] {
        palette.right
    } else {
        palette.left
    };
    scene_render::material::apply_light(base, *normal, palette, light)
}

fn world_point(point: [f64; 3], instance: &Instance) -> [f64; 3] {
    instance.to_world(point)
}

fn load_palettes(scene: &SceneGraph) -> Result<BTreeMap<String, Palette>, Diagnostic> {
    let mut palettes = BTreeMap::new();
    for (name, path) in &scene.materials {
        let palette = scene_render::material::load(path)
            .map_err(|message| error("E0601", format!("material `{name}`: {message}")))?;
        palettes.insert(name.clone(), palette);
    }
    Ok(palettes)
}

fn palette_for(
    name: Option<&str>,
    scene: &SceneGraph,
    palettes: &BTreeMap<String, Palette>,
) -> Result<Palette, Diagnostic> {
    let name = name.unwrap_or("wood");
    if let Some(palette) = palettes.get(name) {
        return Ok(palette.clone());
    }
    if let Some(palette) = builtin(name) {
        return Ok(palette);
    }
    if scene.materials.contains_key(name) {
        return Err(error("E0601", format!("material `{name}` was not loaded")));
    }
    Err(error("E0605", format!("unknown material `{name}`")))
}

fn box_corners(at: [f64; 3], size: [f64; 3]) -> [[f64; 3]; 8] {
    [
        [at[0], at[1], at[2]],
        [at[0] + size[0], at[1], at[2]],
        [at[0], at[1] + size[1], at[2]],
        [at[0] + size[0], at[1] + size[1], at[2]],
        [at[0], at[1], at[2] + size[2]],
        [at[0] + size[0], at[1], at[2] + size[2]],
        [at[0], at[1] + size[1], at[2] + size[2]],
        [at[0] + size[0], at[1] + size[1], at[2] + size[2]],
    ]
}

fn error(code: &'static str, message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(code, message, scene_syntax::Span::new(0, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(points: Vec<[f64; 3]>) -> Face {
        let hidden = vec![false; points.len()];
        Face {
            points,
            normal: [0.0, 0.0, 1.0],
            local_frame: None,
            color: [128, 128, 128],
            line: [30, 32, 38],
            line_width: 1.0,
            inner_strength: 1.0,
            outline: true,
            floor: false,
            group: None,
            hidden,
            texture: None,
            texture_tint: [255, 255, 255],
            image: None,
            glow: 0,
            instance: 0,
        }
    }

    #[test]
    fn a_partial_coplanar_seam_is_hidden_only_where_it_overlaps() {
        // Jamb front face: whole height, x 0..16 at y = 32.
        let jamb = face(vec![
            [0.0, 32.0, 0.0],
            [16.0, 32.0, 0.0],
            [16.0, 32.0, 320.0],
            [0.0, 32.0, 320.0],
        ]);
        // Beam front face: same plane, only the top 32 units.
        let beam = face(vec![
            [16.0, 32.0, 288.0],
            [144.0, 32.0, 288.0],
            [144.0, 32.0, 320.0],
            [16.0, 32.0, 320.0],
        ]);
        let mut faces = vec![jamb, beam];
        for face in &mut faces {
            face.group = Some(1);
        }

        weld_groups(&mut faces);

        // The jamb edge is split at z = 288; only the covered part is hidden.
        assert_eq!(faces[0].points.len(), 5);
        assert_eq!(faces[0].hidden.iter().filter(|hidden| **hidden).count(), 1);
        assert_eq!(faces[1].hidden.iter().filter(|hidden| **hidden).count(), 1);
    }

    #[test]
    fn a_handle_behind_a_panel_is_painted_before_it() {
        let panel = face(vec![
            [-1.0, 0.2, 0.0],
            [1.0, 0.2, 0.0],
            [1.0, 0.2, 2.0],
            [-1.0, 0.2, 2.0],
        ]);
        let behind = face(vec![
            [-0.2, 0.0, 0.8],
            [0.2, 0.0, 0.8],
            [0.2, 0.0, 1.2],
            [-0.2, 0.0, 1.2],
        ]);
        let front = face(vec![
            [-0.2, 0.4, 0.8],
            [0.2, 0.4, 0.8],
            [0.2, 0.4, 1.2],
            [-0.2, 0.4, 1.2],
        ]);

        let order = order_faces(&[front, panel, behind], 32.0);
        let position = |index: usize| {
            order
                .iter()
                .position(|&value| value == index)
                .expect("every face is ordered")
        };
        assert!(
            position(2) < position(1),
            "the handle behind the panel must be painted first: {order:?}"
        );
        assert!(
            position(1) < position(0),
            "the handle in front must be painted last: {order:?}"
        );
    }

    #[test]
    fn the_vertex_grid_finds_every_vertex_on_a_segment() {
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            // Quarter-block coordinates make many vertices fall on edges.
            (state % 41) as f64 * 0.25 - 5.0
        };
        let points: Vec<[f64; 3]> = (0..400).map(|_| [next(), next(), next()]).collect();
        for cell in [0.001, 0.3, 1.0, 7.0] {
            let grid = GroupVertices::new(points.clone(), cell);
            for _ in 0..300 {
                let a = points[(next().abs() * 37.0) as usize % points.len()];
                let mut b = a;
                // Axis-aligned and diagonal segments.
                b[(next().abs() as usize) % 3] += next();
                if next() > 2.0 {
                    b[0] += next();
                }
                let near = grid.near_segment(a, b);
                assert!(
                    near.windows(2).all(|pair| pair[0] < pair[1]),
                    "original order"
                );
                let direction = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
                let length = direction.iter().map(|d| d * d).sum::<f64>();
                for (index, vertex) in points.iter().enumerate() {
                    if length < 1e-12 {
                        break;
                    }
                    let offset = [vertex[0] - a[0], vertex[1] - a[1], vertex[2] - a[2]];
                    let t = (0..3)
                        .map(|axis| offset[axis] * direction[axis])
                        .sum::<f64>()
                        / length;
                    let distance = (0..3)
                        .map(|axis| (vertex[axis] - (a[axis] + direction[axis] * t)).powi(2))
                        .sum::<f64>();
                    if t > 1e-9 && t < 1.0 - 1e-9 && distance < 1e-12 {
                        assert!(
                            near.contains(&index),
                            "cell {cell}: missed {vertex:?} on {a:?}..{b:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn prepared_frames_match_rendering_each_frame_alone() {
        let source = "version 1;\nobject frame (3, 1) {\n    box at (0, 0, 0) size (0.2, 1, 3) material wood;\n    box at (2.8, 0, 0) size (0.2, 1, 3) material wood;\n    box at (0, 0, 2.8) size (3, 1, 0.2) material wood;\n}\nobject leaf (2.6, 0.1) {\n    merge {\n        box at (0, 0, 0) size (2.6, 0.1, 2.8) material wood;\n        box at (2.2, -0.15, 1.3) size (0.2, 0.15, 0.1) material wood;\n    }\n}\nrender iso;\nscale 16;\ncanvas (4, 4, 4);\nplace frame at (0, 1, 0) rot 0;\nplace leaf at (0.2, 1.4, 0) rot 90;\nplace frame at (0, 2.2, 0) rot 90;\n";
        let program = scene_syntax::parse(source).expect("scene parses");
        let mut scene = scene_core::compile_scene(&program, Path::new("."), Path::new("."))
            .expect("scene compiles");
        scene.background = Background::Transparent;
        let angles = [0.0, 15.0, 45.0, 90.0, 135.0];
        let frames = prepare_frames(&scene, 1, &angles).expect("frames prepare");
        let layout = frames.layout();
        let rendered = frames.render();
        for ((angle, (image, origin)), (layout_origin, size)) in
            angles.iter().zip(&rendered).zip(&layout)
        {
            let mut alone = scene.clone();
            alone.instances[1].angle = *angle;
            let (expected, expected_origin) = render_with_origin(&alone).expect("renders");
            assert_eq!(image, &expected, "angle {angle}");
            assert_eq!(origin, &expected_origin);
            assert_eq!(layout_origin, &expected_origin);
            assert_eq!(*size, [expected.width, expected.height]);
        }
        assert!(prepare_frames(&scene, 3, &angles).is_err());
    }
}
