//! Flat material palettes used by the pixel-art backends.

use std::path::{Component, Path};
use std::sync::Arc;

use crate::image::{Image, read_png};

/// Coordinate space in which a surface texture is evaluated.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextureSpace {
    /// World coordinates in blocks (default; preserves legacy scenes and floors).
    #[default]
    World,
    /// Part/object-local coordinates and local face normal (moves and rotates with the part).
    Local,
}

/// Procedural or image surface texture, evaluated before lighting.
#[derive(Clone, Debug, PartialEq)]
pub struct Texture {
    pub kind: TextureKind,
    /// `0` — x, `1` — y, `2` — z.
    pub axis: u8,
    pub scale: f64,
    pub strength: f64,
    pub seed: f64,
    /// Optional albedo image; when present it replaces the procedural pattern.
    pub image: Option<Arc<Image>>,
    /// Coordinate space (`world` by default, or `local`).
    pub space: TextureSpace,
    /// Optional surface sampling density in texels per block (cell-center quantized).
    pub texels_per_block: Option<f64>,
}

/// Supported procedural patterns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextureKind {
    /// Concentric rings around an axis plus a slow wave along it.
    Wood,
    /// Woven grid.
    Fabric,
    /// Diagonal sheen bands.
    Glass,
    /// An albedo image sampled in the configured texture space.
    Image,
}

/// Snap a coordinate in blocks to the centre of its texel cell at `density` texels/block.
#[must_use]
#[inline]
pub fn quantize_center(value: f64, density: f64) -> f64 {
    ((value * density).floor() + 0.5) / density
}

impl Texture {
    /// Project a 3D surface point onto 2D face coordinates in blocks.
    ///
    /// In [`TextureSpace::World`], keeps the legacy unsigned dominant-axis
    /// projection. In [`TextureSpace::Local`], uses a fixed signed 6-face basis
    /// in the part's own coordinate system so world rotation never switches UV
    /// axes or flips image orientation.
    #[must_use]
    #[inline]
    pub fn face_uv_blocks(&self, point: [f64; 3], normal: [f64; 3]) -> [f64; 2] {
        let ax = normal[0].abs();
        let ay = normal[1].abs();
        let az = normal[2].abs();
        match self.space {
            TextureSpace::World => {
                if az >= ax && az >= ay {
                    [point[0], point[1]]
                } else if ax >= ay {
                    [point[1], point[2]]
                } else {
                    [point[0], point[2]]
                }
            }
            TextureSpace::Local => {
                if az >= ax && az >= ay {
                    if normal[2] >= 0.0 {
                        [point[0], point[1]]
                    } else {
                        [point[0], -point[1]]
                    }
                } else if ax >= ay {
                    if normal[0] >= 0.0 {
                        [point[1], point[2]]
                    } else {
                        [-point[1], point[2]]
                    }
                } else if normal[1] >= 0.0 {
                    [point[0], point[2]]
                } else {
                    [-point[0], point[2]]
                }
            }
        }
    }

    /// Map a 3D surface point and normal in the texture's coordinate space to
    /// tiling image UV coordinates, preserving `scale` and image aspect ratio.
    #[must_use]
    #[inline]
    pub fn face_uv(&self, point: [f64; 3], normal: [f64; 3], image: &Image) -> [f64; 2] {
        let [u_blocks, v_blocks] = self.face_uv_blocks(point, normal);
        let aspect = f64::from(image.height.max(1)) / f64::from(image.width.max(1));
        [u_blocks / self.scale, v_blocks / (self.scale * aspect)]
    }

    /// Sample an albedo image texture at `(point, normal)` in the texture's
    /// coordinate space, applying cell-center quantization when
    /// `texels_per_block` is configured.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn sample_image_albedo(&self, point: [f64; 3], normal: [f64; 3]) -> Option<[u8; 3]> {
        let image = self.image.as_ref()?;
        let [mut u_blocks, mut v_blocks] = self.face_uv_blocks(point, normal);
        if let Some(density) = self.texels_per_block {
            u_blocks = quantize_center(u_blocks, density);
            v_blocks = quantize_center(v_blocks, density);
        }
        let aspect = f64::from(image.height.max(1)) / f64::from(image.width.max(1));
        let u = (u_blocks / self.scale).rem_euclid(1.0);
        let v = (v_blocks / (self.scale * aspect)).rem_euclid(1.0);
        let width = image.width.max(1);
        let height = image.height.max(1);
        let x = (u * f64::from(width)).floor().min(f64::from(width - 1)) as u32;
        let y = ((1.0 - v) * f64::from(height))
            .floor()
            .min(f64::from(height - 1)) as u32;
        let px = image.pixel(x, y);
        Some([px[0], px[1], px[2]])
    }

    /// Modulate a flat face colour at a 3D position.
    #[must_use]
    #[inline]
    pub fn shade(&self, base: [u8; 3], world: [f64; 3]) -> [u8; 3] {
        use std::f64::consts::{PI, TAU};
        let spacing = self.scale.max(0.1);
        let wave = match self.kind {
            TextureKind::Wood => {
                let axis = usize::from(self.axis.min(2));
                let u = world[(axis + 1) % 3];
                let v = world[(axis + 2) % 3];
                let lungo = world[axis];
                let radius = ((u + 31.0 + self.seed).powi(2) + (v + 13.0).powi(2)).sqrt();
                ((radius + 0.12 * (lungo / 11.0).sin()) * TAU / spacing).sin()
            }
            TextureKind::Fabric => {
                (world[0] * PI / spacing).sin() * ((world[1] + world[2]) * PI / spacing).sin()
            }
            TextureKind::Glass => {
                let distance = (world[0] - world[1]) * 0.35 + world[2] * 0.15;
                0.6 * (distance * TAU / spacing).sin()
                    + 0.4 * ((distance * 2.3 + 1.7) * TAU / spacing).sin()
            }
            TextureKind::Image => 0.0,
        };
        let factor = 1.0 + self.strength * wave;
        [
            tone(base[0], factor),
            tone(base[1], factor),
            tone(base[2], factor),
        ]
    }

    /// Modulate a flat face colour at `(point, normal)`, snapping to cell
    /// centres (with a tiny inward normal bias so flat box faces never shimmer
    /// across grid planes) when `texels_per_block` is set.
    #[must_use]
    #[inline]
    pub fn shade_at(&self, base: [u8; 3], point: [f64; 3], normal: [f64; 3]) -> [u8; 3] {
        if let Some(density) = self.texels_per_block {
            let quantized = [
                quantize_center(point[0] - normal[0] * 1e-5, density),
                quantize_center(point[1] - normal[1] * 1e-5, density),
                quantize_center(point[2] - normal[2] * 1e-5, density),
            ];
            self.shade(base, quantized)
        } else {
            self.shade(base, point)
        }
    }

    /// Evaluate the pre-lighting sRGB albedo for either an image texture or a
    /// procedural pattern at `(point, normal)` in this texture's coordinate space.
    #[must_use]
    #[inline]
    pub fn eval_albedo(&self, base: [u8; 3], point: [f64; 3], normal: [f64; 3]) -> [u8; 3] {
        if self.image.is_some() {
            if let Some(sampled) = self.sample_image_albedo(point, normal) {
                return sampled;
            }
        }
        self.shade_at(base, point, normal)
    }
}

/// One tone per visible face plus an outline colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub top: [u8; 3],
    pub right: [u8; 3],
    pub left: [u8; 3],
    pub line: [u8; 3],
    pub texture: Option<Texture>,
    /// When set, visible faces use this colour instead of the shaded tones.
    pub emission: Option<[u8; 3]>,
    /// Bloom mask written with the face, 0..=255.
    pub glow: u8,
    /// Surface roughness, 0..=1: lower makes the specular highlight sharper.
    pub roughness: f64,
    /// Metallic tint of the highlight and a slight diffuse darkening.
    pub metallic: f64,
    /// Strength of the sun highlight on lit faces; 0 keeps flat shading.
    pub specular: f64,
    /// Outline thickness in screen pixels; the reference is 1.
    pub outline_width: f64,
    pub inner_outline_strength: f64,
    /// Optional rounding for box and slantbox surfaces in model units.
    pub edge_radius: f64,
}

/// Scene lighting: the sun position and the ambient floor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub sun: [f64; 2],
    pub ambient: f64,
}

impl Default for Light {
    fn default() -> Self {
        Self {
            sun: [135.0, 45.0],
            ambient: 0.35,
        }
    }
}

impl Light {
    /// Unit vector towards the sun from an azimuth and altitude in degrees.
    #[must_use]
    pub fn sun_direction(self) -> [f64; 3] {
        let azimuth = self.sun[0].to_radians();
        let altitude = self.sun[1].to_radians();
        [
            altitude.cos() * azimuth.cos(),
            altitude.cos() * azimuth.sin(),
            altitude.sin(),
        ]
    }

    /// Lambert term of a face normal: ambient plus the diffuse sun.
    fn lambert(self, normal: [f64; 3]) -> f64 {
        let sun = self.sun_direction();
        let dot = normal[0] * sun[0] + normal[1] * sun[1] + normal[2] * sun[2];
        self.ambient + (1.0 - self.ambient) * dot.max(0.0)
    }

    /// How much this light changes a face relative to the reference palette:
    /// exactly `1.0` at the default `[135, 45]` / `0.35`, so default scenes
    /// keep their pixels.
    #[must_use]
    pub fn face_factor(self, normal: [f64; 3]) -> f64 {
        // Mesh normals from Newell's method scale with polygon area.
        if self == Self::default() {
            return 1.0;
        }
        let length = normal.iter().map(|n| n * n).sum::<f64>().sqrt();
        if length == 0.0 {
            return 1.0;
        }
        let normal = normal.map(|n| n / length);
        let reference = Self::default().lambert(normal);
        if reference <= 1e-6 {
            return 1.0;
        }
        (self.lambert(normal) / reference).clamp(0.0, 4.0)
    }
}

/// Apply the scene light and material response to one flat face.
#[must_use]
pub fn apply_light(color: [u8; 3], normal: [f64; 3], palette: &Palette, light: Light) -> [u8; 3] {
    if light == Light::default() && palette.metallic == 0.0 && palette.specular == 0.0 {
        return color;
    }
    // Metal has little diffuse light; the energy moves to the highlight.
    let diffuse = light.face_factor(normal) * (1.0 - 0.25 * palette.metallic);
    let mut shaded = [
        tone(color[0], diffuse),
        tone(color[1], diffuse),
        tone(color[2], diffuse),
    ];
    if palette.specular > 0.0 {
        // Newell normals carry the area of the polygon. Only its direction
        // belongs in the highlight response, regardless of furniture size.
        let length = normal.iter().map(|n| n * n).sum::<f64>().sqrt();
        let sun = light.sun_direction();
        let dot = normal.iter().zip(sun).map(|(n, s)| n * s).sum::<f64>();
        if length == 0.0 || dot <= 0.0 {
            return shaded;
        }
        let dot = (dot / length).min(1.0);
        let gloss = (1.0 - palette.roughness).clamp(0.0, 1.0);
        let strength = palette.specular * (0.35 + 0.65 * gloss) * dot.powf(1.0 + 4.0 * gloss);
        // A metal tints its highlight with the base colour, a dielectric with white.
        // Each pair already sums to <= 255 in exact arithmetic; rounding can
        // reach 256, so saturate instead of overflowing on a u8 add.
        let tint = [
            tone(255, 1.0 - palette.metallic).saturating_add(tone(color[0], palette.metallic)),
            tone(255, 1.0 - palette.metallic).saturating_add(tone(color[1], palette.metallic)),
            tone(255, 1.0 - palette.metallic).saturating_add(tone(color[2], palette.metallic)),
        ];
        for (channel, target) in shaded.iter_mut().zip(tint) {
            let strength = strength.clamp(0.0, 1.0);
            *channel = tone(*channel, 1.0 - strength).saturating_add(tone(target, strength));
        }
    }
    shaded
}

fn palette(top: [u8; 3], right: [u8; 3], left: [u8; 3], line: [u8; 3]) -> Palette {
    Palette {
        top,
        right,
        left,
        line,
        texture: None,
        emission: None,
        glow: 0,
        roughness: 0.5,
        metallic: 0.0,
        specular: 0.0,
        outline_width: 1.0,
        inner_outline_strength: 1.0,
        edge_radius: 0.0,
    }
}

/// Descriptive entry for a built-in material or semantic preset.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BuiltinMaterialInfo {
    pub name: &'static str,
    pub category: &'static str,
    pub description: &'static str,
    pub color_hex: &'static str,
    pub roughness: f64,
    pub metallic: f64,
    pub specular: f64,
    /// Core built-ins cannot be shadowed by `material <name> = ...;`; semantic
    /// presets can be freely overridden by project-local TOML files.
    pub core: bool,
}

/// Complete catalog of built-in core materials and ready-to-use semantic presets.
const BUILTIN_CATALOG: &[BuiltinMaterialInfo] = &[
    // --- Core built-ins (original 7, byte-identical palettes) ---
    BuiltinMaterialInfo {
        name: "wood",
        category: "core",
        description: "Neutral clay-grey default wood placeholder",
        color_hex: "#B0B2B6",
        roughness: 0.5,
        metallic: 0.0,
        specular: 0.0,
        core: true,
    },
    BuiltinMaterialInfo {
        name: "metal",
        category: "core",
        description: "Neutral mid-grey metal placeholder",
        color_hex: "#969AA0",
        roughness: 0.5,
        metallic: 0.0,
        specular: 0.0,
        core: true,
    },
    BuiltinMaterialInfo {
        name: "light",
        category: "core",
        description: "Light neutral grey",
        color_hex: "#CED0D4",
        roughness: 0.5,
        metallic: 0.0,
        specular: 0.0,
        core: true,
    },
    BuiltinMaterialInfo {
        name: "glass",
        category: "core",
        description: "Cool translucent-look blue-teal window glass",
        color_hex: "#96BEC8",
        roughness: 0.5,
        metallic: 0.0,
        specular: 0.0,
        core: true,
    },
    BuiltinMaterialInfo {
        name: "dark",
        category: "core",
        description: "Dark neutral slate",
        color_hex: "#6E7076",
        roughness: 0.5,
        metallic: 0.0,
        specular: 0.0,
        core: true,
    },
    BuiltinMaterialInfo {
        name: "red",
        category: "core",
        description: "Accent crimson red",
        color_hex: "#A4181A",
        roughness: 0.5,
        metallic: 0.0,
        specular: 0.0,
        core: true,
    },
    BuiltinMaterialInfo {
        name: "white",
        category: "core",
        description: "Warm off-white matte surface",
        color_hex: "#F4F4F0",
        roughness: 0.5,
        metallic: 0.0,
        specular: 0.0,
        core: true,
    },
    // --- Semantic presets: metals ---
    BuiltinMaterialInfo {
        name: "rusty_steel",
        category: "metal",
        description: "Weathered iron-oxide industrial steel",
        color_hex: "#8F513B",
        roughness: 0.82,
        metallic: 0.55,
        specular: 0.18,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "brushed_steel",
        category: "metal",
        description: "Satin machined stainless steel",
        color_hex: "#A3AAB2",
        roughness: 0.34,
        metallic: 0.88,
        specular: 0.65,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "chrome_metal",
        category: "metal",
        description: "Polished bright chrome fittings",
        color_hex: "#CFD6DC",
        roughness: 0.16,
        metallic: 0.96,
        specular: 0.85,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "cast_iron",
        category: "metal",
        description: "Dark matte heavy cast iron",
        color_hex: "#45484F",
        roughness: 0.78,
        metallic: 0.72,
        specular: 0.25,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "patina_copper",
        category: "metal",
        description: "Oxidized verdigris-tinted copper",
        color_hex: "#6E9887",
        roughness: 0.66,
        metallic: 0.58,
        specular: 0.30,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "aged_brass",
        category: "metal",
        description: "Warm dulled hardware brass",
        color_hex: "#C89D48",
        roughness: 0.42,
        metallic: 0.85,
        specular: 0.55,
        core: false,
    },
    // --- Semantic presets: wood ---
    BuiltinMaterialInfo {
        name: "wood_oak",
        category: "wood",
        description: "Warm honey-brown grained oak timber",
        color_hex: "#B57F4A",
        roughness: 0.62,
        metallic: 0.0,
        specular: 0.15,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "wood_pine",
        category: "wood",
        description: "Pale golden planed pine lumber",
        color_hex: "#D6B07A",
        roughness: 0.68,
        metallic: 0.0,
        specular: 0.10,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "wood_walnut",
        category: "wood",
        description: "Deep rich chocolate walnut wood",
        color_hex: "#6A4732",
        roughness: 0.56,
        metallic: 0.0,
        specular: 0.18,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "painted_wood",
        category: "wood",
        description: "Soft cream-painted joinery trim",
        color_hex: "#DFD5BF",
        roughness: 0.58,
        metallic: 0.0,
        specular: 0.14,
        core: false,
    },
    // --- Semantic presets: fabric & leather ---
    BuiltinMaterialInfo {
        name: "worn_leather",
        category: "fabric",
        description: "Scuffed warm cognac saddle leather",
        color_hex: "#8A4F30",
        roughness: 0.64,
        metallic: 0.0,
        specular: 0.22,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "fabric_linen",
        category: "fabric",
        description: "Woven oatmeal natural linen cloth",
        color_hex: "#CFC4AC",
        roughness: 0.88,
        metallic: 0.0,
        specular: 0.04,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "fabric_canvas",
        category: "fabric",
        description: "Heavy utility khaki-sand tarpaulin canvas",
        color_hex: "#B2A46C",
        roughness: 0.90,
        metallic: 0.0,
        specular: 0.03,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "fabric_olive",
        category: "fabric",
        description: "Muted field-olive upholstery cloth",
        color_hex: "#6E7B54",
        roughness: 0.86,
        metallic: 0.0,
        specular: 0.04,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "fabric_navy",
        category: "fabric",
        description: "Deep woven navy-blue upholstery",
        color_hex: "#384E6B",
        roughness: 0.86,
        metallic: 0.0,
        specular: 0.05,
        core: false,
    },
    // --- Semantic presets: architecture & misc ---
    BuiltinMaterialInfo {
        name: "raw_concrete",
        category: "architecture",
        description: "Poured structural grey concrete",
        color_hex: "#9B9A93",
        roughness: 0.90,
        metallic: 0.0,
        specular: 0.05,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "red_brick",
        category: "architecture",
        description: "Fired terracotta building brick",
        color_hex: "#A8523B",
        roughness: 0.88,
        metallic: 0.0,
        specular: 0.06,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "cut_stone",
        category: "architecture",
        description: "Dressed warm limestone block",
        color_hex: "#B9B2A2",
        roughness: 0.85,
        metallic: 0.0,
        specular: 0.08,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "warm_plaster",
        category: "architecture",
        description: "Matte interior stucco wall plaster",
        color_hex: "#E6DEC8",
        roughness: 0.92,
        metallic: 0.0,
        specular: 0.03,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "glazed_ceramic",
        category: "architecture",
        description: "Smooth satin off-white porcelain tile",
        color_hex: "#E9ECEB",
        roughness: 0.22,
        metallic: 0.0,
        specular: 0.65,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "matte_rubber",
        category: "industrial",
        description: "Charcoal tire and gasket rubber",
        color_hex: "#38363B",
        roughness: 0.92,
        metallic: 0.0,
        specular: 0.06,
        core: false,
    },
    BuiltinMaterialInfo {
        name: "plant_foliage",
        category: "nature",
        description: "Lush mid-green indoor/outdoor leaves",
        color_hex: "#58864D",
        roughness: 0.72,
        metallic: 0.0,
        specular: 0.12,
        core: false,
    },
];

/// Full catalog of built-in materials and ready-to-use semantic presets.
#[must_use]
pub fn builtin_catalog() -> &'static [BuiltinMaterialInfo] {
    BUILTIN_CATALOG
}

/// Whether `name` is one of the 7 reserved core built-in materials.
#[must_use]
pub fn is_core_builtin(name: &str) -> bool {
    BUILTIN_CATALOG.iter().any(|m| m.core && m.name == name)
}

/// Whether `name` is a ready-to-use semantic preset (overridable by project files).
#[must_use]
pub fn is_preset_builtin(name: &str) -> bool {
    BUILTIN_CATALOG.iter().any(|m| !m.core && m.name == name)
}

fn preset_palette(
    base: [u8; 3],
    outline: [u8; 3],
    roughness: f64,
    metallic: f64,
    specular: f64,
    texture: Option<Texture>,
) -> Palette {
    let mut p = tone_pair(base, outline);
    p.roughness = roughness;
    p.metallic = metallic;
    p.specular = specular;
    p.texture = texture;
    p
}

/// Built-in material palette by name (core built-ins and semantic presets).
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn builtin(name: &str) -> Option<Palette> {
    let palette = match name {
        // Original 7 core built-ins (never alter RGB values — preserves legacy renders).
        "wood" => palette(
            [0xB0, 0xB2, 0xB6],
            [0x8A, 0x8D, 0x92],
            [0x68, 0x6B, 0x70],
            [0x26, 0x28, 0x2E],
        ),
        "metal" => palette(
            [0x96, 0x9A, 0xA0],
            [0x75, 0x79, 0x7F],
            [0x58, 0x5C, 0x62],
            [0x22, 0x24, 0x2A],
        ),
        "light" => palette(
            [0xCE, 0xD0, 0xD4],
            [0xA8, 0xAB, 0xB0],
            [0x84, 0x87, 0x8D],
            [0x2C, 0x2E, 0x34],
        ),
        "glass" => palette(
            [0x96, 0xBE, 0xC8],
            [0x78, 0x9E, 0xA8],
            [0x5E, 0x80, 0x8A],
            [0x28, 0x34, 0x3A],
        ),
        "dark" => palette(
            [0x6E, 0x70, 0x76],
            [0x56, 0x58, 0x5E],
            [0x40, 0x42, 0x48],
            [0x1E, 0x20, 0x26],
        ),
        "red" => palette(
            [0xA4, 0x18, 0x1A],
            [0x84, 0x12, 0x16],
            [0x6C, 0x10, 0x14],
            [0x28, 0x19, 0x1B],
        ),
        "white" => palette(
            [0xF4, 0xF4, 0xF0],
            [0xE6, 0xE7, 0xE4],
            [0xD7, 0xD9, 0xD7],
            [0x26, 0x28, 0x2E],
        ),
        // Semantic presets for immediate declarative authoring (LLM & human friendly).
        "rusty_steel" => preset_palette(
            [0x8F, 0x51, 0x3B],
            [0x2A, 0x1F, 0x1E],
            0.82,
            0.55,
            0.18,
            None,
        ),
        "brushed_steel" => preset_palette(
            [0xA3, 0xAA, 0xB2],
            [0x22, 0x25, 0x2B],
            0.34,
            0.88,
            0.65,
            None,
        ),
        "chrome_metal" => preset_palette(
            [0xCF, 0xD6, 0xDC],
            [0x24, 0x28, 0x30],
            0.16,
            0.96,
            0.85,
            None,
        ),
        "cast_iron" => preset_palette(
            [0x45, 0x48, 0x4F],
            [0x1A, 0x1B, 0x20],
            0.78,
            0.72,
            0.25,
            None,
        ),
        "patina_copper" => preset_palette(
            [0x6E, 0x98, 0x87],
            [0x20, 0x2B, 0x28],
            0.66,
            0.58,
            0.30,
            None,
        ),
        "aged_brass" => preset_palette(
            [0xC8, 0x9D, 0x48],
            [0x2C, 0x23, 0x18],
            0.42,
            0.85,
            0.55,
            None,
        ),
        "wood_oak" => preset_palette(
            [0xB5, 0x7F, 0x4A],
            [0x2C, 0x21, 0x1A],
            0.62,
            0.0,
            0.15,
            Some(Texture {
                kind: TextureKind::Wood,
                axis: 0,
                scale: 0.45,
                strength: 0.08,
                seed: 3.0,
                image: None,
                space: TextureSpace::World,
                texels_per_block: None,
            }),
        ),
        "wood_pine" => preset_palette(
            [0xD6, 0xB0, 0x7A],
            [0x33, 0x28, 0x1E],
            0.68,
            0.0,
            0.10,
            Some(Texture {
                kind: TextureKind::Wood,
                axis: 0,
                scale: 0.55,
                strength: 0.07,
                seed: 7.0,
                image: None,
                space: TextureSpace::World,
                texels_per_block: None,
            }),
        ),
        "wood_walnut" => preset_palette(
            [0x6A, 0x47, 0x32],
            [0x22, 0x19, 0x15],
            0.56,
            0.0,
            0.18,
            Some(Texture {
                kind: TextureKind::Wood,
                axis: 0,
                scale: 0.40,
                strength: 0.09,
                seed: 11.0,
                image: None,
                space: TextureSpace::World,
                texels_per_block: None,
            }),
        ),
        "painted_wood" => preset_palette(
            [0xDF, 0xD5, 0xBF],
            [0x2D, 0x2A, 0x25],
            0.58,
            0.0,
            0.14,
            None,
        ),
        "worn_leather" => preset_palette(
            [0x8A, 0x4F, 0x30],
            [0x2B, 0x1C, 0x16],
            0.64,
            0.0,
            0.22,
            None,
        ),
        "fabric_linen" => preset_palette(
            [0xCF, 0xC4, 0xAC],
            [0x30, 0x2D, 0x28],
            0.88,
            0.0,
            0.04,
            Some(Texture {
                kind: TextureKind::Fabric,
                axis: 0,
                scale: 0.35,
                strength: 0.05,
                seed: 1.0,
                image: None,
                space: TextureSpace::World,
                texels_per_block: None,
            }),
        ),
        "fabric_canvas" => preset_palette(
            [0xB2, 0xA4, 0x6C],
            [0x2B, 0x27, 0x1E],
            0.90,
            0.0,
            0.03,
            Some(Texture {
                kind: TextureKind::Fabric,
                axis: 0,
                scale: 0.40,
                strength: 0.06,
                seed: 2.0,
                image: None,
                space: TextureSpace::World,
                texels_per_block: None,
            }),
        ),
        "fabric_olive" => preset_palette(
            [0x6E, 0x7B, 0x54],
            [0x22, 0x26, 0x1E],
            0.86,
            0.0,
            0.04,
            Some(Texture {
                kind: TextureKind::Fabric,
                axis: 0,
                scale: 0.35,
                strength: 0.05,
                seed: 5.0,
                image: None,
                space: TextureSpace::World,
                texels_per_block: None,
            }),
        ),
        "fabric_navy" => preset_palette(
            [0x38, 0x4E, 0x6B],
            [0x1A, 0x21, 0x2C],
            0.86,
            0.0,
            0.05,
            Some(Texture {
                kind: TextureKind::Fabric,
                axis: 0,
                scale: 0.35,
                strength: 0.05,
                seed: 9.0,
                image: None,
                space: TextureSpace::World,
                texels_per_block: None,
            }),
        ),
        "raw_concrete" => preset_palette(
            [0x9B, 0x9A, 0x93],
            [0x2A, 0x2A, 0x2C],
            0.90,
            0.0,
            0.05,
            None,
        ),
        "red_brick" => preset_palette(
            [0xA8, 0x52, 0x3B],
            [0x2D, 0x1D, 0x1A],
            0.88,
            0.0,
            0.06,
            None,
        ),
        "cut_stone" => preset_palette(
            [0xB9, 0xB2, 0xA2],
            [0x2E, 0x2C, 0x29],
            0.85,
            0.0,
            0.08,
            None,
        ),
        "warm_plaster" => preset_palette(
            [0xE6, 0xDE, 0xC8],
            [0x33, 0x30, 0x2B],
            0.92,
            0.0,
            0.03,
            None,
        ),
        "glazed_ceramic" => preset_palette(
            [0xE9, 0xEC, 0xEB],
            [0x2A, 0x2D, 0x32],
            0.22,
            0.0,
            0.65,
            None,
        ),
        "matte_rubber" => preset_palette(
            [0x38, 0x36, 0x3B],
            [0x17, 0x16, 0x1A],
            0.92,
            0.0,
            0.06,
            None,
        ),
        "plant_foliage" => preset_palette(
            [0x58, 0x86, 0x4D],
            [0x1E, 0x2B, 0x1D],
            0.72,
            0.0,
            0.12,
            None,
        ),
        _ => return None,
    };
    Some(palette)
}

/// Load a material TOML file and derive flat face tones.
///
/// `color` and `outline` are used; `top`, `right` and `left` override the
/// derived face tones. `roughness`, `metallic` and `specular` are validated but
/// flat shading does not use them yet. Texture blocks are accepted and used for
/// the isometric raster.
///
/// # Errors
///
/// Returns a human-readable message for missing files, invalid TOML, bad
/// colours or out-of-range material properties.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]
pub fn load(path: &Path) -> Result<Palette, String> {
    let text = scene_fs::read_to_string(path)
        .map_err(|cause| format!("cannot read `{}`: {cause}", path.display()))?;
    let value: toml::Value = text
        .parse()
        .map_err(|cause| format!("invalid TOML: {cause}"))?;
    let table = value
        .as_table()
        .ok_or_else(|| "material must be a TOML table".to_owned())?;

    let mut properties = [0.5_f64, 0.0, 0.0];
    for (index, key) in ["roughness", "metallic", "specular"].iter().enumerate() {
        if let Some(value) = table.get(*key) {
            let number = value
                .as_float()
                .ok_or_else(|| format!("`{key}` must be a number"))?;
            if !(0.0..=1.0).contains(&number) {
                return Err(format!("`{key}` must be in 0..=1"));
            }
            properties[index] = number;
        }
    }

    let color = table
        .get("color")
        .and_then(toml::Value::as_str)
        .ok_or_else(|| "missing `color`".to_owned())?;
    let base = parse_hex(color)?;
    let outline = match table.get("outline").and_then(toml::Value::as_str) {
        Some(value) => parse_hex(value)?,
        None => [0x20, 0x21, 0x26],
    };

    let mut palette = tone_pair(base, outline);
    // Optional explicit face tones; by default they are derived from `color`.
    for (key, tone) in [
        ("top", &mut palette.top),
        ("right", &mut palette.right),
        ("left", &mut palette.left),
    ] {
        if let Some(value) = table.get(key).and_then(toml::Value::as_str) {
            *tone = parse_hex(value)?;
        }
    }
    palette.roughness = properties[0];
    palette.metallic = properties[1];
    palette.specular = properties[2];
    palette.outline_width = match table.get("outline_width") {
        Some(value) => {
            let number = value
                .as_float()
                .or_else(|| value.as_integer().map(|value| value as f64))
                .ok_or_else(|| "`outline_width` must be a number".to_owned())?;
            if !(0.0..=8.0).contains(&number) {
                return Err("`outline_width` must be in 0..=8 pixels".to_owned());
            }
            number
        }
        None => 1.0,
    };
    if let Some(value) = table.get("inner_outline_strength") {
        let n = value
            .as_float()
            .or_else(|| value.as_integer().map(|n| n as f64))
            .filter(|n| (0.0..=1.0).contains(n))
            .ok_or("inner_outline_strength must be a number in 0..=1")?;
        palette.inner_outline_strength = n;
    }
    if let Some(value) = table.get("edge_radius") {
        palette.edge_radius = value
            .as_float()
            .or_else(|| value.as_integer().map(|n| n as f64))
            .filter(|n| (0.0..=1_000_000.0).contains(n))
            .ok_or("edge_radius must be a number in 0..=1000000")?;
    }
    palette.texture = parse_texture(table.get("texture"), path.parent())?;
    palette.emission = match table.get("emission").and_then(toml::Value::as_str) {
        Some(value) => Some(parse_hex(value)?),
        None => None,
    };
    palette.glow = match table.get("glow") {
        Some(value) => {
            let number = value
                .as_float()
                .or_else(|| value.as_integer().map(|value| value as f64))
                .ok_or_else(|| "`glow` must be a number".to_owned())?;
            if !(0.0..=1.0).contains(&number) {
                return Err("`glow` must be in 0..=1".to_owned());
            }
            (number * 255.0).round() as u8
        }
        None => u8::from(palette.emission.is_some()) * 153,
    };
    Ok(palette)
}

fn parse_texture_space(value: Option<&toml::Value>) -> Result<TextureSpace, String> {
    match value {
        None => Ok(TextureSpace::World),
        Some(v) => match v.as_str() {
            Some("world") => Ok(TextureSpace::World),
            Some("local") => Ok(TextureSpace::Local),
            Some(other) => Err(format!(
                "unknown `texture.space` `{other}` (expected \"world\" or \"local\")"
            )),
            None => Err("`texture.space` must be a string (\"world\" or \"local\")".to_owned()),
        },
    }
}

#[allow(clippy::cast_precision_loss)]
fn parse_texels_per_block(value: Option<&toml::Value>) -> Result<Option<f64>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let number = value
        .as_float()
        .or_else(|| value.as_integer().map(|v| v as f64))
        .ok_or_else(|| "`texture.texels_per_block` must be a positive number".to_owned())?;
    if !number.is_finite() || number <= 0.0 {
        return Err("`texture.texels_per_block` must be a positive finite number".to_owned());
    }
    Ok(Some(number))
}

#[allow(clippy::cast_precision_loss)]
fn parse_texture(
    value: Option<&toml::Value>,
    base: Option<&Path>,
) -> Result<Option<Texture>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    let table = value
        .as_table()
        .ok_or_else(|| "`texture` must be a table".to_owned())?;
    let image = match table.get("image").and_then(toml::Value::as_str) {
        Some(relative) => {
            let relative_path = Path::new(relative);
            if relative_path.is_absolute()
                || relative_path
                    .components()
                    .any(|component| matches!(component, Component::ParentDir))
            {
                return Err(format!(
                    "texture image `{relative}` must stay in the material directory"
                ));
            }
            let full = base.unwrap_or_else(|| Path::new(".")).join(relative_path);
            Some(Arc::new(read_png(&full).map_err(|message| {
                format!("texture `{relative}`: {message}")
            })?))
        }
        None => None,
    };
    let space = parse_texture_space(table.get("space"))?;
    let texels_per_block = parse_texels_per_block(table.get("texels_per_block"))?;
    let kind = if image.is_some() {
        TextureKind::Image
    } else {
        match table
            .get("type")
            .and_then(toml::Value::as_str)
            .unwrap_or("none")
        {
            "none" => return Ok(None),
            "wood" => TextureKind::Wood,
            "fabric" => TextureKind::Fabric,
            "glass" => TextureKind::Glass,
            other => return Err(format!("unknown texture type `{other}`")),
        }
    };
    let axis = match table
        .get("axis")
        .and_then(toml::Value::as_str)
        .unwrap_or("z")
    {
        "x" => 0,
        "y" => 1,
        "z" => 2,
        other => return Err(format!("texture axis must be x, y or z, got `{other}`")),
    };
    let number = |key: &str, default: f64| -> Result<f64, String> {
        match table.get(key) {
            Some(value) => value
                .as_float()
                .or_else(|| value.as_integer().map(|value| value as f64))
                .ok_or_else(|| format!("`texture.{key}` must be a number")),
            None => Ok(default),
        }
    };
    let scale = number("scale", 4.0)?;
    if !scale.is_finite() || scale <= 0.0 {
        return Err("`texture.scale` must be positive".to_owned());
    }
    let strength = number("strength", 0.08)?;
    if !strength.is_finite() || strength < 0.0 {
        return Err("`texture.strength` must not be negative".to_owned());
    }
    Ok(Some(Texture {
        kind,
        axis,
        scale,
        strength,
        seed: number("seed", 0.0)?,
        image,
        space,
        texels_per_block,
    }))
}

fn parse_hex(value: &str) -> Result<[u8; 3], String> {
    let bytes = value.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' {
        return Err(format!("colour `{value}` must have the form #RRGGBB"));
    }
    let mut rgb = [0_u8; 3];
    for (index, channel) in rgb.iter_mut().enumerate() {
        let high = hex_value(bytes[index * 2 + 1])?;
        let low = hex_value(bytes[index * 2 + 2])?;
        *channel = (high << 4) | low;
    }
    Ok(rgb)
}

fn hex_value(byte: u8) -> Result<u8, String> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err("colour must contain hex digits".to_owned()),
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn tone(channel: u8, factor: f64) -> u8 {
    (f64::from(channel) * factor).round().clamp(0.0, 255.0) as u8
}

fn tone_pair(base: [u8; 3], line: [u8; 3]) -> Palette {
    Palette {
        top: base,
        right: [
            tone(base[0], 0.78),
            tone(base[1], 0.78),
            tone(base[2], 0.78),
        ],
        left: [
            tone(base[0], 0.59),
            tone(base[1], 0.59),
            tone(base[2], 0.59),
        ],
        line,
        texture: None,
        emission: None,
        glow: 0,
        roughness: 0.5,
        metallic: 0.0,
        specular: 0.0,
        outline_width: 1.0,
        inner_outline_strength: 1.0,
        edge_radius: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::{Texture, TextureKind, load, parse_hex};

    #[test]
    fn hex_colours_are_parsed() {
        assert_eq!(parse_hex("#BD8953").expect("hex"), [0xBD, 0x89, 0x53]);
        assert!(parse_hex("BD8953").is_err());
        assert!(parse_hex("#GG8953").is_err());
    }

    #[test]
    fn material_file_is_loaded() {
        let path = std::env::temp_dir().join(format!(
            "iso-scene-material-{}-{}.toml",
            std::process::id(),
            std::line!()
        ));
        std::fs::write(
            &path,
            "name = \"Oak\"\ncolor = \"#BD8953\"\nroughness = 0.65\noutline = \"#4B3528\"\n",
        )
        .expect("write material");
        let palette = load(&path).expect("load material");
        assert_eq!(palette.top, [0xBD, 0x89, 0x53]);
        assert_eq!(palette.line, [0x4B, 0x35, 0x28]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn missing_colour_is_an_error() {
        let path = std::env::temp_dir().join(format!(
            "iso-scene-material-bad-{}-{}.toml",
            std::process::id(),
            std::line!()
        ));
        std::fs::write(&path, "name = \"Bad\"\n").expect("write material");
        assert!(load(&path).is_err());
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn an_emission_and_glow_are_parsed() {
        let path = std::env::temp_dir().join(format!(
            "iso-scene-material-glow-{}-{}.toml",
            std::process::id(),
            std::line!()
        ));
        std::fs::write(
            &path,
            "color = \"#BD8953\"\nemission = \"#FFD9A0\"\nglow = 0.8\n",
        )
        .expect("write material");
        let palette = load(&path).expect("load material");
        assert_eq!(palette.emission, Some([0xFF, 0xD9, 0xA0]));
        assert_eq!(palette.glow, 204);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn an_emission_without_glow_gets_a_default_halo() {
        let path = std::env::temp_dir().join(format!(
            "iso-scene-material-glow-default-{}-{}.toml",
            std::process::id(),
            std::line!()
        ));
        std::fs::write(&path, "color = \"#BD8953\"\nemission = \"#FFD9A0\"\n")
            .expect("write material");
        let palette = load(&path).expect("load material");
        assert_eq!(palette.glow, 153);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn wood_texture_modulates_the_base_colour() {
        let texture = Texture {
            kind: TextureKind::Wood,
            axis: 2,
            scale: 4.0,
            strength: 0.2,
            seed: 0.0,
            image: None,
            space: super::TextureSpace::World,
            texels_per_block: None,
        };
        let first = texture.shade([200, 150, 100], [0.0, 0.0, 0.0]);
        let second = texture.shade([200, 150, 100], [2.0, 0.0, 0.0]);
        assert_ne!(first, second);
    }

    #[test]
    fn a_texture_block_is_parsed() {
        let dir = std::env::temp_dir().join(format!("iso-scene-material-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("oak.toml");
        std::fs::write(
            &path,
            "color = \"#BD8953\"\noutline = \"#4B3528\"\n[texture]\ntype = \"wood\"\naxis = \"z\"\nscale = 4.0\nstrength = 0.12\nseed = 7\n",
        )
        .expect("write");
        let palette = load(&path).expect("load");
        let texture = palette.texture.expect("texture");
        assert_eq!(texture.kind, TextureKind::Wood);
        assert_eq!(texture.axis, 2);
        assert!((texture.scale - 4.0).abs() < 1e-9);
        assert!((texture.seed - 7.0).abs() < 1e-9);
        assert_eq!(texture.space, super::TextureSpace::World);
        assert_eq!(texture.texels_per_block, None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn texture_space_and_texels_per_block_are_parsed_and_validated() {
        let dir =
            std::env::temp_dir().join(format!("iso-scene-material-space-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");

        let valid = dir.join("local.toml");
        std::fs::write(
            &valid,
            "color = \"#BD8953\"\n[texture]\ntype = \"wood\"\naxis = \"x\"\nscale = 0.5\nspace = \"local\"\ntexels_per_block = 4\n",
        )
        .expect("write");
        let palette = load(&valid).expect("load local");
        let tex = palette.texture.expect("texture");
        assert_eq!(tex.space, super::TextureSpace::Local);
        assert_eq!(tex.texels_per_block, Some(4.0));

        let explicit_world = dir.join("world.toml");
        std::fs::write(
            &explicit_world,
            "color = \"#BD8953\"\n[texture]\ntype = \"fabric\"\nscale = 1.0\nspace = \"world\"\n",
        )
        .expect("write");
        let tex_w = load(&explicit_world)
            .expect("load world")
            .texture
            .expect("tex");
        assert_eq!(tex_w.space, super::TextureSpace::World);
        assert_eq!(tex_w.texels_per_block, None);

        for (name, body, expected) in [
            (
                "bad_space.toml",
                "color = \"#FFFFFF\"\n[texture]\ntype = \"wood\"\nspace = \"screen\"\n",
                "texture.space",
            ),
            (
                "non_string_space.toml",
                "color = \"#FFFFFF\"\n[texture]\ntype = \"wood\"\nspace = 42\n",
                "texture.space",
            ),
            (
                "zero_density.toml",
                "color = \"#FFFFFF\"\n[texture]\ntype = \"wood\"\ntexels_per_block = 0\n",
                "texels_per_block",
            ),
            (
                "neg_density.toml",
                "color = \"#FFFFFF\"\n[texture]\ntype = \"wood\"\ntexels_per_block = -4.0\n",
                "texels_per_block",
            ),
            (
                "str_density.toml",
                "color = \"#FFFFFF\"\n[texture]\ntype = \"wood\"\ntexels_per_block = \"coarse\"\n",
                "texels_per_block",
            ),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, body).expect("write bad");
            let err = load(&path).expect_err(name);
            assert!(
                err.contains(expected),
                "{name}: expected `{expected}` in `{err}`"
            );
        }

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cell_center_quantization_is_constant_inside_each_cell_and_stable_on_box_faces() {
        let texture = Texture {
            kind: TextureKind::Wood,
            axis: 0,
            scale: 0.7,
            strength: 0.25,
            seed: 2.0,
            image: None,
            space: super::TextureSpace::Local,
            texels_per_block: Some(4.0),
        };
        // Cell [0.0, 0.25) x [0.25, 0.5) on top face z = 1.0 ± 1e-9 must evaluate identically.
        let a = texture.shade_at([180, 120, 80], [0.05, 0.30, 1.0 - 1e-9], [0.0, 0.0, 1.0]);
        let b = texture.shade_at([180, 120, 80], [0.20, 0.45, 1.0 + 1e-9], [0.0, 0.0, 1.0]);
        assert_eq!(a, b);
        // Different cells produce distinct samples.
        let c = texture.shade_at([180, 120, 80], [0.55, 0.80, 1.0], [0.0, 0.0, 1.0]);
        assert_ne!(a, c);
    }
}

#[cfg(test)]
mod face_tone_tests {
    use super::load;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn scratch(name: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "iso-scene-material-tones-{name}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create dir");
        dir
    }

    #[test]
    fn explicit_face_tones_override_the_derived_ones() {
        let dir = scratch("explicit");
        let path = dir.join("m.toml");
        fs::write(
            &path,
            "color = \"#BD8953\"\ntop = \"#FFFFFF\"\nright = \"#808080\"\nleft = \"#202020\"\n",
        )
        .expect("write");
        let palette = load(&path).expect("load");
        assert_eq!(palette.top, [0xFF, 0xFF, 0xFF]);
        assert_eq!(palette.right, [0x80, 0x80, 0x80]);
        assert_eq!(palette.left, [0x20, 0x20, 0x20]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn missing_face_tones_keep_the_derivation() {
        let dir = scratch("derived");
        let path = dir.join("m.toml");
        fs::write(&path, "color = \"#BD8953\"\nright = \"#000000\"\n").expect("write");
        let palette = load(&path).expect("load");
        assert_eq!(palette.top, [0xBD, 0x89, 0x53]);
        assert_eq!(palette.right, [0, 0, 0]);
        assert_eq!(palette.left, [0x70, 0x51, 0x31]);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_bad_face_tone_is_an_error() {
        let dir = scratch("bad");
        let path = dir.join("m.toml");
        fs::write(&path, "color = \"#BD8953\"\ntop = \"#GGGGGG\"\n").expect("write");
        assert!(load(&path).is_err());
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod light_tests {
    use super::{Light, apply_light, builtin};

    #[test]
    fn the_reference_light_keeps_the_palette_tones() {
        let palette = builtin("wood").expect("wood");
        let light = Light::default();
        for (normal, tone) in [
            ([0.0, 0.0, 1.0], palette.top),
            ([1.0, 0.0, 0.0], palette.right),
            ([0.0, 1.0, 0.0], palette.left),
        ] {
            assert_eq!(apply_light(tone, normal, &palette, light), tone);
        }
    }

    #[test]
    fn diffuse_response_is_independent_of_face_area() {
        let light = Light {
            sun: [60.0, 30.0],
            ambient: 0.25,
        };
        let factor = light.face_factor([0.0, 0.0, 1.0]);
        for area in [0.01, 14_000.0] {
            assert!((light.face_factor([0.0, 0.0, area]) - factor).abs() < 1e-10);
        }
    }

    #[test]
    fn another_sun_and_ambient_change_the_faces() {
        let palette = builtin("wood").expect("wood");
        let bright = Light {
            sun: [0.0, 90.0],
            ambient: 0.9,
        };
        let default = apply_light(palette.top, [0.0, 0.0, 1.0], &palette, Light::default());
        let lit = apply_light(palette.top, [0.0, 0.0, 1.0], &palette, bright);
        assert_ne!(lit, default);
        assert!(lit[0] > default[0], "{lit:?} vs {default:?}");
    }

    #[test]
    fn large_textured_faces_keep_their_colour_with_a_highlight() {
        let mut palette = builtin("wood").expect("wood");
        palette.specular = 0.08;
        let base = [112, 151, 131];
        let unit = apply_light(base, [0.0, 0.0, 1.0], &palette, Light::default());
        let tabletop = apply_light(base, [0.0, 0.0, 15000.0], &palette, Light::default());
        assert_eq!(unit, tabletop);
        assert!(tabletop[1] > tabletop[0] && tabletop[1] < 180);
    }

    #[test]
    fn specular_and_metallic_light_a_lit_face() {
        let mut palette = builtin("wood").expect("wood");
        palette.specular = 1.0;
        palette.metallic = 0.5;
        palette.roughness = 0.2;
        let lit = apply_light(palette.top, [0.0, 0.0, 1.0], &palette, Light::default());
        assert_ne!(lit, palette.top);
    }
}
