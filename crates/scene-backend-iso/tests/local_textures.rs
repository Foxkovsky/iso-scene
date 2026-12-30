//! Integration tests for local-space pre-lighting textures (`space = "local"`)
//! and cell-center coarsening (`texels_per_block`).

#![allow(clippy::too_many_lines, clippy::cast_precision_loss)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use scene_backend_iso::{
    MaquetteOptions, PixelPalette, RenderPass, Style, render_gbuffer, render_loft, render_maquette,
    render_pass, render_pixel_art,
};
use scene_core::{SceneGraph, compile_scene, compile_scene_frame};
use scene_render::{ChannelMask, Image, write_png};
use scene_syntax::parse;

fn scratch(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "iso-scene-local-tex-{name}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

/// Generate a crisp 64x64 asymmetric arrow PNG with a single white dot near its base.
///
/// The background is teal `#2a6b78`, the arrow shaft/head pointing in +U (right) is
/// bright orange `#e86820`, a top-edge crimson stripe `#c82838` breaks vertical symmetry,
/// and a single bright white square `#ffffff` sits asymmetrically near the base (+V side).
fn write_arrow_png(path: &Path) {
    let w = 64_u32;
    let h = 64_u32;
    let mut rgba = vec![0_u8; (w * h * 4) as usize];
    for y in 0..h {
        // v increases upward (row 0 is v=1 top, row h-1 is v=0 bottom).
        let v = 1.0 - (f64::from(y) + 0.5) / f64::from(h);
        for x in 0..w {
            let u = (f64::from(x) + 0.5) / f64::from(w);
            let mut rgb = [0x2a, 0x6b, 0x78]; // painted hull teal
            // Vertical-asymmetry crimson band along top edge (v > 0.80).
            if v > 0.80 {
                rgb = [0xc8, 0x28, 0x38];
            }
            // Arrow shaft pointing +U (from u=0.14..0.64, v=0.40..0.60).
            if (0.14..=0.64).contains(&u) && (0.40..=0.60).contains(&v) {
                rgb = [0xe8, 0x68, 0x20];
            }
            // Arrowhead pointing +U (u=0.60..0.92, tapering symmetrically around v=0.50).
            if (0.60..=0.92).contains(&u) {
                let half = (0.92 - u) * 0.95;
                if (v - 0.50).abs() <= half {
                    rgb = [0xe8, 0x68, 0x20];
                }
            }
            // Single asymmetric white dot near base (u=0.18..0.32, v=0.16..0.30).
            if (0.18..=0.32).contains(&u) && (0.16..=0.30).contains(&v) {
                rgb = [0xff, 0xff, 0xff];
            }
            let idx = ((y * w + x) * 4) as usize;
            rgba[idx..idx + 3].copy_from_slice(&rgb);
            rgba[idx + 3] = 255;
        }
    }
    write_png(
        &Image {
            width: w,
            height: h,
            rgba,
        },
        path,
    )
    .expect("write arrow png");
}

/// Write a high-contrast floor checkerboard PNG in world space.
fn write_floor_png(path: &Path) {
    let w = 32_u32;
    let h = 32_u32;
    let mut rgba = vec![0_u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let bright = ((x / 16) + (y / 16)) % 2 == 0;
            let rgb = if bright {
                [0xd8, 0xd4, 0xc8]
            } else {
                [0x58, 0x5c, 0x64]
            };
            let idx = ((y * w + x) * 4) as usize;
            rgba[idx..idx + 3].copy_from_slice(&rgb);
            rgba[idx + 3] = 255;
        }
    }
    write_png(
        &Image {
            width: w,
            height: h,
            rgba,
        },
        path,
    )
    .expect("write floor png");
}

/// Write our test aircraft materials (hull PNG, oak wing spar, canvas tail, prop blade, world floor).
fn write_aircraft_materials(dir: &Path, texels_per_block: Option<f64>) {
    write_arrow_png(&dir.join("arrow.png"));
    write_floor_png(&dir.join("floor.png"));
    let density_line = texels_per_block
        .map(|d| format!("texels_per_block = {d}\n"))
        .unwrap_or_default();

    fs::write(
        dir.join("hull.toml"),
        format!(
            "color = \"#2a6b78\"\noutline = \"#182026\"\nroughness = 0.55\nspecular = 0.25\n\
             [texture]\nimage = \"arrow.png\"\nscale = 2.0\nspace = \"local\"\n{density_line}"
        ),
    )
    .expect("hull.toml");

    fs::write(
        dir.join("spar_wood.toml"),
        format!(
            "color = \"#b8824c\"\noutline = \"#2c1f16\"\nroughness = 0.65\n\
             [texture]\ntype = \"wood\"\naxis = \"x\"\nscale = 0.45\nstrength = 0.18\nseed = 5\n\
             space = \"local\"\n{density_line}"
        ),
    )
    .expect("spar_wood.toml");

    fs::write(
        dir.join("wing_fabric.toml"),
        format!(
            "color = \"#c8bd9e\"\noutline = \"#2b2720\"\nroughness = 0.88\n\
             [texture]\ntype = \"fabric\"\nscale = 0.4\nstrength = 0.16\nseed = 2\n\
             space = \"local\"\n{density_line}"
        ),
    )
    .expect("wing_fabric.toml");

    fs::write(
        dir.join("prop_blade.toml"),
        format!(
            "color = \"#d44828\"\noutline = \"#1f1a1c\"\nroughness = 0.4\n\
             [texture]\nimage = \"arrow.png\"\nscale = 1.5\nspace = \"local\"\n{density_line}"
        ),
    )
    .expect("prop_blade.toml");

    fs::write(
        dir.join("tarmac.toml"),
        "color = \"#888a8c\"\noutline = \"#202226\"\n\
         [texture]\nimage = \"floor.png\"\nscale = 2.0\nspace = \"world\"\n",
    )
    .expect("tarmac.toml");
}

fn aircraft_defs() -> &'static str {
    r#"
version 1;
material hull = "hull.toml";
material spar = "spar_wood.toml";
material fabric = "wing_fabric.toml";
material prop = "prop_blade.toml";
material tarmac = "tarmac.toml";

object nose_cap (1, 1) origin center {
    box at (-0.5, -0.5, 0) size (1, 1, 0.8) material hull;
}

object plane (4, 2) origin center {
    // Painted fuselage top + sides with asymmetric arrow+dot PNG
    box at (-2, -1, 0.4) size (4, 2, 1.2) material hull;
    // Wooden wing spar (wood procedural local)
    box at (-0.6, -2.4, 0.8) size (1.2, 4.8, 0.25) material spar;
    // Fabric tail stabilizer (fabric procedural local)
    box at (-1.9, -1.3, 1.6) size (0.9, 2.6, 0.2) material fabric;
    // Nested `use` sub-part rotated 90 deg to test PartFrame preservation
    use nose_cap at (1.5, 0, 0.5) rot 90;
}

object propeller (0.6, 2.6) origin center {
    box at (-0.3, -1.3, 0) size (0.6, 2.6, 0.25) material prop;
}
"#
}

fn compile(dir: &Path, source: &str) -> SceneGraph {
    let program = parse(source).expect("parse");
    compile_scene(&program, dir, dir).expect("compile")
}

/// Compare unlit albedo at matching 3D local points (away from silhouette/cell edges)
/// between two G-buffers for a given `object_id` and `material_id`.
#[allow(clippy::too_many_arguments)]
fn assert_albedo_matches_in_local_space(
    ref_gb: &scene_render::Gbuffer,
    other_gb: &scene_render::Gbuffer,
    object_id: u32,
    material_id: u32,
    require_flat_neighbors: bool,
    max_dist: f32,
    min_matches: usize,
    max_channel_tol: u8,
    label: &str,
) {
    let mut ref_samples: Vec<([f32; 3], [u8; 3])> = Vec::new();
    let rw = ref_gb.width as usize;
    let rh = ref_gb.height as usize;
    for y in 1..rh.saturating_sub(1) {
        for x in 1..rw.saturating_sub(1) {
            let i = y * rw + x;
            if ref_gb.alpha[i] < 250
                || ref_gb.object_id[i] != object_id
                || ref_gb.material_id[i] != material_id
            {
                continue;
            }
            let rgb = [
                ref_gb.albedo[i * 3],
                ref_gb.albedo[i * 3 + 1],
                ref_gb.albedo[i * 3 + 2],
            ];
            let interior = [i - 1, i + 1, i - rw, i + rw].into_iter().all(|n| {
                ref_gb.alpha[n] >= 250
                    && ref_gb.object_id[n] == object_id
                    && ref_gb.material_id[n] == material_id
                    && (!require_flat_neighbors
                        || (0..3).all(|c| ref_gb.albedo[n * 3 + c].abs_diff(rgb[c]) <= 4))
            });
            if interior {
                let p = [
                    ref_gb.local_pos[i * 3],
                    ref_gb.local_pos[i * 3 + 1],
                    ref_gb.local_pos[i * 3 + 2],
                ];
                ref_samples.push((p, rgb));
            }
        }
    }
    assert!(
        !ref_samples.is_empty(),
        "{label}: no interior reference samples found"
    );

    let ow = other_gb.width as usize;
    let oh = other_gb.height as usize;
    let mut matched = 0_usize;
    let mut exact = 0_usize;
    let mut worst = 0_u8;
    let dist_sq_limit = max_dist * max_dist;
    for y in 1..oh.saturating_sub(1) {
        for x in 1..ow.saturating_sub(1) {
            let i = y * ow + x;
            if other_gb.alpha[i] < 250
                || other_gb.object_id[i] != object_id
                || other_gb.material_id[i] != material_id
            {
                continue;
            }
            let rgb = [
                other_gb.albedo[i * 3],
                other_gb.albedo[i * 3 + 1],
                other_gb.albedo[i * 3 + 2],
            ];
            let interior = [i - 1, i + 1, i - ow, i + ow].into_iter().all(|n| {
                other_gb.alpha[n] >= 250
                    && other_gb.object_id[n] == object_id
                    && other_gb.material_id[n] == material_id
                    && (!require_flat_neighbors
                        || (0..3).all(|c| other_gb.albedo[n * 3 + c].abs_diff(rgb[c]) <= 4))
            });
            if !interior {
                continue;
            }
            let p = [
                other_gb.local_pos[i * 3],
                other_gb.local_pos[i * 3 + 1],
                other_gb.local_pos[i * 3 + 2],
            ];
            let mut best_d2 = dist_sq_limit;
            let mut best_rgb = None;
            for &(rp, rrgb) in &ref_samples {
                let d2 = (p[0] - rp[0]).powi(2) + (p[1] - rp[1]).powi(2) + (p[2] - rp[2]).powi(2);
                if d2 < best_d2 {
                    best_d2 = d2;
                    best_rgb = Some(rrgb);
                }
            }
            if let Some(rrgb) = best_rgb {
                matched += 1;
                let diff = (0..3).map(|c| rgb[c].abs_diff(rrgb[c])).max().unwrap_or(0);
                worst = worst.max(diff);
                if diff <= max_channel_tol {
                    exact += 1;
                }
            }
        }
    }
    assert!(
        matched >= min_matches,
        "{label}: only {matched} matched local points (needed >= {min_matches})"
    );
    let ratio = exact as f64 / matched as f64;
    assert!(
        ratio >= 0.95,
        "{label}: only {exact}/{matched} ({:.1}%) matched within tol={max_channel_tol} (worst={worst})",
        ratio * 100.0
    );
}

#[test]
fn local_textures_stay_locked_across_translation_rotations_instances_and_propeller_animation() {
    let dir = scratch("invariance");
    write_aircraft_materials(&dir, None);

    let mask = ChannelMask::ALBEDO
        .union(ChannelMask::LOCAL_POS)
        .union(ChannelMask::WORLD_POS)
        .union(ChannelMask::OBJECT_ID)
        .union(ChannelMask::MATERIAL_ID)
        .union(ChannelMask::ALPHA);
    let opts = MaquetteOptions { supersample: 1 };

    let render_case = |place: &str| {
        let src = format!(
            "{}\nrender iso; scale 16; canvas (14, 14, 5); floor tarmac;\n{place}\n",
            aircraft_defs()
        );
        let scene = compile(&dir, &src);
        render_gbuffer(&scene, Style::Maquette, opts, mask)
            .expect("gbuffer")
            .0
    };

    let ref_gb = render_case("place plane at (5, 5, 0) rot 0;");
    let plane_id = scene_core::instance_object_id("plane", 0);
    let hull_mat = scene_core::stable_id("hull");
    let spar_mat = scene_core::stable_id("spar");
    let fabric_mat = scene_core::stable_id("fabric");

    // 1. Translation (non-integer shift) must keep identical albedo on PNG, wood and fabric.
    let shifted = render_case("place plane at (8.37, 6.63, 1.25) rot 0;");
    for (mat_id, flat, tol, name) in [
        (hull_mat, true, 4, "translate:hull_png"),
        (spar_mat, false, 14, "translate:spar_wood"),
        (fabric_mat, false, 18, "translate:wing_fabric"),
    ] {
        assert_albedo_matches_in_local_space(
            &ref_gb, &shifted, plane_id, mat_id, flat, 0.06, 25, tol, name,
        );
    }

    // 2. Rotations 35°, 90°, 180°, 270° must keep UV and unlit albedo locked in local space.
    for (label, place) in [
        ("rot35", "place plane at (6, 6, 0) turn 35;"),
        ("rot90", "place plane at (6, 6, 0) rot 90;"),
        ("rot180", "place plane at (6, 6, 0) rot 180;"),
        ("rot270", "place plane at (6, 6, 0) rot 270;"),
    ] {
        let rot_gb = render_case(place);
        assert_albedo_matches_in_local_space(
            &ref_gb,
            &rot_gb,
            plane_id,
            hull_mat,
            true,
            0.09,
            40,
            6,
            &format!("{label}:hull_png"),
        );
        assert_albedo_matches_in_local_space(
            &ref_gb,
            &rot_gb,
            plane_id,
            spar_mat,
            false,
            0.06,
            20,
            16,
            &format!("{label}:spar_wood"),
        );
        assert_albedo_matches_in_local_space(
            &ref_gb,
            &rot_gb,
            plane_id,
            fabric_mat,
            false,
            0.06,
            20,
            20,
            &format!("{label}:wing_fabric"),
        );
    }

    // 3. Two instances of the same model at different positions & rotations share exact local albedo.
    let two_inst = render_case(
        "place plane at (3.5, 4.0, 0) rot 0;\nplace plane at (9.5, 8.5, 0) rot 90 turn 35;",
    );
    let second_id = scene_core::instance_object_id("plane", 1);
    assert_ne!(plane_id, second_id);
    // Match second instance pixels against ref_gb (remapping object_id to plane_id for check).
    let mut second_as_first = two_inst.clone();
    for oid in &mut second_as_first.object_id {
        *oid = if *oid == second_id { plane_id } else { 0 };
    }
    assert_albedo_matches_in_local_space(
        &ref_gb,
        &second_as_first,
        plane_id,
        hull_mat,
        true,
        0.09,
        40,
        6,
        "two_instances:hull_png",
    );

    // 4. Floor stays world-locked: same world_pos on floor has same albedo regardless of plane pose.
    let floor_id = scene_core::stable_id("__floor__");
    let tarmac_mat = scene_core::stable_id("tarmac");
    let mut floor_checked = 0_usize;
    let mut floor_matched = 0_usize;
    for i in 0..ref_gb.pixel_count() {
        if ref_gb.alpha[i] >= 250
            && shifted.alpha[i] >= 250
            && ref_gb.object_id[i] == floor_id
            && shifted.object_id[i] == floor_id
            && ref_gb.material_id[i] == tarmac_mat
        {
            floor_checked += 1;
            if ref_gb.albedo[i * 3..i * 3 + 3] == shifted.albedo[i * 3..i * 3 + 3] {
                floor_matched += 1;
            }
        }
    }
    assert!(
        floor_checked > 500,
        "expected >500 shared floor pixels, got {floor_checked}"
    );
    assert_eq!(
        floor_matched, floor_checked,
        "floor texture must remain world-locked"
    );

    // 5. Animated spinning propeller keeps its local PNG texture locked while spinning.
    let anim_src = format!(
        "{}\nrender iso; scale 16; canvas (10, 10, 4);\n\
         animation spin (t) frames 5 duration 80;\n\
         place plane at (5, 5, 0);\n\
         place propeller at (5, 5, 2.0) turn t * 360;\n",
        aircraft_defs()
    );
    let anim_prog = parse(&anim_src).expect("parse anim");
    let prop_id = scene_core::instance_object_id("propeller", 0);
    let prop_mat = scene_core::stable_id("prop");
    let f0 = compile_scene_frame(&anim_prog, &dir, &dir, "spin", 0).expect("f0");
    let f1 = compile_scene_frame(&anim_prog, &dir, &dir, "spin", 1).expect("f1 (90 deg)");
    let f2 = compile_scene_frame(&anim_prog, &dir, &dir, "spin", 2).expect("f2 (180 deg)");
    let (gb0, _) = render_gbuffer(&f0, Style::Maquette, opts, mask).expect("gb0");
    let (gb1, _) = render_gbuffer(&f1, Style::Maquette, opts, mask).expect("gb1");
    let (gb2, _) = render_gbuffer(&f2, Style::Maquette, opts, mask).expect("gb2");
    assert_albedo_matches_in_local_space(
        &gb0,
        &gb1,
        prop_id,
        prop_mat,
        true,
        0.09,
        15,
        6,
        "prop:f0->f1",
    );
    assert_albedo_matches_in_local_space(
        &gb0,
        &gb2,
        prop_id,
        prop_mat,
        true,
        0.09,
        15,
        6,
        "prop:f0->f2",
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn image_texture_and_texels_per_block_work_across_all_four_iso_styles() {
    let dir_fine = scratch("styles-fine");
    let dir_coarse = scratch("styles-coarse");
    write_aircraft_materials(&dir_fine, None);
    write_aircraft_materials(&dir_coarse, Some(4.0));

    let scene_src = format!(
        "{}\nrender iso; scale 18; background #1b222c;\n\
         place plane at (0, 0, 0) rot 0;\n\
         place propeller at (2.3, 0, 1.0) turn 20;\n",
        aircraft_defs()
    );
    let fine = compile(&dir_fine, &scene_src);
    let coarse = compile(&dir_coarse, &scene_src);
    let opts = MaquetteOptions { supersample: 1 };

    // 1. Style::Pixel (unlit Albedo pass) must contain all four arrow colours
    // (teal hull, orange arrow, crimson stripe, white dot) and coarse must differ cleanly.
    let pixel_fine = render_pass(&fine, RenderPass::Albedo).expect("pixel fine");
    let pixel_coarse = render_pass(&coarse, RenderPass::Albedo).expect("pixel coarse");
    let has_rgb = |img: &Image, target: [u8; 3], tol: u8| {
        img.rgba.chunks_exact(4).any(|p| {
            p[3] > 200
                && p[0].abs_diff(target[0]) <= tol
                && p[1].abs_diff(target[1]) <= tol
                && p[2].abs_diff(target[2]) <= tol
        })
    };
    assert!(
        has_rgb(&pixel_fine, [0xe8, 0x68, 0x20], 4),
        "pixel missing orange arrow"
    );
    assert!(
        has_rgb(&pixel_fine, [0xc8, 0x28, 0x38], 4),
        "pixel missing crimson stripe"
    );
    assert!(
        has_rgb(&pixel_fine, [0xff, 0xff, 0xff], 4),
        "pixel missing white dot"
    );
    assert_ne!(
        pixel_fine.rgba, pixel_coarse.rgba,
        "texels_per_block=4 must coarsen pixel"
    );

    // 2. Maquette, PixelArt, and Loft must ALL render the PNG image (previously ignored!)
    // and visibly reflect texels_per_block=4 coarsening.
    let maq_fine = render_maquette(&fine, opts).expect("maq fine");
    let maq_coarse = render_maquette(&coarse, opts).expect("maq coarse");
    assert_ne!(
        maq_fine.rgba, maq_coarse.rgba,
        "maquette must sample image & coarsen"
    );
    // Check that orange pixels (R >> B) appear on maquette (proving arrow PNG was sampled!).
    let maq_orange = maq_fine
        .rgba
        .chunks_exact(4)
        .filter(|p| p[3] > 200 && p[0] > 140 && p[0] > p[2].saturating_add(70))
        .count();
    assert!(
        maq_orange > 40,
        "maquette must sample arrow PNG, got {maq_orange} orange px"
    );

    let pa_fine = render_pixel_art(&fine, opts, PixelPalette::default()).expect("pa fine");
    let pa_coarse = render_pixel_art(&coarse, opts, PixelPalette::default()).expect("pa coarse");
    assert_ne!(
        pa_fine.rgba, pa_coarse.rgba,
        "pixel-art must sample image & coarsen"
    );

    let loft_fine = render_loft(&fine, opts).expect("loft fine");
    let loft_coarse = render_loft(&coarse, opts).expect("loft coarse");
    assert_ne!(
        loft_fine.rgba, loft_coarse.rgba,
        "loft must sample image & coarsen"
    );

    let _ = fs::remove_dir_all(&dir_fine);
    let _ = fs::remove_dir_all(&dir_coarse);
}

#[test]
fn gbuffer_albedo_and_alpha_are_invariant_to_coordinate_channel_masks() {
    let dir = scratch("mask-invariance");
    // Exact 2x1 PNG: opaque red left, opaque blue right.
    let split = Image {
        width: 2,
        height: 1,
        rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
    };
    write_png(&split, &dir.join("split.png")).expect("write split.png");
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
    .expect("write hull.toml");
    fs::write(
        dir.join("legacy.toml"),
        "color = \"#ffffff\"\n\
         outline = \"#182026\"\n\
         [texture]\n\
         image = \"split.png\"\n\
         scale = 1.0\n",
    )
    .expect("write legacy.toml");

    let cases = [
        (
            "repro_x_0.01562501",
            "hull",
            "place tile at (0.01562501,0,0);",
        ),
        (
            "control_x_0.015625",
            "hull",
            "place tile at (0.015625,0,0);",
        ),
        ("rot_90", "hull", "place tile at (0.01562501, 0, 0) rot 90;"),
        (
            "rot_180_turn_35",
            "hull",
            "place tile at (0.01562501, 0.25, 0) rot 180 turn 35;",
        ),
        (
            "negative_coords",
            "hull",
            "place tile at (-3.01562501, -2.5, -1.0) rot 270;",
        ),
        (
            "legacy_world_default",
            "legacy",
            "place tile at (0.01562501, -1.01562501, 0);",
        ),
    ];

    let base_mask = ChannelMask::ALBEDO.union(ChannelMask::ALPHA);
    let variants = [
        ("LOCAL_POS", base_mask.union(ChannelMask::LOCAL_POS)),
        ("WORLD_POS", base_mask.union(ChannelMask::WORLD_POS)),
        (
            "LOCAL_POS|WORLD_POS",
            base_mask
                .union(ChannelMask::LOCAL_POS)
                .union(ChannelMask::WORLD_POS),
        ),
    ];
    let opts = MaquetteOptions { supersample: 1 };

    for (label, mat, placement) in cases {
        let src = format!(
            "version 1;\n\
             material {mat} = \"{mat}.toml\";\n\
             object tile (1, 1) {{ box at (0,0,0) size (1,1,1) material {mat}; }}\n\
             render iso; scale 16; {placement}\n"
        );
        let scene = compile(&dir, &src);
        let (base_gb, _) = render_gbuffer(&scene, Style::Maquette, opts, base_mask).expect("base");
        // Verify disabled coordinate channels are not allocated (memory saving preserved).
        assert!(
            base_gb.local_pos.is_empty(),
            "{label}: base local_pos must be empty"
        );
        assert!(
            base_gb.world_pos.is_empty(),
            "{label}: base world_pos must be empty"
        );

        for (vlabel, mask) in variants {
            let (gb, _) = render_gbuffer(&scene, Style::Maquette, opts, mask).expect(vlabel);
            assert_eq!(gb.width, base_gb.width, "{label}/{vlabel}: width mismatch");
            assert_eq!(
                gb.height, base_gb.height,
                "{label}/{vlabel}: height mismatch"
            );
            assert_eq!(
                gb.local_pos.is_empty(),
                !mask.contains(ChannelMask::LOCAL_POS),
                "{label}/{vlabel}: local_pos allocation mismatch"
            );
            assert_eq!(
                gb.world_pos.is_empty(),
                !mask.contains(ChannelMask::WORLD_POS),
                "{label}/{vlabel}: world_pos allocation mismatch"
            );

            let mut diff_px = 0_usize;
            for i in 0..base_gb.pixel_count() {
                if gb.alpha[i] != base_gb.alpha[i]
                    || gb.albedo[i * 3..i * 3 + 3] != base_gb.albedo[i * 3..i * 3 + 3]
                {
                    diff_px += 1;
                }
            }
            assert_eq!(
                diff_px, 0,
                "{label} ({}x{}): requesting {vlabel} changed {diff_px} albedo/alpha pixels",
                base_gb.width, base_gb.height
            );
        }
    }

    let _ = fs::remove_dir_all(&dir);
}
