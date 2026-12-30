//! Pluggable 3D procedural surface evaluation interface.
//!
//! Designed as a lightweight seam between geometry (`scene-core`), rasterization /
//! future 3D PBR export, and optional procedural material synthesizers such as
//! [MapSynth](https://github.com/xirtus/Mapsynth) (`solid.rs`).
//!
//! Keeping this seam in `scene-render` allows:
//! - the core engine to run with zero external material dependencies using
//!   [`PaletteSurfaceProvider`];
//! - an optional future `scene-material-mapsynth` crate to evaluate volumetric
//!   3D materials (`wear`, `wet`, `burn`, piece `half_extents`, pixel-footprint
//!   anti-aliasing `pixel_size`) cleanly without modifying the parser or rasterizer;
//! - future 3D exporters (glTF / OBJ PBR) to bake or query the exact same
//!   albedo / normal / roughness / metallic / height channels from one model.

use crate::material::{Palette, Texture, TextureSpace, builtin};

/// Evaluate pre-lighting sRGB albedo for a textured surface point.
///
/// Selects `(world_point, world_normal)` or `(local_point, local_normal)`
/// according to `texture.space` and handles both `[texture].image` (PNG) and
/// procedural patterns (`wood`, `fabric`, `glass`), including optional
/// `texels_per_block` cell-center coarsening.
#[must_use]
#[inline]
pub fn eval_texture_albedo(
    texture: &Texture,
    base: [u8; 3],
    world_point: [f64; 3],
    world_normal: [f64; 3],
    local_point: Option<[f64; 3]>,
    local_normal: Option<[f64; 3]>,
) -> [u8; 3] {
    let (point, normal) = match texture.space {
        TextureSpace::Local => (
            local_point.unwrap_or(world_point),
            local_normal.unwrap_or(world_normal),
        ),
        TextureSpace::World => (world_point, world_normal),
    };
    texture.eval_albedo(base, point, normal)
}

/// How the surface face was formed, matching volumetric solid material conventions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SurfaceFace {
    /// Factory-finished, planed, painted, glazed or rolled surface.
    #[default]
    Finished,
    /// Cut cross-section revealing internal grain or structure.
    Sawn,
    /// Fractured or chipped rough surface.
    Broken,
}

/// Physical environmental condition modifiers in `0.0..=1.0`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurfaceCondition {
    /// Mechanical wear, abrasion, edge chipping and rubbed finish.
    pub wear: f32,
    /// Moisture / water darkening and lowered roughness.
    pub wet: f32,
    /// Thermal scorching and charring.
    pub burn: f32,
}

/// Point-wise 3D local-space surface query passed to a [`SurfaceProvider`].
///
/// Mirrors the coordinate conventions of volumetric solid materials:
/// - `local_pos` and `local_normal` are in the object/part's own local space;
/// - `half_extents` lets edge wear depend on physical distance to part edges
///   rather than screen-space neighbor heuristics;
/// - `pixel_size` (`px`, world units per screen pixel) suppresses sub-pixel
///   detail via [`detail_keep`] so low-resolution renders never shimmer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceQuery<'a> {
    pub material: &'a str,
    pub local_pos: [f32; 3],
    pub local_normal: [f32; 3],
    pub half_extents: [f32; 3],
    pub seed: u32,
    /// World-unit footprint of one screen pixel (for anti-aliasing fine detail).
    pub pixel_size: f32,
    pub face: SurfaceFace,
    pub condition: SurfaceCondition,
    /// Optional linear RGB tint overriding paint/dye/glaze colour.
    pub tint: Option<[f32; 3]>,
}

/// Physically based surface response at a 3D point.
///
/// Usable both by the isometric G-buffer rasterizer and by future 3D PBR
/// exporters (glTF / mid-poly baking).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceSample {
    /// Linear RGB reflectance (or F0 colour for metals).
    pub albedo: [f32; 3],
    /// Perturbed surface normal in local space.
    pub normal: [f32; 3],
    /// Microfacet roughness in `0.0..=1.0`.
    pub roughness: f32,
    /// Metallic factor in `0.0..=1.0`.
    pub metallic: f32,
    /// Relief height displacement in model units.
    pub height: f32,
    /// Optional self-emission in linear RGB.
    pub emission: Option<[f32; 3]>,
}

/// Smooth pixel-footprint anti-aliasing factor in `0.0..=1.0`.
///
/// Matches `MapSynth`'s `keep(wavelength, px) = smoothstep(1.0, 3.0, wavelength / px)`:
/// procedural detail whose spatial `wavelength` approaches or falls below the
/// screen pixel footprint `pixel_size` smoothly fades out instead of flickering
/// during rotation or zoom.
#[must_use]
pub fn detail_keep(wavelength: f32, pixel_size: f32) -> f32 {
    let ratio = wavelength / pixel_size.max(1e-6);
    let t = ((ratio - 1.0) / 2.0).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Pluggable procedural surface provider (e.g. built-in palettes or future `MapSynth`).
pub trait SurfaceProvider: Send + Sync {
    /// Short identifier of this provider (e.g. `"palette"`, `"mapsynth"`).
    fn name(&self) -> &'static str;

    /// Whether this provider can evaluate `material`.
    fn supports(&self, material: &str) -> bool;

    /// Evaluate physical surface properties at `query`.
    fn sample(&self, query: &SurfaceQuery<'_>) -> Option<SurfaceSample>;
}

/// Default zero-dependency surface provider backed by built-in [`Palette`]s.
#[derive(Clone, Copy, Debug, Default)]
pub struct PaletteSurfaceProvider;

impl SurfaceProvider for PaletteSurfaceProvider {
    fn name(&self) -> &'static str {
        "palette"
    }

    fn supports(&self, material: &str) -> bool {
        builtin(material).is_some()
    }

    fn sample(&self, query: &SurfaceQuery<'_>) -> Option<SurfaceSample> {
        let pal = builtin(query.material)?;
        Some(sample_from_palette(&pal, query))
    }
}

/// Convert a [`Palette`] into a [`SurfaceSample`] evaluated at `query`.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn sample_from_palette(palette: &Palette, query: &SurfaceQuery<'_>) -> SurfaceSample {
    let base_srgb = if let Some(texture) = &palette.texture {
        let local = query.local_pos.map(f64::from);
        let local_normal = query.local_normal.map(f64::from);
        if let Some(sampled) = texture.sample_image_albedo(local, local_normal) {
            sampled
        } else {
            // Suppress procedural texture variation when its wavelength is sub-pixel.
            let keep = detail_keep(texture.scale as f32, query.pixel_size);
            if keep > 0.001 {
                let shaded = texture.shade_at(palette.top, local, local_normal);
                [
                    lerp_u8(palette.top[0], shaded[0], keep),
                    lerp_u8(palette.top[1], shaded[1], keep),
                    lerp_u8(palette.top[2], shaded[2], keep),
                ]
            } else {
                palette.top
            }
        }
    } else {
        palette.top
    };

    let mut albedo = query.tint.unwrap_or_else(|| srgb_u8_to_linear(base_srgb));
    let mut roughness = palette.roughness as f32;
    let metallic = palette.metallic as f32;

    // Simple baseline environmental response when no external synthesizer is attached.
    if query.condition.wet > 0.0 {
        let w = query.condition.wet.clamp(0.0, 1.0);
        let darken = 1.0 - 0.35 * w;
        albedo = albedo.map(|c| c * darken);
        roughness = (roughness * (1.0 - 0.65 * w)).clamp(0.05, 1.0);
    }
    if query.condition.burn > 0.0 {
        let b = query.condition.burn.clamp(0.0, 1.0);
        albedo = albedo.map(|c| c * (1.0 - 0.85 * b) + 0.02 * b);
        roughness = (roughness + 0.4 * b).clamp(0.0, 1.0);
    }

    SurfaceSample {
        albedo,
        normal: query.local_normal,
        roughness,
        metallic,
        height: 0.0,
        emission: palette.emission.map(srgb_u8_to_linear),
    }
}

fn srgb_u8_to_linear(rgb: [u8; 3]) -> [f32; 3] {
    rgb.map(|c| {
        let x = f32::from(c) / 255.0;
        if x <= 0.04045 {
            x / 12.92
        } else {
            ((x + 0.055) / 1.055).powf(2.4)
        }
    })
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let k = t.clamp(0.0, 1.0);
    (f32::from(a) + (f32::from(b) - f32::from(a)) * k)
        .round()
        .clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_keep_fades_subpixel_wavelengths_to_zero() {
        assert_eq!(detail_keep(0.05, 0.10), 0.0);
        assert_eq!(detail_keep(0.10, 0.10), 0.0);
        let mid = detail_keep(0.20, 0.10);
        assert!(mid > 0.45 && mid < 0.55, "{mid}");
        assert_eq!(detail_keep(0.30, 0.10), 1.0);
        assert_eq!(detail_keep(1.00, 0.10), 1.0);
    }

    #[test]
    fn palette_provider_evaluates_semantic_presets_and_conditions() {
        let provider = PaletteSurfaceProvider;
        assert!(provider.supports("rusty_steel"));
        assert!(provider.supports("wood_oak"));
        assert!(provider.supports("worn_leather"));
        let dry = provider
            .sample(&SurfaceQuery {
                material: "wood_oak",
                local_pos: [0.5, 0.2, 0.1],
                local_normal: [0.0, 0.0, 1.0],
                half_extents: [1.0, 0.5, 0.5],
                seed: 7,
                pixel_size: 0.05,
                face: SurfaceFace::Finished,
                condition: SurfaceCondition::default(),
                tint: None,
            })
            .expect("wood_oak sample");
        let wet = provider
            .sample(&SurfaceQuery {
                material: "wood_oak",
                local_pos: [0.5, 0.2, 0.1],
                local_normal: [0.0, 0.0, 1.0],
                half_extents: [1.0, 0.5, 0.5],
                seed: 7,
                pixel_size: 0.05,
                face: SurfaceFace::Finished,
                condition: SurfaceCondition {
                    wet: 0.8,
                    ..SurfaceCondition::default()
                },
                tint: None,
            })
            .expect("wet sample");
        assert!(wet.albedo[0] < dry.albedo[0]);
        assert!(wet.roughness < dry.roughness);
    }
}
