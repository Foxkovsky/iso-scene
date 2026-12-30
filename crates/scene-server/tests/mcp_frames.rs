//! Regression tests for MCP frame/coordinate consistency, immutable snapshots,
//! namespace separation, pixel-pick compactness and duplicate object selection.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::too_many_lines
)]

use std::fs;
use std::path::{Path, PathBuf};

use scene_render::Image;
use scene_server::mcp::{McpOptions, serve, serve_with_options};
use scene_server::rpc::{self, Framing, Incoming};
use serde_json::{Value, json};

fn engine_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("engine root")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "iso-scene-mcp-frames-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("mkdir");
    for entry in fs::read_dir(src).expect("readdir") {
        let entry = entry.expect("entry");
        let path = entry.path();
        let target = dst.join(entry.file_name());
        if path.is_dir() {
            copy_dir_recursive(&path, &target);
        } else {
            fs::copy(&path, &target).expect("copy");
        }
    }
}

fn run_session(root: &Path, requests: &[Value]) -> Vec<Value> {
    let mut input = Vec::new();
    for req in requests {
        rpc::write(&mut input, Framing::Lines, req).expect("write");
    }
    let mut output = Vec::new();
    serve(&mut input.as_slice(), &mut output, root).expect("serve");
    let mut reader = output.as_slice();
    let mut replies = Vec::new();
    while let Incoming::Message(msg) = rpc::read(&mut reader, Framing::Lines).expect("read") {
        replies.push(msg);
    }
    replies
}

fn init_req(id: u64) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "mcp-frames-test", "version": "1"}
        }
    })
}

fn call(id: u64, tool: &str, arguments: &Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": {"name": tool, "arguments": arguments}
    })
}

fn reply_by_id(replies: &[Value], id: u64) -> &Value {
    replies
        .iter()
        .find(|r| r["id"] == id)
        .unwrap_or_else(|| panic!("missing reply {id}"))
}

fn reply_text(reply: &Value) -> &str {
    assert_ne!(
        reply["result"]["isError"], true,
        "unexpected tool error: {reply}"
    );
    reply["result"]["content"]
        .as_array()
        .expect("content")
        .iter()
        .find(|c| c["type"] == "text")
        .and_then(|c| c["text"].as_str())
        .expect("text content")
}

fn reply_json(reply: &Value) -> Value {
    serde_json::from_str(reply_text(reply)).expect("valid JSON text")
}

fn decode_base64(input: &str) -> Vec<u8> {
    const TABLE: [i8; 128] = {
        let mut t = [-1_i8; 128];
        let alpha = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut i = 0;
        while i < 64 {
            t[alpha[i] as usize] = i as i8;
            i += 1;
        }
        t
    };
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let bytes = input.as_bytes();
    let mut i = 0;
    while i + 3 < bytes.len() {
        let a = TABLE[bytes[i] as usize] as u32;
        let b = TABLE[bytes[i + 1] as usize] as u32;
        out.push(((a << 2) | (b >> 4)) as u8);
        if bytes[i + 2] != b'=' {
            let c = TABLE[bytes[i + 2] as usize] as u32;
            out.push((((b & 0xf) << 4) | (c >> 2)) as u8);
            if bytes[i + 3] != b'=' {
                let d = TABLE[bytes[i + 3] as usize] as u32;
                out.push((((c & 0x3) << 6) | d) as u8);
            }
        }
        i += 4;
    }
    out
}

fn reply_image(reply: &Value) -> Image {
    assert_ne!(
        reply["result"]["isError"], true,
        "unexpected tool error: {reply}"
    );
    let b64 = reply["result"]["content"]
        .as_array()
        .expect("content")
        .iter()
        .find(|c| c["type"] == "image")
        .and_then(|c| c["data"].as_str())
        .expect("image content");
    let png_bytes = decode_base64(b64);
    let tmp = std::env::temp_dir().join(format!(
        "iso-mcp-dec-{}-{}.png",
        std::process::id(),
        png_bytes.len()
    ));
    fs::write(&tmp, &png_bytes).expect("tmp png");
    let img = scene_render::read_png(&tmp).expect("decode png");
    let _ = fs::remove_file(&tmp);
    img
}

/// Assert every pixel of `zoomed` matches nearest-neighbor `scale`x magnification
/// of `crop = [cx, cy, cw, ch]` inside `source`.
fn assert_nearest_crop_matches(source: &Image, zoomed: &Image, crop: [u32; 4], scale: u32) {
    let [cx, cy, cw, ch] = crop;
    assert_eq!(zoomed.width, cw * scale, "zoomed width mismatch");
    assert_eq!(zoomed.height, ch * scale, "zoomed height mismatch");
    let mut non_empty = 0_usize;
    for zy in 0..zoomed.height {
        for zx in 0..zoomed.width {
            let expected = source.pixel(cx + zx / scale, cy + zy / scale);
            let actual = zoomed.pixel(zx, zy);
            assert_eq!(
                actual,
                expected,
                "zoom pixel mismatch at ({zx},{zy}) -> src ({},{})",
                cx + zx / scale,
                cy + zy / scale
            );
            if actual[3] > 0 {
                non_empty += 1;
            }
        }
    }
    assert!(non_empty > 0, "zoomed crop is completely transparent");
}

#[test]
#[allow(clippy::too_many_lines)]
fn studio_preview_inspect_zoom_and_compare_share_one_coordinate_system() {
    let root = engine_root();
    let scene = "examples/studio/studio.scene";

    let replies = run_session(
        &root,
        &[
            init_req(0),
            call(
                1,
                "preview",
                &json!({"path": scene, "mode": "draft", "rotate": 0, "label": "initial"}),
            ),
            call(
                2,
                "zoom",
                &json!({"label": "initial", "object": "cat", "scale": 2}),
            ),
            call(
                3,
                "zoom",
                &json!({"path": scene, "mode": "draft", "rotate": 0, "object": "cat", "scale": 2}),
            ),
            call(4, "inspect", &json!({"path": scene})),
            call(
                5,
                "preview",
                &json!({"path": scene, "mode": "draft", "rotate": 90}),
            ),
            call(
                6,
                "compare",
                &json!({"before": "initial", "after": scene, "mode": "draft", "rotate": 0}),
            ),
            call(
                7,
                "compare",
                &json!({"before": "initial", "after": format!("./{scene}"), "mode": "draft", "rotate": 0}),
            ),
            call(
                8,
                "zoom",
                &json!({"label": "initial", "object": "missing_cat", "scale": 2}),
            ),
            call(
                9,
                "preview",
                &json!({"path": scene, "mode": "final", "style": "pixel-art", "rotate": 0, "label": "art", "include_image": false}),
            ),
            call(10, "inspect", &json!({"label": "art", "object": "cat"})),
        ],
    );

    // 1. preview returns stable snapshot_id and PNG matching metadata
    let m1 = reply_json(reply_by_id(&replies, 1));
    assert_eq!(m1["path"], scene);
    let snap1 = m1["snapshot_id"]
        .as_str()
        .expect("preview must return snapshot_id");
    assert!(snap1.starts_with("snap-"), "{snap1}");
    let img1 = reply_image(reply_by_id(&replies, 1));
    assert_eq!(
        [img1.width, img1.height],
        [
            m1["width"].as_u64().unwrap() as u32,
            m1["height"].as_u64().unwrap() as u32
        ]
    );

    // 2 & 3. zoom by label and zoom by path crop identical cat region and exact PNG pixels
    let m2 = reply_json(reply_by_id(&replies, 2));
    let m3 = reply_json(reply_by_id(&replies, 3));
    assert_eq!(m2["crop"], m3["crop"], "label vs path zoom crop diverged");
    let img2 = reply_image(reply_by_id(&replies, 2));
    let img3 = reply_image(reply_by_id(&replies, 3));
    assert_eq!(img2.rgba, img3.rgba, "label vs path zoom PNG diverged");
    let crop_arr = m2["crop"].as_array().unwrap();
    let cat_crop = [
        crop_arr[0].as_u64().unwrap() as u32,
        crop_arr[1].as_u64().unwrap() as u32,
        crop_arr[2].as_u64().unwrap() as u32,
        crop_arr[3].as_u64().unwrap() as u32,
    ];
    assert_nearest_crop_matches(&img1, &img2, cat_crop, 2);

    // 4. inspect shares exact draft image_size and stays concise by default
    let r4_text = reply_text(reply_by_id(&replies, 4));
    let m4: Value = serde_json::from_str(r4_text).unwrap();
    assert_eq!(
        m4["image_size"],
        json!([img1.width, img1.height]),
        "inspect coordinates must match preview PNG"
    );
    assert!(
        r4_text.len() < 32_768,
        "default scene summary inspect should be concise, got {} bytes",
        r4_text.len()
    );

    // Find cat center & sprout instances from inspect summary, then test pixel pick (< 2 KiB!)
    // and duplicate sprout disambiguation in one session.
    let objects = m4["objects"].as_array().unwrap();
    let cat_obj = objects.iter().find(|o| o["name"] == "cat").expect("cat");
    let cat_bbox = cat_obj["screen_bbox"].as_array().unwrap();
    let cat_cx = cat_bbox[0].as_u64().unwrap() + cat_bbox[2].as_u64().unwrap() / 2;
    let cat_cy = cat_bbox[1].as_u64().unwrap() + cat_bbox[3].as_u64().unwrap() / 2;
    let sprouts: Vec<u64> = objects
        .iter()
        .filter(|o| o["name"] == "sprout" && o["visible_pixels"].as_u64().unwrap_or(0) > 0)
        .map(|o| o["object_id"].as_u64().unwrap())
        .collect();
    assert!(sprouts.len() >= 2, "expected multiple visible sprouts");

    // 6 & 7. compare fresh path at 0 deg gives 0 diffs with and without ./
    let m6 = reply_json(reply_by_id(&replies, 6));
    let m7 = reply_json(reply_by_id(&replies, 7));
    assert_eq!(m6["metrics"]["changed_pixels"], 0, "compare without ./");
    assert_eq!(m7["metrics"]["changed_pixels"], 0, "compare with ./");

    // 8. unknown object on snapshot is rejected
    assert_eq!(reply_by_id(&replies, 8)["result"]["isError"], true);

    // 9 & 10. include_image=false returns text only; final pixel-art inspect matches final dimensions
    assert_eq!(
        reply_by_id(&replies, 9)["result"]["content"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let m9 = reply_json(reply_by_id(&replies, 9));
    let m10 = reply_json(reply_by_id(&replies, 10));
    assert_eq!(
        m10["image_size"],
        json!([m9["width"], m9["height"]]),
        "final pixel-art inspect must match final preview size"
    );

    // Second session testing pixel pick (< 2 KiB), empty background pick,
    // duplicate sprout zoom by object_id, and snapshot-vs-snapshot rotation diff.
    let s2 = run_session(
        &root,
        &[
            init_req(0),
            call(
                1,
                "preview",
                &json!({"path": scene, "mode": "draft", "rotate": 0, "label": "rot0"}),
            ),
            call(
                2,
                "preview",
                &json!({"path": scene, "mode": "draft", "rotate": 90, "label": "rot90"}),
            ),
            call(
                3,
                "inspect",
                &json!({"snapshot_id": "snap-1", "x": cat_cx, "y": cat_cy}),
            ),
            call(
                4,
                "inspect",
                &json!({"snapshot_id": "snap-1", "x": 0, "y": 0}),
            ),
            call(
                5,
                "zoom",
                &json!({"snapshot_id": "snap-1", "object": "sprout", "scale": 2}),
            ),
            call(
                6,
                "zoom",
                &json!({"snapshot_id": "snap-1", "object_id": sprouts[0], "scale": 2}),
            ),
            call(
                7,
                "zoom",
                &json!({"snapshot_id": "snap-1", "object_id": sprouts[1], "scale": 2}),
            ),
            call(
                8,
                "compare",
                &json!({"before_snapshot": "snap-1", "after_snapshot": "snap-2", "include_image": false}),
            ),
        ],
    );

    let rot0_img = reply_image(reply_by_id(&s2, 1));
    let pick_text = reply_text(reply_by_id(&s2, 3));
    assert!(
        pick_text.len() <= 2048,
        "pixel pick on studio must be <= 2 KiB, got {} bytes",
        pick_text.len()
    );
    let pick_json: Value = serde_json::from_str(pick_text).unwrap();
    assert_eq!(pick_json["pick"]["hit"], true);
    assert_eq!(pick_json["pick"]["object_name"], "cat");
    assert_eq!(
        pick_json["pick"]["placement_source"]["file"],
        "examples/studio/studio.scene"
    );
    assert_eq!(pick_json["pick"]["placement_source"]["line"], 42);
    assert_eq!(
        pick_json["pick"]["definition_source"]["file"],
        "examples/studio/living.model"
    );
    assert!(pick_json["objects"].is_null());

    // Empty background pick
    let bg_json = reply_json(reply_by_id(&s2, 4));
    assert_eq!(bg_json["pick"]["hit"], false);

    // Duplicate sprout without object_id asks for disambiguation
    assert_eq!(reply_by_id(&s2, 5)["result"]["isError"], true);

    // Distinct sprout object_ids crop two distinct regions matching source PNG pixel-for-pixel
    let sp_a_meta = reply_json(reply_by_id(&s2, 6));
    let sp_b_meta = reply_json(reply_by_id(&s2, 7));
    assert_ne!(sp_a_meta["crop"], sp_b_meta["crop"]);
    let crop_of = |v: &Value| {
        let a = v["crop"].as_array().unwrap();
        [
            a[0].as_u64().unwrap() as u32,
            a[1].as_u64().unwrap() as u32,
            a[2].as_u64().unwrap() as u32,
            a[3].as_u64().unwrap() as u32,
        ]
    };
    assert_nearest_crop_matches(
        &rot0_img,
        &reply_image(reply_by_id(&s2, 6)),
        crop_of(&sp_a_meta),
        2,
    );
    assert_nearest_crop_matches(
        &rot0_img,
        &reply_image(reply_by_id(&s2, 7)),
        crop_of(&sp_b_meta),
        2,
    );

    // Snapshot 0 deg vs 90 deg shows non-zero difference and honors include_image=false
    assert_eq!(
        reply_by_id(&s2, 8)["result"]["content"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let cmp_rot = reply_json(reply_by_id(&s2, 8));
    assert!(cmp_rot["metrics"]["changed_pixels"].as_u64().unwrap() > 0);
}

#[test]
fn occluded_object_missing_object_and_label_file_conflict_are_distinguished() {
    let root = scratch("occluded-conflict");
    fs::write(
        root.join("room.scene"),
        "version 1;\n\
         object shell (4, 4) {\n\
             box at (0, 0, 0) size (4, 4, 4) material wood_oak;\n\
         }\n\
         object hidden_gem (1, 1) {\n\
             box at (0, 0, 0) size (1, 1, 1) material rusty_steel;\n\
         }\n\
         render iso;\n\
         scale 12;\n\
         place shell at (0, 0, 0);\n\
         place hidden_gem at (1, 1, 1);\n",
    )
    .expect("scene");

    let replies = run_session(
        &root,
        &[
            init_req(0),
            call(
                1,
                "preview",
                &json!({"path": "room.scene", "mode": "draft", "label": "room.scene"}),
            ),
            call(
                2,
                "zoom",
                &json!({"snapshot_id": "snap-1", "object": "hidden_gem", "scale": 2}),
            ),
            call(
                3,
                "zoom",
                &json!({"snapshot_id": "snap-1", "object": "no_such_obj", "scale": 2}),
            ),
            call(
                4,
                "compare",
                &json!({"before": "room.scene", "after": "room.scene", "mode": "draft"}),
            ),
            call(
                5,
                "compare",
                &json!({"before_label": "room.scene", "after_path": "room.scene", "mode": "draft", "include_image": false}),
            ),
            call(6, "inspect", &json!({"snapshot_id": "snap-999"})),
        ],
    );

    // 2: occluded object error explicitly mentions occlusion
    assert_eq!(reply_by_id(&replies, 2)["result"]["isError"], true);
    let occ_msg = reply_by_id(&replies, 2)["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(occ_msg.contains("occluded"), "{occ_msg}");

    // 3: missing object error does NOT say occluded
    assert_eq!(reply_by_id(&replies, 3)["result"]["isError"], true);
    let miss_msg = reply_by_id(&replies, 3)["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(!miss_msg.contains("occluded"), "{miss_msg}");
    assert!(
        miss_msg.contains("no_such_obj") || miss_msg.contains("not placed"),
        "{miss_msg}"
    );

    // 4: ambiguous label-vs-file collision in shorthand `before`/`after` is rejected clearly
    assert_eq!(reply_by_id(&replies, 4)["result"]["isError"], true);

    // 5: explicit before_label + after_path succeeds cleanly with 0 diff
    let c5 = reply_json(reply_by_id(&replies, 5));
    assert_eq!(c5["metrics"]["changed_pixels"], 0);

    // 6: unknown snapshot_id fails clearly
    assert_eq!(reply_by_id(&replies, 6)["result"]["isError"], true);

    let _ = fs::remove_dir_all(root);
}

struct ChanRead {
    rx: std::sync::mpsc::Receiver<String>,
    buf: Vec<u8>,
    pos: usize,
}

impl std::io::Read for ChanRead {
    fn read(&mut self, dst: &mut [u8]) -> std::io::Result<usize> {
        while self.pos >= self.buf.len() {
            match self.rx.recv() {
                Ok(line) => {
                    self.buf = line.into_bytes();
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = dst.len().min(self.buf.len() - self.pos);
        dst[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

struct ChanWrite {
    tx: std::sync::mpsc::Sender<String>,
    acc: Vec<u8>,
}

impl std::io::Write for ChanWrite {
    fn write(&mut self, src: &[u8]) -> std::io::Result<usize> {
        self.acc.extend_from_slice(src);
        while let Some(nl) = self.acc.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.acc.drain(..=nl).collect();
            let _ = self.tx.send(String::from_utf8_lossy(&line).into_owned());
        }
        Ok(src.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn studio_copy_move_cat_from_rug_to_lounge_preserves_old_snapshot() {
    let root = scratch("studio-cat-move");
    copy_dir_recursive(&engine_root().join("examples/studio"), &root);
    let scene_file = root.join("studio.scene");

    // Step 1: edit material & scene in the SAME live MCP session by running
    // a custom pipe? Even simpler: two-stage check with an in-memory pipe is
    // sequential on EOF, so use a real spawned `iso-scene mcp` subprocess for
    // mid-session file mutation!
    let orig_text = fs::read_to_string(&scene_file).expect("read studio");
    let before_line = "place cat at (7.5, 10.5, 0) rot 0;";
    let after_line = "place cat at (3.50, 10.25, 1.73) rot 90;";
    assert!(orig_text.contains(before_line));

    // Verify with a persistent spawned server via pipe? No — in unit tests we
    // can drive a BufReader/Write pair over an mpsc-backed reader, OR spawn
    // `CARGO_BIN_EXE`? `scene-server` doesn't own the bin, so an in-process
    // thread + `std::io::pipe` / channel gives true live mid-session disk edits!
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let (out_tx, out_rx) = std::sync::mpsc::channel::<String>();
    let root_clone = root.clone();

    let handle = std::thread::spawn(move || {
        let mut reader = std::io::BufReader::new(ChanRead {
            rx,
            buf: Vec::new(),
            pos: 0,
        });
        let mut writer = ChanWrite {
            tx: out_tx,
            acc: Vec::new(),
        };
        serve(&mut reader, &mut writer, &root_clone).expect("serve");
    });

    let send = |msg: Value| -> Value {
        tx.send(format!("{msg}\n")).expect("send");
        let line = out_rx.recv().expect("recv");
        serde_json::from_str(&line).expect("json reply")
    };

    let _ = send(init_req(0));
    let r_before = send(call(
        1,
        "preview",
        &json!({"path": "studio.scene", "mode": "draft", "rotate": 0, "label": "before"}),
    ));
    let m_before = reply_json(&r_before);
    let snap_before = m_before["snapshot_id"].as_str().unwrap().to_owned();
    let img_before = reply_image(&r_before);

    // Mutate BOTH studio.scene (move cat to lounge chair) AND a material file on disk!
    let updated = orig_text.replace(before_line, after_line);
    fs::write(&scene_file, &updated).expect("write updated studio");
    let boards = root.join("materials/boards.toml");
    if boards.is_file() {
        let mat_txt = fs::read_to_string(&boards).unwrap();
        fs::write(&boards, mat_txt.replace("#DA9464", "#446688")).expect("edit boards.toml");
    }

    // Old snapshot MUST still inspect & zoom with the cat on the rug (at 7.5, 10.5, 0)!
    let r_insp_old = send(call(
        2,
        "inspect",
        &json!({"snapshot_id": snap_before, "object": "cat"}),
    ));
    let old_cat = &reply_json(&r_insp_old)["objects"][0];
    assert_eq!(old_cat["at"], json!([7.5, 10.5, 0.0]));
    assert_eq!(old_cat["rotation"], 0);

    let r_zoom_old = send(call(
        3,
        "zoom",
        &json!({"snapshot_id": snap_before, "object": "cat", "scale": 2}),
    ));
    let m_zoom_old = reply_json(&r_zoom_old);
    let old_crop_a = m_zoom_old["crop"].as_array().unwrap();
    let old_crop = [
        old_crop_a[0].as_u64().unwrap() as u32,
        old_crop_a[1].as_u64().unwrap() as u32,
        old_crop_a[2].as_u64().unwrap() as u32,
        old_crop_a[3].as_u64().unwrap() as u32,
    ];
    assert_nearest_crop_matches(&img_before, &reply_image(&r_zoom_old), old_crop, 2);

    // Fresh preview sees cat moved to lounge chair at (3.5, 10.25, 1.73) rot 90!
    let r_after = send(call(
        4,
        "preview",
        &json!({"path": "studio.scene", "mode": "draft", "rotate": 0, "label": "after"}),
    ));
    let snap_after = reply_json(&r_after)["snapshot_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let img_after = reply_image(&r_after);

    let r_insp_new = send(call(
        5,
        "inspect",
        &json!({"snapshot_id": snap_after, "object": "cat"}),
    ));
    let new_cat = &reply_json(&r_insp_new)["objects"][0];
    assert_eq!(new_cat["at"], json!([3.5, 10.25, 1.73]));
    assert_eq!(new_cat["rotation"], 90);
    assert_ne!(old_cat["screen_bbox"], new_cat["screen_bbox"]);

    let r_zoom_new = send(call(
        6,
        "zoom",
        &json!({"snapshot_id": snap_after, "object": "cat", "scale": 2}),
    ));
    let m_zoom_new = reply_json(&r_zoom_new);
    let new_crop_a = m_zoom_new["crop"].as_array().unwrap();
    let new_crop = [
        new_crop_a[0].as_u64().unwrap() as u32,
        new_crop_a[1].as_u64().unwrap() as u32,
        new_crop_a[2].as_u64().unwrap() as u32,
        new_crop_a[3].as_u64().unwrap() as u32,
    ];
    assert_nearest_crop_matches(&img_after, &reply_image(&r_zoom_new), new_crop, 2);

    // Compare old snapshot vs new snapshot shows real diff; old snapshot vs itself shows 0 diff.
    let r_cmp = send(call(
        7,
        "compare",
        &json!({"before_snapshot": snap_before, "after_snapshot": snap_after}),
    ));
    let m_cmp = reply_json(&r_cmp);
    assert!(m_cmp["metrics"]["changed_pixels"].as_u64().unwrap() > 100);

    let r_cmp_self = send(call(
        8,
        "compare",
        &json!({"before_snapshot": snap_before, "after_label": "before", "include_image": false}),
    ));
    assert_eq!(reply_json(&r_cmp_self)["metrics"]["changed_pixels"], 0);

    drop(tx);
    handle.join().expect("server exited cleanly");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn session_eviction_enforces_byte_budget_and_reports_expired_snapshots() {
    let root = scratch("eviction");
    fs::write(
        root.join("box.scene"),
        "version 1;\n\
         object cube (2, 2) { box at (0, 0, 0) size (2, 2, 2) material wood_oak; }\n\
         render iso; scale 16; place cube at (0, 0, 0);\n",
    )
    .expect("scene");

    // First measure one snapshot's byte footprint.
    let probe = run_session(
        &root,
        &[
            init_req(0),
            call(
                1,
                "preview",
                &json!({"path": "box.scene", "mode": "draft", "label": "one", "include_image": false}),
            ),
        ],
    );
    let one_bytes = reply_json(reply_by_id(&probe, 1))["session_bytes"]
        .as_u64()
        .expect("session_bytes") as usize;
    assert!(one_bytes > 0);

    // Budget allows 2 snapshots, so a 3rd snapshot must evict snap-1 ("first").
    let budget = one_bytes * 2 + one_bytes / 2;
    let requests = [
        init_req(0),
        call(
            1,
            "preview",
            &json!({"path": "box.scene", "mode": "draft", "rotate": 0, "label": "first", "include_image": false}),
        ),
        call(
            2,
            "preview",
            &json!({"path": "box.scene", "mode": "draft", "rotate": 90, "label": "second", "include_image": false}),
        ),
        call(
            3,
            "preview",
            &json!({"path": "box.scene", "mode": "draft", "rotate": 180, "label": "third", "include_image": false}),
        ),
        call(4, "inspect", &json!({"snapshot_id": "snap-1"})),
        call(5, "inspect", &json!({"label": "first"})),
        call(6, "inspect", &json!({"snapshot_id": "snap-999"})),
        call(7, "inspect", &json!({"snapshot_id": "snap-3"})),
    ];

    let mut input = Vec::new();
    for req in &requests {
        rpc::write(&mut input, Framing::Lines, req).expect("write");
    }
    let mut output = Vec::new();
    serve_with_options(
        &mut input.as_slice(),
        &mut output,
        &root,
        McpOptions {
            max_session_bytes: budget,
            ..McpOptions::default()
        },
    )
    .expect("serve");
    let mut reader = output.as_slice();
    let mut replies = Vec::new();
    while let Incoming::Message(msg) = rpc::read(&mut reader, Framing::Lines).expect("read") {
        replies.push(msg);
    }

    let m3 = reply_json(reply_by_id(&replies, 3));
    assert!(
        (m3["session_bytes"].as_u64().unwrap() as usize) <= budget,
        "session_bytes exceeded budget"
    );

    // 4: evicted snapshot_id mentions eviction clearly
    assert_eq!(reply_by_id(&replies, 4)["result"]["isError"], true);
    let evicted_msg = reply_by_id(&replies, 4)["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(evicted_msg.contains("evicted"), "{evicted_msg}");

    // 5: label bound to evicted snapshot also mentions eviction
    assert_eq!(reply_by_id(&replies, 5)["result"]["isError"], true);
    let lbl_msg = reply_by_id(&replies, 5)["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(lbl_msg.contains("evicted"), "{lbl_msg}");

    // 6: unknown snapshot_id says unknown, NOT evicted
    assert_eq!(reply_by_id(&replies, 6)["result"]["isError"], true);
    let unk_msg = reply_by_id(&replies, 6)["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(unk_msg.contains("unknown snapshot_id"), "{unk_msg}");

    // 7: newest snapshot still inspects cleanly
    let m7 = reply_json(reply_by_id(&replies, 7));
    assert_eq!(m7["snapshot_id"], "snap-3");
    assert_eq!(m7["rotate"], 180);

    let _ = fs::remove_dir_all(root);
}
