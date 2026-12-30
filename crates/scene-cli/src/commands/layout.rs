//! Layout editor: one evaluated scene, one ISO preview and one JSON document.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use scene_backend_iso::{MAX_SUPERSAMPLE, MaquetteOptions, Style};
use scene_core::SceneLayout;
use scene_syntax::ast::RenderKind;
use serde_json::{Value, json};

use crate::common::{Args, Parsed, create_parent, project_root_for, read, report, usage};
use crate::filters::FilterArgs;

pub(crate) fn layout(args: Vec<String>) -> ExitCode {
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

fn run(args: Vec<String>) -> Parsed<()> {
    let mut args = Args::new(args).hints(&[
        ("--out", "a PNG path"),
        ("--base", "a directory"),
        ("--style", "pixel, pixel-art, loft or maquette"),
        ("--palette", "32, 64 or 128"),
        ("--supersample", "1..=4"),
        ("--filter", "path to a .blood filter"),
        ("--filter-param", "key=value"),
        ("--filter-config", "TOML filter pipeline file"),
        ("--filter-timeout", "milliseconds (100..=300000)"),
    ]);
    let mut path = None;
    let mut base = None;
    let mut output = None;
    let mut style = Style::Pixel;
    let mut palette = None;
    let mut supersample = None;
    let mut filter_args = FilterArgs::default();
    while let Some(arg) = args.next() {
        if filter_args.consume(&arg, &mut args)? {
            continue;
        }
        match arg.as_str() {
            "--out" | "-o" => output = Some(PathBuf::from(args.value("--out")?)),
            "--base" => base = Some(PathBuf::from(args.value("--base")?)),
            "--style" => {
                let raw = args.value("--style")?;
                style = Style::parse(&raw).ok_or_else(|| {
                    usage(format!(
                        "invalid style `{raw}`; use pixel, pixel-art, loft or maquette"
                    ))
                })?;
            }
            "--palette" => palette = Some(args.value("--palette")?),
            "--supersample" => {
                let value: u32 = args.parse(
                    "--supersample",
                    |v: &u32| (1..=MAX_SUPERSAMPLE).contains(v),
                    |v| format!("invalid supersample `{v}`; use 1..={MAX_SUPERSAMPLE}"),
                )?;
                supersample = Some(value);
            }
            _ if path.is_none()
                && Path::new(&arg)
                    .extension()
                    .is_some_and(|ext| ext == "scene") =>
            {
                path = Some(arg);
            }
            _ => {
                return Err(usage(format!(
                    "expected a .scene or layout option, got `{arg}`"
                )));
            }
        }
    }
    let style = style.with_palette(palette.as_deref()).map_err(usage)?;
    let supersample = supersample.unwrap_or_else(|| style.supersample());
    let filter = filter_args.compile()?;
    let path = path.ok_or_else(|| usage("`layout` needs a .scene file"))?;
    let output = output
        .filter(|file| {
            file.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
        })
        .ok_or_else(|| usage("`layout` needs -o <path.png>"))?;
    let file = Path::new(&path);
    let source = read(&path).ok_or(ExitCode::from(2))?;
    let directory = base
        .as_deref()
        .or_else(|| file.parent())
        .unwrap_or_else(|| Path::new("."));
    let root = project_root_for(file, base.as_deref());
    let mut layout = scene_core::compile_layout(&source, directory, &root)
        .map_err(|error| report(&path, &source, &error))?;

    // The editor always works in the ISO projection, even for an ortho export.
    let scene = &mut layout.scene;
    let image = !scene.instances.is_empty() || scene.floor.is_some();
    let origin = if image {
        scene.render = RenderKind::Iso;
        let opts = MaquetteOptions { supersample };
        let (png, offset) = if let Some(chain) = &filter {
            scene_backend_iso::render_filtered(scene, style, opts, chain)
                .map_err(|error| report(&path, &source, &error))?
        } else {
            scene_backend_iso::render_style_with_origin(scene, style, opts)
                .map_err(|error| report(&path, &source, &error))?
        };
        create_parent(&output)?;
        scene_render::write_png(&png, &output).map_err(usage)?;
        // The rasterizer subtracts its top-left offset from projected points.
        offset.map(|value| -value)
    } else {
        [0.0; 2]
    };
    write_layout(&layout, origin, image).map_err(usage)
}

/// Build the JSON payload describing a [`SceneLayout`] with the exact `origin`
/// of the rendered frame (used by both `layout` and `preview-server`).
#[must_use]
pub(crate) fn layout_json(layout: &SceneLayout, origin: [f64; 2], image: bool) -> Value {
    let scene = &layout.scene;
    let models: Vec<Value> = layout
        .objects
        .values()
        .map(|object| {
            json!({
                "name": object.name,
                "width": object.width,
                "depth": object.depth,
                "height": object.local_bounds().size()[2],
            })
        })
        .collect();
    let instances: Vec<Value> = scene
        .instances
        .iter()
        .zip(&layout.spans)
        .map(|(instance, span)| {
            let bounds = instance.world_bounds();
            json!({
                "name": instance.object.name,
                "at": instance.at,
                "rotation": instance.rotation,
                "turn": instance.angle,
                "min": bounds.min,
                "max": bounds.max,
                "span": span.map(|range| [range.start, range.end]),
            })
        })
        .collect();
    json!({
        "scale": scene.scale,
        "origin": origin,
        "canvas": scene.canvas,
        "image": image,
        "models": models,
        "instances": instances,
    })
}

// Stream the arrays in bounded space: one short loop can emit 100,000 instances.
fn write_array(out: &mut impl Write, items: impl Iterator<Item = Value>) -> io::Result<()> {
    write!(out, "[")?;
    for (index, item) in items.enumerate() {
        if index != 0 {
            write!(out, ",")?;
        }
        serde_json::to_writer(&mut *out, &item)?;
    }
    write!(out, "]")
}

fn write_layout(layout: &SceneLayout, origin: [f64; 2], image: bool) -> io::Result<()> {
    let scene = &layout.scene;
    let mut out = io::BufWriter::new(io::stdout().lock());
    write!(
        out,
        r#"{{"scale":{},"origin":{},"canvas":{},"image":{image},"models":"#,
        scene.scale,
        json!(origin),
        json!(scene.canvas)
    )?;
    write_array(
        &mut out,
        layout.objects.values().map(|object| {
            json!({
                "name": object.name,
                "width": object.width,
                "depth": object.depth,
                "height": object.local_bounds().size()[2],
            })
        }),
    )?;
    write!(out, r#","instances":"#)?;
    write_array(
        &mut out,
        scene
            .instances
            .iter()
            .zip(&layout.spans)
            .map(|(instance, span)| {
                let bounds = instance.world_bounds();
                json!({
                    "name": instance.object.name,
                    "at": instance.at,
                    "rotation": instance.rotation,
                    "turn": instance.angle,
                    "min": bounds.min,
                    "max": bounds.max,
                    "span": span.map(|range| [range.start, range.end]),
                })
            }),
    )?;
    writeln!(out, "}}")?;
    out.flush()
}
