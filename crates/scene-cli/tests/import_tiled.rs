//! End-to-end checks for `iso-scene import-tiled`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn binary() -> Command {
    Command::new(env!("CARGO_BIN_EXE_iso-scene"))
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("iso-scene-import-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
}

const MODEL: &str =
    "version 1;\nobject thing (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; }\n";

#[test]
fn an_object_layer_becomes_a_scene() {
    let dir = scratch("objects");
    let models = dir.join("models");
    fs::create_dir_all(models.join("textures")).unwrap();
    write(&models.join("thing.model"), MODEL);
    write(&models.join("textures/screen.png"), "not decoded by import");
    write(
        &dir.join("map.tmj"),
        r#"{
  "type": "map", "orientation": "isometric",
  "width": 4, "height": 4, "tilewidth": 64, "tileheight": 32,
  "tilesets": [],
  "layers": [{
    "type": "objectgroup", "name": "objects",
    "objects": [{
      "id": 1, "name": "thing", "type": "thing",
      "x": 64, "y": 32, "width": 32, "height": 32,
      "properties": [
        {"name": "rotation", "type": "int", "value": 90},
        {"name": "turn", "type": "float", "value": 15}
      ]
    }]
  }]
}"#,
    );
    let output = binary()
        .current_dir(&dir)
        .args([
            "import-tiled",
            "map.tmj",
            "--models",
            "models",
            "--layers",
            "objects",
            "-o",
            "out",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let scene = fs::read_to_string(dir.join("out/scene.scene")).unwrap();
    assert!(
        scene.contains("place thing at (2, 1, 0) rot 90 turn 15;"),
        "{scene}"
    );
    assert!(dir.join("out/thing.model").exists());
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn an_object_layer_restores_the_back_corner_from_the_footprint() {
    let dir = scratch("footprint");
    let models = dir.join("models");
    fs::create_dir_all(&models).unwrap();
    write(
        &models.join("desk.model"),
        "version 1;\nobject desk (5, 2) { box at (0, 0, 0) size (5, 2, 2) material wood; }\n",
    );
    // `iso-scene tiled` stores the near corner (at + footprint) and puts the
    // footprint relative to it; the two must add back up to the placement.
    write(
        &dir.join("map.tmj"),
        r#"{
  "type": "map", "orientation": "isometric",
  "width": 16, "height": 10, "tilewidth": 64, "tileheight": 32,
  "tilesets": [],
  "layers": [{
    "type": "objectgroup", "name": "objects",
    "objects": [{
      "id": 1, "name": "desk", "type": "desk",
      "x": 192, "y": 96, "width": 160, "height": 64,
      "properties": [
        {"name": "rotation", "type": "int", "value": 0},
        {"name": "z", "type": "float", "value": 0},
        {"name": "footprint_x", "type": "float", "value": -5},
        {"name": "footprint_y", "type": "float", "value": -2}
      ]
    }]
  }]
}"#,
    );
    let output = binary()
        .current_dir(&dir)
        .args(["import-tiled", "map.tmj", "--models", "models", "-o", "out"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let scene = fs::read_to_string(dir.join("out/scene.scene")).unwrap();
    assert!(scene.contains("place desk at (1, 1, 0) rot 0;"), "{scene}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn tiled_export_round_trips_through_import_in_both_layouts() {
    let dir = scratch("roundtrip");
    let models = dir.join("models");
    fs::create_dir_all(models.join("materials")).unwrap();
    write(
        &models.join("desk.model"),
        "version 1;\nmaterial oak = \"materials/oak.toml\";\nobject desk (5, 2) { box at (0, 0, 0) size (5, 2, 2) material oak; }\n",
    );
    write(
        &models.join("materials/oak.toml"),
        "name = \"oak\"\ncolor = \"#BD8953\"\n",
    );
    write(
        &dir.join("exact.scene"),
        "version 1;\ninclude \"models/desk.model\";\nrender iso; scale 32;\nsun (120, 30);\nambient 0.5;\nbackground #112233;\ncanvas (16, 10, 4);\nplace desk at (1, 1, 0);\nplace desk at (5, 5, 0) rot 90;\nplace desk at (9, 1, 0) rot 180;\nplace desk at (13, 5, 0) turn 30;\n",
    );
    let render = |scene: &str, out: &str| {
        let output = binary()
            .current_dir(&dir)
            .args(["render", scene, "-o", out])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        fs::read(dir.join(out)).unwrap()
    };
    let exact = render("exact.scene", "exact.png");
    for (tile_layer, layers) in [(false, "objects"), (true, "all")] {
        let mut source = vec!["tiled", "exact.scene"];
        if tile_layer {
            source.push("--tile-layer");
        }
        source.extend(["-o", "map"]);
        let output = binary().current_dir(&dir).args(&source).output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let output = binary()
            .current_dir(&dir)
            .args([
                "import-tiled",
                "map/scene.tmj",
                "--models",
                "models",
                "--layers",
                layers,
                "-o",
                "back",
                "--name",
                "back",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let scene = fs::read_to_string(dir.join("back/back.scene")).unwrap();
        assert!(scene.contains("scale 32;"), "{scene}");
        assert!(scene.contains("background #112233;"), "{scene}");
        assert!(scene.contains("sun (120, 30);"), "{scene}");
        assert!(scene.contains("canvas (16, 10, 4);"), "{scene}");
        for placement in [
            "place desk at (1, 1, 0) rot 0;",
            "place desk at (5, 5, 0) rot 90;",
            "place desk at (9, 1, 0) rot 180;",
            "place desk at (13, 5, 0) rot 0 turn 30;",
        ] {
            assert!(scene.contains(placement), "{tile_layer}: {scene}");
        }
        assert!(
            render("back/back.scene", "back.png") == exact,
            "{tile_layer}"
        );
        let _ = fs::remove_dir_all(dir.join("map"));
        let _ = fs::remove_dir_all(dir.join("back"));
    }
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_tile_layer_uses_the_model_property() {
    let dir = scratch("tiles");
    let models = dir.join("models");
    fs::create_dir_all(&models).unwrap();
    write(&models.join("thing.model"), MODEL);
    write(
        &dir.join("map.tmj"),
        r#"{
  "type": "map", "orientation": "isometric",
  "width": 2, "height": 2, "tilewidth": 64, "tileheight": 32,
  "tilesets": [{
    "firstgid": 1, "tilewidth": 32, "tileheight": 32,
    "tilecount": 1, "columns": 1,
    "tiles": [{"id": 0, "type": "thing", "properties": [
      {"name": "model", "type": "string", "value": "thing"}
    ]}]
  }],
  "layers": [{"type": "tilelayer", "name": "objects", "width": 2, "height": 2, "data": [1, 0, 0, 0]}]
}"#,
    );
    let output = binary()
        .current_dir(&dir)
        .args([
            "import-tiled",
            "map.tmj",
            "--models",
            "models",
            "--layers",
            "objects",
            "--scale",
            "1",
            "--cell",
            "32",
            "-o",
            "out",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let scene = fs::read_to_string(dir.join("out/scene.scene")).unwrap();
    assert!(scene.contains("place thing at (0, 0, 0) rot 0;"), "{scene}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn an_imported_map_gets_its_walls_back() {
    let dir = scratch("walls-back");
    let models = dir.join("models");
    fs::create_dir_all(&models).unwrap();
    write(
        &models.join("thing.model"),
        "version 1;\nobject thing (1, 1) { box at (0, 0, 0) size (1, 1, 1) material wood; }\n",
    );
    write(
        &dir.join("room.scene"),
        "version 1;\ninclude \"models/thing.model\";\nrender iso; scale 16;\nplace thing at (1, 1, 0);\n",
    );
    // A ring without door/window gaps: those cannot be recovered from a map.
    write(
        &dir.join("room.walls"),
        "version 1;\nheight 2;\nlayout {\n\"###\"\n\"#.#\"\n\"###\"\n}\n",
    );
    let output = binary()
        .current_dir(&dir)
        .args(["tiled", "room.scene", "--walls", "room.walls", "-o", "mapA"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = binary()
        .current_dir(&dir)
        .args([
            "import-tiled",
            "mapA/scene.tmj",
            "--models",
            "models",
            "--layers",
            "all",
            "-o",
            "back",
            "--name",
            "back",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let walls = fs::read_to_string(dir.join("back/back.walls")).expect("rebuilt walls");
    assert!(walls.contains("height 2;"), "{walls}");
    for row in ["\"###\"", "\"#.#\""] {
        assert!(walls.contains(row), "{walls}");
    }
    // Exporting the rebuilt scene with the rebuilt walls must reproduce the
    // wall layers and palette of the first map.
    let output = binary()
        .current_dir(&dir)
        .args([
            "tiled",
            "back/back.scene",
            "--walls",
            "back/back.walls",
            "-o",
            "mapB",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let first: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.join("mapA/scene.tmj")).unwrap()).unwrap();
    let second: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.join("mapB/scene.tmj")).unwrap()).unwrap();
    let layers = |map: &serde_json::Value| {
        map["layers"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|layer| {
                matches!(
                    layer["name"].as_str(),
                    Some("walls" | "walls-back" | "walls-front")
                )
            })
            .map(|layer| layer["data"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(layers(&first), layers(&second));
    assert_eq!(
        fs::read(dir.join("mapA/walls.png")).unwrap(),
        fs::read(dir.join("mapB/walls.png")).unwrap()
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_walls_only_map_still_restores_walls() {
    let dir = scratch("walls-only");
    write(
        &dir.join("empty.scene"),
        "version 1;\nrender iso;\nscale 16;\n",
    );
    write(
        &dir.join("room.walls"),
        "version 1;\nheight 1;\nlayout {\n\"##\"\n\"##\"\n}\n",
    );
    let output = binary()
        .current_dir(&dir)
        .args(["tiled", "empty.scene", "--walls", "room.walls", "-o", "map"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = binary()
        .current_dir(&dir)
        .args([
            "import-tiled",
            "map/scene.tmj",
            "--layers",
            "all",
            "-o",
            "back",
            "--name",
            "back",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let walls = fs::read_to_string(dir.join("back/back.walls")).expect("rebuilt walls");
    assert!(walls.contains("\"##\""), "{walls}");
    let scene = fs::read_to_string(dir.join("back/back.scene")).expect("scene");
    assert!(scene.contains("scale 16;"), "{scene}");
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_door_gap_survives_the_round_trip() {
    let dir = scratch("door-gap");
    write(
        &dir.join("empty.scene"),
        "version 1;\nrender iso;\nscale 16;\n",
    );
    write(
        &dir.join("room.walls"),
        "version 1;\nheight 1;\nlayout {\n\"#D#\"\n\"###\"\n}\n",
    );
    let output = binary()
        .current_dir(&dir)
        .args([
            "tiled",
            "empty.scene",
            "--walls",
            "room.walls",
            "-o",
            "mapA",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = binary()
        .current_dir(&dir)
        .args([
            "import-tiled",
            "mapA/scene.tmj",
            "--layers",
            "all",
            "-o",
            "back",
            "--name",
            "back",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let walls = fs::read_to_string(dir.join("back/back.walls")).expect("rebuilt walls");
    assert!(walls.contains("\"#D#\""), "{walls}");
    // Exporting the restored layout reproduces the original wall layers.
    let output = binary()
        .current_dir(&dir)
        .args([
            "tiled",
            "back/back.scene",
            "--walls",
            "back/back.walls",
            "-o",
            "mapB",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let first: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.join("mapA/scene.tmj")).unwrap()).unwrap();
    let second: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.join("mapB/scene.tmj")).unwrap()).unwrap();
    let layers = |map: &serde_json::Value| {
        map["layers"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|layer| {
                matches!(
                    layer["name"].as_str(),
                    Some("walls" | "walls-back" | "walls-front")
                )
            })
            .map(|layer| layer["data"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(layers(&first), layers(&second));
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn the_current_wall_layers_override_the_saved_layout_even_when_empty() {
    let dir = scratch("wall-edits");
    let mut map = serde_json::json!({
        "type":"map","orientation":"isometric", "width":4, "height":1, "tileheight":16,
        "properties":[{"name":"iso_walls_layout","value":"#DW."},{"name":"iso_walls_height","value":2}],
        "tilesets":[{"firstgid":1,"tiles":[{"id":0,"properties":[{"name":"mask","value":4}]}]}],
        "layers":[
            {"type":"tilelayer","name":"walls-back","data":[0,0,0,1]},
            {"type":"tilelayer","name":"walls-front","data":[0,0,1,0]}]
    });
    for (index, expected) in [".D##", ".DW."].into_iter().enumerate() {
        let path = format!("map-{index}.tmj");
        write(&dir.join(&path), &map.to_string());
        let target = format!("out-{index}");
        let result = binary()
            .current_dir(&dir)
            .args(["import-tiled", &path, "-o", &target])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let walls = fs::read_to_string(dir.join(&target).join("scene.walls")).unwrap();
        assert!(walls.contains(&format!("\"{expected}\"")), "{walls}");
        for layer in map["layers"].as_array_mut().unwrap() {
            layer["data"] = serde_json::json!([0, 0, 0, 0]);
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn tile_variants_preserve_subcell_position_height_and_stacked_layers() {
    let dir = scratch("variants");
    fs::create_dir(dir.join("models")).unwrap();
    write(
        &dir.join("models/thing.model"),
        &MODEL.replace("(1, 1", "(1.7, 1"),
    );
    let places = [
        "place thing at (-1.2500, 0.5000, 3) rot 0;",
        "place thing at (-1.2500, 0.5000, 5) rot 0;",
        // 2.3 + 1.7 is exactly on the next cell boundary.
        "place thing at (2.3000, 1, 0) rot 0;",
    ];
    write(
        &dir.join("room.scene"),
        &format!(
            "version 1; include \"models/thing.model\"; render iso; scale 8; {}",
            places.join(" ")
        ),
    );
    for mode in ["tiles", "objects"] {
        let mut export = binary();
        export
            .current_dir(&dir)
            .args(["tiled", "room.scene", "-o", mode]);
        if mode == "tiles" {
            export.arg("--tile-layer");
        }
        let result = export.output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let target = format!("from-{mode}");
        let result = binary()
            .current_dir(&dir)
            .args([
                "import-tiled",
                &format!("{mode}/scene.tmj"),
                "--models",
                "models",
                "-o",
                &target,
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let source = fs::read_to_string(dir.join(&target).join("scene.scene")).unwrap();
        assert_eq!(source.matches("place ").count(), 3);
        for place in places {
            assert!(source.contains(place), "{source}");
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn incomplete_or_flipped_tiles_are_not_silently_discarded() {
    let dir = scratch("invalid-tiles");
    for (data, error) in [
        ("[1]", "complete JSON tile array"),
        ("[1, 2147483649]", "flipped"),
    ] {
        let map = format!(
            r#"{{
            "type":"map","orientation":"isometric","width":2,"height":1,"tileheight":16,
            "tilesets":[{{"firstgid":1,"tiles":[{{"id":0,"properties":[{{"name":"model","value":"thing"}}]}}]}}],
            "layers":[{{"type":"tilelayer","name":"objects","data":{data}}}]
        }}"#
        );
        write(&dir.join("bad.tmj"), &map);
        let result = binary()
            .current_dir(&dir)
            .args(["import-tiled", "bad.tmj"])
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(String::from_utf8_lossy(&result.stderr).contains(error));
    }
    fs::remove_dir_all(dir).unwrap();
}
