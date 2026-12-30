//! `animate`: a rotation animation as a strip, tileset and map.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use scene_backend_iso::{MAX_SUPERSAMPLE, Style};
use scene_export_sprites::animate::{
    AnimateOptions, export_animation_styled, export_scene_animation_styled, gif_to_mp4,
};
use scene_render::GbufferFilter;

use crate::common::{Args, Parsed, failed, load_scene, usage};
use crate::filters::FilterArgs;

/// Render the `animation` directives of the scene (or the one named
/// `--animation`), each into `<out>/<name>/`.
#[allow(clippy::too_many_arguments)]
fn scene_animations(
    loaded: &crate::common::Loaded,
    only: Option<&str>,
    output: &Path,
    mp4: bool,
    mp4_scale: u32,
    mp4_loops: u32,
    style: Style,
    supersample: u32,
    filter: Option<&dyn GbufferFilter>,
) -> Parsed<ExitCode> {
    let declared = &loaded.scene.animations;
    if declared.is_empty() {
        return Err(usage(
            "the scene declares no `animation`; add one or pass --object to turn an object",
        ));
    }
    let selected: Vec<_> = match only {
        Some(name) => {
            let animation = declared
                .iter()
                .find(|animation| animation.name == name)
                .ok_or_else(|| usage(format!("the scene has no animation `{name}`")))?;
            vec![animation]
        }
        None => declared.iter().collect(),
    };
    for animation in selected {
        let frames = loaded
            .frames(animation)
            .map_err(|diagnostic| loaded.report(&diagnostic))?;
        let directory = output.join(&animation.name);
        let report = export_scene_animation_styled(
            &frames,
            &animation.name,
            animation.duration,
            animation.looped,
            style,
            supersample,
            filter,
            &directory,
        )
        .map_err(|diagnostic| failed(&diagnostic))?;
        println!(
            "wrote `{}`: {} frames {}x{} ({} ms each{}); GIF: `{}`; open `{}` in Tiled",
            animation.name,
            report.frames,
            report.frame_size[0],
            report.frame_size[1],
            animation.duration,
            if animation.looped {
                ", looped"
            } else {
                ", once"
            },
            report.gif.display(),
            report.map.display()
        );
        if mp4 {
            let path = directory.join(format!("{}.mp4", animation.name));
            gif_to_mp4(&report.gif, &path, mp4_scale, mp4_loops).map_err(usage)?;
            println!("wrote {}", path.display());
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn animate_scene(args: Vec<String>) -> ExitCode {
    match run(args) {
        Ok(code) | Err(code) => code,
    }
}

#[allow(clippy::too_many_lines)]
fn run(args: Vec<String>) -> Parsed<ExitCode> {
    let mut path: Option<String> = None;
    let mut object_name: Option<String> = None;
    let mut animation_name: Option<String> = None;
    let mut from = 0.0_f64;
    let mut to = 90.0_f64;
    let mut frames = 7_u32;
    let mut duration = 120_u32;
    let mut output: Option<PathBuf> = None;
    let mut base: Option<PathBuf> = None;
    let mut mp4 = false;
    let mut mp4_scale = 1_u32;
    let mut mp4_loops = 1_u32;
    let mut style = Style::Pixel;
    let mut palette = None;
    let mut supersample = 2_u32;
    let mut supersample_set = false;
    let mut filter_args = FilterArgs::default();
    let mut args = Args::new(args);
    let finite = |value: &f64| value.is_finite();
    while let Some(argument) = args.next() {
        if filter_args.consume(&argument, &mut args)? {
            continue;
        }
        match argument.as_str() {
            "--style" => {
                let value = args.value("--style")?;
                style = Style::parse(&value)
                    .ok_or_else(|| usage("`--style` must be pixel, pixel-art, loft or maquette"))?;
            }
            "--palette" => palette = Some(args.value("--palette")?),
            "--supersample" => {
                supersample = args.parse(
                    "--supersample",
                    |n: &u32| (1..=MAX_SUPERSAMPLE).contains(n),
                    |value| format!("invalid supersample `{value}`; use 1..={MAX_SUPERSAMPLE}"),
                )?;
                supersample_set = true;
            }
            "--out" | "-o" => output = Some(PathBuf::from(args.value("--out")?)),
            "--base" => base = Some(PathBuf::from(args.value("--base")?)),
            "--object" => object_name = Some(args.value("--object")?),
            "--animation" => animation_name = Some(args.value("--animation")?),
            "--mp4" => mp4 = true,
            "--mp4-scale" => {
                mp4_scale = args.parse(
                    "--mp4-scale",
                    |n: &u32| (1..=16).contains(n),
                    |v| format!("invalid MP4 scale `{v}`; use 1..=16"),
                )?;
                mp4 = true;
            }
            "--mp4-loops" => {
                mp4_loops = args.parse(
                    "--mp4-loops",
                    |n: &u32| (1..=100).contains(n),
                    |v| format!("invalid MP4 loop count `{v}`; use 1..=100"),
                )?;
                mp4 = true;
            }
            "--from" => from = args.parse("--from", finite, |v| format!("invalid angle `{v}`"))?,
            "--to" => to = args.parse("--to", finite, |v| format!("invalid angle `{v}`"))?,
            "--frames" => {
                frames = args.parse(
                    "--frames",
                    |n: &u32| (1..=scene_export_sprites::MAX_FRAMES).contains(n),
                    |v| {
                        format!(
                            "invalid frame count `{v}`; use 1..={}",
                            scene_export_sprites::MAX_FRAMES
                        )
                    },
                )?;
            }
            "--duration" => {
                duration = args.parse(
                    "--duration",
                    |n: &u32| *n >= 1,
                    |v| format!("invalid duration `{v}`"),
                )?;
            }
            _ if path.is_none() => path = Some(argument),
            _ => return Err(usage(format!("unexpected argument `{argument}`"))),
        }
    }
    let path = path.ok_or_else(|| usage("`animate` needs a .scene file"))?;
    let style = style.with_palette(palette.as_deref()).map_err(usage)?;
    if !supersample_set {
        supersample = style.supersample();
    }
    let filter_chain = filter_args.compile()?;
    let filter_ref = filter_chain
        .as_ref()
        .map(|chain| chain as &dyn GbufferFilter);
    let loaded = load_scene("animate", &path, base.as_deref(), false)?;
    let output_dir = output.clone().unwrap_or_else(|| {
        let stem = Path::new(&path)
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("animation");
        PathBuf::from("out").join(stem)
    });
    if object_name.is_none() {
        return scene_animations(
            &loaded,
            animation_name.as_deref(),
            &output_dir,
            mp4,
            mp4_scale,
            mp4_loops,
            style,
            supersample,
            filter_ref,
        );
    }
    let index = loaded
        .scene
        .instances
        .iter()
        .position(|instance| Some(&instance.object.name) == object_name.as_ref())
        .ok_or_else(|| {
            usage(format!(
                "scene has no instance of `{}`",
                object_name.as_deref().unwrap_or("")
            ))
        })?;
    let output = output.unwrap_or_else(|| {
        let stem = Path::new(&path)
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("animation");
        PathBuf::from("out").join(stem)
    });
    let options = AnimateOptions {
        name: output
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("animation")
            .to_string(),
        from,
        to,
        frames,
        duration,
    };
    let report = export_animation_styled(
        &loaded.scene,
        index,
        &options,
        style,
        supersample,
        filter_ref,
        &output,
    )
    .map_err(|diagnostic| failed(&diagnostic))?;
    println!(
        "wrote {} frames {}x{} ({} ms each); GIF: {}; open `{}` in Tiled",
        report.frames,
        report.frame_size[0],
        report.frame_size[1],
        duration,
        report.gif.display(),
        report.map.display()
    );
    if mp4 {
        let path = output.join(format!("{}.mp4", options.name));
        gif_to_mp4(&report.gif, &path, mp4_scale, mp4_loops).map_err(usage)?;
        println!("wrote {}", path.display());
    }
    Ok(ExitCode::SUCCESS)
}
