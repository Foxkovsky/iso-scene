//! `iso-scene` command-line interface.

mod commands;
mod common;
mod filters;

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(command) = args.next() else {
        print_help();
        return ExitCode::SUCCESS;
    };

    match command.as_str() {
        "-V" | "--version" => {
            println!("iso-scene {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        "-h" | "--help" => {
            print_help();
            ExitCode::SUCCESS
        }
        "spec-version" => {
            println!("{}", scene_syntax::SPEC_VERSION);
            ExitCode::SUCCESS
        }
        "check" => {
            let Some(path) = args.next() else {
                eprintln!("iso-scene: `check` needs a file");
                return ExitCode::from(2);
            };
            commands::inspect::check(&path)
        }
        "eval" => commands::inspect::eval(args.collect()),
        "render" => commands::render::render_scene(args.collect()),
        "layout" => commands::layout::layout(args.collect()),
        "voxel" => commands::voxel::voxel_scene(args.collect()),
        "tiled" => commands::tiled::tiled_scene(args.collect()),
        "import-tiled" => commands::import_tiled::import_tiled(args.collect()),
        "animate" => commands::animate::animate_scene(args.collect()),
        "material" => commands::material::material(&args.collect::<Vec<_>>()),
        "sprites" => commands::sprites::sprites_scene(args.collect()),
        "limits" => commands::limits::limits(args.collect()),
        "help" => commands::help::help(args.collect()),
        "guide" => commands::help::guide(args.collect()),
        "capabilities" => commands::help::capabilities(args.collect()),
        "lsp" => serve(scene_server::lsp::run),
        "mcp" => serve_mcp(args.collect()),
        "preview-server" => commands::preview_server::preview_server(args.collect()),
        other => {
            eprintln!("iso-scene: unknown command `{other}`");
            eprintln!("Try `iso-scene --help`.");
            ExitCode::from(2)
        }
    }
}

pub(crate) fn print_help() {
    println!("iso-scene {}", env!("CARGO_PKG_VERSION"));
    println!();
    println!("Usage: iso-scene <command> [options]");
    println!();
    println!("Commands:");
    println!("  check <file>    parse and evaluate a .model, .scene or .walls file");
    println!("  eval <file>     parse and evaluate to a scene graph");
    println!("  render <file>   render a .scene to PNG (iso or ortho); -o out.svg writes iso SVG");
    println!(
        "                  --pass lit|albedo|normal for pixel iso, -o light.html for interactive lighting"
    );
    println!(
        "  render/sprites  --style pixel|pixel-art|loft|maquette, --palette 32|64|128 (pixel-art), --supersample 1..4"
    );
    println!(
        "                  --filter <file.blood> [--filter-param k=v] (repeatable), --filter-config <file.toml> --trust-filters"
    );
    println!(
        "                  --no-filters, --filter-timeout <ms>, --dump-gbuffer <dir> (render)"
    );
    println!("                  --view iso|top|front|side, --rotate 0|90|180|270[,0,90,...]");
    println!(
        "                  (several rotations write <stem>-<angle>.png into --out, a directory)"
    );
    println!("  material <toml> <JSON patch>   preview edits as TOML and control values");
    println!("  layout <file.scene> [--base <dir>] [--style ...] [--filter ...] -o <path.png>");
    println!("                  write ISO preview and print editor JSON");
    println!("  voxel <file>    export a .scene as a MagicaVoxel .vox model");
    println!("  tiled <file>    export a .scene as an isometric Tiled map");
    println!("                  --walls <file> adds a 16-way wall tile layer with Wang set");
    println!("                  (near walls above the objects, the rest below them;");
    println!("                  --walls-behind puts all walls below, --walls-front above)");
    println!(
        "                  --tile-layer puts objects in a tile layer instead of an object layer"
    );
    println!("  import-tiled <map>  turn a Tiled map back into a .scene + copied models");
    println!(
        "                  --models <dir|file.scene> --layers objects[,walls...] --scale --cell"
    );
    println!("  animate <file>  render animations as sprite sheets, animated tiles and GIFs");
    println!("                  (--animation <name> for one, --mp4 for an ffmpeg video);");
    println!("                  --mp4-scale <k> --mp4-loops <n>; or turn one object:");
    println!("                  --object <name> --from --to --frames --duration");
    println!(
        "  sprites <file>  pack objects from .scene/.model files into a sprite sheet + JSON/TSJ"
    );
    println!("                  --views 1|2|4|8|16 or --angles 0,45,90,...");
    println!(
        "                  --scale <px> pixels per block (a scene sets it; a model defaults to 16)"
    );
    println!("                  --object <name> keeps, --exclude <name> drops objects");
    println!("                  --file <path> uses only this input file (resolves name clashes)");
    println!("                  --pivot front|back|left|right|center anchors static views");
    println!("                  (for 8/16-direction turntables use --pivot center)");
    println!("                  --shadow contact|none bakes or omits the contact shadow");
    println!("                  --padding <px> leaves transparent gaps around cells");
    println!("                  --debug-grid also writes <name>.debug.png with cell borders");
    println!(
        "                  --inspect writes editor measurements; --material-preview <name> <toml> substitutes a draft"
    );
    println!("                  --atlas also writes <name>.atlas.json for Phaser/PixiJS");
    println!("                  --max-rows <n> splits the sheet into pages of n rows");
    println!("                  --projection iso|top|front|side (default: the scene's render)");
    println!(
        "                  --animation <name> --from --to --frames --duration adds a frame row"
    );
    println!(
        "                  (repeatable; --durations a,b,.. --once --label <name> per animation)"
    );
    println!("  help [topic]    one section of the language spec (topics without one)");
    println!(
        "  guide [topic]   compact AI-ready guide (geometry|materials|filters|animation|examples|workflow|list) [--json]"
    );
    println!("  capabilities    show supported styles, modes, Blood & extension seams [--json]");
    println!("  lsp             run the language server on stdin/stdout");
    println!(
        "  mcp             run the MCP server for agents on stdin/stdout (--trust-filters enables Blood filters)"
    );
    println!("  limits          list every limit and its error code (--json for agents)");
    println!("  spec-version    print the implemented language version");
    println!();
    println!("Options:");
    println!("  -h, --help      show this help");
    println!("  -V, --version   show the program version");
    println!();
    println!("Evaluation options:");
    println!(
        "  --fuel <n>      evaluation budget for `eval` (default {})",
        scene_core::DEFAULT_FUEL
    );
}

/// Run a server on stdin and stdout until its client says exit.
fn serve(
    server: fn(std::io::StdinLock<'static>, std::io::StdoutLock<'static>) -> std::io::Result<()>,
) -> ExitCode {
    match server(std::io::stdin().lock(), std::io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("iso-scene: {error}");
            ExitCode::FAILURE
        }
    }
}

fn serve_mcp(args: Vec<String>) -> ExitCode {
    let mut trust = scene_filter_blood::TrustMode::Untrusted;
    for arg in args {
        match arg.as_str() {
            "--trust-filters" => trust = scene_filter_blood::TrustMode::Trusted,
            other => {
                eprintln!("iso-scene: unexpected argument `{other}` for `mcp`");
                return ExitCode::from(2);
            }
        }
    }
    match scene_server::mcp::run_with_trust(
        std::io::stdin().lock(),
        std::io::stdout().lock(),
        trust,
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("iso-scene: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::common::line_column;

    #[test]
    fn spec_version_is_exposed() {
        assert_eq!(scene_syntax::SPEC_VERSION, 1);
    }

    #[test]
    fn offsets_map_to_lines_and_columns() {
        assert_eq!(line_column("", 0), (1, 1));
        assert_eq!(line_column("a\nbc", 0), (1, 1));
        assert_eq!(line_column("a\nbc", 1), (1, 2));
        assert_eq!(line_column("a\nbc", 2), (2, 1));
        assert_eq!(line_column("a\nbc", 3), (2, 2));
        assert_eq!(line_column("a\nbc", 99), (2, 3));
    }
}
