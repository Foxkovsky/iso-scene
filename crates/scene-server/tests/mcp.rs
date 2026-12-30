//! A whole MCP session against the server, over in-memory streams.

use std::fs;
use std::path::{Path, PathBuf};

use scene_server::mcp::serve;
use scene_server::rpc::{self, Framing, Incoming};
use serde_json::{Value, json};

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("iso-scene-mcp-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("scratch");
    dir
}

fn session(root: &Path, requests: &[Value]) -> Vec<Value> {
    let mut input = Vec::new();
    for request in requests {
        rpc::write(&mut input, Framing::Lines, request).expect("write");
    }
    let mut output = Vec::new();
    serve(&mut input.as_slice(), &mut output, root).expect("serve");
    let mut reader = output.as_slice();
    let mut replies = Vec::new();
    while let Incoming::Message(message) = rpc::read(&mut reader, Framing::Lines).expect("read") {
        replies.push(message);
    }
    replies
}

fn call(id: u64, tool: &str, arguments: &Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": tool, "arguments": arguments}})
}

fn text(reply: &Value) -> &str {
    reply["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
}

const ROOM: &str = "version 1;
object b (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; }
render iso;
scale 8;
animation slide (s) frames 3 duration 40;
place b at (s * 2, 0, 0);
";

#[test]
#[allow(clippy::too_many_lines)]
fn an_agent_checks_renders_exports_and_reads_the_spec() {
    let root = scratch("session");
    fs::write(root.join("room.scene"), ROOM).expect("scene");
    fs::write(
        root.join("broken.scene"),
        "version 1;\nrender iso; scale 8;\nplace nothing at (0, 0, 0);\n",
    )
    .expect("scene");
    let replies = session(
        &root,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            call(3, "check", &json!({"path": "room.scene"})),
            call(4, "check", &json!({"path": "broken.scene"})),
            call(5, "render", &json!({"path": "room.scene"})),
            call(
                6,
                "export",
                &json!({"path": "room.scene", "format": "animate", "out": "out/anim"}),
            ),
            call(
                7,
                "export",
                &json!({"path": "room.scene", "format": "tiled"}),
            ),
            call(
                8,
                "export",
                &json!({"path": "room.scene", "format": "voxel"}),
            ),
            call(9, "help", &json!({"topic": "shapes"})),
            call(10, "limits", &json!({})),
            call(11, "render", &json!({"path": "../outside.scene"})),
            call(
                12,
                "render",
                &json!({"path": "room.scene", "out": "/tmp/elsewhere.png"}),
            ),
            call(13, "nope", &json!({})),
            json!({"jsonrpc": "2.0", "id": 14, "method": "ping"}),
        ],
    );
    let reply = |id: u64| {
        replies
            .iter()
            .find(|reply| reply["id"] == id)
            .unwrap_or_else(|| panic!("no reply {id}"))
    };
    assert_eq!(reply(1)["result"]["protocolVersion"], "2025-03-26");
    let tools: Vec<&str> = reply(2)["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(
        tools,
        [
            "check",
            "render",
            "export",
            "sprites",
            "import",
            "help",
            "limits",
            "preview",
            "inspect",
            "multiview",
            "zoom",
            "compare",
            "guide",
            "capabilities",
            "materials",
        ]
    );
    assert!(
        text(reply(3)).starts_with("ok: 1 instances"),
        "{}",
        text(reply(3))
    );
    assert!(text(reply(3)).contains("slide (3 frames)"));
    assert_eq!(reply(4)["result"]["isError"], true);
    assert!(
        text(reply(4)).starts_with("broken.scene:3:1: error[E0301]"),
        "{}",
        text(reply(4))
    );
    // The render comes back as a PNG image the agent can look at.
    let image = &reply(5)["result"]["content"][1];
    assert_eq!(image["type"], "image");
    assert!(
        image["data"]
            .as_str()
            .expect("data")
            .starts_with("iVBORw0KGgo")
    );
    assert!(root.join("out/room.png").exists());
    assert!(
        root.join("out/anim/slide/slide.png").exists(),
        "{}",
        text(reply(6))
    );
    assert!(
        root.join("out/room/scene.tmj").exists(),
        "{}",
        text(reply(7))
    );
    assert!(root.join("out/room.vox").exists(), "{}", text(reply(8)));
    assert!(text(reply(9)).contains("`slantbox`"));
    assert!(text(reply(10)).contains("E0602"));
    // Paths outside the project are refused, for reading and writing.
    for id in [11, 12] {
        assert_eq!(reply(id)["result"]["isError"], true, "{}", text(reply(id)));
        assert!(text(reply(id)).contains("inside the project root"));
    }
    assert_eq!(reply(13)["error"]["code"], rpc::INVALID_PARAMS);
    assert_eq!(reply(14)["result"], json!({}));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn an_agent_rotates_and_writes_a_tile_layer_map() {
    let root = scratch("options");
    fs::write(root.join("room.scene"), ROOM).expect("scene");
    let replies = session(
        &root,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}}}),
            call(2, "render", &json!({"path": "room.scene", "rotate": 90})),
            call(
                3,
                "export",
                &json!({"path": "room.scene", "format": "tiled", "tile_layer": true}),
            ),
            call(4, "render", &json!({"path": "room.scene", "rotate": 45})),
        ],
    );
    let image = replies[1]["result"]["content"].as_array().expect("content");
    assert_eq!(image.len(), 2, "summary and PNG");
    assert!(text(&replies[2]).contains("wrote"), "{}", text(&replies[2]));
    let map: Value =
        serde_json::from_str(&fs::read_to_string(root.join("out/room/scene.tmj")).expect("map"))
            .expect("map json");
    let objects = map["layers"]
        .as_array()
        .expect("layers")
        .iter()
        .find(|layer| layer["name"] == "objects")
        .expect("objects layer");
    assert_eq!(objects["type"], "tilelayer");
    assert_eq!(replies[3]["result"]["isError"], true);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn an_agent_packs_a_sprite_sheet() {
    let root = scratch("sprites");
    fs::write(root.join("room.scene"), ROOM).expect("scene");
    let replies = session(
        &root,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}}}),
            call(
                2,
                "sprites",
                &json!({"path": "room.scene", "views": 4, "atlas": true}),
            ),
            call(3, "sprites", &json!({"path": "room.scene", "views": 7})),
        ],
    );
    assert!(text(&replies[1]).contains("wrote"), "{}", text(&replies[1]));
    assert!(root.join("out/sprites/room/room.png").is_file());
    assert!(root.join("out/sprites/room/room.json").is_file());
    assert!(root.join("out/sprites/room/room.atlas.json").is_file());
    assert_eq!(replies[2]["result"]["isError"], true);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn an_agent_round_trips_a_map_back_into_a_scene() {
    let root = scratch("import");
    fs::create_dir_all(root.join("models")).expect("models");
    fs::write(
        root.join("models/thing.model"),
        "version 1;\nobject thing (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; }\n",
    )
    .expect("model");
    fs::write(
        root.join("room.scene"),
        "version 1;\ninclude \"models/thing.model\";\nrender iso;\nscale 8;\nplace thing at (1, 1, 0);\n",
    )
    .expect("scene");
    fs::write(
        root.join("room.walls"),
        "version 1;\nheight 1;\nlayout {\n\"##\"\n\"##\"\n}\n",
    )
    .expect("walls");
    let replies = session(
        &root,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}}}),
            call(
                2,
                "export",
                &json!({"path": "room.scene", "format": "tiled", "walls": "room.walls"}),
            ),
            call(
                3,
                "import",
                &json!({"path": "out/room/scene.tmj", "models": "models", "out": "back", "name": "back"}),
            ),
        ],
    );
    assert!(text(&replies[1]).contains("wrote"), "{}", text(&replies[1]));
    assert!(text(&replies[2]).contains("wrote"), "{}", text(&replies[2]));
    assert!(
        text(&replies[2]).contains("restored walls"),
        "{}",
        text(&replies[2])
    );
    assert!(root.join("back/back.scene").is_file());
    assert!(root.join("back/back.walls").is_file());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn an_agent_renders_several_sides_in_one_call() {
    let root = scratch("rotations");
    fs::write(root.join("room.scene"), ROOM).expect("scene");
    let replies = session(
        &root,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}}}),
            call(
                2,
                "render",
                &json!({"path": "room.scene", "rotations": [0, 90], "out": "rots"}),
            ),
            call(
                3,
                "render",
                &json!({"path": "room.scene", "rotate": 90, "rotations": [0, 90]}),
            ),
            call(
                4,
                "render",
                &json!({"path": "room.scene", "rotations": [0, 0]}),
            ),
        ],
    );
    let content = replies[1]["result"]["content"].as_array().expect("content");
    let images = content
        .iter()
        .filter(|item| item["type"] == "image")
        .count();
    let texts = content.iter().filter(|item| item["type"] == "text").count();
    assert_eq!((images, texts), (2, 2), "{content:?}");
    assert!(root.join("rots/room-0.png").is_file());
    assert!(root.join("rots/room-90.png").is_file());
    assert_eq!(replies[2]["result"]["isError"], true);
    assert_eq!(replies[3]["result"]["isError"], true);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn mcp_blood_filters_require_explicit_trust_mode() {
    let root = scratch("blood-trust");
    fs::write(root.join("room.scene"), ROOM).expect("scene");
    let patina_src = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../filters/patina.blood"),
    )
    .expect("read patina.blood");
    fs::write(root.join("patina.blood"), patina_src).expect("write patina.blood");

    let reqs = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}}}),
        call(
            2,
            "render",
            &json!({
                "path": "room.scene",
                "style": "pixel-art",
                "filters": [{"path": "patina.blood", "params": {"seed": 7}}]
            }),
        ),
    ];

    // Default untrusted MCP refuses Blood filter execution.
    let untrusted = session(&root, &reqs);
    assert_eq!(untrusted[1]["result"]["isError"], true);
    assert!(
        text(&untrusted[1]).contains("untrusted MCP mode"),
        "{}",
        text(&untrusted[1])
    );

    // Explicit trusted mode executes the filter cleanly if Blood is installed.
    if scene_filter_blood::find_blood().is_ok() {
        let mut input = Vec::new();
        for r in &reqs {
            rpc::write(&mut input, Framing::Lines, r).expect("write");
        }
        let mut output = Vec::new();
        scene_server::mcp::serve_with_trust(
            &mut input.as_slice(),
            &mut output,
            &root,
            scene_filter_blood::TrustMode::Trusted,
        )
        .expect("serve trusted");
        let mut reader = output.as_slice();
        let mut trusted = Vec::new();
        while let Incoming::Message(m) = rpc::read(&mut reader, Framing::Lines).expect("read") {
            trusted.push(m);
        }
        assert_ne!(trusted[1]["result"]["isError"], true, "{:?}", trusted[1]);
        assert!(
            trusted[1]["result"]["content"]
                .as_array()
                .expect("content")
                .iter()
                .any(|item| item["type"] == "image"),
            "{:?}",
            trusted[1]
        );
    }

    let _ = fs::remove_dir_all(root);
}

#[test]
#[allow(clippy::too_many_lines)]
fn multimodal_agent_workflow_preview_inspect_zoom_compare_and_cache() {
    let root = scratch("multimodal");
    fs::write(
        root.join("prop.model"),
        "version 1;\n\
         object bench (2, 1) origin center {\n\
             box at (-1, -0.5, 0) size (2, 1, 0.8) material wood_oak;\n\
             box at (-0.9, -0.4, 0.8) size (1.8, 0.8, 0.2) material rusty_steel;\n\
         }\n",
    )
    .expect("model");
    fs::write(
        root.join("v1.scene"),
        "version 1;\ninclude \"prop.model\";\nrender iso;\nscale 12;\nplace bench at (0, 0, 0);\n",
    )
    .expect("v1");
    fs::write(
        root.join("v2.scene"),
        "version 1;\ninclude \"prop.model\";\nrender iso;\nscale 12;\nplace bench at (0, 0, 0) rot 90;\n",
    )
    .expect("v2");
    fs::write(
        root.join("custom_trim.toml"),
        "color = \"#d08c3e\"\nroughness = 0.5\n",
    )
    .expect("toml");

    let patina_src = fs::read_to_string(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../filters/patina.blood"),
    )
    .expect("patina");
    fs::write(root.join("patina.blood"), patina_src).expect("write patina");

    let mut reqs = vec![
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}}}),
        call(2, "guide", &json!({"topic": "materials"})),
        call(3, "capabilities", &json!({})),
        call(4, "materials", &json!({"query": "rusty"})),
        call(5, "materials", &json!({"category": "project"})),
        call(6, "preview", &json!({"path": "v1.scene", "mode": "check"})),
        call(
            7,
            "preview",
            &json!({"path": "v1.scene", "mode": "draft", "label": "before"}),
        ),
        call(8, "inspect", &json!({"path": "v1.scene"})),
        call(
            80,
            "inspect",
            &json!({"path": "v1.scene", "detail": "full"}),
        ),
        call(
            9,
            "multiview",
            &json!({"path": "v1.scene", "mode": "draft"}),
        ),
        call(
            10,
            "zoom",
            &json!({"label": "before", "region": "center", "scale": 4}),
        ),
        call(
            11,
            "zoom",
            &json!({"path": "v1.scene", "object": "bench", "scale": 3}),
        ),
        call(
            12,
            "compare",
            &json!({"before": "before", "after": "v2.scene", "mode": "draft"}),
        ),
    ];

    let has_blood = scene_filter_blood::find_blood().is_ok();
    if has_blood {
        reqs.push(call(
            13,
            "preview",
            &json!({
                "path": "v1.scene",
                "mode": "final",
                "style": "pixel-art",
                "filters": [{"path": "patina.blood", "params": {"rust": 0.2, "seed": 7}}]
            }),
        ));
        reqs.push(call(
            14,
            "preview",
            &json!({
                "path": "v1.scene",
                "mode": "final",
                "style": "pixel-art",
                "filters": [{"path": "patina.blood", "params": {"rust": 0.75, "seed": 7}}]
            }),
        ));
    }

    let mut input = Vec::new();
    for r in &reqs {
        rpc::write(&mut input, Framing::Lines, r).expect("write");
    }
    let mut output = Vec::new();
    scene_server::mcp::serve_with_trust(
        &mut input.as_slice(),
        &mut output,
        &root,
        scene_filter_blood::TrustMode::Trusted,
    )
    .expect("serve");
    let mut reader = output.as_slice();
    let mut replies = Vec::new();
    while let Incoming::Message(m) = rpc::read(&mut reader, Framing::Lines).expect("read") {
        replies.push(m);
    }
    let reply = |id: u64| {
        replies
            .iter()
            .find(|r| r["id"] == id)
            .unwrap_or_else(|| panic!("missing reply {id}"))
    };

    // 2: guide materials mentions semantic presets
    assert!(text(reply(2)).contains("rusty_steel"));
    assert!(text(reply(2)).contains("wood_oak"));
    assert!(text(reply(2)).contains("worn_leather"));

    // 3: capabilities JSON
    let caps: Value = serde_json::from_str(text(reply(3))).expect("caps json");
    assert_eq!(
        caps["extensions"]["material_providers"]["mapsynth_ready"],
        true
    );

    // 4 & 5: materials search finds preset and project TOML
    let m_rust: Value = serde_json::from_str(text(reply(4))).expect("rust json");
    assert!(
        m_rust["materials"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["name"] == "rusty_steel")
    );
    let m_proj: Value = serde_json::from_str(text(reply(5))).expect("proj json");
    assert!(
        m_proj["materials"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["name"] == "custom_trim")
    );

    // 6: preview check returns JSON only, no image
    assert_eq!(reply(6)["result"]["content"].as_array().unwrap().len(), 1);
    let check_meta: Value = serde_json::from_str(text(reply(6))).expect("check json");
    assert_eq!(check_meta["ok"], true);
    assert_eq!(check_meta["mode"], "check");

    // 7: preview draft returns text + 1 PNG image
    let c7 = reply(7)["result"]["content"].as_array().unwrap();
    assert_eq!(c7.len(), 2);
    assert_eq!(c7[1]["type"], "image");

    // 8: default inspect returns compact summary (bounds, screen_bbox, visibility, source links, part_count)
    let insp: Value = serde_json::from_str(text(reply(8))).expect("inspect json");
    assert_eq!(insp["detail"], "summary");
    let obj0 = &insp["objects"][0];
    assert_eq!(obj0["name"], "bench");
    assert!(obj0["visible_pixels"].as_u64().unwrap() > 10);
    assert_eq!(obj0["placement_source"]["file"], "v1.scene");
    assert_eq!(obj0["placement_source"]["line"], 5);
    assert_eq!(obj0["definition_source"]["file"], "prop.model");
    assert_eq!(obj0["definition_source"]["line"], 2);
    assert!(obj0["part_count"].as_u64().unwrap() >= 2);
    assert!(obj0.get("visible_parts").is_none());

    // 80: detail="full" preserves the exact legacy visible_parts structure
    let insp_full: Value = serde_json::from_str(text(reply(80))).expect("inspect full json");
    assert_eq!(insp_full["detail"], "full");
    let obj0_full = &insp_full["objects"][0];
    assert_ne!(obj0_full["visible_parts"].as_array().unwrap().len(), 0);

    // Pick a pixel inside bench's screen_bbox to verify source-code linking!
    let bbox = obj0["screen_bbox"].as_array().unwrap();
    let pick_x = bbox[0].as_u64().unwrap() + bbox[2].as_u64().unwrap() / 2;
    let pick_y = bbox[1].as_u64().unwrap() + bbox[3].as_u64().unwrap() / 2;
    let pick_replies = session(
        &root,
        &[
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}}}),
            call(
                2,
                "inspect",
                &json!({"path": "v1.scene", "x": pick_x, "y": pick_y}),
            ),
        ],
    );
    let pick_json: Value = serde_json::from_str(text(&pick_replies[1])).expect("pick json");
    assert_eq!(pick_json["pick"]["hit"], true);
    assert_eq!(pick_json["pick"]["object_name"], "bench");
    assert_eq!(pick_json["pick"]["part_source"]["file"], "prop.model");

    // 9: multiview returns 1 compact PNG with 4 angles
    let mv_meta: Value = serde_json::from_str(text(reply(9))).expect("mv json");
    assert_eq!(mv_meta["views"].as_array().unwrap().len(), 4);
    assert_eq!(reply(9)["result"]["content"][1]["type"], "image");

    // 10 & 11: zoom (label + object crop) returns nearest-neighbor PNG
    let z10: Value = serde_json::from_str(text(reply(10))).expect("z10 json");
    assert_eq!(z10["nearest_neighbor"], true);
    assert_eq!(z10["scale"], 4);
    assert_eq!(reply(10)["result"]["content"][1]["type"], "image");
    assert_eq!(reply(11)["result"]["content"][1]["type"], "image");

    // 12: compare returns side-by-side PNG + non-zero diff metrics
    let cmp: Value = serde_json::from_str(text(reply(12))).expect("cmp json");
    assert!(cmp["metrics"]["changed_pixels"].as_u64().unwrap() > 0);
    assert_eq!(reply(12)["result"]["content"][1]["type"], "image");

    // 13 & 14: changing numeric Blood filter param reuses warm worker with 0ms compile!
    if has_blood {
        let f13: Value = serde_json::from_str(text(reply(13))).expect("f13");
        let f14: Value = serde_json::from_str(text(reply(14))).expect("f14");
        assert_eq!(f13["filters"]["used"], true);
        assert_eq!(f14["filters"]["used"], true);
        assert_eq!(f14["filters"]["reused_worker"], true);
        assert_eq!(f14["filters"]["compile_ms"], 0);
        assert_ne!(
            reply(13)["result"]["content"][1]["data"],
            reply(14)["result"]["content"][1]["data"],
            "different rust parameter must change rendered pixels without recompiling"
        );
    }

    let _ = fs::remove_dir_all(root);
}
