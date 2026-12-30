//! Regression tests for `filters/console.blood`, true `mix=0` bypass,
//! smoothness near `mix=0`, `layout` filter/origin consistency, and the
//! persistent `iso-scene preview-server`.

#![allow(clippy::too_many_lines)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use scene_filter_blood::find_blood;
use scene_render::read_png;
use serde_json::{Value, json};

fn binary() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_iso-scene"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .to_path_buf()
}

fn scratch(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "iso-scene-console-test-{name}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn console_mix_zero_is_true_bypass_and_near_zero_is_smooth() {
    let dir = scratch("mix-zero");
    let root = repo_root();
    let scene = dir.join("box.scene");
    fs::write(
        &scene,
        "version 1;\n\
         object crate (2, 2) origin center {\n\
             box at (-1, -1, 0) size (2, 2, 1.5) material wood_oak;\n\
             box at (-0.6, -0.6, 1.5) size (1.2, 1.2, 0.5) material rusty_steel;\n\
         }\n\
         render iso; scale 16; background #1b222c;\n\
         place crate at (0, 0, 0);\n",
    )
    .expect("scene");
    let console = root.join("filters/console.blood");

    let base_png = dir.join("base.png");
    let zero_png = dir.join("mix0.png");
    assert!(
        Command::new(binary())
            .args([
                "render",
                scene.to_str().unwrap(),
                "--style",
                "maquette",
                "--supersample",
                "1",
                "-o",
                base_png.to_str().unwrap(),
            ])
            .status()
            .unwrap()
            .success()
    );
    // True bypass works even when Blood is missing!
    let status_zero = Command::new(binary())
        .env("ISO_SCENE_BLOOD", "/nonexistent/blood")
        .args([
            "render",
            scene.to_str().unwrap(),
            "--style",
            "maquette",
            "--supersample",
            "1",
            "--filter",
            console.to_str().unwrap(),
            "--filter-param",
            "cells=8",
            "--filter-param",
            "dither=0.63",
            "--filter-param",
            "mix=0",
            "-o",
            zero_png.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(
        status_zero.success(),
        "mix=0 should bypass even without Blood"
    );
    let base_img = read_png(&base_png).unwrap();
    let zero_img = read_png(&zero_png).unwrap();
    assert_eq!(
        base_img, zero_img,
        "mix=0 must match unfiltered pixel-for-pixel"
    );

    if find_blood().is_ok() {
        let low_png = dir.join("mix002.png");
        let full_png = dir.join("mix1.png");
        for (mix, out) in [("0.02", &low_png), ("1", &full_png)] {
            assert!(
                Command::new(binary())
                    .args([
                        "render",
                        scene.to_str().unwrap(),
                        "--style",
                        "maquette",
                        "--supersample",
                        "1",
                        "--filter",
                        console.to_str().unwrap(),
                        "--filter-param",
                        "cells=8",
                        "--filter-param",
                        "dither=0.63",
                        "--filter-param",
                        &format!("mix={mix}"),
                        "-o",
                        out.to_str().unwrap(),
                    ])
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let low_img = read_png(&low_png).unwrap();
        let full_img = read_png(&full_png).unwrap();
        let max_low_diff = base_img
            .rgba
            .iter()
            .zip(&low_img.rgba)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        let max_full_diff = base_img
            .rgba
            .iter()
            .zip(&full_img.rgba)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        assert!(
            max_low_diff <= 4,
            "mix=0.02 must transition smoothly from mix=0 (max_diff={max_low_diff})"
        );
        assert!(
            max_full_diff >= 10,
            "mix=1 must visibly apply Console palette/grain (max_diff={max_full_diff})"
        );
    }

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn preview_server_reuses_warm_filter_respects_trust_and_matches_layout_origin() {
    let dir = scratch("preview-srv");
    let root = repo_root();
    let console = root.join("filters/console.blood");
    let source = "version 1;\n\
                  object desk (2, 2) origin center {\n\
                      box at (-1, -1, 0) size (2, 2, 1.2) material wood_oak;\n\
                  }\n\
                  render iso; scale 16; background transparent;\n\
                  place desk at (2, 3, 0);\n";
    let scene_file = dir.join("desk.scene");
    fs::write(&scene_file, source).expect("write scene");

    // 1. Untrusted preview-server refuses Blood filters while still serving unfiltered frames.
    let mut untrusted = Command::new(binary())
        .arg("preview-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn untrusted preview-server");
    let mut u_in = untrusted.stdin.take().unwrap();
    let mut u_out = BufReader::new(untrusted.stdout.take().unwrap());
    let mut send_u = |val: Value| -> Value {
        writeln!(u_in, "{val}").unwrap();
        u_in.flush().unwrap();
        let mut line = String::new();
        u_out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let ok_base = send_u(json!({
        "id": 1, "op": "render", "doc_id": "desk", "source": source, "ext": "scene",
        "base": dir.to_str().unwrap(), "style": "pixel", "include_layout": true
    }));
    assert_eq!(ok_base["ok"], true, "{ok_base}");
    assert!(ok_base["layout"]["origin"].is_array());
    let denied = send_u(json!({
        "id": 2, "op": "render", "doc_id": "desk", "source": source, "ext": "scene",
        "base": dir.to_str().unwrap(), "style": "maquette", "supersample": 1,
        "filters": [{"path": console.to_str().unwrap(), "params": [["cells", "8"], ["dither", "0.63"], ["mix", "1"]]}]
    }));
    assert_eq!(denied["ok"], false);
    assert!(
        denied["error"]
            .as_str()
            .unwrap_or("")
            .contains("trusted mode"),
        "{denied}"
    );
    drop(u_in);
    let _ = untrusted.wait();

    // 2. Compare `layout --style maquette --supersample 1` origin against preview-server layout origin.
    let layout_png = dir.join("layout.png");
    let layout_out = Command::new(binary())
        .args([
            "layout",
            scene_file.to_str().unwrap(),
            "--base",
            dir.to_str().unwrap(),
            "--style",
            "maquette",
            "--supersample",
            "1",
            "-o",
            layout_png.to_str().unwrap(),
        ])
        .output()
        .expect("run layout");
    assert!(
        layout_out.status.success(),
        "{}",
        String::from_utf8_lossy(&layout_out.stderr)
    );
    let cli_layout: Value = serde_json::from_slice(&layout_out.stdout).expect("layout json");

    if find_blood().is_ok() {
        let mut trusted = Command::new(binary())
            .args(["preview-server", "--trust-filters"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn trusted preview-server");
        let mut t_in = trusted.stdin.take().unwrap();
        let mut t_out = BufReader::new(trusted.stdout.take().unwrap());
        let mut send_t = |val: Value| -> Value {
            writeln!(t_in, "{val}").unwrap();
            t_in.flush().unwrap();
            let mut line = String::new();
            t_out.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        };

        let first = send_t(json!({
            "id": 1, "op": "render", "doc_id": "desk", "source": source, "ext": "scene",
            "base": dir.to_str().unwrap(), "style": "maquette", "supersample": 1,
            "include_layout": true, "quality": "final",
            "filters": [{"path": console.to_str().unwrap(), "params": [["cells", "8"], ["dither", "0.63"], ["mix", "1"]]}]
        }));
        assert_eq!(first["ok"], true, "{first}");
        assert_eq!(first["layout"]["origin"], cli_layout["origin"]);

        // Numeric parameter change must hit BOTH base cache and filter cache with compile_ms == 0.
        let second = send_t(json!({
            "id": 2, "op": "render", "doc_id": "desk", "source": source, "ext": "scene",
            "base": dir.to_str().unwrap(), "style": "maquette", "supersample": 1,
            "include_layout": true, "quality": "draft",
            "filters": [{"path": console.to_str().unwrap(), "params": [["cells", "16"], ["dither", "0.25"], ["mix", "0.8"]]}]
        }));
        assert_eq!(second["ok"], true, "{second}");
        assert_eq!(second["base_cache_hit"], true);
        assert_eq!(second["filter_cache_hit"], true);
        assert_eq!(second["compile_ms"], 0.0);
        assert_ne!(first["png_base64"], second["png_base64"]);
        assert_eq!(second["layout"]["origin"], cli_layout["origin"]);

        // Closing doc frees cached frame bytes.
        let closed = send_t(json!({ "id": 3, "op": "close_doc", "doc_id": "desk" }));
        assert_eq!(closed["ok"], true);
        assert_eq!(closed["cache_bytes"], 0);

        // Large frame (>160k px) uses 2x2 local-coordinate draft during live drag
        // and restores full resolution automatically on `final`.
        let big_source = "version 1;\n\
                          object big (12, 12) origin center {\n\
                              box at (-6, -6, 0) size (12, 12, 4) material wood_oak;\n\
                          }\n\
                          render iso; scale 24; background transparent;\n\
                          place big at (0, 0, 0);\n";
        let big_final = send_t(json!({
            "id": 4, "op": "render", "doc_id": "big", "source": big_source, "ext": "scene",
            "base": dir.to_str().unwrap(), "style": "maquette", "supersample": 1,
            "quality": "final",
            "filters": [{"path": console.to_str().unwrap(), "params": [["cells", "8"], ["dither", "0.63"], ["mix", "1"]]}]
        }));
        assert_eq!(big_final["ok"], true, "{big_final}");
        assert_eq!(big_final["draft"], false);
        let full_w = big_final["width"].as_u64().unwrap();
        let full_h = big_final["height"].as_u64().unwrap();
        assert!(
            full_w * full_h > 160_000,
            "expected large frame, got {full_w}x{full_h}"
        );

        let big_draft = send_t(json!({
            "id": 5, "op": "render", "doc_id": "big", "source": big_source, "ext": "scene",
            "base": dir.to_str().unwrap(), "style": "maquette", "supersample": 1,
            "quality": "draft",
            "filters": [{"path": console.to_str().unwrap(), "params": [["cells", "4"], ["dither", "0.3"], ["mix", "1"]]}]
        }));
        assert_eq!(big_draft["ok"], true, "{big_draft}");
        assert_eq!(big_draft["draft"], true);
        assert_eq!(big_draft["base_cache_hit"], true);
        assert_eq!(big_draft["filter_cache_hit"], true);
        assert_eq!(big_draft["compile_ms"], 0.0);
        assert!(big_draft["width"].as_u64().unwrap() < full_w);
        assert_eq!(big_draft["display_width"].as_u64().unwrap(), full_w);
        assert_eq!(big_draft["display_height"].as_u64().unwrap(), full_h);

        let _ = send_t(json!({ "id": 6, "op": "close_doc", "doc_id": "big" }));

        drop(t_in);
        let _ = trusted.wait();
    }

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn blood_albedo_output_is_identical_with_or_without_local_pos_channel() {
    if find_blood().is_err() {
        return;
    }
    let dir = scratch("blood-mask-invariance");
    let split = scene_render::Image {
        width: 2,
        height: 1,
        rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
    };
    scene_render::write_png(&split, &dir.join("split.png")).expect("write split.png");
    fs::write(
        dir.join("hull.toml"),
        "color = \"#ffffff\"\n\
         outline = \"#182026\"\n\
         [texture]\n\
         image = \"split.png\"\n\
         scale = 1.0\n\
         space = \"local\"\n\
         texels_per_block = 4\n",
    )
    .expect("hull.toml");
    let scene = dir.join("tile.scene");
    fs::write(
        &scene,
        "version 1;\n\
         material hull = \"hull.toml\";\n\
         object tile (1, 1) { box at (0,0,0) size (1,1,1) material hull; }\n\
         render iso; scale 16; place tile at (0.01562501,0,0);\n",
    )
    .expect("tile.scene");

    let make_filter = |ns: &str, filename: &str, channels: &str| {
        let p = dir.join(filename);
        fs::write(
            &p,
            format!(
                "namespace {ns}\n\
                 pub fn manifest() -> iso_filter.Manifest {{\n\
                     iso_filter.Manifest {{\n\
                         api_version: iso_filter.API_VERSION,\n\
                         channels: {channels},\n\
                     }}\n\
                 }}\n\
                 pub fn apply(frame: iso_filter.Frame, _params: iso_filter.Params, mut out: Vec<u8>) {{\n\
                     for i in 0u64..frame.pixel_count() {{\n\
                         let alpha = frame.alpha_at(i)\n\
                         if alpha == 0u8 {{ continue }}\n\
                         iso_filter.put_rgba(mut out, i, frame.albedo_at(i), alpha)\n\
                     }}\n\
                 }}\n"
            ),
        )
        .expect("write filter");
        p
    };

    let f_base = make_filter(
        "albedo_only",
        "albedo_only.blood",
        "iso_filter.CH_ALPHA | iso_filter.CH_ALBEDO",
    );
    let f_local = make_filter(
        "albedo_local",
        "albedo_local.blood",
        "iso_filter.CH_ALPHA | iso_filter.CH_ALBEDO | iso_filter.CH_LOCAL_POS",
    );
    let out_base = dir.join("base.png");
    let out_local = dir.join("local.png");
    for (filt, out) in [(&f_base, &out_base), (&f_local, &out_local)] {
        let output = Command::new(binary())
            .args([
                "render",
                scene.to_str().unwrap(),
                "--style",
                "maquette",
                "--supersample",
                "1",
                "--trust-filters",
                "--filter",
                filt.to_str().unwrap(),
                "-o",
                out.to_str().unwrap(),
            ])
            .output()
            .expect("render with blood filter");
        assert!(
            output.status.success(),
            "render failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let img_base = read_png(&out_base).expect("read base.png");
    let img_local = read_png(&out_local).expect("read local.png");
    assert_eq!(
        img_base, img_local,
        "LOCAL_POS manifest channel must not alter albedo output"
    );

    let _ = fs::remove_dir_all(dir);
}
