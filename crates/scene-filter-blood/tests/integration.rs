//! End-to-end integration tests for `scene-filter-blood`.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use scene_filter_blood::{
    BloodFilterChain, FilterLimits, FilterSpec, TrustMode, blood_available, compile_filter,
};
use scene_render::gbuffer::{ChannelMask, Gbuffer, GbufferFilter};

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "iso-scene-blood-{label}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

const IDENTITY_FILTER: &str = r#"namespace test_id

pub fn manifest() -> iso_filter.Manifest {
    iso_filter.Manifest {
        api_version: iso_filter.API_VERSION,
        channels: iso_filter.CH_LIT | iso_filter.CH_ALPHA | iso_filter.CH_LOCAL_POS,
    }
}

pub fn apply(frame: iso_filter.Frame, params: iso_filter.Params, mut out: Vec<u8>) {
    let boost = params.get_f32("boost", 0.0f32)
    let seed = params.get_u64("seed", 7u64).to_u32()
    let count = frame.pixel_count()
    for i in 0u64..count {
        let a = frame.alpha_at(i)
        if a == 0u8 { continue }
        let lit = frame.lit_at(i)
        let loc = frame.local_at(i)
        let n = iso_filter.noise3d(loc.x * 2.0f32, loc.y * 2.0f32, loc.z * 2.0f32, seed)
        let c = iso_filter.rgb(lit.r + boost * n, lit.g, lit.b)
        iso_filter.put_rgba(mut out, i, c, a)
    }
}
"#;

#[test]
fn untrusted_mode_refuses_to_run_filters() {
    let dir = temp_dir("untrusted");
    let filter_path = dir.join("id.blood");
    fs::write(&filter_path, IDENTITY_FILTER).unwrap();
    let spec = FilterSpec {
        path: filter_path,
        params: Vec::new(),
    };
    let limits = FilterLimits {
        cache_dir: Some(dir.join("cache")),
        ..FilterLimits::default()
    };
    let err = BloodFilterChain::compile(&[spec], TrustMode::Untrusted, &limits)
        .err()
        .expect("untrusted mode must refuse");
    assert!(err.contains("trusted mode"), "{err}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn compile_cache_reuse_invalidation_and_multi_frame_execution() {
    if !blood_available() {
        return;
    }
    let dir = temp_dir("cache");
    let cache = dir.join("cache");
    let filter_path = dir.join("id.blood");
    fs::write(&filter_path, IDENTITY_FILTER).unwrap();

    // Cold compile.
    let first = compile_filter(&filter_path, Some(&cache), Duration::from_secs(60))
        .expect("cold compile succeeds");
    assert!(!first.cache_hit);
    assert!(first.binary_path.is_file());

    // Warm cache hit.
    let second = compile_filter(&filter_path, Some(&cache), Duration::from_secs(60))
        .expect("warm compile succeeds");
    assert!(second.cache_hit);
    assert_eq!(first.cache_key, second.cache_key);

    // Run multiple frames through one persistent worker chain.
    let spec = FilterSpec {
        path: filter_path.clone(),
        params: vec![
            ("boost".to_owned(), "0.25".to_owned()),
            ("seed".to_owned(), "42".to_owned()),
        ],
    };
    let limits = FilterLimits {
        cache_dir: Some(cache.clone()),
        ..FilterLimits::default()
    };
    let chain =
        BloodFilterChain::compile(&[spec], TrustMode::Trusted, &limits).expect("chain initializes");
    assert_eq!(
        chain.required_channels(),
        ChannelMask::LIT
            .union(ChannelMask::ALPHA)
            .union(ChannelMask::LOCAL_POS)
    );

    let mut gb = Gbuffer::allocate(
        4,
        4,
        chain.required_channels(),
        8.0,
        [0.0, 0.0, 1.0],
        [0; 4],
    );
    gb.alpha[0] = 255;
    gb.lit[0..3].copy_from_slice(&[100, 120, 140]);
    gb.local_pos[0..3].copy_from_slice(&[1.25, 2.5, 0.75]);
    gb.alpha[5] = 128;
    gb.lit[15..18].copy_from_slice(&[80, 90, 100]);
    gb.local_pos[15..18].copy_from_slice(&[0.5, 0.5, 0.5]);

    let img1 = chain.apply(&gb).expect("frame 1 runs");
    let img2 = chain.apply(&gb).expect("frame 2 runs");
    assert_eq!(img1.rgba, img2.rgba, "same input must be deterministic");
    assert_eq!(img1.pixel(0, 0)[3], 255);
    assert!(img1.pixel(0, 0)[0] >= 100);
    assert_eq!(img1.pixel(1, 1)[3], 128, "partial alpha preserved");
    assert_eq!(img1.pixel(3, 3)[3], 0, "transparent background preserved");

    let stats = chain.stats();
    assert_eq!(stats[0].frames_run, 2);

    // Modifying source invalidates cache key.
    fs::write(&filter_path, format!("{IDENTITY_FILTER}\n// modified\n")).unwrap();
    let third = compile_filter(&filter_path, Some(&cache), Duration::from_secs(60))
        .expect("recompiles on change");
    assert!(!third.cache_hit);
    assert_ne!(first.cache_key, third.cache_key);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn compile_error_and_sandbox_violation_return_clean_errors() {
    if !blood_available() {
        return;
    }
    let dir = temp_dir("errors");
    let cache = dir.join("cache");

    // Syntax/type error.
    let bad = dir.join("broken.blood");
    fs::write(&bad, "namespace broken\npub fn apply() { undefined_var }\n").unwrap();
    let err = compile_filter(&bad, Some(&cache), Duration::from_secs(60))
        .expect_err("broken filter must fail");
    assert!(err.contains("failed to compile"), "{err}");

    // Sandbox escape attempt (filesystem access forbidden by `caps: []`).
    let evil = dir.join("evil.blood");
    fs::write(
        &evil,
        r#"namespace evil
pub fn manifest() -> iso_filter.Manifest {
    iso_filter.Manifest { api_version: 1u32, channels: iso_filter.CH_ALPHA }
}
pub fn apply(frame: iso_filter.Frame, _params: iso_filter.Params, mut _out: Vec<u8>) {
    provide { std.sys.Host } {
        let _ = std.sys.Fs.exists("/etc/passwd")
    }
    let _ = frame.width
}
"#,
    )
    .unwrap();
    let err = compile_filter(&evil, Some(&cache), Duration::from_secs(60))
        .expect_err("sandbox escape must be rejected by Blood compiler");
    assert!(err.contains("failed to compile"), "{err}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn runtime_trap_and_timeout_do_not_crash_engine() {
    if !blood_available() {
        return;
    }
    let dir = temp_dir("faults");
    let cache = dir.join("cache");

    // Runtime divide-by-zero trap.
    let trap_path = dir.join("trap.blood");
    fs::write(
        &trap_path,
        r"namespace trap_test
pub fn manifest() -> iso_filter.Manifest {
    iso_filter.Manifest { api_version: 1u32, channels: iso_filter.CH_ALPHA }
}
pub fn apply(frame: iso_filter.Frame, _params: iso_filter.Params, mut out: Vec<u8>) {
    let z: u64 = frame.width - frame.width
    let boom = 1u64 / z
    out[0u64] = boom.to_u8()
}
",
    )
    .unwrap();
    let limits = FilterLimits {
        cache_dir: Some(cache.clone()),
        frame_timeout: Duration::from_secs(5),
        ..FilterLimits::default()
    };
    let chain = BloodFilterChain::compile(
        &[FilterSpec {
            path: trap_path,
            params: Vec::new(),
        }],
        TrustMode::Trusted,
        &limits,
    )
    .expect("compiles");
    let gb = Gbuffer::allocate(2, 2, ChannelMask::ALPHA, 8.0, [0.0, 0.0, 1.0], [0; 4]);
    let err = chain.apply(&gb).expect_err("trap must return error");
    assert!(
        err.contains("trapped") || err.contains("failed") || err.contains("division"),
        "{err}"
    );

    // Infinite loop timeout.
    let hang_path = dir.join("hang.blood");
    fs::write(
        &hang_path,
        r"namespace hang_test
pub fn manifest() -> iso_filter.Manifest {
    iso_filter.Manifest { api_version: 1u32, channels: iso_filter.CH_ALPHA }
}
pub fn apply(_frame: iso_filter.Frame, _params: iso_filter.Params, mut _out: Vec<u8>) {
    let x: u64 = 0u64
    while true {
        x = x.wrapping_add(1u64)
    }
}
",
    )
    .unwrap();
    let short_limits = FilterLimits {
        cache_dir: Some(cache),
        frame_timeout: Duration::from_millis(250),
        ..FilterLimits::default()
    };
    let chain = BloodFilterChain::compile(
        &[FilterSpec {
            path: hang_path,
            params: Vec::new(),
        }],
        TrustMode::Trusted,
        &short_limits,
    )
    .expect("compiles");
    let err = chain.apply(&gb).expect_err("infinite loop must time out");
    assert!(err.contains("timed out"), "{err}");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn bundled_filters_compile_and_chain_cleanly() {
    if !blood_available() {
        return;
    }
    let dir = temp_dir("bundled");
    let cache = dir.join("cache");
    let filters_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../filters");
    let specs = vec![
        FilterSpec {
            path: filters_dir.join("patina.blood"),
            params: vec![
                ("rust".to_owned(), "0.4".to_owned()),
                ("wear".to_owned(), "0.6".to_owned()),
                ("seed".to_owned(), "42".to_owned()),
                ("outline".to_owned(), "0".to_owned()),
            ],
        },
        FilterSpec {
            path: filters_dir.join("outline.blood"),
            params: vec![("width".to_owned(), "1".to_owned())],
        },
        FilterSpec {
            path: filters_dir.join("palette.blood"),
            params: vec![("colors".to_owned(), "64".to_owned())],
        },
    ];
    let limits = FilterLimits {
        cache_dir: Some(cache),
        ..FilterLimits::default()
    };
    let chain = BloodFilterChain::compile(&specs, TrustMode::Trusted, &limits)
        .expect("bundled filters compile and pass handshake");

    let mut gb = Gbuffer::allocate(
        8,
        8,
        chain.required_channels().union(ChannelMask::ALPHA),
        8.0,
        [0.4, 0.4, 0.8],
        [0; 4],
    );
    gb.materials.push(scene_render::MaterialMeta {
        id: 101,
        base_rgb: [220, 160, 70],
        outline_rgb: [33, 30, 35],
        roughness: 0.7,
        metallic: 0.1,
        specular: 0.2,
        outline_width: 1.0,
        flags: 0,
    });
    for y in 2_u16..6 {
        for x in 2_u16..6 {
            let i = usize::from(y) * 8 + usize::from(x);
            gb.alpha[i] = 255;
            gb.albedo[i * 3..i * 3 + 3].copy_from_slice(&[220, 160, 70]);
            gb.lit[i * 3..i * 3 + 3].copy_from_slice(&[190, 140, 65]);
            gb.normal[i * 3..i * 3 + 3].copy_from_slice(&[0.0, 0.0, 1.0]);
            gb.depth[i] = 5.0;
            gb.local_pos[i * 3..i * 3 + 3].copy_from_slice(&[
                f32::from(x) * 0.25,
                f32::from(y) * 0.25,
                1.0,
            ]);
            gb.material_id[i] = 101;
            gb.material_slot[i] = 1;
            gb.object_id[i] = 55;
            gb.shade[i] = 0.85;
            gb.ao[i] = 0.9;
        }
    }

    let out = chain.apply(&gb).expect("chained filters run");
    assert_eq!(out.width, 8);
    assert_eq!(out.height, 8);
    // Exterior silhouette pixel (2, 1) must receive the 1 px outline.
    assert_eq!(out.pixel(2, 1)[3], 255);
    // Distant corner (0, 0) must stay transparent.
    assert_eq!(out.pixel(0, 0)[3], 0);
    // Interior pixel must be opaque.
    assert_eq!(out.pixel(3, 3)[3], 255);

    let _ = fs::remove_dir_all(&dir);
}
