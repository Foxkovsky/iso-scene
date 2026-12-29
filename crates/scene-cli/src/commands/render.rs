//! `render`: PNG or SVG of a scene or model.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use scene_backend_iso::{
    MAX_SUPERSAMPLE, MaquetteOptions, RenderPass, Style, render_maquette, render_voxel_maquette,
};
use scene_syntax::ast::RenderKind;

use crate::common::{Args, Loaded, Parsed, create_parent, load_scene, usage};

pub(crate) fn render_scene(args: Vec<String>) -> ExitCode {
    match run(args) {
        Ok(code) | Err(code) => code,
    }
}

struct Options {
    style: Style,
    supersample: u32,
    voxel: Option<f64>,
    pass: RenderPass,
}

impl Options {
    fn png_extension(&self) -> &'static str {
        match self.pass {
            RenderPass::Lit => "png",
            RenderPass::Normal => "normal.png",
            RenderPass::Albedo => "albedo.png",
        }
    }

    fn render(
        &self,
        scene: &scene_core::SceneGraph,
    ) -> Result<scene_render::Image, scene_syntax::Diagnostic> {
        let options = MaquetteOptions {
            supersample: self.supersample,
        };
        match self.style {
            Style::Loft => scene_backend_iso::render_loft(scene, options),
            Style::PixelArt(palette) => {
                scene_backend_iso::render_pixel_art(scene, options, palette)
            }
            Style::Maquette => match self.voxel {
                Some(density) => render_voxel_maquette(scene, density, options),
                None => render_maquette(scene, options),
            },
            Style::Pixel => match scene.render {
                RenderKind::Iso => scene_backend_iso::render_pass(scene, self.pass),
                RenderKind::Top | RenderKind::Front | RenderKind::Side => {
                    scene_backend_ortho::render(scene)
                }
            },
        }
    }
}

fn light_preview(loaded: &Loaded, output: &Path, options: &Options) -> Parsed<ExitCode> {
    use std::io::Write;
    let [start, middle, end]: [&str; 3] = include_str!("relight.html")
        .split("{{PNG}}")
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| usage("invalid preview template"))?;
    let encode = |image: &scene_render::Image| {
        let mut bytes = Vec::new();
        scene_render::image::encode_png(image, &mut bytes).map_err(usage)?;
        Ok::<_, ExitCode>(scene_server::mcp::base64(&bytes))
    };
    let (albedo, normal) = if options.style == Style::Pixel {
        let render = |pass| {
            let image = scene_backend_iso::render_pass(&loaded.scene, pass)
                .map_err(|diagnostic| loaded.report(&diagnostic))?;
            encode(&image)
        };
        (render(RenderPass::Albedo)?, render(RenderPass::Normal)?)
    } else {
        let lighting = MaquetteOptions {
            supersample: options.supersample,
        };
        let (base, map) = if let Style::PixelArt(palette) = options.style {
            scene_backend_iso::pixel_art_layers(&loaded.scene, lighting, palette)
        } else if options.style == Style::Loft {
            scene_backend_iso::loft_layers(&loaded.scene, lighting)
        } else {
            scene_backend_iso::maquette_layers(&loaded.scene, lighting)
        }
        .map_err(|diagnostic| loaded.report(&diagnostic))?;
        (encode(&base)?, encode(&map)?)
    };
    let start = start.replace("{{MODE}}", options.style.name());
    let mut file = fs::File::create(output).map_err(usage)?;
    write!(file, "{start}{albedo}{middle}{normal}{end}").map_err(usage)?;
    println!("wrote {} (interactive lighting)", output.display());
    Ok(ExitCode::SUCCESS)
}

/// Render one PNG per angle, keeping the same pass suffix as a single view.
fn render_rotations(
    loaded: &Loaded,
    rotations: &[u16],
    output: Option<PathBuf>,
    path: &str,
    options: &Options,
) -> Parsed<ExitCode> {
    let stem = Path::new(path)
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("scene")
        .to_owned();
    let directory = output.unwrap_or_else(|| PathBuf::from("out").join(&stem));
    let extension = directory
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or_default();
    if matches!(
        extension.to_ascii_lowercase().as_str(),
        "png" | "svg" | "html"
    ) {
        return Err(usage(format!(
            "with several rotations, `--out` must be a directory, not `{}`",
            directory.display()
        )));
    }
    fs::create_dir_all(&directory)
        .map_err(|error| usage(format!("cannot create `{}`: {error}", directory.display())))?;
    for &degrees in rotations {
        let mut scene = loaded.scene.clone();
        scene.rotate_z(degrees);
        let image = options
            .render(&scene)
            .map_err(|diagnostic| loaded.report(&diagnostic))?;
        let out = directory.join(format!("{stem}-{degrees}.{}", options.png_extension()));
        scene_render::write_png(&image, &out).map_err(usage)?;
        println!(
            "wrote {} ({}x{}, {} instances, {degrees}°)",
            out.display(),
            image.width,
            image.height,
            scene.instances.len()
        );
    }
    Ok(ExitCode::SUCCESS)
}

#[allow(clippy::too_many_lines)]
fn run(args: Vec<String>) -> Parsed<ExitCode> {
    let mut path: Option<String> = None;
    let mut output: Option<PathBuf> = None;
    let mut view: Option<String> = None;
    let mut rotations: Vec<u16> = Vec::new();
    let mut base: Option<PathBuf> = None;
    let mut style = Style::Pixel;
    let mut pass = RenderPass::Lit;
    let mut palette = None;
    let mut supersample = 4_u32;
    let mut supersample_set = false;
    let mut voxel = None;
    let mut args = Args::new(args).hints(&[
        ("--out", "a path"),
        ("--view", "iso, top, front or side"),
        ("--rotate", "0, 90, 180 or 270 degrees"),
        ("--base", "a directory"),
        ("--pass", "lit, albedo or normal"),
        ("--style", "pixel, pixel-art, loft or maquette"),
        ("--palette", "32, 64 or 128"),
        ("--supersample", "1..=4"),
        ("--voxel", "voxels per block; maquette only"),
    ]);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--out" | "-o" => output = Some(PathBuf::from(args.value("--out")?)),
            "--view" => view = Some(args.value("--view")?),
            "--rotate" => {
                let value = args.value("--rotate")?;
                let mut parsed = Vec::new();
                for part in value.split(',') {
                    match part.trim().parse::<u16>() {
                        Ok(degrees) if matches!(degrees, 0 | 90 | 180 | 270) => {
                            if parsed.contains(&degrees) {
                                return Err(usage(format!("duplicate rotation `{degrees}`")));
                            }
                            parsed.push(degrees);
                        }
                        _ => {
                            return Err(usage(format!(
                                "invalid rotation `{part}`; expected 0, 90, 180 or 270"
                            )));
                        }
                    }
                }
                rotations = parsed;
            }
            "--base" => base = Some(PathBuf::from(args.value("--base")?)),
            "--pass" => {
                pass = match args.value("--pass")?.as_str() {
                    "lit" => RenderPass::Lit,
                    "albedo" => RenderPass::Albedo,
                    "normal" => RenderPass::Normal,
                    _ => return Err(usage("`--pass` must be lit, albedo or normal")),
                };
            }
            "--palette" => palette = Some(args.value("--palette")?),
            "--style" => {
                let value = args.value("--style")?;
                style = Style::parse(&value)
                    .ok_or_else(|| usage("`--style` must be pixel, pixel-art, loft or maquette"))?;
            }
            "--supersample" => {
                supersample = args.parse(
                    "--supersample",
                    |n: &u32| (1..=MAX_SUPERSAMPLE).contains(n),
                    |value| format!("invalid supersample `{value}`; use 1..={MAX_SUPERSAMPLE}"),
                )?;
                supersample_set = true;
            }
            "--voxel" => {
                voxel = Some(args.parse(
                    "--voxel",
                    |value: &f64| value.is_finite() && *value > 0.0,
                    |value| format!("invalid voxel density `{value}`; use a positive number"),
                )?);
            }
            _ if path.is_none() => path = Some(argument),
            _ => return Err(usage(format!("unexpected argument `{argument}`"))),
        }
    }
    let path = path.ok_or_else(|| usage("`render` needs a .scene file"))?;
    let mut loaded = load_scene("render", &path, base.as_deref(), true)?;
    let style = style.with_palette(palette.as_deref()).map_err(usage)?;
    if !supersample_set {
        supersample = style.supersample();
    }
    if style == Style::Pixel && supersample_set {
        return Err(usage(
            "`--supersample` requires pixel-art, loft or maquette",
        ));
    }
    if style != Style::Maquette && voxel.is_some() {
        return Err(usage("`--voxel` only applies to `--style maquette`"));
    }
    if let Some(view) = view {
        loaded.scene.render = match view.as_str() {
            "iso" => RenderKind::Iso,
            "top" => RenderKind::Top,
            "front" => RenderKind::Front,
            "side" => RenderKind::Side,
            other => {
                return Err(usage(format!(
                    "unknown view `{other}`; expected iso, top, front or side"
                )));
            }
        };
    }
    if style != Style::Pixel && loaded.scene.render != RenderKind::Iso {
        return Err(usage(
            "pixel-art, loft and maquette are only available for `render iso` scenes",
        ));
    }
    if pass != RenderPass::Lit && (style != Style::Pixel || loaded.scene.render != RenderKind::Iso)
    {
        return Err(usage("relighting passes require the iso pixel renderer"));
    }
    let options = Options {
        style,
        supersample,
        voxel,
        pass,
    };
    if rotations.len() > 1 {
        return render_rotations(&loaded, &rotations, output, &path, &options);
    }
    if let Some(rotate) = rotations.first() {
        loaded.scene.rotate_z(*rotate);
    }
    let output = output.unwrap_or_else(|| loaded.default_output(options.png_extension()));
    create_parent(&output)?;
    let scene = &loaded.scene;
    let svg = output
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"));
    if output
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("html"))
    {
        if voxel.is_some() || loaded.scene.render != RenderKind::Iso || pass != RenderPass::Lit {
            return Err(usage(
                "HTML requires an iso scene without --voxel or separate passes",
            ));
        }
        return light_preview(&loaded, &output, &options);
    }
    if svg && pass != RenderPass::Lit {
        return Err(usage("relighting passes require PNG output"));
    }
    if svg && style != Style::Pixel {
        return Err(usage(
            "pixel-art, loft and maquette require PNG or HTML output",
        ));
    }
    if svg {
        let document = scene_backend_iso::render_svg(scene)
            .map_err(|diagnostic| loaded.report(&diagnostic))?;
        fs::write(&output, document)
            .map_err(|error| usage(format!("cannot write `{}`: {error}", output.display())))?;
        println!(
            "wrote {} (SVG, {} instances)",
            output.display(),
            scene.instances.len()
        );
        return Ok(ExitCode::SUCCESS);
    }
    let image = options
        .render(scene)
        .map_err(|diagnostic| loaded.report(&diagnostic))?;
    scene_render::write_png(&image, &output).map_err(usage)?;
    println!(
        "wrote {} ({}x{}, {} instances)",
        output.display(),
        image.width,
        image.height,
        scene.instances.len()
    );
    Ok(ExitCode::SUCCESS)
}
