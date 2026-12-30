//! Native-pixel visibility, ink and directional colour ramps for Loft.

use super::{
    BACKGROUND, Background, Diagnostic, Gbuffer, Image, Light, MaquetteOptions, Prepared,
    SceneGraph, ambient_occlusion, linear_to_srgb, prepare_with, render_prepared, unproject,
};
use rayon::prelude::*;

/// Render an isometric still with depth ink and stepped illumination.
/// # Errors
/// Returns the same diagnostics as [`super::render_maquette`].
pub fn render_loft(scene: &SceneGraph, options: MaquetteOptions) -> Result<Image, Diagnostic> {
    render_loft_with_origin(scene, options).map(|(image, _)| image)
}

/// Render a Loft still together with its pixel origin.
/// # Errors
/// Returns the same diagnostics as [`render_loft`].
pub fn render_loft_with_origin(
    scene: &SceneGraph,
    options: MaquetteOptions,
) -> Result<(Image, [f64; 2]), Diagnostic> {
    let prepared = prepare_with(scene, true)?;
    render_prepared(scene, &prepared, options, None)
}

/// Transparent base and matching normals. Ink and emissive pixels stay fixed.
/// # Errors
/// Returns the same diagnostics as [`render_loft`].
pub fn loft_layers(
    scene: &SceneGraph,
    options: MaquetteOptions,
) -> Result<(Image, Image), Diagnostic> {
    let prepared = prepare_with(scene, true)?;
    let mut normals = Image {
        width: 0,
        height: 0,
        rgba: Vec::new(),
    };
    let (base, _) = render_prepared(scene, &prepared, options, Some(&mut normals))?;
    Ok((base, normals))
}

// Choose a real sample, never an average of unrelated depths. The first
// covered sample nearest the centre breaks ties consistently at any scale.
fn sample(buffer: &Gbuffer, x: usize, y: usize, ss: usize) -> u32 {
    let mut count = 0;
    let mut best = usize::MAX;
    let mut pick = BACKGROUND;
    for dy in 0..ss {
        let start = (y * ss + dy) * buffer.width + x * ss;
        for dx in 0..ss {
            let at = start + dx;
            if buffer.surface[at] == BACKGROUND {
                continue;
            }
            count += 1;
            let dist = (2 * dx + 1).abs_diff(ss).pow(2) + (2 * dy + 1).abs_diff(ss).pow(2);
            if dist < best {
                pick = at as u32;
                best = dist;
            }
        }
    }
    if count * 2 < ss * ss {
        BACKGROUND
    } else {
        pick
    }
}

struct View<'a> {
    scene: &'a Prepared,
    buffer: &'a Gbuffer,
    samples: Vec<u32>,
    width: usize,
    origin: [f64; 2],
    scale: f64,
    density: f64,
    sun: [f64; 3],
    shadow_opacity: f64,
    ambient: f64,
}

// Shared across every asset, view and light angle. Rows progress from
// shade to highlight. Extra wood and plaster steps keep large planes quiet.
#[rustfmt::skip]
const COLORS: [u32; 128] = [
    0x16_0f15, 0x27_1b20, 0x39_282b, 0x46_3637, 0x59_423d, 0x71_5047, 0x8d_6958, 0xaa_8068,
    0x2a_2029, 0x3c_3137, 0x52_4241, 0x68_554b, 0x81_624e, 0x99_795f, 0xb8_9576, 0xd6_b798,
    0x26_1923, 0x42_221b, 0x5e_3221, 0x75_4027, 0x8b_5030, 0xa7_6639, 0xc4_8148, 0xe0_a364,
    0x40_1c18, 0x61_2719, 0x82_3418, 0x9e_421d, 0xb9_5520, 0xd2_6d27, 0xee_8939, 0xff_bf65,
    0x4b_261d, 0x6f_4424, 0x89_512d, 0x9b_6036, 0xb3_7f4d, 0xc8_9054, 0xe4_ad68, 0xf7_ce92,
    0x64_351d, 0x7d_4326, 0x8d_552f, 0xa3_6537, 0xb8_7542, 0xc5_834b, 0xd7_9055, 0xe9_9e5e,
    0x77_4330, 0x92_563a, 0xa9_6c48, 0xb8_7b54, 0xc6_8b61, 0xd4_9b6a, 0xe9_b57d, 0xff_cf92,
    0x75_4e40, 0x94_664f, 0xa4_7760, 0xb7_8b6b, 0xc6_9970, 0xd6_a87b, 0xe3_b98d, 0xf3_d3a8,
    0x66_494a, 0x88_5c51, 0xa3_6c59, 0xbc_8570, 0xd8_a28b, 0xee_baa1, 0xf6_cdb2, 0xff_e1c5,
    0x50_4044, 0x69_5050, 0x86_6961, 0x9d_8074, 0xb5_9a88, 0xc8_aa98, 0xdc_c1ae, 0xef_d9c7,
    0x45_404b, 0x65_5b61, 0x80_7375, 0x9f_8d89, 0xb9_a6a0, 0xd5_c3b9, 0xf6_e5d4, 0xff_f6df,
    0x10_121e, 0x1b_2034, 0x28_2f46, 0x3a_415b, 0x47_4f6c, 0x56_5f7c, 0x70_7e9f, 0x93_a1bc,
    0x14_202f, 0x23_364b, 0x31_536a, 0x42_738b, 0x62_9cb7, 0x8f_bbd2, 0xae_ceed, 0xce_e3ff,
    0x13_2b2f, 0x20_4947, 0x35_695e, 0x50_8a77, 0x74_ad8b, 0x89_b7ac, 0xa8_c9c4, 0xd4_e3db,
    0x1e_291d, 0x38_431f, 0x51_5c28, 0x70_8434, 0x8c_9f49, 0xb3_c566, 0xe3_ba47, 0xff_e58a,
    0x48_1f2c, 0x74_2634, 0x9b_3232, 0xc5_4432, 0xeb_5e3a, 0xf2_834b, 0xf9_a892, 0xff_caba,
];
const INK: [u8; 4] = [22, 15, 21, 255];

fn nearest(rgb: [u8; 3]) -> [u8; 4] {
    let [r, g, b] = rgb.map(i32::from);
    let mut best = i32::MAX;
    let mut out = INK;
    for code in COLORS {
        let [_, x, y, z] = code.to_be_bytes();
        let dr = r - i32::from(x);
        let dg = g - i32::from(y);
        let db = b - i32::from(z);
        let distance = 3 * dr * dr + 4 * dg * dg + 2 * db * db;
        if distance < best {
            out = [x, y, z, 255];
            best = distance;
        }
    }
    out
}

// Flat expanses and repeated materials share exact matches. A collision
// only replaces a cache entry, so scheduling never affects the result.
fn map_colors(pixels: &mut [u8], blank: [u8; 4]) {
    let mut cache = [(0_u32, [0_u8; 4]); 1024];
    for pixel in pixels.chunks_exact_mut(4) {
        if pixel[3] == 0 {
            pixel.copy_from_slice(&blank);
            continue;
        }
        let key = u32::from_be_bytes([pixel[0], pixel[1], pixel[2], 255]);
        let slot = (key.wrapping_mul(0x9e37_79b9) >> 22) as usize;
        let entry = &mut cache[slot];
        if entry.0 != key {
            *entry = (key, nearest([pixel[0], pixel[1], pixel[2]]));
        }
        pixel.copy_from_slice(&entry.1);
    }
}

impl View<'_> {
    fn pixel(&self, i: usize) -> ([u8; 4], [u8; 4]) {
        let at = self.samples[i];
        let x = i % self.width;
        let y = i / self.width;
        let mut jump = 0.0_f64;
        let mut rim = false;
        let mut seam = false;
        let mut corner = false;
        let buf = self.buffer;
        for j in [
            i.wrapping_sub(self.width),
            i.wrapping_sub(1),
            i + 1,
            i + self.width,
        ] {
            if j >= self.samples.len() || (j.abs_diff(i) == 1 && j / self.width != y) {
                continue;
            }
            let other = self.samples[j];
            if other == BACKGROUND {
                continue;
            }
            if at == BACKGROUND {
                return (INK, [0; 4]);
            }
            let delta =
                f64::from(buf.depth[other as usize] - buf.depth[at as usize]) * self.density;
            jump = jump.max(delta);
            let here = &self.scene.surfaces[buf.surface[at as usize] as usize];
            let there = &self.scene.surfaces[buf.surface[other as usize] as usize];
            if here.normal[0] > 0.85 && there.normal[1] > 0.85 && delta.abs() < 3.0 {
                corner = true;
            }
            if delta < -4.0 && j < i {
                rim = true;
            }
            if here.normal[2] < 0.4 && there.normal[2] > 0.85 && j < i && delta.abs() < 3.0 {
                seam = true;
            }
        }
        if at == BACKGROUND {
            return ([0; 4], [0; 4]);
        }
        if jump > 4.8 {
            return (INK, [0; 4]);
        }
        let at = at as usize;
        let surface = &self.scene.surfaces[buf.surface[at] as usize];
        let world = unproject(
            (at % buf.width) as f64 + 0.5,
            (at / buf.width) as f64 + 0.5,
            f64::from(buf.depth[at]),
            self.scale,
            self.origin,
        );
        let mut base = surface.albedo;
        if let Some(texture) = &surface.texture {
            if texture.space == scene_render::TextureSpace::World
                && texture.texels_per_block.is_none()
                && texture.image.is_none()
            {
                base = texture.shade(base, world);
            } else {
                let (local_point, local_normal) = if texture.space
                    == scene_render::TextureSpace::Local
                    && surface.local_frame != super::NO_LOCAL_FRAME
                {
                    let (frame, lnorm) = self.scene.local_frames[surface.local_frame as usize];
                    (Some(frame.to_local(world)), Some(lnorm))
                } else {
                    (None, None)
                };
                base = scene_render::eval_texture_albedo(
                    texture,
                    base,
                    world,
                    surface.normal,
                    local_point,
                    local_normal,
                );
            }
        }
        let alpha = buf.decal_alpha[at];
        if alpha > 0.0 {
            for (c, s) in base.iter_mut().zip(buf.decal_rgb[at]) {
                *c = (f32::from(*c) * (1.0 - alpha) + f32::from(linear_to_srgb(s)) * alpha).round()
                    as u8;
            }
        }
        if surface.emissive {
            return ([base[0], base[1], base[2], 255], [0; 4]);
        }
        let n = surface.normal;
        let p = std::array::from_fn(|k| world[k] + 0.02 * n[k]);
        let diffuse = n[0] * self.sun[0] + n[1] * self.sun[1] + n[2] * self.sun[2];
        let mut direct = diffuse.max(0.0).sqrt();
        if direct > 0.0
            && self.shadow_opacity > 0.0
            && self.scene.bvh.occluded(
                &self.scene.occluders,
                p,
                self.sun,
                1_000.0,
                surface.occluder,
            )
        {
            direct *= 1.0 - self.shadow_opacity;
        }
        // A fixed hemisphere per face prevents salt-and-pepper noise on flat walls.
        let contact = ambient_occlusion(self.scene, p, n, 0.37, surface.occluder, 10.0, 0.48);
        let fill = 0.72 + 0.23 * n[2] + 0.10 * n[1] - 0.055 * n[0] + self.ambient;
        let mut light = fill * contact + 0.32 * direct;
        if jump > 3.0 {
            light *= 0.49;
        } else if corner {
            light *= 0.55;
        } else if seam {
            light *= 0.68;
        } else if rim {
            light += 0.075;
        }
        let threshold = [
            [0.0, 0.5, 0.125, 0.625],
            [0.75, 0.25, 0.875, 0.375],
            [0.1875, 0.6875, 0.0625, 0.5625],
            [0.9375, 0.4375, 0.8125, 0.3125],
        ][y % 4][x % 4];
        let level = (light * 12.0 + 0.04 * (threshold - 0.5)).round() / 12.0;
        let color = tone(base, level, direct);
        let [r, g, b] = super::super::relight::encode(n);
        (color, [r, g, b, 255])
    }
}

fn tone(base: [u8; 3], level: f64, direct: f64) -> [u8; 4] {
    let [r, g, b] = base.map(f64::from);
    let gray = 0.25 * r + 0.6 * g + 0.15 * b;
    let shadow = (1.0 - level).max(0.0);
    let mut out = [255; 4];
    for (i, c) in [r, g, b].into_iter().enumerate() {
        let warm = [1.025, 1.0, 0.975][i] + direct * [0.05, 0.0, -0.05][i];
        let shade = (1.055 * c - 0.055 * gray) * level * warm + shadow * [12.0, 8.0, 25.0][i];
        out[i] = ((shade / 3.0).round() * 3.0).clamp(0.0, 255.0) as u8;
    }
    out
}

pub(super) fn paint(
    scene: &SceneGraph,
    prepared: &Prepared,
    buffer: &Gbuffer,
    ss: usize,
    origin: [f64; 2],
    normals: Option<&mut Image>,
) -> Image {
    let width = buffer.width / ss;
    let height = buffer.height / ss;
    let count = width * height;
    let samples = (0..count)
        .map(|i| sample(buffer, i % width, i / width, ss))
        .collect();
    let blank = match (normals.is_some(), scene.background) {
        (false, Background::Color([r, g, b])) => [r, g, b, 255],
        _ => [0; 4],
    };
    let view = View {
        scene: prepared,
        buffer,
        samples,
        width,
        origin,
        scale: f64::from(scene.scale) * ss as f64,
        density: f64::from(scene.scale),
        sun: Light {
            sun: scene.sun,
            ambient: scene.ambient,
        }
        .sun_direction(),
        shadow_opacity: scene.shadow.strength.clamp(0.0, 1.0),
        ambient: (scene.ambient - 0.35) * 0.46,
    };
    let mut rgba = vec![0; 4 * count];
    if let Some(map) = normals {
        *map = Image {
            width: width as u32,
            height: height as u32,
            rgba: vec![0; 4 * count],
        };
        let draw = |(index, (dst, n)): (usize, (&mut [u8], &mut [u8]))| {
            let (color, normal) = view.pixel(index);
            dst.copy_from_slice(&color);
            n.copy_from_slice(&normal);
        };
        if count >= 65536 {
            rgba.par_chunks_exact_mut(4)
                .zip(map.rgba.par_chunks_exact_mut(4))
                .enumerate()
                .for_each(draw);
        } else {
            rgba.chunks_exact_mut(4)
                .zip(map.rgba.chunks_exact_mut(4))
                .enumerate()
                .for_each(draw);
        }
    } else {
        let draw = |(index, dst): (usize, &mut [u8])| dst.copy_from_slice(&view.pixel(index).0);
        if count >= 65536 {
            rgba.par_chunks_exact_mut(4).enumerate().for_each(draw);
        } else {
            rgba.chunks_exact_mut(4).enumerate().for_each(draw);
        }
    }
    if count >= 65536 {
        rgba.par_chunks_mut(4 * 16384)
            .for_each(|block| map_colors(block, blank));
    } else {
        map_colors(&mut rgba, blank);
    }
    Image {
        width: width as u32,
        height: height as u32,
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_preserves_its_ramps_and_keeps_background_separate() {
        let mut pixels = vec![0; 4];
        for code in COLORS {
            let [_, r, g, b] = code.to_be_bytes();
            pixels.extend_from_slice(&[r, g, b, 255]);
        }
        let mut expected = pixels.clone();
        let blank = [12, 34, 56, 255];
        expected[..4].copy_from_slice(&blank);
        map_colors(&mut pixels, blank);
        assert_eq!(pixels, expected);
        assert_eq!(nearest([22, 15, 21]), INK);
    }
}
