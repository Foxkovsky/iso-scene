//! One animated instance of a scene packed as a horizontal strip of frames,
//! with a Tiled tileset whose first tile plays them and a one-tile map.

use std::fs;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::Command;

use rayon::prelude::*;
use scene_backend_iso::{MaquetteOptions, Style};
use scene_core::SceneGraph;
use scene_render::{GbufferFilter, Image, composite_over, write_png};
use scene_syntax::Diagnostic;
use serde_json::json;

use crate::{
    MAX_FRAMES, MAX_SHEET_PIXELS, MAX_SHEET_SIDE, error, frame_angles, validate_name, write_json,
};

/// What to animate and how.
#[derive(Clone, Debug)]
pub struct AnimateOptions {
    /// File stem for `<name>.png` and `<name>.tsj`.
    pub name: String,
    /// First angle in degrees.
    pub from: f64,
    /// Last angle in degrees.
    pub to: f64,
    /// Number of frames, `1..=MAX_FRAMES`.
    pub frames: u32,
    /// Frame duration in milliseconds.
    pub duration: u32,
}

/// Files written by [`export_animation`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnimateReport {
    pub image: PathBuf,
    pub gif: PathBuf,
    pub tileset: PathBuf,
    pub map: PathBuf,
    pub frames: usize,
    pub frame_size: [u32; 2],
}

/// Render the scene once per frame with instance `index` turned around its
/// local origin, and write `<name>.png`, `<name>.tsj` and `scene.tmj`.
///
/// Every frame shows the whole scene on a transparent background; frames are
/// aligned so the scene does not move between them.
///
/// # Errors
///
/// Returns `E0606` for invalid options, `E0602` for a strip beyond the size
/// limit (checked before allocating it), `E0603` for file errors and the
/// render diagnostics of the iso backend.
pub fn export_animation(
    scene: &SceneGraph,
    index: usize,
    options: &AnimateOptions,
    out_dir: &Path,
) -> Result<AnimateReport, Diagnostic> {
    export_animation_styled(scene, index, options, Style::Pixel, 1, None, out_dir)
}

/// Like [`export_animation`], with a raster style and optional custom G-buffer
/// filter applied to every frame.
///
/// # Errors
///
/// Returns the same diagnostics as [`export_animation`], plus `E0607` on filter errors.
#[allow(clippy::too_many_arguments)]
pub fn export_animation_styled(
    scene: &SceneGraph,
    index: usize,
    options: &AnimateOptions,
    style: Style,
    supersample: u32,
    filter: Option<&dyn GbufferFilter>,
    out_dir: &Path,
) -> Result<AnimateReport, Diagnostic> {
    validate_name(&options.name).map_err(|message| error("E0606", message))?;
    if !(1..=MAX_FRAMES).contains(&options.frames) {
        return Err(error(
            "E0606",
            format!("an animation needs 1..={MAX_FRAMES} frames"),
        ));
    }
    if !options.from.is_finite() || !options.to.is_finite() {
        return Err(error("E0606", "animation angles must be finite"));
    }
    if index >= scene.instances.len() {
        return Err(error("E0604", format!("scene has no instance {index}")));
    }
    let mut transparent = scene.clone();
    transparent.background = scene_syntax::ast::Background::Transparent;
    let angles = frame_angles(options.from, options.to, options.frames);

    let (rendered, layout, [frame_w, frame_h]) = if filter.is_none() && style == Style::Pixel {
        let frames = scene_backend_iso::prepare_frames(&transparent, index, &angles)?;
        let layout = frames.layout();
        let size = frame_size(&layout)?;
        let rendered = frames.render();
        (rendered, layout, size)
    } else {
        let frames: Vec<SceneGraph> = angles
            .iter()
            .map(|&angle| {
                let mut frame = transparent.clone();
                frame.instances[index].angle = angle;
                frame
            })
            .collect();
        let (rendered, layout) = render_scene_frames(&frames, style, supersample, filter)?;
        let size = frame_size(&layout)?;
        (rendered, layout, size)
    };
    let sheet = pack(&rendered, &layout, [frame_w, frame_h]);

    fs::create_dir_all(out_dir).map_err(|cause| {
        error(
            "E0603",
            format!("cannot create `{}`: {cause}", out_dir.display()),
        )
    })?;
    let png_name = format!("{}.png", options.name);
    let image = out_dir.join(&png_name);
    write_png(&sheet, &image).map_err(|message| error("E0603", message))?;
    let gif = out_dir.join(format!("{}.gif", options.name));
    write_gif(
        &gif,
        &sheet,
        [frame_w, frame_h],
        rendered.len(),
        options.duration,
        true,
    )
    .map_err(|message| error("E0603", message))?;

    let (tileset, map) = write_tiled(
        &options.name,
        options.duration,
        true,
        out_dir,
        rendered.len(),
        [frame_w, frame_h],
    )?;
    Ok(AnimateReport {
        image,
        gif,
        tileset,
        map,
        frames: rendered.len(),
        frame_size: [frame_w, frame_h],
    })
}

/// Render frames of a scene `animation` (one compiled scene per frame) and
/// write `<name>.png`, `<name>.tsj` and `scene.tmj`.
///
/// Frames are aligned on the scene's projected origin, so whatever does not
/// move stays put. They render in parallel batches; after each batch the
/// strip that holds every frame so far is checked against the limits, so an
/// oversized animation stops early instead of rendering every frame first.
///
/// # Errors
///
/// Returns `E0606` for an invalid name or frame count, `E0602` for a strip
/// beyond the size limit, `E0603` for file errors and the render
/// diagnostics of the scene's backend.
pub fn export_scene_animation(
    frames: &[SceneGraph],
    name: &str,
    duration: u32,
    looped: bool,
    out_dir: &Path,
) -> Result<AnimateReport, Diagnostic> {
    export_scene_animation_styled(
        frames,
        name,
        duration,
        looped,
        Style::Pixel,
        1,
        None,
        out_dir,
    )
}

/// Like [`export_scene_animation`], with a raster style and optional custom
/// G-buffer filter applied to every frame.
///
/// # Errors
///
/// Returns the same diagnostics as [`export_scene_animation`], plus `E0607` on
/// filter errors.
#[allow(clippy::too_many_arguments)]
pub fn export_scene_animation_styled(
    frames: &[SceneGraph],
    name: &str,
    duration: u32,
    looped: bool,
    style: Style,
    supersample: u32,
    filter: Option<&dyn GbufferFilter>,
    out_dir: &Path,
) -> Result<AnimateReport, Diagnostic> {
    validate_name(name).map_err(|message| error("E0606", message))?;
    if frames.is_empty() || frames.len() > MAX_FRAMES as usize {
        return Err(error(
            "E0606",
            format!("an animation needs 1..={MAX_FRAMES} frames"),
        ));
    }
    let (rendered, layout) = render_scene_frames(frames, style, supersample, filter)?;
    let size = frame_size(&layout)?;
    let sheet = pack(&rendered, &layout, size);
    fs::create_dir_all(out_dir).map_err(|cause| {
        error(
            "E0603",
            format!("cannot create `{}`: {cause}", out_dir.display()),
        )
    })?;
    let image = out_dir.join(format!("{name}.png"));
    write_png(&sheet, &image).map_err(|message| error("E0603", message))?;
    let gif = out_dir.join(format!("{name}.gif"));
    write_gif(&gif, &sheet, size, rendered.len(), duration, looped)
        .map_err(|message| error("E0603", message))?;
    let (tileset, map) = write_tiled(name, duration, looped, out_dir, rendered.len(), size)?;
    Ok(AnimateReport {
        image,
        gif,
        tileset,
        map,
        frames: rendered.len(),
        frame_size: size,
    })
}

#[allow(clippy::type_complexity)]
fn render_scene_frames(
    frames: &[SceneGraph],
    style: Style,
    supersample: u32,
    filter: Option<&dyn GbufferFilter>,
) -> Result<(Vec<(Image, [f64; 2])>, Vec<([f64; 2], [u32; 2])>), Diagnostic> {
    let options = MaquetteOptions { supersample };
    let render = |frame: &SceneGraph| -> Result<(Image, [f64; 2]), Diagnostic> {
        if let Some(filter) = filter {
            return scene_backend_iso::render_filtered(frame, style, options, filter);
        }
        if frame.render == scene_syntax::ast::RenderKind::Iso {
            match style {
                Style::Pixel => scene_backend_iso::render_with_origin(frame),
                Style::Maquette => {
                    let (_, origin) = scene_backend_iso::render_with_origin(frame)?;
                    let image = scene_backend_iso::render_maquette(frame, options)?;
                    Ok((image, origin))
                }
                Style::PixelArt(palette) => {
                    let (_, origin) = scene_backend_iso::render_with_origin(frame)?;
                    let image = scene_backend_iso::render_pixel_art(frame, options, palette)?;
                    Ok((image, origin))
                }
                Style::Loft => {
                    let (_, origin) = scene_backend_iso::render_with_origin(frame)?;
                    let image = scene_backend_iso::render_loft(frame, options)?;
                    Ok((image, origin))
                }
            }
        } else {
            if style != Style::Pixel {
                return Err(error(
                    "E0606",
                    "pixel-art, loft and maquette require `render iso` scenes",
                ));
            }
            scene_backend_ortho::render_with_origin(frame)
        }
    };
    let batch = rayon::current_num_threads().max(1);
    let mut rendered: Vec<(Image, [f64; 2])> = Vec::with_capacity(frames.len());
    let mut layout: Vec<([f64; 2], [u32; 2])> = Vec::with_capacity(frames.len());
    for chunk in frames.chunks(batch) {
        let images: Vec<Result<(Image, [f64; 2]), Diagnostic>> =
            chunk.par_iter().map(render).collect();
        for image in images {
            let (image, origin) = image?;
            layout.push((origin, [image.width, image.height]));
            rendered.push((image, origin));
        }
        strip_size(&layout, frames.len())?;
    }
    Ok((rendered, layout))
}

/// Size of a frame that holds every frame aligned on one origin, checked
/// against the strip limits before anything is packed.
fn frame_size(layout: &[([f64; 2], [u32; 2])]) -> Result<[u32; 2], Diagnostic> {
    let size = union_size(layout);
    check_strip(size, layout.len())?;
    Ok(size)
}

/// Check that `frames` frames as large as the union of `layout` fit a strip.
fn strip_size(layout: &[([f64; 2], [u32; 2])], frames: usize) -> Result<(), Diagnostic> {
    check_strip(union_size(layout), frames)
}

#[allow(clippy::cast_possible_truncation)]
fn union_size(layout: &[([f64; 2], [u32; 2])]) -> [u32; 2] {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for (origin, size) in layout {
        min_x = min_x.min(origin[0]);
        min_y = min_y.min(origin[1]);
        max_x = max_x.max(origin[0] + f64::from(size[0]));
        max_y = max_y.max(origin[1] + f64::from(size[1]));
    }
    let side = |extent: f64| u32::try_from(extent.ceil() as isize).unwrap_or(1).max(1);
    [side(max_x - min_x), side(max_y - min_y)]
}

fn check_strip([frame_w, frame_h]: [u32; 2], frames: usize) -> Result<(), Diagnostic> {
    let sheet_w = u64::from(frame_w) * frames as u64;
    if sheet_w > u64::from(MAX_SHEET_SIDE)
        || frame_h > MAX_SHEET_SIDE
        || sheet_w * u64::from(frame_h) > MAX_SHEET_PIXELS
    {
        return Err(error(
            "E0602",
            format!("animation sheet {sheet_w}x{frame_h} exceeds the limit; use fewer frames"),
        ));
    }
    Ok(())
}

/// Lay the frames out left to right, aligned on their common origin.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn pack(
    rendered: &[(Image, [f64; 2])],
    layout: &[([f64; 2], [u32; 2])],
    [frame_w, frame_h]: [u32; 2],
) -> Image {
    let min_x = layout
        .iter()
        .map(|(origin, _)| origin[0])
        .fold(f64::INFINITY, f64::min);
    let min_y = layout
        .iter()
        .map(|(origin, _)| origin[1])
        .fold(f64::INFINITY, f64::min);
    // `frame_size` bounded the strip, so its width fits u32.
    let sheet_w = frame_w * rendered.len() as u32;
    let mut sheet = Image {
        width: sheet_w,
        height: frame_h,
        rgba: vec![0; (sheet_w as usize) * (frame_h as usize) * 4],
    };
    for (frame, (image, origin)) in rendered.iter().enumerate() {
        let left = frame as u32 * frame_w;
        let x = (origin[0] - min_x).round() as i64 + i64::from(left);
        let y = (origin[1] - min_y).round() as i64;
        composite_over(&mut sheet, image, x, y, [left, 0, frame_w, frame_h]);
    }
    sheet
}

/// Encode the packed strip as an animated GIF.
fn write_gif(
    path: &Path,
    sheet: &Image,
    [frame_w, frame_h]: [u32; 2],
    frames: usize,
    duration: u32,
    looped: bool,
) -> Result<(), String> {
    let file = fs::File::create(path)
        .map_err(|cause| format!("cannot create `{}`: {cause}", path.display()))?;
    let mut encoder = gif::Encoder::new(
        BufWriter::new(file),
        u16::try_from(frame_w).map_err(|_| "GIF frame is too wide".to_owned())?,
        u16::try_from(frame_h).map_err(|_| "GIF frame is too tall".to_owned())?,
        &[],
    )
    .map_err(|cause| format!("cannot start GIF: {cause}"))?;
    encoder
        .set_repeat(if looped {
            gif::Repeat::Infinite
        } else {
            gif::Repeat::Finite(1)
        })
        .map_err(|cause| format!("cannot set GIF repeat: {cause}"))?;
    let delay = u16::try_from((duration / 10).max(1)).unwrap_or(u16::MAX);
    let pixels_wide = frame_w as usize;
    let pixels_high = frame_h as usize;
    let sheet_pixels_wide = sheet.width as usize;
    for index in 0..frames {
        let mut rgba = Vec::with_capacity(pixels_wide * pixels_high * 4);
        for y in 0..pixels_high {
            let start = (y * sheet_pixels_wide + index * pixels_wide) * 4;
            rgba.extend_from_slice(&sheet.rgba[start..start + pixels_wide * 4]);
        }
        let mut frame = gif::Frame::from_rgba_speed(
            u16::try_from(frame_w).unwrap_or(u16::MAX),
            u16::try_from(frame_h).unwrap_or(u16::MAX),
            &mut rgba,
            10,
        );
        frame.delay = delay;
        frame.dispose = gif::DisposalMethod::Background;
        encoder
            .write_frame(&frame)
            .map_err(|cause| format!("cannot write GIF frame: {cause}"))?;
    }
    Ok(())
}

/// Convert an exported GIF to MP4 with the system `ffmpeg`.
///
/// MP4 is optional because it needs an external encoder; the GIF is always
/// written by the exporter. `ISO_SCENE_FFMPEG` overrides the executable.
///
/// # Errors
///
/// Returns a readable message when `ffmpeg` is missing or exits non-zero.
pub fn gif_to_mp4(gif: &Path, mp4: &Path, scale: u32, loops: u32) -> Result<(), String> {
    if !(1..=16).contains(&scale) {
        return Err(format!("MP4 scale must be in 1..=16, got {scale}"));
    }
    if !(1..=100).contains(&loops) {
        return Err(format!("MP4 loops must be in 1..=100, got {loops}"));
    }
    let ffmpeg = std::env::var("ISO_SCENE_FFMPEG").unwrap_or_else(|_| "ffmpeg".to_owned());
    let repeat = (loops - 1).to_string();
    let filter = format!(
        "scale=iw*{scale}:ih*{scale}:flags=neighbor,pad=ceil(iw/2)*2:ceil(ih/2)*2:0:0:color=black"
    );
    let status = Command::new(&ffmpeg)
        .args([
            "-y",
            "-loglevel",
            "error",
            "-stream_loop",
            &repeat,
            "-i",
            &gif.to_string_lossy(),
            "-movflags",
            "+faststart",
            "-pix_fmt",
            "yuv420p",
            "-q:v",
            "2",
            "-vf",
            &filter,
            &mp4.to_string_lossy(),
        ])
        .status()
        .map_err(|cause| format!("cannot run `{ffmpeg}`: {cause}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("`{ffmpeg}` failed with {status}"))
    }
}

/// Write the tileset (its first tile plays every frame) and a one-tile map.
#[allow(clippy::cast_possible_truncation)]
fn write_tiled(
    name: &str,
    duration: u32,
    looped: bool,
    out_dir: &Path,
    frames: usize,
    [frame_w, frame_h]: [u32; 2],
) -> Result<(PathBuf, PathBuf), Diagnostic> {
    let png_name = format!("{name}.png");
    let animation: Vec<_> = (0..frames)
        .map(|frame| json!({"tileid": frame, "duration": duration}))
        .collect();
    let tsj_name = format!("{name}.tsj");
    let tileset = out_dir.join(&tsj_name);
    write_json(
        &tileset,
        &json!({
            "type": "tileset",
            "name": name,
            "version": "1.10",
            "tiledversion": "1.12.2",
            "tilewidth": frame_w,
            "tileheight": frame_h,
            "tilecount": frames,
            "columns": frames,
            "image": png_name,
            "imagewidth": frame_w * frames as u32,
            "imageheight": frame_h,
            "margin": 0,
            "spacing": 0,
            // Tiled always loops; `loop` tells a game whether to stop.
            "tiles": [{
                "id": 0,
                "animation": animation,
                "properties": [{"name": "loop", "type": "bool", "value": looped}]
            }]
        }),
    )?;
    let map = out_dir.join("scene.tmj");
    write_json(
        &map,
        &json!({
            "type": "map",
            "version": "1.10",
            "tiledversion": "1.12.2",
            "orientation": "isometric",
            "renderorder": "right-down",
            "width": 1,
            "height": 1,
            "tilewidth": frame_w,
            "tileheight": frame_h,
            "infinite": false,
            "nextlayerid": 2,
            "nextobjectid": 1,
            "tilesets": [{"firstgid": 1, "source": tsj_name}],
            "layers": [{
                "type": "tilelayer",
                "name": "animation",
                "id": 1,
                "width": 1,
                "height": 1,
                "x": 0,
                "y": 0,
                "opacity": 1,
                "visible": true,
                "data": [1]
            }]
        }),
    )?;
    Ok((tileset, map))
}
