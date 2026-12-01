use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use scene_core::{compile_model, compile_scene, compile_scene_frame, compile_scene_with_fuel};
use scene_syntax::parse;

fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples")
}

fn parse_ok(source: &str) -> scene_syntax::ast::Program {
    parse(source).unwrap_or_else(|error| panic!("{}: {}", error.code, error.message))
}

fn compile_scene_ok(source: &str) -> scene_core::SceneGraph {
    let program = parse_ok(source);
    let here = Path::new(".");
    compile_scene(&program, here, here)
        .unwrap_or_else(|error| panic!("{}: {}", error.code, error.message))
}

fn compile_error(source: &str) -> String {
    let program = parse_ok(source);
    let here = Path::new(".");
    let error = compile_scene(&program, here, here).expect_err("expected an evaluation error");
    error.code.to_owned()
}

#[test]
fn chair_model_compiles() {
    let source = fs::read_to_string(examples().join("chair.model")).expect("read chair");
    let program = parse_ok(&source);
    let model = compile_model(&program, &examples()).expect("compile chair");
    assert_eq!(model.materials.len(), 2, "oak and steel");
    let chair = model.objects.get("chair").expect("chair object");
    assert_eq!(chair.width, 1.8);
    assert_eq!(chair.parts.len(), 6, "four legs, seat and backrest");
    assert!(model.bounds.size()[2] > 3.0);
}

#[test]
fn classroom_scene_compiles_with_includes_and_loops() {
    let root = examples();
    let source = fs::read_to_string(root.join("classroom.scene")).expect("read classroom");
    let program = parse_ok(&source);
    let scene = compile_scene(&program, &root, &root).expect("compile classroom");

    assert_eq!(scene.instances.len(), 40, "4 rows x 5 columns x 2 objects");
    assert_eq!(scene.instances[0].object.name, "desk");
    assert_eq!(scene.instances[1].object.name, "chair");
    assert_eq!(scene.render, scene_syntax::ast::RenderKind::Iso);
    assert_eq!(scene.scale, 32);
    assert_eq!(scene.canvas, Some([34.0, 20.0, 4.0]));
    assert_eq!(
        scene.materials.len(),
        2,
        "oak and steel from included models"
    );
    assert!(scene.bounds.size()[0] > 30.0);
    assert!(scene.bounds.size()[2] > 3.0);
}

#[test]
fn mirror_and_loops() {
    let scene = compile_scene_ok(
        r"
        version 1;
        object post (1, 1) {
            box at (0, 0, 0) size (0.4, 0.4, 1) material wood;
            mirror x;
        }
        render iso;
        scale 8;
        for i in 0..2 { place post at (i * 2, 0, 0) rot 0; }
        ",
    );
    assert_eq!(scene.instances.len(), 2);
    assert_eq!(scene.instances[0].object.parts.len(), 2);
}

#[test]
fn rotation_swaps_plan_bounds() {
    let scene = compile_scene_ok(
        r"
        version 1;
        object slab (2, 1) { box at (0, 0, 0) size (2, 1, 0.5) material wood; }
        render iso;
        scale 8;
        place slab at (10, 0, 0) rot 90;
        ",
    );
    let bounds = scene.instances[0].world_bounds();
    assert!((bounds.min[0] - 10.0).abs() < 1e-9);
    assert!((bounds.max[0] - 11.0).abs() < 1e-9);
    assert!((bounds.min[1] - 0.0).abs() < 1e-9);
    assert!((bounds.max[1] - 2.0).abs() < 1e-9);
}

#[test]
fn undefined_name_is_reported() {
    assert_eq!(
        compile_error("version 1; render iso; scale 8; let a = missing;"),
        "E0301"
    );
}

#[test]
fn duplicate_name_is_reported() {
    assert_eq!(
        compile_error("version 1; render iso; scale 8; let a = 1; let a = 2;"),
        "E0303"
    );
}

#[test]
fn immutable_assignment_is_reported() {
    assert_eq!(
        compile_error("version 1; render iso; scale 8; let a = 1; a = 2;"),
        "E0304"
    );
}

#[test]
fn type_mismatch_is_reported() {
    assert_eq!(
        compile_error("version 1; render iso; scale 8; let a = 1; if (a) { }"),
        "E0302"
    );
}

#[test]
fn unknown_material_is_reported() {
    let program =
        parse_ok("version 1; object a (1, 1) { box at (0, 0, 0) size (1, 1, 1) material gold; }");
    assert_eq!(
        compile_model(&program, Path::new("."))
            .expect_err("unknown material")
            .code,
        "E0305"
    );
}

#[test]
fn default_placement_puts_the_back_corner_on_the_coordinates() {
    let scene = compile_scene_ok(
        r"
        version 1;
        object slab (2, 1) { box at (0, 0, 0) size (2, 1, 0.5) material wood; }
        render iso;
        scale 8;
        place slab at (10, 20, 0);
        ",
    );
    let bounds = scene.instances[0].world_bounds();
    assert!((bounds.min[0] - 10.0).abs() < 1e-9);
    assert!((bounds.min[1] - 20.0).abs() < 1e-9);
    assert!((bounds.max[0] - 12.0).abs() < 1e-9);
    assert!((bounds.max[1] - 21.0).abs() < 1e-9);
}

#[test]
fn the_front_anchor_puts_the_near_corner_on_the_coordinates() {
    let scene = compile_scene_ok(
        r"
        version 1;
        object slab (2, 1) { box at (0, 0, 0) size (2, 1, 0.5) material wood; }
        render iso;
        scale 8;
        place slab at (10, 20, 0) anchor front;
        ",
    );
    let bounds = scene.instances[0].world_bounds();
    assert!((bounds.max[0] - 10.0).abs() < 1e-9);
    assert!((bounds.max[1] - 20.0).abs() < 1e-9);
    assert!((bounds.min[0] - 8.0).abs() < 1e-9);
    assert!((bounds.min[1] - 19.0).abs() < 1e-9);
}

#[test]
fn the_center_anchor_puts_the_footprint_centre_on_the_coordinates() {
    let scene = compile_scene_ok(
        r"
        version 1;
        object slab (2, 1) { box at (0, 0, 0) size (2, 1, 0.5) material wood; }
        render iso;
        scale 8;
        place slab at (10, 20, 0) anchor center;
        ",
    );
    let bounds = scene.instances[0].world_bounds();
    assert!((bounds.min[0].midpoint(bounds.max[0]) - 10.0).abs() < 1e-9);
    assert!((bounds.min[1].midpoint(bounds.max[1]) - 20.0).abs() < 1e-9);
}

#[test]
fn the_anchor_is_applied_to_the_rotated_footprint() {
    let scene = compile_scene_ok(
        r"
        version 1;
        object slab (2, 1) { box at (0, 0, 0) size (2, 1, 0.5) material wood; }
        render iso;
        scale 8;
        place slab at (10, 20, 0) rot 90 anchor front;
        ",
    );
    let bounds = scene.instances[0].world_bounds();
    assert!((bounds.max[0] - 10.0).abs() < 1e-9);
    assert!((bounds.max[1] - 20.0).abs() < 1e-9);
    assert!((bounds.min[0] - 9.0).abs() < 1e-9);
    assert!((bounds.min[1] - 18.0).abs() < 1e-9);
}

#[test]
fn the_cell_anchor_puts_the_sprite_on_the_placement_cell() {
    let scene = compile_scene_ok(
        r"
        version 1;
        object cube (2, 2) { box at (0, 0, 0) size (2, 2, 2) material light; }
        render iso;
        scale 32;
        place cube at (3, 5, 0) anchor cell;
        ",
    );
    let bounds = scene.instances[0].world_bounds();
    assert!((bounds.max[0] - 4.0).abs() < 1e-9);
    assert!((bounds.max[1] - 6.0).abs() < 1e-9);
    assert!((bounds.min[0] - 2.0).abs() < 1e-9);
    assert!((bounds.min[1] - 4.0).abs() < 1e-9);
}

#[test]
fn box_from_to_normalises_the_corners() {
    let scene = compile_scene_ok(
        r"
        version 1;
        object b (1, 1) { box from (2, 2, 2) to (1, 1, 1) material wood; }
        render iso;
        scale 8;
        place b at (0, 0, 0);
        ",
    );
    let bounds = scene.instances[0].world_bounds();
    assert!((bounds.min[0] - 1.0).abs() < 1e-9);
    assert!((bounds.max[0] - 2.0).abs() < 1e-9);
    assert!((bounds.min[1] - 1.0).abs() < 1e-9);
    assert!((bounds.max[1] - 2.0).abs() < 1e-9);
    assert!((bounds.min[2] - 1.0).abs() < 1e-9);
    assert!((bounds.max[2] - 2.0).abs() < 1e-9);
}

#[test]
fn use_inserts_another_object_with_an_offset() {
    let scene = compile_scene_ok(
        r"
        version 1;
        object leg (0.16, 0.16) { box at (0, 0, 0) size (w, d, 1.0) material metal; }
        object chair (1.0, 1.0) {
            use leg at (0.1, 0.1, 0);
            use leg at (0.74, 0.1, 0) rot 90;
        }
        render iso;
        scale 8;
        place chair at (0, 0, 0);
        ",
    );
    let object = &scene.instances[0].object;
    assert_eq!(object.parts.len(), 2);
    let bounds = scene.instances[0].world_bounds();
    assert!((bounds.min[0] - 0.1).abs() < 1e-9);
    assert!((bounds.max[0] - 0.9).abs() < 1e-9);
}

#[test]
fn use_is_rejected_in_a_scene() {
    let source = r"
        version 1;
        object leg (0.1, 0.1) { box at (0, 0, 0) size (w, d, 1) material metal; }
        render iso;
        scale 8;
        use leg at (0, 0, 0);
    ";
    assert_eq!(compile_error(source), "E0302");
}

#[test]
fn merge_marks_its_parts_as_one_group() {
    let scene = compile_scene_ok(
        r"
        version 1;
        object bench (2, 1) {
            merge {
                box from (0, 0, 0) to (1, 1, 0.5) material wood;
                box from (1, 0, 0) to (2, 1, 0.5) material wood;
            }
            box from (0, 0, 0.5) to (2, 1, 0.6) material wood;
        }
        render iso;
        scale 8;
        place bench at (0, 0, 0);
        ",
    );
    let parts = &scene.instances[0].object.parts;
    assert_eq!(parts.len(), 3);
    assert!(parts[0].group.is_some());
    assert_eq!(parts[0].group, parts[1].group);
    assert!(parts[2].group.is_none());
}

#[test]
fn a_centered_origin_maps_local_coordinates_into_the_footprint() {
    let scene = compile_scene_ok(
        r"
        version 1;
        object b (2, 2) origin center {
            box at (-1, -1, 0) size (2, 2, 1) material wood;
        }
        render iso;
        scale 8;
        place b at (0, 0, 0);
        ",
    );
    let bounds = scene.instances[0].world_bounds();
    assert!((bounds.min[0] - 0.0).abs() < 1e-9);
    assert!((bounds.max[0] - 2.0).abs() < 1e-9);
    assert!((bounds.min[1] - 0.0).abs() < 1e-9);
    assert!((bounds.max[1] - 2.0).abs() < 1e-9);
}

#[test]
fn mirror_follows_the_origin_shift() {
    // The authored footprint is `-w/2..w/2` (center) or `-w..0` (front); the
    // mirror plane must move with it, or copies land outside the object.
    for (origin, at) in [("center", -0.9), ("front", -1.9)] {
        let source = format!(
            r"
            version 1;
            object b (2, 2) origin {origin} {{
                box at ({at}, {at}, 0) size (0.5, 0.5, 1) material wood;
                mirror x;
                mirror y;
            }}
            render iso;
            scale 8;
            place b at (0, 0, 0);
            "
        );
        let scene = compile_scene_ok(&source);
        let bounds = scene.instances[0].world_bounds();
        for axis in 0..2 {
            assert!((bounds.min[axis] - 0.1).abs() < 1e-9, "{origin} min {axis}");
            assert!((bounds.max[axis] - 1.9).abs() < 1e-9, "{origin} max {axis}");
        }
    }
}

#[test]
fn invalid_rotation_is_reported() {
    assert_eq!(
        compile_error(
            "version 1; object a (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; } render iso; scale 8; place a at (0, 0, 0) rot 45;"
        ),
        "E0306"
    );
}

#[test]
fn zero_size_is_reported() {
    let program =
        parse_ok("version 1; object a (1, 1) { box at (0, 0, 0) size (0, 1, 1) material wood; }");
    assert_eq!(
        compile_model(&program, Path::new("."))
            .expect_err("zero size")
            .code,
        "E0307"
    );
}

#[test]
fn division_by_zero_is_reported() {
    assert_eq!(
        compile_error("version 1; render iso; scale 8; let a = 1 / 0;"),
        "E0308"
    );
}

#[test]
fn non_integer_loop_bound_is_reported() {
    assert_eq!(
        compile_error("version 1; render iso; scale 8; for i in 0..1.5 { }"),
        "E0309"
    );
}

#[test]
fn non_constant_canvas_is_reported() {
    assert_eq!(
        compile_error("version 1; render iso; scale 8; let x = 1; canvas (x, 1, 1);"),
        "E0310"
    );
}

#[test]
fn render_and_scale_are_required() {
    assert_eq!(compile_error("version 1;"), "E0311");
    assert_eq!(compile_error("version 1; render iso;"), "E0311");
}

#[test]
fn fuel_exhaustion_is_reported() {
    let program = parse_ok("version 1; render iso; scale 8; for i in 0..100 { }");
    let here = Path::new(".");
    let error =
        compile_scene_with_fuel(&program, here, here, 10).expect_err("fuel must be exhausted");
    assert_eq!(error.code, "E0401");
}

#[test]
fn include_resolves_relative_model() {
    let temp = TempDir::new();
    fs::write(
        temp.path().join("chair.model"),
        "version 1; object chair (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; }",
    )
    .expect("write model");
    let scene_path = temp.path().join("room.scene");
    fs::write(
        &scene_path,
        "version 1; include \"chair.model\"; render iso; scale 8; place chair at (0, 0, 0);",
    )
    .expect("write scene");
    let source = fs::read_to_string(&scene_path).expect("read scene");
    let program = parse_ok(&source);
    let scene = compile_scene(&program, temp.path(), temp.path()).expect("compile scene");
    assert_eq!(scene.instances.len(), 1);
    assert_eq!(scene.instances[0].object.name, "chair");
}

#[test]
fn include_cannot_escape_the_root() {
    let temp = TempDir::new();
    let root = temp.path().join("root");
    fs::create_dir_all(&root).expect("create root");
    fs::write(
        temp.path().join("outside.model"),
        "version 1; object outside (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; }",
    )
    .expect("write outside model");
    let source = "version 1; include \"../outside.model\"; render iso; scale 8;";
    let program = parse_ok(source);
    let error = compile_scene(&program, &root, &root).expect_err("path must escape");
    assert_eq!(error.code, "E0502");
}

#[cfg(unix)]
#[test]
fn a_symlinked_material_cannot_escape_the_root() {
    use std::os::unix::fs::symlink;
    let temp = TempDir::new();
    let root = temp.path().join("root");
    fs::create_dir_all(root.join("materials")).expect("create materials");
    fs::write(
        temp.path().join("secret.toml"),
        "name = \"Secret\"\ncolor = \"#112233\"\n",
    )
    .expect("write secret");
    symlink(
        temp.path().join("secret.toml"),
        root.join("materials/oak.toml"),
    )
    .expect("symlink");
    let source = "version 1; material oak = \"materials/oak.toml\"; object a (1, 1) { box at (0, 0, 0) size (1, 1, 1) material oak; } render iso; scale 8; place a at (0, 0, 0);";
    let program = parse_ok(source);
    let error = compile_scene(&program, &root, &root).expect_err("symlink must escape");
    assert_eq!(error.code, "E0502");
}

#[cfg(unix)]
#[test]
fn a_symlinked_decal_cannot_escape_the_root() {
    use std::os::unix::fs::symlink;
    let temp = TempDir::new();
    let root = temp.path().join("root");
    fs::create_dir_all(&root).expect("create root");
    fs::write(temp.path().join("secret.png"), "not a png").expect("write secret");
    symlink(temp.path().join("secret.png"), root.join("screen.png")).expect("symlink");
    let source = "version 1; object a (1, 1) { decal \"screen.png\" at (0, 0, 0) size (1, 1) facing +y; } render iso; scale 8; place a at (0, 0, 0);";
    let program = parse_ok(source);
    let error = compile_scene(&program, &root, &root).expect_err("symlink must escape");
    assert_eq!(error.code, "E0502");
}

#[test]
fn include_must_be_a_model() {
    let temp = TempDir::new();
    fs::write(temp.path().join("chair.scene"), "version 1;").expect("write scene");
    let source = "version 1; include \"chair.scene\"; render iso; scale 8;";
    let program = parse_ok(source);
    let error = compile_scene(&program, temp.path(), temp.path()).expect_err("wrong extension");
    assert_eq!(error.code, "E0503");
}

#[test]
fn a_scene_frame_records_the_animation_for_decal_strips() {
    let source = r#"
        version 1;
        object panel (1, 1) {
            decal "strip.png" at (0, 1, 0) size (1, 1) facing +y animation matrix;
        }
        render iso;
        scale 8;
        animation matrix (t) frames 3 duration 100;
        place panel at (0, 0, 0);
    "#;
    let program = parse_ok(source);
    let here = std::path::Path::new(".");
    let plain = compile_scene(&program, here, here).expect("compile");
    assert_eq!(plain.animation_frame, None);
    let frame = compile_scene_frame(&program, here, here, "matrix", 2).expect("frame");
    assert_eq!(frame.animation_frame, Some(("matrix".to_owned(), 2)));
}

#[test]
fn decal_paths_cannot_escape_the_root() {
    let source = r#"
        version 1;
        object panel (1, 1) {
            decal "../screen.png" at (0, 1, 0) size (1, 1) facing +y;
        }
        render iso;
        scale 8;
        place panel at (0, 0, 0);
    "#;
    let error = compile_error(source);
    assert_eq!(error, "E0502");
}

#[test]
fn a_decal_animation_must_be_declared_in_the_scene() {
    let source = r#"
        version 1;
        object panel (1, 1) {
            decal "strip.png" at (0, 1, 0) size (1, 1) facing +y animation nope;
        }
        render iso;
        scale 8;
        animation matrix (t) frames 3 duration 100;
        place panel at (0, 0, 0);
    "#;
    assert_eq!(compile_error(source), "E0301");
    // A model preview has no scene to declare the animation; the name is kept
    // for whoever includes the model.
    let program = parse_ok(
        "version 1; object p (1, 1) { decal \"s.png\" at (0, 0, 0) size (1, 1) facing +y animation nope; }",
    );
    assert!(compile_model(&program, Path::new(".")).is_ok());
    // An object the scene never places does not need its animation.
    let unplaced = r#"
        version 1;
        object animated (1, 1) {
            decal "s.png" at (0, 0, 0) size (1, 1) facing +y animation matrix;
        }
        object plain (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; }
        render iso;
        scale 8;
        place plain at (0, 0, 0);
    "#;
    assert_eq!(compile_scene_ok(unplaced).instances.len(), 1);
}

#[test]
fn decals_are_only_allowed_inside_objects() {
    let source = r#"
        version 1;
        decal "screen.png" at (0, 0, 0) size (1, 1) facing +y;
        render iso;
        scale 8;
    "#;
    let error = compile_error(source);
    assert_eq!(error, "E0302");
}

struct TempDir(PathBuf);

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

impl TempDir {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "iso-scene-test-{}-{nanos}-{sequence}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn programs_at_the_nesting_limits_fit_a_small_stack() {
    // The parser and evaluator recurse; spec §9 bounds the depth. At these
    // limits a release build needs under 512 KiB (measured), so a 1 MiB
    // Windows main thread is enough; a debug build needs up to 4 MiB, which
    // this test thread gives it.
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            let nesting = scene_syntax::parser::MAX_NESTING - 1;
            let blocks = format!(
                "version 1; object o (1, 1) {{ {}box at (0, 0, 0) size (1, 1, 1) material wood; {}}} render iso; scale 8; place o at (0, 0, 0);",
                "if (true) { ".repeat(nesting),
                "} ".repeat(nesting)
            );
            let terms = scene_syntax::parser::MAX_EXPR_DEPTH - 2;
            let chain = vec!["1"; terms].join(" + ");
            let parens = format!("{}1{}", "(".repeat(nesting), ")".repeat(nesting));
            let exprs = format!(
                "version 1; render iso; scale 8; let x = 1 + ({chain}) + {chain}; let y = {parens}; object b (1, 1) {{ box at (0, 0, 0) size (1, 1, 1) material wood; }} place b at (x - y - {}, 0, 0);",
                2 * terms
            );
            for source in [blocks, exprs] {
                let scene = compile_scene_ok(&source);
                assert!(scene.instances[0].at[0].abs() < 1e-9);
            }
        })
        .expect("spawn")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

const DOOR: &str = "version 1; object leaf (1, 0.2) { box at (0, 0, 0) size (w, d, 2) material wood; } render iso; scale 16;";

fn frame(source: &str, animation: &str, index: u32) -> Result<scene_core::SceneGraph, String> {
    let program = parse_ok(source);
    let here = Path::new(".");
    scene_core::compile_scene_frame(&program, here, here, animation, index)
        .map_err(|error| error.code.to_owned())
}

#[test]
fn an_animation_variable_runs_from_zero_to_one_over_the_frames() {
    let source = format!(
        "{DOOR} animation open (t) frames 5 duration 100 once; animation slide (s) frames 3 duration 50; place leaf at (4 * s, 0, 0) turn 90 * t;"
    );
    // A plain compile sees every animation at rest.
    let still = compile_scene_ok(&source);
    assert_eq!(still.instances[0].angle, 0.0);
    assert_eq!(still.animations.len(), 2);
    assert_eq!(
        (
            still.animations[0].frames,
            still.animations[0].duration,
            still.animations[0].looped
        ),
        (5, 100, false)
    );
    assert!(still.animations[1].looped);
    for (index, angle) in [(0, 0.0), (1, 22.5), (4, 90.0)] {
        let scene = frame(&source, "open", index).expect("frame");
        assert!((scene.instances[0].angle - angle).abs() < 1e-9);
        // The other animation stays at 0.
        assert_eq!(scene.instances[0].at[0], 0.0);
    }
    let scene = frame(&source, "slide", 2).expect("frame");
    assert!((scene.instances[0].at[0] - 4.0).abs() < 1e-9);
    assert_eq!(scene.instances[0].angle, 0.0);
}

#[test]
fn animation_errors_are_diagnostics() {
    let with = |directive: &str| format!("{DOOR} {directive} place leaf at (0, 0, 0);");
    let ok = with("animation a (t) frames 2 duration 10;");
    assert_eq!(frame(&ok, "b", 0).err().as_deref(), Some("E0301"));
    assert_eq!(frame(&ok, "a", 2).err().as_deref(), Some("E0304"));
    assert_eq!(
        compile_error(&with("animation a (t) frames 0 duration 10;")),
        "E0304"
    );
    assert_eq!(
        compile_error(&with("animation a (t) frames 1025 duration 10;")),
        "E0304"
    );
    assert_eq!(
        compile_error(&with("animation a (t) frames 2 duration 0;")),
        "E0304"
    );
    assert_eq!(
        compile_error(&with(
            "animation a (t) frames 2 duration 10; animation a (u) frames 2 duration 10;"
        )),
        "E0303"
    );
    // The variable follows the scope rules: no shadowing.
    assert_eq!(
        compile_error(&with("let t = 1; animation a (t) frames 2 duration 10;")),
        "E0303"
    );
}

#[test]
fn a_single_frame_animation_is_at_zero() {
    let source = format!("{DOOR} animation a (t) frames 1 duration 10; place leaf at (t, 0, 0);");
    assert_eq!(
        frame(&source, "a", 0).expect("frame").instances[0].at[0],
        0.0
    );
}

#[test]
fn errors_in_an_included_file_point_at_the_include_and_name_the_file() {
    let temp = TempDir::new();
    let scene = "version 1;\ninclude \"a.model\";\nrender iso; scale 8; place a at (0, 0, 0);";
    let compile = |model: &str| {
        fs::write(temp.path().join("a.model"), model).expect("write model");
        let program = parse_ok(scene);
        compile_scene(&program, temp.path(), temp.path()).expect_err("model error")
    };
    let include = u32::try_from(scene.find("include").expect("include")).expect("small");
    // An evaluation error and a parse error, both on line 3 of the model.
    for (model, code, at) in [
        (
            "version 1;\nobject a (1, 1) {\n    box at (0, 0, 0) size (0, 1, 1) material wood;\n}\n",
            "E0307",
            "3:5",
        ),
        (
            "version 1;\nobject a (1, 1) {\n    box at (0, 0, 0) size (1, 1 1) material wood;\n}\n",
            "E0201",
            "3:33",
        ),
    ] {
        let error = compile(model);
        assert_eq!(error.code, code);
        assert_eq!(error.span.start, include, "{}", error.message);
        assert!(
            error
                .message
                .starts_with(&format!("in `a.model` at {at}: ")),
            "{}",
            error.message
        );
    }
}

#[test]
fn shadow_and_halo_directives_are_stored() {
    let scene = compile_scene_ok(
        r"
        version 1;
        render iso;
        scale 8;
        shadow (0.8, 2.0);
        halo (4, 3.0);
        object a (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; }
        place a at (0, 0, 0);
        ",
    );
    assert_eq!(
        scene.shadow,
        scene_core::Shadow {
            reach: 0.8,
            strength: 2.0
        }
    );
    assert_eq!(
        scene.halo,
        scene_core::Halo {
            radius: 4.0,
            strength: 3.0
        }
    );
}

#[test]
fn shadow_and_halo_ranges_are_validated() {
    let base = "version 1; render iso; scale 8; object a (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; } place a at (0, 0, 0);";
    assert_eq!(compile_error(&format!("{base} shadow (9, 1);")), "E0304");
    assert_eq!(compile_error(&format!("{base} shadow (1, 5);")), "E0304");
    assert_eq!(compile_error(&format!("{base} halo (65, 1);")), "E0304");
    assert_eq!(compile_error(&format!("{base} halo (6, 17);")), "E0304");
}

#[test]
fn floor_material_is_stored_and_declared_once() {
    let scene = compile_scene_ok(
        "version 1; render iso; scale 8; floor red; object a (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; } place a at (0, 0, 0);",
    );
    assert_eq!(scene.floor.as_deref(), Some("red"));
    let error = compile_error(
        "version 1; render iso; scale 8; floor red; floor white; object a (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; } place a at (0, 0, 0);",
    );
    assert_eq!(error, "E0303");
}

#[test]
fn box_bevel_must_leave_a_top_face() {
    for width in ["-1", "3", "2"] {
        let source = format!(
            "version 1; object slab (4, 6) {{ box from (4,6,1) to (0,0,0) bevel {width}; }} render iso; scale 1; place slab at (0,0,0);"
        );
        assert_eq!(compile_error(&source), "E0304");
    }
}
