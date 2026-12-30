//! Extended G-buffer data model and filter interface.
//!
//! Each channel is stored in a compact structure-of-arrays layout and is only
//! allocated and populated when requested by a [`ChannelMask`]. Filters never
//! couple to `.model` / `.scene` parsing — they consume only a [`Gbuffer`].

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

use crate::image::Image;

/// Bitmask of optional G-buffer channels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ChannelMask(pub u32);

impl ChannelMask {
    pub const NONE: Self = Self(0);
    pub const ALBEDO: Self = Self(1 << 0);
    pub const LIT: Self = Self(1 << 1);
    pub const NORMAL: Self = Self(1 << 2);
    pub const DEPTH: Self = Self(1 << 3);
    pub const LOCAL_POS: Self = Self(1 << 4);
    pub const WORLD_POS: Self = Self(1 << 5);
    pub const MATERIAL_ID: Self = Self(1 << 6);
    pub const OBJECT_ID: Self = Self(1 << 7);
    pub const PRIMITIVE_ID: Self = Self(1 << 8);
    pub const ALPHA: Self = Self(1 << 9);
    pub const SHADE: Self = Self(1 << 10);
    pub const AO: Self = Self(1 << 11);
    pub const ALL: Self = Self((1 << 12) - 1);

    /// Raw bitmask for serialization across the filter protocol.
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Construct from raw protocol bits, ignoring unknown high bits.
    #[must_use]
    pub const fn from_bits_truncate(bits: u32) -> Self {
        Self(bits & Self::ALL.0)
    }

    /// Whether every bit in `other` is set in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    /// Union of two channel masks.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Remove the channels in `other` from `self`.
    #[must_use]
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Bytes per pixel serialized on the wire for this channel selection.
    #[must_use]
    pub const fn bytes_per_pixel(self) -> usize {
        let mut bytes = 0;
        if self.contains(Self::ALBEDO) {
            bytes += 3;
        }
        if self.contains(Self::LIT) {
            bytes += 3;
        }
        if self.contains(Self::NORMAL) {
            bytes += 12;
        }
        if self.contains(Self::DEPTH) {
            bytes += 4;
        }
        if self.contains(Self::LOCAL_POS) {
            bytes += 12;
        }
        if self.contains(Self::WORLD_POS) {
            bytes += 12;
        }
        if self.contains(Self::MATERIAL_ID) {
            bytes += 6; // u32 stable ID + u16 material table slot
        }
        if self.contains(Self::OBJECT_ID) {
            bytes += 4;
        }
        if self.contains(Self::PRIMITIVE_ID) {
            bytes += 4;
        }
        if self.contains(Self::ALPHA) {
            bytes += 1;
        }
        if self.contains(Self::SHADE) {
            bytes += 4;
        }
        if self.contains(Self::AO) {
            bytes += 4;
        }
        bytes
    }
}

/// Bitmask flags describing a material's semantic properties.
pub mod material_flags {
    pub const EMISSIVE: u32 = 1 << 0;
    pub const GLASS: u32 = 1 << 1;
    pub const WOOD: u32 = 1 << 2;
    pub const FABRIC: u32 = 1 << 3;
    pub const FLOOR: u32 = 1 << 4;
    pub const IMAGE: u32 = 1 << 5;
}

/// Physical and stylistic metadata for one material present in the scene.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialMeta {
    /// Stable FNV-1a-32 identifier of the material name (non-zero).
    pub id: u32,
    pub base_rgb: [u8; 3],
    pub outline_rgb: [u8; 3],
    pub roughness: f32,
    pub metallic: f32,
    pub specular: f32,
    pub outline_width: f32,
    pub flags: u32,
}

/// Structure-of-arrays G-buffer for a rendered frame.
///
/// Only channels present in [`Gbuffer::channels`] are populated; inactive
/// channels remain empty `Vec`s so unused data costs zero memory.
#[derive(Clone, Debug)]
pub struct Gbuffer {
    pub width: u32,
    pub height: u32,
    pub channels: ChannelMask,
    /// Pixels per block used when rasterizing this frame.
    pub scale: f32,
    /// Unit world-space sun direction.
    pub sun: [f32; 3],
    /// Scene background color (`[0, 0, 0, 0]` when transparent).
    pub background: [u8; 4],
    /// Compact table of materials referenced by `material_slot` (1-based).
    pub materials: Vec<MaterialMeta>,

    /// Unlit sRGB albedo (`width * height * 3`).
    pub albedo: Vec<u8>,
    /// Lit sRGB color (`width * height * 3`).
    pub lit: Vec<u8>,
    /// Unit world-space surface normals (`width * height * 3`).
    pub normal: Vec<f32>,
    /// Isometric view depth `x + y + z` (`width * height`, `NEG_INFINITY` if empty).
    pub depth: Vec<f32>,
    /// Object-local surface coordinates in blocks (`width * height * 3`).
    pub local_pos: Vec<f32>,
    /// World-space surface coordinates in blocks (`width * height * 3`).
    pub world_pos: Vec<f32>,
    /// Stable material ID per pixel (`0` for background).
    pub material_id: Vec<u32>,
    /// 1-based index into `materials` (`0` for background).
    pub material_slot: Vec<u16>,
    /// Stable object ID per pixel (`0` for background).
    pub object_id: Vec<u32>,
    /// Stable 1-based primitive ID within the owning object (`0` for background).
    pub primitive_id: Vec<u32>,
    /// Pixel opacity / coverage `0..=255`.
    pub alpha: Vec<u8>,
    /// Direct sunlight / shadow factor `0..=1`.
    pub shade: Vec<f32>,
    /// Ambient occlusion factor `0..=1`.
    pub ao: Vec<f32>,
}

/// Visualizable single-channel projection of a [`Gbuffer`] (for galleries and debugging).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelView {
    Albedo,
    Lit,
    Normal,
    Depth,
    LocalPos,
    WorldPos,
    MaterialId,
    ObjectId,
    PrimitiveId,
    Alpha,
    Shade,
    Ao,
}

impl ChannelView {
    /// All standard channel views in display order.
    pub const ALL: [Self; 12] = [
        Self::Albedo,
        Self::Lit,
        Self::Normal,
        Self::Depth,
        Self::LocalPos,
        Self::WorldPos,
        Self::MaterialId,
        Self::ObjectId,
        Self::PrimitiveId,
        Self::Alpha,
        Self::Shade,
        Self::Ao,
    ];

    /// Filename stem / label for this channel.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Albedo => "albedo",
            Self::Lit => "lit",
            Self::Normal => "normal",
            Self::Depth => "depth",
            Self::LocalPos => "local",
            Self::WorldPos => "world",
            Self::MaterialId => "material",
            Self::ObjectId => "object",
            Self::PrimitiveId => "primitive",
            Self::Alpha => "alpha",
            Self::Shade => "shade",
            Self::Ao => "ao",
        }
    }
}

impl Gbuffer {
    /// Allocate only the buffers enabled in `channels`.
    #[must_use]
    pub fn allocate(
        width: u32,
        height: u32,
        channels: ChannelMask,
        scale: f32,
        sun: [f32; 3],
        background: [u8; 4],
    ) -> Self {
        let count = (width as usize).saturating_mul(height as usize);
        Self {
            width,
            height,
            channels,
            scale,
            sun,
            background,
            materials: Vec::new(),
            albedo: if channels.contains(ChannelMask::ALBEDO) {
                vec![0; count * 3]
            } else {
                Vec::new()
            },
            lit: if channels.contains(ChannelMask::LIT) {
                vec![0; count * 3]
            } else {
                Vec::new()
            },
            normal: if channels.contains(ChannelMask::NORMAL) {
                vec![0.0; count * 3]
            } else {
                Vec::new()
            },
            depth: if channels.contains(ChannelMask::DEPTH) {
                vec![f32::NEG_INFINITY; count]
            } else {
                Vec::new()
            },
            local_pos: if channels.contains(ChannelMask::LOCAL_POS) {
                vec![0.0; count * 3]
            } else {
                Vec::new()
            },
            world_pos: if channels.contains(ChannelMask::WORLD_POS) {
                vec![0.0; count * 3]
            } else {
                Vec::new()
            },
            material_id: if channels.contains(ChannelMask::MATERIAL_ID) {
                vec![0; count]
            } else {
                Vec::new()
            },
            material_slot: if channels.contains(ChannelMask::MATERIAL_ID) {
                vec![0; count]
            } else {
                Vec::new()
            },
            object_id: if channels.contains(ChannelMask::OBJECT_ID) {
                vec![0; count]
            } else {
                Vec::new()
            },
            primitive_id: if channels.contains(ChannelMask::PRIMITIVE_ID) {
                vec![0; count]
            } else {
                Vec::new()
            },
            alpha: if channels.contains(ChannelMask::ALPHA) {
                vec![0; count]
            } else {
                Vec::new()
            },
            shade: if channels.contains(ChannelMask::SHADE) {
                vec![0.0; count]
            } else {
                Vec::new()
            },
            ao: if channels.contains(ChannelMask::AO) {
                vec![0.0; count]
            } else {
                Vec::new()
            },
        }
    }

    /// Number of pixels (`width * height`).
    #[must_use]
    pub fn pixel_count(&self) -> usize {
        (self.width as usize) * (self.height as usize)
    }

    /// Return a copy of this G-buffer whose `lit` and `alpha` channels are
    /// replaced by an intermediate filter's RGBA output (for sequential chains).
    #[must_use]
    pub fn with_rgba_stage(&self, image: &Image) -> Self {
        let mut next = self.clone();
        let count = self.pixel_count();
        next.channels = next
            .channels
            .union(ChannelMask::LIT)
            .union(ChannelMask::ALPHA);
        if next.lit.len() != count * 3 {
            next.lit = vec![0; count * 3];
        }
        if next.alpha.len() != count {
            next.alpha = vec![0; count];
        }
        for (idx, px) in image.rgba.chunks_exact(4).take(count).enumerate() {
            next.lit[idx * 3] = px[0];
            next.lit[idx * 3 + 1] = px[1];
            next.lit[idx * 3 + 2] = px[2];
            next.alpha[idx] = px[3];
        }
        next
    }

    /// Composite a filtered RGBA image onto the scene's opaque background if set.
    #[must_use]
    pub fn finish_image(&self, mut image: Image) -> Image {
        if self.background[3] == 0 {
            return image;
        }
        for px in image.rgba.chunks_exact_mut(4) {
            let out = crate::image::over([px[0], px[1], px[2], px[3]], self.background);
            px.copy_from_slice(&out);
        }
        image
    }

    /// Convert one populated G-buffer channel to a visualizable RGBA image.
    #[must_use]
    pub fn visualize(&self, view: ChannelView) -> Option<Image> {
        let rgba = match view {
            ChannelView::Albedo => self.vis_rgb(ChannelMask::ALBEDO, &self.albedo)?,
            ChannelView::Lit => self.vis_rgb(ChannelMask::LIT, &self.lit)?,
            ChannelView::Normal => self.vis_normal()?,
            ChannelView::Depth => self.vis_depth()?,
            ChannelView::LocalPos => self.vis_xyz(ChannelMask::LOCAL_POS, &self.local_pos)?,
            ChannelView::WorldPos => self.vis_xyz(ChannelMask::WORLD_POS, &self.world_pos)?,
            ChannelView::MaterialId => self.vis_ids(ChannelMask::MATERIAL_ID, &self.material_id)?,
            ChannelView::ObjectId => self.vis_ids(ChannelMask::OBJECT_ID, &self.object_id)?,
            ChannelView::PrimitiveId => {
                self.vis_ids(ChannelMask::PRIMITIVE_ID, &self.primitive_id)?
            }
            ChannelView::Alpha => self.vis_alpha()?,
            ChannelView::Shade => self.vis_scalar(ChannelMask::SHADE, &self.shade)?,
            ChannelView::Ao => self.vis_scalar(ChannelMask::AO, &self.ao)?,
        };
        Some(Image {
            width: self.width,
            height: self.height,
            rgba,
        })
    }

    fn alpha_at(&self, index: usize) -> u8 {
        if self.alpha.len() == self.pixel_count() {
            self.alpha[index]
        } else {
            255
        }
    }

    fn vis_rgb(&self, flag: ChannelMask, rgb: &[u8]) -> Option<Vec<u8>> {
        if !self.channels.contains(flag) {
            return None;
        }
        let count = self.pixel_count();
        let mut rgba = vec![0_u8; count * 4];
        for i in 0..count {
            let a = self.alpha_at(i);
            if a > 0 {
                rgba[i * 4..i * 4 + 3].copy_from_slice(&rgb[i * 3..i * 3 + 3]);
                rgba[i * 4 + 3] = a;
            }
        }
        Some(rgba)
    }

    fn vis_normal(&self) -> Option<Vec<u8>> {
        if !self.channels.contains(ChannelMask::NORMAL) {
            return None;
        }
        let count = self.pixel_count();
        let mut rgba = vec![0_u8; count * 4];
        for i in 0..count {
            let a = self.alpha_at(i);
            if a == 0 {
                continue;
            }
            let (nx, ny, nz) = (
                self.normal[i * 3],
                self.normal[i * 3 + 1],
                self.normal[i * 3 + 2],
            );
            let right = (nx - ny) * std::f32::consts::FRAC_1_SQRT_2;
            let up = (2.0 * nz - nx - ny) / 6.0_f32.sqrt();
            let eye = (nx + ny + nz) / 3.0_f32.sqrt();
            rgba[i * 4] = unit_to_u8(right * 0.5 + 0.5);
            rgba[i * 4 + 1] = unit_to_u8(up * 0.5 + 0.5);
            rgba[i * 4 + 2] = unit_to_u8(eye * 0.5 + 0.5);
            rgba[i * 4 + 3] = a;
        }
        Some(rgba)
    }

    fn vis_depth(&self) -> Option<Vec<u8>> {
        if !self.channels.contains(ChannelMask::DEPTH) {
            return None;
        }
        let count = self.pixel_count();
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for (i, &d) in self.depth.iter().enumerate() {
            if self.alpha_at(i) > 0 && d.is_finite() {
                lo = lo.min(d);
                hi = hi.max(d);
            }
        }
        let span = (hi - lo).max(1e-4);
        let mut rgba = vec![0_u8; count * 4];
        for i in 0..count {
            let a = self.alpha_at(i);
            if a == 0 || !self.depth[i].is_finite() {
                continue;
            }
            let v = unit_to_u8((self.depth[i] - lo) / span);
            rgba[i * 4..i * 4 + 4].copy_from_slice(&[v, v, v, a]);
        }
        Some(rgba)
    }

    fn vis_xyz(&self, flag: ChannelMask, data: &[f32]) -> Option<Vec<u8>> {
        if !self.channels.contains(flag) {
            return None;
        }
        let count = self.pixel_count();
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for i in 0..count {
            if self.alpha_at(i) == 0 {
                continue;
            }
            for k in 0..3 {
                lo[k] = lo[k].min(data[i * 3 + k]);
                hi[k] = hi[k].max(data[i * 3 + k]);
            }
        }
        let span = [0, 1, 2].map(|k| (hi[k] - lo[k]).max(1e-4));
        let mut rgba = vec![0_u8; count * 4];
        for i in 0..count {
            let a = self.alpha_at(i);
            if a == 0 {
                continue;
            }
            for k in 0..3 {
                rgba[i * 4 + k] = unit_to_u8((data[i * 3 + k] - lo[k]) / span[k]);
            }
            rgba[i * 4 + 3] = a;
        }
        Some(rgba)
    }

    fn vis_ids(&self, flag: ChannelMask, ids: &[u32]) -> Option<Vec<u8>> {
        if !self.channels.contains(flag) {
            return None;
        }
        let count = self.pixel_count();
        let mut rgba = vec![0_u8; count * 4];
        for i in 0..count {
            let a = self.alpha_at(i);
            if a == 0 || ids[i] == 0 {
                continue;
            }
            let rgb = id_to_color(ids[i]);
            rgba[i * 4..i * 4 + 3].copy_from_slice(&rgb);
            rgba[i * 4 + 3] = a;
        }
        Some(rgba)
    }

    fn vis_alpha(&self) -> Option<Vec<u8>> {
        if !self.channels.contains(ChannelMask::ALPHA) {
            return None;
        }
        let count = self.pixel_count();
        let mut rgba = vec![0_u8; count * 4];
        for i in 0..count {
            let a = self.alpha[i];
            rgba[i * 4..i * 4 + 4].copy_from_slice(&[a, a, a, 255]);
        }
        Some(rgba)
    }

    fn vis_scalar(&self, flag: ChannelMask, data: &[f32]) -> Option<Vec<u8>> {
        if !self.channels.contains(flag) {
            return None;
        }
        let count = self.pixel_count();
        let mut rgba = vec![0_u8; count * 4];
        for i in 0..count {
            let a = self.alpha_at(i);
            if a == 0 {
                continue;
            }
            let v = unit_to_u8(data[i]);
            rgba[i * 4..i * 4 + 4].copy_from_slice(&[v, v, v, a]);
        }
        Some(rgba)
    }
}

fn unit_to_u8(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn id_to_color(id: u32) -> [u8; 3] {
    let mut x = id.wrapping_mul(0x9e37_79b1);
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    let r = 64 + ((x & 0xff) as u16 * 176 / 255) as u8;
    let g = 64 + (((x >> 8) & 0xff) as u16 * 176 / 255) as u8;
    let b = 64 + (((x >> 16) & 0xff) as u16 * 176 / 255) as u8;
    [r, g, b]
}

/// Abstract post-processing filter stage consuming a [`Gbuffer`] and emitting RGBA.
///
/// Implementations (such as the Blood filter runner in `scene-filter-blood`)
/// are `Send + Sync` so sprite sheets and animations can run cells in parallel
/// while reusing warm worker processes.
pub trait GbufferFilter: Send + Sync {
    /// Union of G-buffer channels needed by this filter (or filter chain).
    fn required_channels(&self) -> ChannelMask;

    /// Process a full frame G-buffer and return straight RGBA of the same size.
    ///
    /// # Errors
    ///
    /// Returns a human-readable message if compilation, execution, protocol
    /// validation or resource limits fail.
    fn apply(&self, gbuffer: &Gbuffer) -> Result<Image, String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lazy_allocation_skips_unrequested_channels() {
        let mask = ChannelMask::LIT.union(ChannelMask::ALPHA);
        let gb = Gbuffer::allocate(16, 16, mask, 8.0, [0.0, 0.0, 1.0], [0; 4]);
        assert_eq!(gb.lit.len(), 16 * 16 * 3);
        assert_eq!(gb.alpha.len(), 16 * 16);
        assert_eq!(gb.albedo.len(), 0);
        assert_eq!(gb.normal.len(), 0);
        assert_eq!(gb.depth.len(), 0);
        assert_eq!(gb.local_pos.len(), 0);
        assert_eq!(gb.world_pos.len(), 0);
        assert_eq!(gb.material_id.len(), 0);
        assert_eq!(gb.object_id.len(), 0);
        assert_eq!(gb.primitive_id.len(), 0);
        assert_eq!(gb.shade.len(), 0);
        assert_eq!(gb.ao.len(), 0);
    }

    #[test]
    fn visualization_renders_populated_channels_only() {
        let mask = ChannelMask::LOCAL_POS.union(ChannelMask::ALPHA);
        let mut gb = Gbuffer::allocate(4, 4, mask, 8.0, [0.0, 0.0, 1.0], [0; 4]);
        gb.alpha[0] = 255;
        gb.local_pos[0..3].copy_from_slice(&[1.0, 2.0, 3.0]);
        assert!(gb.visualize(ChannelView::LocalPos).is_some());
        assert!(gb.visualize(ChannelView::Depth).is_none());
    }
}
