//! Palette and ink pass on lit geometry. All decisions use camera-space
//! normals, coverage and local colour contrast, independent of object names.

use super::{Background, Diagnostic, Image, MaquetteOptions, SceneGraph, maquette_layers};
use rayon::prelude::*;

/// Nested palettes keep the original ink and highlights in every size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PixelPalette {
    /// 32 colours with pronounced shading steps.
    Compact = 32,
    /// 64 colours with additional midtones for furniture and fabric.
    #[default]
    Classic = 64,
    /// 128 colours, including fine neutral, glass and foliage ramps.
    Extended = 128,
}

#[rustfmt::skip]
const COLORS: [u32; 128] = [
    0x0021_1c32, 0x0038_273a, 0x0056_3042, 0x0071_3b38, 0x0099_5137, 0x00b8_6440, 0x00d1_8d4e, 0x00ee_b370,
    0x00ff_d793, 0x00ff_efbf, 0x00ff_f9e3, 0x0081_2d39, 0x00b3_403b, 0x00db_5840, 0x00f6_7c4e, 0x00ff_a263,
    0x00d6_8b2a, 0x00f6_b941, 0x0018_3043, 0x0019_4754, 0x0019_5963, 0x0027_817b, 0x0050_ac91, 0x008b_c897,
    0x0028_304c, 0x0038_4867, 0x0054_618a, 0x0078_89a1, 0x0036_6049, 0x0064_8441, 0x0094_b746, 0x00d0_dc65,
    0x0047_2d37, 0x0083_4335, 0x00a6_5a38, 0x00c5_7844, 0x00e6_9d5a, 0x00f9_c080, 0x00ff_e2ac, 0x00ec_cd98,
    0x0064_2636, 0x009c_3538, 0x00c6_4b3b, 0x00e9_6a46, 0x00ff_8e56, 0x00ff_bb79, 0x00b8_792c, 0x00ff_d45c,
    0x0014_3b4c, 0x0016_696b, 0x0034_958a, 0x0067_bfa0, 0x00ad_d9b3, 0x0023_4838, 0x0045_805a, 0x0083_a44c,
    0x0030_3b59, 0x0045_5679, 0x0065_749a, 0x0094_a9bb, 0x00b6_c9cd, 0x00e1_e5d7, 0x0092_7165, 0x00c0_9b80,
    0x0017_1728, 0x0030_2339, 0x0057_3932, 0x0068_4636, 0x0081_573b, 0x009a_6b45, 0x00b5_8354, 0x00d6_9f6a,
    0x0074_4258, 0x0092_4e5d, 0x00af_6064, 0x00d0_7b76, 0x00e9_9988, 0x00fb_b19a, 0x00ff_cab0, 0x00ff_e5ce,
    0x003e_2e52, 0x0059_3e70, 0x0076_5286, 0x0091_68a0, 0x00ac_86ae, 0x00c6_a0c5, 0x00e0_bbda, 0x00f7_deef,
    0x001c_345c, 0x0025_4677, 0x0030_5b90, 0x0039_76a5, 0x0050_92ba, 0x0072_b2ce, 0x009d_d4e5, 0x00d4_f1ef,
    0x0010_2e32, 0x0023_5556, 0x0028_726f, 0x003c_9983, 0x005c_a78b, 0x0074_b9a2, 0x0094_d1bb, 0x00bc_e9cd,
    0x003f_5436, 0x004c_6e3a, 0x005f_9050, 0x0078_a961, 0x009a_ca6c, 0x00ba_dd84, 0x00d5_e997, 0x00ef_f4bb,
    0x0047_3e45, 0x0065_5359, 0x0080_6968, 0x009b_8276, 0x00b5_9c8b, 0x00d3_b89e, 0x00e9_ceb0, 0x00f5_dfc2,
    0x0025_2731, 0x0034_3744, 0x004d_505e, 0x0067_6978, 0x0086_8997, 0x00a2_a5af, 0x00ca_cccd, 0x00fa_faf8,
];

/// Render lit pixel art with the scene's background.
/// # Errors
/// Returns the same diagnostics as [`super::render_maquette`].
pub fn render_pixel_art(
    scene: &SceneGraph,
    options: MaquetteOptions,
    palette: PixelPalette,
) -> Result<Image, Diagnostic> {
    render_pixel_art_with_origin(scene, options, palette).map(|(image, _)| image)
}

/// Render lit pixel art together with its pixel origin.
/// # Errors
/// Returns the same diagnostics as [`render_pixel_art`].
pub fn render_pixel_art_with_origin(
    scene: &SceneGraph,
    options: MaquetteOptions,
    palette: PixelPalette,
) -> Result<(Image, [f64; 2]), Diagnostic> {
    let (mut image, normals, origin) =
        super::maquette::maquette_layers_with_origin(scene, options)?;
    paint(&mut image, &normals, palette, scene.background);
    Ok((image, origin))
}

/// Transparent palette base and aligned normals for interactive lighting.
/// # Errors
/// Returns the same diagnostics as [`super::render_maquette`].
pub fn pixel_art_layers(
    scene: &SceneGraph,
    options: MaquetteOptions,
    palette: PixelPalette,
) -> Result<(Image, Image), Diagnostic> {
    let (mut image, mut normals) = maquette_layers(scene, options)?;
    paint(&mut image, &normals, palette, Background::Transparent);
    for (normal, color) in normals
        .rgba
        .chunks_exact_mut(4)
        .zip(image.rgba.chunks_exact(4))
    {
        normal[3] = if normal[3] >= 128 { color[3] } else { 0 };
    }
    Ok((image, normals))
}

fn rgba(hex: u32) -> [u8; 4] {
    let [_, r, g, b] = hex.to_be_bytes();
    [r, g, b, 255]
}

fn nearest([r, g, b]: [f32; 3], palette: PixelPalette) -> [u8; 4] {
    let mut best = f32::INFINITY;
    let mut pick = COLORS[0];
    for &hex in &COLORS[..palette as usize] {
        let [red, green, blue, _] = rgba(hex);
        let x = r - f32::from(red);
        let y = g - f32::from(green);
        let z = b - f32::from(blue);
        let d = 0.95 * x * x + 1.35 * y * y + 0.9 * z * z;
        if d < best {
            best = d;
            pick = hex;
        }
    }
    rgba(pick)
}

fn luma(pixel: &[u8]) -> f32 {
    (f32::from(pixel[0]) + 2.0 * f32::from(pixel[1]) + f32::from(pixel[2])) * 0.25
}

pub(super) fn paint(
    image: &mut Image,
    normals: &Image,
    palette: PixelPalette,
    background: Background,
) {
    let width = image.width as usize;
    let stride = width * 4;
    let source = &image.rgba;
    let blank = match background {
        Background::Transparent => [0; 4],
        Background::Color([r, g, b]) => [r, g, b, 255],
    };
    let mut result = vec![0; source.len()];
    let draw = |(index, out): (usize, &mut [u8])| {
        let i = index * 4;
        let pixel = &source[i..i + 4];
        let value = luma(pixel);
        let mut edge = 0_f32;
        let mut bright = 0_f32;
        let mut ink = false;
        let mut rgb = [0.0; 3];
        let mut weight = 0.0;
        // Only average similar colours. Keep grain, thin seams and small highlights.
        for j in [i.wrapping_sub(stride), i.wrapping_sub(4), i + 4, i + stride] {
            if j >= source.len() || (j.abs_diff(i) == 4 && j / stride != i / stride) {
                continue;
            }
            let other = &source[j..j + 4];
            if other[3] < 128 {
                continue;
            }
            ink = true;
            let delta = luma(other) - value;
            edge = edge.max(delta);
            if j < i {
                bright = bright.max(-delta);
            }
            if other[..3]
                .iter()
                .zip(pixel)
                .all(|(&a, &b)| a.abs_diff(b) < 13)
            {
                for (sum, &v) in rgb.iter_mut().zip(other) {
                    *sum += f32::from(v);
                }
                weight += 1.0;
            }
        }
        if pixel[3] < 128 {
            out.copy_from_slice(&if ink { rgba(COLORS[0]) } else { blank });
            return;
        }
        for (sum, &v) in rgb.iter_mut().zip(pixel) {
            *sum = (*sum + 4.0 * f32::from(v)) / (weight + 4.0);
        }
        let top = if normals.rgba[i + 3] == 0 {
            0.0
        } else {
            (f32::from(normals.rgba[i + 1]) - 128.0) / 127.0
        };
        let [r, g, b] = rgb;
        let lum = (r + g * 2.0 + b) * 0.25;
        let mut color = [
            lum * 1.18 + (r - lum) * 1.48 + top * 6.0 - 7.0,
            lum * 1.17 + (g - lum) * 1.35 + top * 8.0 - 4.0,
            lum * 1.14 + (b - lum) * 1.28 + 9.0 - top * 3.0,
        ];
        if edge > 41.0 && value < 132.0 {
            color = [color[0] * 0.63, color[1] * 0.60, color[2] * 0.68 + 8.0];
        } else if bright > 47.0 && value > 98.0 && edge < 26.0 {
            color = [color[0] + 28.0, color[1] + 26.0, color[2] + 19.0];
        }
        out.copy_from_slice(&nearest(color, palette));
    };
    if result.len() >= 4 * 65536 {
        result.par_chunks_exact_mut(4).enumerate().for_each(draw);
    } else {
        result.chunks_exact_mut(4).enumerate().for_each(draw);
    }
    image.rgba = result;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn coverage_ink_and_background_are_independent_of_palette_size() {
        let program = scene_syntax::parse("version 1; object test (3,2) { cyl at (1,1,0) radius 1 height 3 material wood; } render iso; background #010203; scale 12; place test at (0,0,0) rot 90;").unwrap();
        let here = Path::new(".");
        let scene = scene_core::compile_scene(&program, here, here).unwrap();
        let options = MaquetteOptions { supersample: 2 };
        let smooth = super::super::render_maquette(&scene, options).unwrap();
        let mut previous = None;
        for palette in [
            PixelPalette::Compact,
            PixelPalette::Classic,
            PixelPalette::Extended,
        ] {
            let frame = render_pixel_art(&scene, options, palette).unwrap();
            let (base, map) = pixel_art_layers(&scene, options, palette).unwrap();
            assert_eq!((frame.width, frame.height), (smooth.width, smooth.height));
            assert_eq!(frame.pixel(0, 0), [1, 2, 3, 255]);
            assert_eq!(base.pixel(0, 0), [0; 4]);
            let colors: Vec<_> = COLORS[..palette as usize]
                .iter()
                .copied()
                .map(rgba)
                .collect();
            let mut mask = Vec::new();
            for ((p, q), n) in base
                .rgba
                .chunks_exact(4)
                .zip(frame.rgba.chunks_exact(4))
                .zip(map.rgba.chunks_exact(4))
            {
                if p[3] == 0 {
                    assert_eq!(n[3], 0);
                    assert_eq!(q, [1, 2, 3, 255]);
                } else {
                    assert_eq!(p, q);
                    assert!(colors.iter().any(|c| c == p));
                }
                mask.push(p[3]);
            }
            assert!(mask.contains(&255));
            assert!(base.rgba.chunks_exact(4).any(|p| p == colors[0]));
            if let Some(old) = previous.replace(mask.clone()) {
                assert_eq!(old, mask);
            }
        }
    }
}
