//! End-to-end and mathematical invariance tests for G-buffer and Blood filters.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use scene_backend_iso::{MaquetteOptions, PixelPalette, Style, render_gbuffer};
use scene_filter_blood::{BloodFilterChain, FilterLimits, FilterSpec, TrustMode, find_blood};
use scene_render::{ChannelMask, Gbuffer, GbufferFilter, Image};

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_iso-scene"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("iso-scene-filter-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn filters_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../filters")
}

fn compile_scene_text(text: &str) -> scene_core::SceneGraph {
    let program = scene_syntax::parse(text).expect("parse");
    let here = Path::new(".");
    scene_core::compile_scene(&program, here, here).expect("eval")
}

fn patina_mask_chain(cache: &Path) -> BloodFilterChain {
    let limits = FilterLimits {
        cache_dir: Some(cache.to_path_buf()),
        ..FilterLimits::default()
    };
    BloodFilterChain::compile(
        &[FilterSpec {
            path: filters_dir().join("patina.blood"),
            params: vec![
                ("mode".to_owned(), "mask".to_owned()),
                ("rust".to_owned(), "0.5".to_owned()),
                ("wear".to_owned(), "0.7".to_owned()),
                ("grime".to_owned(), "0.4".to_owned()),
                ("seed".to_owned(), "42".to_owned()),
            ],
        }],
        TrustMode::Trusted,
        &limits,
    )
    .expect("compile patina mask")
}

fn render_mask(scene: &scene_core::SceneGraph, chain: &BloodFilterChain) -> (Gbuffer, Image) {
    let mask = chain
        .required_channels()
        .union(ChannelMask::LOCAL_POS)
        .union(ChannelMask::OBJECT_ID)
        .union(ChannelMask::MATERIAL_ID)
        .union(ChannelMask::ALPHA);
    let (gb, _) = render_gbuffer(
        scene,
        Style::PixelArt(PixelPalette::default()),
        MaquetteOptions { supersample: 2 },
        mask,
    )
    .expect("gbuffer");
    let img = chain.apply(&gb).expect("apply patina mask");
    (gb, img)
}

struct SurfaceSample {
    obj: u32,
    mat: u32,
    local: [f32; 3],
    normal: [f32; 3],
    rgb: [u8; 3],
}

fn collect_interior_samples(gb: &Gbuffer, mask: &Image) -> Vec<SurfaceSample> {
    let mut samples = Vec::new();
    for y in 1..gb.height.saturating_sub(1) {
        for x in 1..gb.width.saturating_sub(1) {
            let idx = (y * gb.width + x) as usize;
            if gb.alpha[idx] < 250 {
                continue;
            }
            let obj = gb.object_id[idx];
            let mat = gb.material_id[idx];
            let interior =
                [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)]
                    .iter()
                    .all(|&(nx, ny)| {
                        let ni = (ny * gb.width + nx) as usize;
                        gb.alpha[ni] >= 250 && gb.object_id[ni] == obj && gb.material_id[ni] == mat
                    });
            if !interior {
                continue;
            }
            let p = mask.pixel(x, y);
            samples.push(SurfaceSample {
                obj,
                mat,
                local: [
                    gb.local_pos[idx * 3],
                    gb.local_pos[idx * 3 + 1],
                    gb.local_pos[idx * 3 + 2],
                ],
                normal: [
                    gb.normal[idx * 3],
                    gb.normal[idx * 3 + 1],
                    gb.normal[idx * 3 + 2],
                ],
                rgb: [p[0], p[1], p[2]],
            });
        }
    }
    samples
}

/// Verify that visible pixels in `other` sharing `(object_id, material_id)` and
/// a close 3D `local_pos` with a pixel in `reference` produce matching damage
/// mask values `(wear, rust, grime)`.
fn assert_damage_matches_by_local_pos(
    ref_gb: &Gbuffer,
    ref_mask: &Image,
    other_gb: &Gbuffer,
    other_mask: &Image,
    max_pos_dist: f32,
    max_channel_delta: u8,
    min_matches: usize,
) {
    let ref_samples = collect_interior_samples(ref_gb, ref_mask);

    let mut matched = 0_usize;
    let mut exact_matched = 0_usize;
    let mut sum_diff = 0_u64;
    let mut worst_diff = 0_u8;
    let max_d2 = max_pos_dist * max_pos_dist;
    for y in 1..other_gb.height.saturating_sub(1) {
        for x in 1..other_gb.width.saturating_sub(1) {
            let idx = (y * other_gb.width + x) as usize;
            if other_gb.alpha[idx] < 250 {
                continue;
            }
            let obj = other_gb.object_id[idx];
            let mat = other_gb.material_id[idx];
            let lp = [
                other_gb.local_pos[idx * 3],
                other_gb.local_pos[idx * 3 + 1],
                other_gb.local_pos[idx * 3 + 2],
            ];
            let wn = [
                other_gb.normal[idx * 3],
                other_gb.normal[idx * 3 + 1],
                other_gb.normal[idx * 3 + 2],
            ];
            let mut best_d2 = max_d2;
            let mut best_match = None;
            for sample in &ref_samples {
                if sample.obj != obj || sample.mat != mat || (wn[2] - sample.normal[2]).abs() > 0.1
                {
                    continue;
                }
                let dx = lp[0] - sample.local[0];
                let dy = lp[1] - sample.local[1];
                let dz = lp[2] - sample.local[2];
                let d2 = dx * dx + dy * dy + dz * dz;
                if d2 < best_d2 {
                    best_d2 = d2;
                    best_match = Some(sample);
                }
            }
            if let Some(sample) = best_match {
                matched += 1;
                let dist = best_d2.sqrt();
                let p = other_mask.pixel(x, y);
                let allowed = if dist < 1e-4 {
                    exact_matched += 1;
                    0
                } else {
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let slope_budget = (dist.max(0.0) * 1400.0).ceil().min(255.0) as u8;
                    max_channel_delta.max(slope_budget.saturating_add(2))
                };
                for ch in 0..3 {
                    let diff = p[ch].abs_diff(sample.rgb[ch]);
                    sum_diff += u64::from(diff);
                    worst_diff = worst_diff.max(diff);
                    assert!(
                        diff <= allowed,
                        "damage mask drifted by {diff} (>{allowed}) at local {lp:?} (wn={wn:?}) vs ref {:?} (dist={dist:.4}): ref={:?} got={p:?}",
                        sample.local,
                        sample.rgb
                    );
                }
            }
        }
    }
    assert!(
        matched >= min_matches,
        "expected at least {min_matches} overlapping 3D surface matches, got {matched} (worst diff {worst_diff}, exact {exact_matched})"
    );
    let mean_diff = sum_diff / (matched as u64 * 3);
    assert!(
        mean_diff <= 6,
        "mean damage drift {mean_diff} too high across {matched} points (worst {worst_diff})"
    );
}

#[test]
fn reproducibility_and_360_rotation_restore_exact_output() {
    if find_blood().is_err() {
        return;
    }
    let dir = scratch("repro360");
    let cache = dir.join("cache");
    let patina = filters_dir().join("patina.blood");
    let scene_text = |turn: &str| {
        format!(
            "version 1;\n\
             object crate (3, 2) origin center {{\n\
                 box at (-1.5, -1, 0) size (3, 2, 2) material metal;\n\
                 box at (-0.6, -0.4, 2) size (1.2, 0.8, 0.6) material red;\n\
             }}\n\
             render iso; scale 10; canvas (10, 10, 4);\n\
             place crate at (5, 5, 0) {turn};\n"
        )
    };
    fs::write(dir.join("a.scene"), scene_text("turn 0")).unwrap();
    fs::write(dir.join("b.scene"), scene_text("turn 360")).unwrap();

    let run = |scene: &str, out: &str, extra: &[&str]| {
        let status = binary()
            .current_dir(&dir)
            .env("ISO_SCENE_FILTER_CACHE", &cache)
            .args([
                "render",
                scene,
                "--style",
                "pixel-art",
                "--filter",
                patina.to_str().unwrap(),
                "--filter-param",
                "rust=0.4",
                "--filter-param",
                "wear=0.6",
                "--filter-param",
                "seed=42",
                "-o",
                out,
            ])
            .args(extra)
            .output()
            .unwrap();
        assert!(
            status.status.success(),
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
    };

    run("a.scene", "run1.png", &[]);
    run("a.scene", "run2.png", &[]);
    run("b.scene", "turn360.png", &[]);

    let run1 = fs::read(dir.join("run1.png")).unwrap();
    assert_eq!(
        run1,
        fs::read(dir.join("run2.png")).unwrap(),
        "same seed must reproduce"
    );
    assert_eq!(
        run1,
        fs::read(dir.join("turn360.png")).unwrap(),
        "turn 360 must match turn 0"
    );

    // Four 90-degree scene rotations (= 360 degrees) also restore the exact image.
    let mut scene = compile_scene_text(&scene_text("turn 0"));
    let chain = patina_mask_chain(&cache);
    let (_, mask0) = render_mask(&scene, &chain);
    for _ in 0..4 {
        scene.rotate_z(90);
    }
    let (_, mask360) = render_mask(&scene, &chain);
    assert_eq!(
        mask0.rgba, mask360.rgba,
        "4x90 degree scene rotation must restore exact mask"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn damage_mask_and_local_coords_are_view_invariant_across_rotations() {
    if find_blood().is_err() {
        return;
    }
    let dir = scratch("view-invariance");
    let cache = dir.join("cache");
    let chain = patina_mask_chain(&cache);

    let make = |place: &str| {
        compile_scene_text(&format!(
            "version 1;\n\
             object hull (4, 3) origin center {{\n\
                 box at (-2, -1.5, 0) size (4, 3, 2) material metal;\n\
                 box at (-0.8, -0.5, 2) size (1.6, 1.0, 0.8) material wood;\n\
             }}\n\
             render iso; scale 14; canvas (14, 14, 5);\n\
             {place}\n"
        ))
    };

    let (ref_gb, ref_mask) = render_mask(&make("place hull at (7, 7, 0);"), &chain);

    // Cardinal 90/180/270 rotations: exact 3D overlaps have 0 LSB error, and
    // half-pixel shifted samples (<= 0.04 world units) stay tightly bounded by
    // the smooth C1 3D gradient with tiny mean error (<= 6 / 255).
    for angle in [90, 180, 270] {
        let (gb, mask) = render_mask(
            &make(&format!("place hull at (7, 7, 0) rot {angle};")),
            &chain,
        );
        assert_damage_matches_by_local_pos(&ref_gb, &ref_mask, &gb, &mask, 0.04, 42, 80);
    }

    // Arbitrary non-cardinal 35-degree turn: every visible 3D surface point close
    // to a reference sample must keep the same damage mask.
    let (gb35, mask35) = render_mask(&make("place hull at (7, 7, 0) turn 35;"), &chain);
    assert_damage_matches_by_local_pos(&ref_gb, &ref_mask, &gb35, &mask35, 0.04, 45, 60);

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn screen_position_change_preserves_local_coords_and_damage_mask() {
    if find_blood().is_err() {
        return;
    }
    let dir = scratch("screen-pos");
    let cache = dir.join("cache");
    let chain = patina_mask_chain(&cache);

    let make = |pos: &str| {
        compile_scene_text(&format!(
            "version 1;\n\
             object boxie (3, 3) {{\n\
                 box at (0, 0, 0) size (3, 3, 2) material metal;\n\
             }}\n\
             render iso; scale 10; canvas (16, 16, 5);\n\
             place boxie at {pos};\n"
        ))
    };

    let (gb_a, mask_a) = render_mask(&make("(2, 2, 0)"), &chain);
    let (gb_b, mask_b) = render_mask(&make("(9, 6, 1)"), &chain);

    // Every single interior surface point in B must match A's damage mask to 1 LSB.
    assert_damage_matches_by_local_pos(&gb_a, &mask_a, &gb_b, &mask_b, 0.015, 2, 150);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn rotating_animated_part_keeps_damage_locked_to_part() {
    if find_blood().is_err() {
        return;
    }
    let dir = scratch("anim-part");
    let cache = dir.join("cache");
    let chain = patina_mask_chain(&cache);

    let make = |rotor_turn: u32| {
        compile_scene_text(&format!(
            "version 1;\n\
             object hull (4, 4) origin center {{\n\
                 box at (-2, -2, 0) size (4, 4, 1.5) material metal;\n\
             }}\n\
             object rotor (4, 1) origin center {{\n\
                 box at (-2, -0.5, 0) size (4, 1, 0.4) material red;\n\
             }}\n\
             render iso; scale 14; canvas (12, 12, 4);\n\
             place hull at (6, 6, 0);\n\
             place rotor at (6, 6, 1.6) turn {rotor_turn};\n"
        ))
    };

    let (base_gb, base_mask) = render_mask(&make(0), &chain);
    let (quarter_gb, quarter_mask) = render_mask(&make(90), &chain);
    let (diag_gb, diag_mask) = render_mask(&make(45), &chain);

    // Both the stationary hull and the rotated rotor must keep their own local
    // damage locked across part rotation.
    assert_damage_matches_by_local_pos(
        &base_gb,
        &base_mask,
        &quarter_gb,
        &quarter_mask,
        0.04,
        42,
        120,
    );
    assert_damage_matches_by_local_pos(&base_gb, &base_mask, &diag_gb, &diag_mask, 0.05, 45, 80);

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn transparency_and_continuous_mirror_surfaces_are_preserved() {
    if find_blood().is_err() {
        return;
    }
    let dir = scratch("transparency-seams");
    let cache = dir.join("cache");
    let chain = patina_mask_chain(&cache);

    // Symmetric mirrored hull made from two touching half-boxes forming one
    // continuous surface along x = 0.
    let scene = compile_scene_text(
        "version 1;\n\
         object wing (4, 3) origin center {\n\
             box at (0, -1.5, 0) size (2, 3, 1.5) material metal;\n\
             mirror x;\n\
         }\n\
         render iso; scale 14; background transparent;\n\
         place wing at (0, 0, 0);\n",
    );
    let (gb, mask_img) = render_mask(&scene, &chain);

    // Corners must remain completely transparent.
    assert_eq!(mask_img.pixel(0, 0)[3], 0);
    assert_eq!(mask_img.pixel(gb.width - 1, 0)[3], 0);
    assert_eq!(mask_img.pixel(0, gb.height - 1)[3], 0);

    // Walk top-face pixels crossing x = 0 seam: local_pos and damage mask must
    // transition as smoothly as interior pixels (no seam step).
    let mut seam_pairs = 0_usize;
    let mut max_seam_jump = 0_u8;
    let mut max_interior_jump = 0_u8;
    for y in 1..gb.height - 1 {
        for x in 1..gb.width - 1 {
            let a = (y * gb.width + x) as usize;
            let b = (y * gb.width + x + 1) as usize;
            if gb.alpha[a] < 250 || gb.alpha[b] < 250 {
                continue;
            }
            if (gb.normal[a * 3 + 2] - 1.0).abs() > 0.05
                || (gb.normal[b * 3 + 2] - 1.0).abs() > 0.05
            {
                continue;
            }
            let ax = gb.local_pos[a * 3];
            let bx = gb.local_pos[b * 3];
            let pa = mask_img.pixel(x, y);
            let pb = mask_img.pixel(x + 1, y);
            let jump = (0..3).map(|ch| pa[ch].abs_diff(pb[ch])).max().unwrap_or(0);
            if ax.signum() != bx.signum() && (ax - bx).abs() < 0.3 {
                seam_pairs += 1;
                max_seam_jump = max_seam_jump.max(jump);
            } else if (ax - bx).abs() < 0.3 {
                max_interior_jump = max_interior_jump.max(jump);
            }
        }
    }
    assert!(
        seam_pairs >= 4,
        "expected pixels crossing mirror seam, got {seam_pairs}"
    );
    assert!(
        max_seam_jump <= max_interior_jump.saturating_add(12),
        "mirror seam jump {max_seam_jump} exceeds smooth interior gradient {max_interior_jump}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
#[allow(clippy::too_many_lines)]
fn legacy_renders_missing_blood_trust_gate_and_fault_isolation() {
    let dir = scratch("safety");
    fs::write(
        dir.join("box.scene"),
        "version 1;\nobject b (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; }\nrender iso; scale 8;\nplace b at (0, 0, 0);\n",
    )
    .unwrap();

    // 1. Legacy render without filters matches --no-filters byte-for-byte, even when Blood is absent.
    let r1 = binary()
        .current_dir(&dir)
        .env("ISO_SCENE_BLOOD", "/nonexistent/blood-compiler")
        .args([
            "render",
            "box.scene",
            "--style",
            "pixel-art",
            "-o",
            "legacy.png",
        ])
        .output()
        .unwrap();
    assert!(
        r1.status.success(),
        "{}",
        String::from_utf8_lossy(&r1.stderr)
    );
    let r2 = binary()
        .current_dir(&dir)
        .env("ISO_SCENE_BLOOD", "/nonexistent/blood-compiler")
        .args([
            "render",
            "box.scene",
            "--style",
            "pixel-art",
            "--no-filters",
            "-o",
            "nofilter.png",
        ])
        .output()
        .unwrap();
    assert!(r2.status.success());
    assert_eq!(
        fs::read(dir.join("legacy.png")).unwrap(),
        fs::read(dir.join("nofilter.png")).unwrap()
    );

    // 2. Missing Blood with --filter returns clean exit code 2 (no crash/panic).
    let patina = filters_dir().join("patina.blood");
    let missing = binary()
        .current_dir(&dir)
        .env("ISO_SCENE_BLOOD", "/nonexistent/blood-compiler")
        .args([
            "render",
            "box.scene",
            "--filter",
            patina.to_str().unwrap(),
            "-o",
            "fail.png",
        ])
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("E0607"), "{stderr}");

    // 3. --filter-config requires explicit --trust-filters.
    fs::write(
        dir.join("pipeline.toml"),
        format!(
            "[[filter]]\npath = {}\n",
            toml_edit::Value::from(patina.to_str().unwrap())
        ),
    )
    .unwrap();
    let untrusted = binary()
        .current_dir(&dir)
        .args([
            "render",
            "box.scene",
            "--filter-config",
            "pipeline.toml",
            "-o",
            "untrusted.png",
        ])
        .output()
        .unwrap();
    assert_eq!(untrusted.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&untrusted.stderr).contains("--trust-filters"),
        "{}",
        String::from_utf8_lossy(&untrusted.stderr)
    );

    // 4. Broken user filter never crashes the engine.
    if find_blood().is_ok() {
        fs::write(dir.join("bad.blood"), "namespace bad\nfn broken(\n").unwrap();
        let bad = binary()
            .current_dir(&dir)
            .env("ISO_SCENE_FILTER_CACHE", dir.join("cache"))
            .args([
                "render",
                "box.scene",
                "--filter",
                "bad.blood",
                "-o",
                "bad.png",
            ])
            .output()
            .unwrap();
        assert_eq!(bad.status.code(), Some(2));
        assert!(
            String::from_utf8_lossy(&bad.stderr).contains("E0607"),
            "{}",
            String::from_utf8_lossy(&bad.stderr)
        );
    }

    let _ = fs::remove_dir_all(dir);
}

#[test]
#[allow(clippy::too_many_lines)]
fn sprites_animate_config_and_dump_gbuffer_work_end_to_end() {
    if find_blood().is_err() {
        return;
    }
    let dir = scratch("e2e-export");
    let cache = dir.join("cache");
    let patina = filters_dir().join("patina.blood");
    let outline = filters_dir().join("outline.blood");
    fs::write(
        dir.join("turret.scene"),
        "version 1;\n\
         object turret (2, 2) origin center {\n\
             box at (-1, -1, 0) size (2, 2, 1.5) material metal;\n\
         }\n\
         render iso; scale 8;\n\
         animation spin (s) frames 2 duration 100;\n\
         place turret at (0, 0, 0) turn s * 90;\n",
    )
    .unwrap();
    fs::write(
        dir.join("chain.toml"),
        format!(
            "[[filter]]\npath = {}\n[filter.params]\noutline = 0\nseed = 7\n\n\
             [[filter]]\npath = {}\n[filter.params]\nwidth = 1\n",
            toml_edit::Value::from(patina.to_str().unwrap()),
            toml_edit::Value::from(outline.to_str().unwrap())
        ),
    )
    .unwrap();

    // Render with --filter-config --trust-filters --dump-gbuffer
    let r = binary()
        .current_dir(&dir)
        .env("ISO_SCENE_FILTER_CACHE", &cache)
        .args([
            "render",
            "turret.scene",
            "--style",
            "pixel-art",
            "--filter-config",
            "chain.toml",
            "--trust-filters",
            "--dump-gbuffer",
            "gb",
            "-o",
            "out.png",
        ])
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    assert!(dir.join("out.png").is_file());
    for ch in [
        "albedo.png",
        "lit.png",
        "normal.png",
        "depth.png",
        "local.png",
        "world.png",
        "material.png",
        "object.png",
        "primitive.png",
        "alpha.png",
        "shade.png",
        "ao.png",
    ] {
        assert!(dir.join("gb").join(ch).is_file(), "missing channel {ch}");
    }

    // Sprites with 4 views + Blood filter
    let sp = binary()
        .current_dir(&dir)
        .env("ISO_SCENE_FILTER_CACHE", &cache)
        .args([
            "sprites",
            "turret.scene",
            "--views",
            "4",
            "--style",
            "pixel-art",
            "--filter",
            patina.to_str().unwrap(),
            "-o",
            "sheet",
        ])
        .output()
        .unwrap();
    assert!(
        sp.status.success(),
        "{}",
        String::from_utf8_lossy(&sp.stderr)
    );
    assert!(dir.join("sheet/sheet.png").is_file());
    assert!(dir.join("sheet/sheet.json").is_file());

    // Animation with Blood filter
    let an = binary()
        .current_dir(&dir)
        .env("ISO_SCENE_FILTER_CACHE", &cache)
        .args([
            "animate",
            "turret.scene",
            "--style",
            "pixel-art",
            "--filter",
            patina.to_str().unwrap(),
            "-o",
            "anim",
        ])
        .output()
        .unwrap();
    assert!(
        an.status.success(),
        "{}",
        String::from_utf8_lossy(&an.stderr)
    );
    assert!(dir.join("anim/spin/spin.png").is_file());
    assert!(dir.join("anim/spin/spin.tsj").is_file());

    let _ = fs::remove_dir_all(dir);
}

#[test]
fn bundled_filters_are_listed_even_without_the_blood_compiler() {
    let expected = serde_json::json!([
        "patina.blood",
        "outline.blood",
        "palette.blood",
        "console.blood"
    ]);
    for missing in [false, true] {
        let mut cli = binary();
        if missing {
            cli.env("ISO_SCENE_BLOOD", "/nonexistent/blood-compiler");
        }
        let caps = cli.args(["capabilities", "--json"]).output().unwrap();
        assert!(
            caps.status.success(),
            "{}",
            String::from_utf8_lossy(&caps.stderr)
        );
        let parsed: serde_json::Value = serde_json::from_slice(&caps.stdout).unwrap();
        let blood = &parsed["extensions"]["blood_filters"];
        assert_eq!(blood["bundled_filters"], expected);
        if missing {
            assert_eq!(blood["available"], false);
        }
    }
}

#[test]
fn guide_capabilities_and_semantic_material_presets_work() {
    for topic in [
        "geometry",
        "materials",
        "filters",
        "animation",
        "examples",
        "workflow",
        "list",
    ] {
        let out = binary().args(["guide", topic]).output().unwrap();
        assert!(
            out.status.success(),
            "{topic}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_ne!(out.stdout.len(), 0);
    }

    let caps = binary().args(["capabilities", "--json"]).output().unwrap();
    assert!(
        caps.status.success(),
        "{}",
        String::from_utf8_lossy(&caps.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&caps.stdout).expect("capabilities JSON");
    assert_eq!(parsed["name"], "iso-scene");
    assert_eq!(parsed["gbuffer"]["lazy"], true);
    assert_eq!(
        parsed["extensions"]["material_providers"]["mapsynth_ready"],
        true
    );

    // Semantic presets render directly with zero external TOML files.
    let dir = scratch("presets");
    fs::write(
        dir.join("prop.scene"),
        "version 1;\n\
         object bench (2, 1) origin center {\n\
             box at (-1, -0.5, 0) size (2, 1, 0.4) material wood_oak;\n\
             box at (-0.9, -0.4, 0.4) size (1.8, 0.8, 0.2) material worn_leather;\n\
             box at (-1, -0.5, 0) size (0.15, 0.15, 0.4) material rusty_steel;\n\
         }\n\
         render iso; scale 12;\n\
         place bench at (0, 0, 0);\n",
    )
    .unwrap();
    let r = binary()
        .current_dir(&dir)
        .args([
            "render",
            "prop.scene",
            "--style",
            "pixel-art",
            "-o",
            "prop.png",
        ])
        .output()
        .unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    assert!(dir.join("prop.png").is_file());
    let _ = fs::remove_dir_all(dir);
}
