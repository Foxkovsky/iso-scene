//! End-to-end model resolution for Tiled imports.
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Library(PathBuf);

impl Library {
    fn new(label: &str, names: &[&str]) -> Self {
        let path = std::env::temp_dir().join(format!("iso-library-{label}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let objects: Vec<_> = names
            .iter()
            .map(|name| json!({"type":name,"x":1,"y":1}))
            .collect();
        let map = json!({
            "type":"map","orientation":"isometric", "tileheight":1, "tilesets":[],
            "layers":[{"type":"objectgroup", "name":"objects", "objects":objects}]
        });
        fs::write(path.join("map.tmj"), map.to_string()).unwrap();
        Self(path)
    }

    fn add(&self, path: &str, text: &str) {
        let file = self.0.join("models").join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn import(&self, models: &str, name: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_iso-scene"))
            .current_dir(&self.0)
            .args([
                "import-tiled",
                "map.tmj",
                "--models",
                models,
                "--name",
                name,
                "-o",
                "back",
            ])
            .output()
            .unwrap()
    }

    fn output(&self, path: impl AsRef<Path>) -> String {
        fs::read_to_string(self.0.join("back").join(path)).unwrap()
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const DESK: &str = "version 1; object writing_desk(1,1) { box at (0,0,0) size (1,1,1); }";

#[test]
fn nested_library_uses_declarations_and_keeps_room_assets_separate() {
    let lib = Library::new("rooms", &["writing_desk", "lamp", "cup"]);
    lib.add(
        "loft/writing-desk.model",
        r#"version 1;
        material oak = "materials/base.toml";
        object writing_desk(1,1) { box at (0,0,0) size (1,1,1) material oak; }
        object lamp(1,1) { decal "textures/icon.png" at (0,0,0) size (1,1) facing +z; }"#,
    );
    lib.add(
        "cafe/props/set.model",
        r#"version 1;
        material ceramic = "materials/base.toml";
        object cup(1,1) { box at (0,0,0) size (1,1,1) material ceramic; }"#,
    );
    lib.add(
        "loft/materials/base.toml",
        "color = \"#444444\"\n[texture]\nimage = \"wood.png\"",
    );
    lib.add("loft/materials/wood.png", "wood");
    lib.add("loft/textures/icon.png", "decal");
    lib.add("cafe/props/materials/base.toml", "color = \"#002244\"");
    for folder in ["old", "out", ".git"] {
        lib.add(&format!("{folder}/desk.model"), DESK);
    }
    let result = lib.import("models", "room");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let scene = lib.output("room.scene");
    assert_eq!(scene.matches("include ").count(), 2);
    assert!(scene.contains("include \"loft/writing-desk.model\";"));
    assert!(scene.contains("include \"cafe/props/set.model\";"));
    assert_eq!(lib.output("loft/materials/wood.png"), "wood");
    assert_eq!(lib.output("loft/textures/icon.png"), "decal");
    assert_eq!(
        lib.output("cafe/props/materials/base.toml"),
        "color = \"#002244\""
    );
    assert!(lib.output("loft/materials/base.toml").contains("#444444"));
}

#[test]
fn duplicate_names_require_a_room_and_missing_models_leave_no_partial_output() {
    let lib = Library::new("ambiguous", &["writing_desk"]);
    for room in ["loft", "hall"] {
        lib.add(&format!("{room}/writing-desk.model"), DESK);
    }
    let result = lib.import("models", "room");
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("ambiguous"));
    assert!(!lib.0.join("back").exists());
    assert!(lib.import("models/loft", "room").status.success());
    assert!(
        lib.output("room.scene")
            .contains("include \"writing-desk.model\";")
    );

    let missing = Library::new("incomplete", &["writing_desk", "other"]);
    missing.add("writing_desk.model", DESK);
    assert!(!missing.import("models", "room").status.success());
    assert!(!missing.0.join("back").exists());
}

#[test]
fn invalid_paths_are_rejected_before_copying() {
    let lib = Library::new("paths", &["writing_desk"]);
    lib.add("writing_desk.model", DESK);
    assert!(!lib.import("models", "../escape").status.success());
    assert!(!lib.0.join("escape.scene").exists());
    lib.add(
        "writing_desk.model",
        &format!("{DESK}\nmaterial oak = \"materials/oak.toml\";"),
    );
    lib.add(
        "materials/oak.toml",
        "color = \"#333333\"\n[texture]\nimage = \"../missing.png\"",
    );
    assert!(!lib.import("models", "room").status.success());
    assert!(!lib.0.join("back").exists());
}

#[cfg(unix)]
#[test]
fn output_symlinks_cannot_redirect_the_copy() {
    let lib = Library::new("symlink", &["writing_desk"]);
    lib.add("loft/desk.model", DESK);
    fs::create_dir(lib.0.join("back")).unwrap();
    std::os::unix::fs::symlink(&lib.0, lib.0.join("back/loft")).unwrap();
    assert!(!lib.import("models", "room").status.success());
    assert!(!lib.0.join("desk.model").exists());
}

#[test]
fn scene_source_keeps_inline_geometry_and_assets_but_uses_map_placements() {
    let lib = Library::new("source", &["architecture", "writing_desk", "new_lamp"]);
    let source = r#"version 1;
        // Мастерская: комментарии содержат многобайтные символы.
        include "studio/writing-desk.model";
        material ink = "materials/ink.toml";
        render iso; scale 4; floor ink; shadow (1, 0.5); halo (5, 1);
        object architecture(5, 3) {
            for i in 0..5 { box at (i,0,0) size (1,3,1) material ink; }
            decal "signs/panel.png" at (0,0,1) size (1,1) facing +z;
        }
        place architecture at (88,99,0);
        for i in 0..3 { place writing_desk at (i,9,0); }
    "#;
    lib.add("source.scene", source);
    lib.add("studio/writing-desk.model", DESK);
    lib.add(
        "extra/new-lamp.model",
        "version 1; object new_lamp(1,1) { box at (0,0,0) size (1,1,1); }",
    );
    lib.add("materials/ink.toml", "color = \"#444444\"");
    lib.add("signs/panel.png", "ink decal");
    let result = lib.import("models/source.scene", "room");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let scene = lib.output("room.scene");
    assert!(scene.contains("include \"studio/writing-desk.model\";"));
    assert!(scene.contains("include \"extra/new-lamp.model\";"));
    assert!(scene.contains("object architecture(5, 3)"));
    assert!(scene.contains("for i in 0..5 { box"));
    assert!(scene.contains("floor ink;"));
    assert!(scene.contains("shadow (1, 0.5);"));
    assert!(scene.contains("halo (5, 1);"));
    assert!(scene.contains("scale 1;"));
    assert_eq!(scene.matches("place ").count(), 3);
    assert!(scene.contains("place architecture at (1, 1, 0)"));
    assert!(!scene.contains("88,99"));
    assert!(!scene.contains("for i in 0..3"));
    assert_eq!(lib.output("studio/writing-desk.model"), DESK);
    assert_eq!(lib.output("materials/ink.toml"), "color = \"#444444\"");
    assert_eq!(lib.output("signs/panel.png"), "ink decal");
    assert_eq!(
        fs::read_to_string(lib.0.join("models/source.scene")).unwrap(),
        source
    );
}

#[test]
fn importing_from_an_inline_only_scene_never_replaces_the_original() {
    let lib = Library::new("original", &["architecture"]);
    let scene = "version 1; render iso; scale 2; object architecture(4,4) { box at (0,0,0) size (4,4,1); } place architecture at (0,0,0);";
    lib.add("original.scene", scene);
    let result = lib.import("models/original.scene", "room");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let first = lib.output("room.scene");
    let result = lib.import("back/room.scene", "room");
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("overwrite"));
    assert_eq!(lib.output("room.scene"), first);
}
