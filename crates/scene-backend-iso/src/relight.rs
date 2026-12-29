//! Unlit, pixel-aligned texture passes for 2D light shaders.

use super::{
    Diagnostic, Framebuffer, Image, MARGIN, Palette, SceneGraph, preload_decals, prepare_with,
};
use scene_render::material::Light;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RenderPass {
    /// Standard pixel render including the scene background and lighting.
    #[default]
    Lit,
    /// Unlit material colours and ink.
    Albedo,
    /// Camera-space unit normals, with green pointing up.
    Normal,
}

/// Render a pixel pass with the same projection, margin and depth test as the scene.
///
/// # Errors
///
/// Returns the same diagnostics as [`super::render`].
pub fn render_pass(scene: &SceneGraph, pass: RenderPass) -> Result<Image, Diagnostic> {
    if pass == RenderPass::Lit {
        return super::render(scene);
    }
    let mut images = BTreeMap::new();
    preload_decals(scene, &mut images)?;
    if pass == RenderPass::Normal {
        // Keep only decal coverage. The per-face tint supplies the normal.
        for image in images.values_mut() {
            for pixel in Arc::make_mut(image).rgba.chunks_exact_mut(4) {
                pixel[..3].fill(255);
            }
        }
    }
    let frame = prepare_with(scene, MARGIN, &images, pass)?;
    let mut buffer = Framebuffer::new(frame.width, frame.height, [0; 4]);
    buffer.draw(&frame.shapes);
    Ok(frame.finish(buffer).image)
}

impl RenderPass {
    pub(super) fn color(self, normal: [f64; 3], palette: &Palette, light: Light) -> [u8; 3] {
        match self {
            Self::Lit => super::iso_color(&normal, palette, light),
            Self::Albedo => palette.emission.unwrap_or(palette.top),
            Self::Normal => encode(normal),
        }
    }
}

/// Project onto the orthonormal right/up/eye vectors of the isometric camera.
/// The raster's 2:1 squash must not change the lengths of the normals.
pub(super) fn encode([x, y, z]: [f64; 3]) -> [u8; 3] {
    let len = (x * x + y * y + z * z).sqrt();
    if len == 0.0 {
        return [128, 128, 255];
    }
    let view = [
        (x - y) / 2.0_f64.sqrt(),
        (2.0 * z - x - y) / 6.0_f64.sqrt(),
        (x + y + z) / 3.0_f64.sqrt(),
    ];
    // Decals may be double sided and some outlines border a rear face.
    let scale = if view[2] < 0.0 { -1.0 / len } else { 1.0 / len };
    view.map(|channel| ((channel * scale + 1.0) * 127.5).round() as u8)
}
