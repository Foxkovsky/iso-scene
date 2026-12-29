//! End-to-end checks for `iso-scene render`.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_iso-scene"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("iso-scene-render-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn several_rotations_write_one_png_per_angle() {
    let dir = scratch("rotations");
    fs::write(
        dir.join("a.scene"),
        "version 1;\nobject a (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; box at (0, 0, 1) size (0.3, 0.3, 0.5) material red; }\nrender iso;\nscale 8;\nplace a at (0, 0, 0);\n",
    )
    .unwrap();
    let output = binary()
        .current_dir(&dir)
        .args(["render", "a.scene", "--rotate", "0,90", "-o", "rots"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(dir.join("rots/a-0.png").is_file());
    assert!(dir.join("rots/a-90.png").is_file());
    let single = binary()
        .current_dir(&dir)
        .args(["render", "a.scene", "--rotate", "90", "-o", "single.png"])
        .output()
        .unwrap();
    assert!(single.status.success());
    assert_eq!(
        fs::read(dir.join("rots/a-90.png")).unwrap(),
        fs::read(dir.join("single.png")).unwrap()
    );
    // Several angles need a directory, not a PNG path.
    let output = binary()
        .current_dir(&dir)
        .args(["render", "a.scene", "--rotate", "0,90", "-o", "out.png"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn rotated_relighting_passes_coexist_with_the_lit_views() {
    let dir = scratch("rotated-passes");
    fs::write(
        dir.join("box.scene"),
        "version 1; object block (2,1) { box at (0,0,0) size (2,1,1); }
         render iso; scale 8; place block at (0,0,0);",
    )
    .unwrap();
    let render = |angles: &str, pass: &str, output: &[&str]| {
        let run = binary()
            .current_dir(&dir)
            .args(["render", "box.scene", "--rotate", angles, "--pass", pass])
            .args(output)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
    };
    for pass in ["lit", "albedo", "normal"] {
        render("0,90", pass, &[]);
    }
    for angle in ["0", "90"] {
        for (pass, suffix) in [
            ("lit", "png"),
            ("albedo", "albedo.png"),
            ("normal", "normal.png"),
        ] {
            let single = format!("single-{angle}.{suffix}");
            render(angle, pass, &["-o", &single]);
            assert_eq!(
                fs::read(dir.join(format!("out/box/box-{angle}.{suffix}"))).unwrap(),
                fs::read(dir.join(single)).unwrap(),
                "{angle}° {pass}"
            );
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn duplicate_or_invalid_rotations_are_usage_errors() {
    let dir = scratch("invalid");
    fs::write(
        dir.join("a.scene"),
        "version 1;\nobject a (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; }\nrender iso;\nscale 8;\nplace a at (0, 0, 0);\n",
    )
    .unwrap();
    for angles in ["0,0", "45", "0,,90"] {
        let output = binary()
            .current_dir(&dir)
            .args(["render", "a.scene", "--rotate", angles, "-o", "out"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{angles}");
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn voxel_maquette_is_opt_in_and_needs_the_maquette_style() {
    let dir = scratch("voxel");
    fs::write(
        dir.join("a.scene"),
        "version 1;\nobject pillar (2, 2) { cyl at (1, 1, 0) radius 0.9 height 3 material wood; }\nrender iso;\nscale 8;\ncanvas (6, 6, 3);\nfloor wood;\nplace pillar at (1, 1, 0);\n",
    )
    .unwrap();
    let output = binary()
        .current_dir(&dir)
        .args([
            "render",
            "a.scene",
            "--style",
            "maquette",
            "--voxel",
            "2",
            "--supersample",
            "2",
            "-o",
            "voxel.png",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let png = fs::read(dir.join("voxel.png")).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");

    for arguments in [
        [
            "render",
            "a.scene",
            "--style",
            "pixel",
            "--voxel",
            "2",
            "-o",
            "pixel.png",
        ],
        [
            "render", "a.scene", "--style", "maquette", "--voxel", "0", "-o", "bad.png",
        ],
    ] {
        let output = binary().current_dir(&dir).args(arguments).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(2),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn relighting_exports_registered_unlit_passes_and_a_standalone_preview() {
    let dir = scratch("relight");
    let source = "version 1; object block (1, 1) { box at (0,0,0) size (1,1,1); }
        render iso; scale 20; background #ffff00; place block at (0,0,0);";
    fs::write(dir.join("cube.scene"), source).unwrap();
    let render = |args: &[&str]| {
        binary()
            .current_dir(&dir)
            .args(["render", "cube.scene"])
            .args(args)
            .output()
            .unwrap()
    };
    for pass in ["normal", "albedo"] {
        let run = render(&["--pass", pass, "-o", &format!("{pass}.png")]);
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
    let normal = scene_render::read_png(&dir.join("normal.png")).unwrap();
    let albedo = scene_render::read_png(&dir.join("albedo.png")).unwrap();
    assert_eq!((normal.width, normal.height), (albedo.width, albedo.height));
    assert_eq!(normal.pixel(0, 0)[3], 0);
    assert_eq!(albedo.pixel(0, 0)[3], 0);
    for (n, a) in normal.rgba.chunks_exact(4).zip(albedo.rgba.chunks_exact(4)) {
        assert_eq!(n[3], a[3]);
    }
    let base = scene_render::builtin("wood").unwrap().top;
    for (x, y, rgb) in [
        (22, 12, [128, 232, 201]),
        (12, 27, [37, 75, 201]),
        (32, 27, [218, 75, 201]),
    ] {
        assert_eq!(&normal.pixel(x, y)[..3], &rgb);
        assert_eq!(&albedo.pixel(x, y)[..3], &base);
    }
    let rotated = source.replace(
        "place block at (0,0,0);",
        "sun (60, 14); ambient 0.1; place block at (0,0,0) rot 90;",
    );
    fs::write(dir.join("cube.scene"), rotated).unwrap();
    for pass in ["normal", "albedo"] {
        assert!(render(&["--pass", pass, "-o", "rot.png"]).status.success());
        assert_eq!(
            fs::read(dir.join(format!("{pass}.png"))).unwrap(),
            fs::read(dir.join("rot.png")).unwrap()
        );
    }
    assert!(render(&["-o", "view.html"]).status.success());
    let html = fs::read_to_string(dir.join("view.html")).unwrap();
    for pass in ["normal", "albedo"] {
        let data = fs::read(dir.join(format!("{pass}.png"))).unwrap();
        assert!(html.contains(&scene_server::mcp::base64(&data)));
    }
    assert!(
        render(&[
            "--style",
            "maquette",
            "--supersample",
            "2",
            "-o",
            "soft.html"
        ])
        .status
        .success()
    );
    let soft = fs::read_to_string(dir.join("soft.html")).unwrap();
    assert!(soft.contains(r#"data-mode="maquette""#));
    assert!(!soft.contains("{{PNG}}"));
    assert_eq!(
        render(&["--style", "maquette", "--voxel", "2", "-o", "bad.html"])
            .status
            .code(),
        Some(2)
    );
    for flags in [
        ["--pass", "normal", "--view", "top"],
        ["--pass", "albedo", "--style", "maquette"],
        ["--pass", "normal", "-o", "map.svg"],
        ["--pass", "unknown", "-o", "bad.png"],
        ["--pass", "normal", "-o", "bad.html"],
    ] {
        assert_eq!(render(&flags).status.code(), Some(2));
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn pixel_art_is_shared_by_model_views_sheets_and_light_previews() {
    let dir = scratch("palette");
    fs::write(
        dir.join("a.model"),
        "version 1; object a (3,2) { box at (0,0,0) size (3,2,1) material wood; }",
    )
    .unwrap();
    let run = |cmd: &str, args: &[&str]| {
        binary()
            .current_dir(&dir)
            .args([cmd, "a.model"])
            .args(args)
            .output()
            .unwrap()
    };
    for palette in ["32", "64", "128"] {
        let result = run(
            "sprites",
            &[
                "--palette",
                palette,
                "--style",
                "pixel-art",
                "--scale",
                "6",
                "--views",
                "4",
                "-o",
                palette,
            ],
        );
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(dir.join(palette).join("sheet.json").is_file());
    }
    let html = run(
        "render",
        &["--style", "pixel-art", "--palette", "128", "-o", "lit.html"],
    );
    assert!(
        html.status.success(),
        "{}",
        String::from_utf8_lossy(&html.stderr)
    );
    assert!(
        fs::read_to_string(dir.join("lit.html"))
            .unwrap()
            .contains(r#"data-mode="pixel-art""#)
    );
    for args in [
        ["--style", "pixel-art", "--palette", "48"],
        ["--style", "maquette", "--palette", "64"],
        ["--style", "pixel-art", "--view", "top"],
        ["--style", "pixel-art", "--voxel", "2"],
        ["--style", "pixel-art", "--pass", "normal"],
        ["--style", "pixel-art", "-o", "a.svg"],
    ] {
        assert_eq!(run("render", &args).status.code(), Some(2), "{args:?}");
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn loft_supports_interactive_light_and_sheets_without_a_palette() {
    let dir = scratch("loft");
    fs::write(
        dir.join("a.model"),
        "version 1; object a (3,2) { box at (0,0,0) size (3,2,1) material wood; }",
    )
    .unwrap();
    let run = |cmd: &str, args: &[&str]| {
        binary()
            .current_dir(&dir)
            .args([cmd, "a.model", "--style", "loft"])
            .args(args)
            .output()
            .unwrap()
    };
    for (cmd, args) in [
        ("render", &["-o", "studio.html"][..]),
        ("sprites", &["--views", "4", "-o", "views"][..]),
    ] {
        let result = run(cmd, args);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    assert!(dir.join("views/sheet.json").is_file());
    assert!(
        fs::read_to_string(dir.join("studio.html"))
            .unwrap()
            .contains(r#"data-mode="loft""#)
    );
    assert_eq!(
        run("render", &["--palette", "64", "-o", "bad.png"])
            .status
            .code(),
        Some(2)
    );
    fs::remove_dir_all(dir).unwrap();
}
