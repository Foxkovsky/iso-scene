//! The scene editor consumes stdout as a single JSON document.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::{Value, json};

struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str, source: &str) -> Self {
        let path = std::env::temp_dir().join(format!("iso-layout-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("draft.scene"), source).unwrap();
        Self(path)
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_iso-scene"))
            .current_dir(&self.0)
            .arg("layout")
            .args(args)
            .output()
            .unwrap()
    }

    fn preview(&self, args: &[&str]) -> Value {
        let run = self.run(args);
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        serde_json::from_slice(&run.stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn span(source: &str, text: &str) -> Value {
    let start = source.find(text).unwrap();
    json!([start, start + text.len()])
}

#[test]
fn layout_uses_the_draft_base_all_declarations_and_iso_pixel_origin() {
    let source = "version 1; include \"props.model\";
        object extra (1, 1) { box at (0,0,0) size (1,1,1); }
        render top; scale 8; canvas (6,4,3);
        // Положение стола на плане
        place table at (1,2,1) rot 90; // правка";
    let fixture = Fixture::new("include", source);
    let base = fixture.0.join("проект");
    fs::create_dir(&base).unwrap();
    fs::write(
        base.join("props.model"),
        "version 1;
         object table (2, 1) { box at (0,0,0.5) size (2,1,1.5); }
         object bench (3, 1) { box at (0,0,0) size (3,1,2); }",
    )
    .unwrap();
    let data = fixture.preview(&["draft.scene", "--base", "проект", "-o", "views/layout.png"]);
    assert_eq!(data["scale"], 8);
    assert_eq!(data["canvas"], json!([6.0, 4.0, 3.0]));
    assert_eq!(data["image"], true);
    assert_eq!(data["origin"], json!([34.0, 26.0]));
    assert_eq!(
        data["models"],
        json!([
            {"name":"bench","width":3.0,"depth":1.0,"height":2.0},
            {"name":"extra","width":1.0,"depth":1.0,"height":1.0},
            {"name":"table","width":2.0,"depth":1.0,"height":1.5}
        ])
    );
    assert_eq!(
        data["instances"],
        json!([{
            "name":"table", "at":[1.0,2.0,1.0], "rotation":90, "turn":0.0,
            "min":[1.0,2.0,1.5], "max":[2.0,4.0,3.0],
            "span":span(source, "place table at (1,2,1) rot 90;")
        }])
    );
    let image = scene_render::read_png(&fixture.0.join("views/layout.png")).unwrap();
    assert_eq!((image.width, image.height), (85, 69));
    // The top face centre (1.5, 3, 3) projects to (22, 20).
    assert_eq!(image.pixel(22, 20)[3], 255);
    assert_eq!(
        fs::read_to_string(fixture.0.join("draft.scene")).unwrap(),
        source
    );
}

#[test]
fn only_literal_top_level_placements_are_editable_in_execution_order() {
    let first = "place stool at (-1.25, /* отступ */ 2,0) rot -90 turn -2.5;";
    let last = "place stool at (1,2,0);";
    let source = format!(
        "version 1;
        object stool (1,1) {{ box at (0,0,0) size (1,1,1); }}
        render iso; scale 4;
        // Кириллица и символы 🎨 перед первым размещением.
        {first}
        let k = 1;
        for i in 0..2 {{ place stool at (1,2,0); }}
        if (false) {{ place stool at (99,0,0); }}
        if (true) {{ place stool at (3,2,0); }}
        place stool at (k,2,0);
        place stool at (1 + 1,2,0);
        place stool at ((1),2,0);
        place stool at (- (1),2,0);
        place stool at (--1,2,0);
        place stool at (1,2,0) rot 90*k;
        place stool at (1,2,0) turn k;
        place stool at (1,2,0) anchor center;
        {last}"
    );
    let fixture = Fixture::new("spans", &source);
    let data = fixture.preview(&["draft.scene", "--out", "layout.png"]);
    let instances = data["instances"].as_array().unwrap();
    assert_eq!(instances.len(), 13);
    assert_eq!(instances[0]["span"], span(&source, first));
    assert_eq!(instances[0]["rotation"], 270);
    assert_eq!(instances[0]["turn"], -2.5);
    assert_eq!(instances[3]["at"], json!([3.0, 2.0, 0.0]));
    for item in &instances[1..12] {
        assert_eq!(item.get("span"), Some(&Value::Null), "{item}");
    }
    assert_eq!(instances[11]["at"], json!([0.5, 1.5, 0.0]));
    // An identical literal inside the loop must not steal the final span.
    assert_eq!(
        instances[12]["span"],
        json!([source.len() - last.len(), source.len()])
    );
}

#[test]
fn empty_scene_exposes_unused_models_without_creating_a_png() {
    let fixture = Fixture::new(
        "empty",
        "version 1; render iso; scale 2;
        object stool (1,1) { box at (0,0,0) size (1,1,2); }",
    );
    let data = fixture.preview(&["draft.scene", "-o", "layout.png"]);
    assert_eq!(
        data,
        json!({
            "scale":2, "origin":[0.0,0.0], "canvas":null, "image":false,
            "models":[{"name":"stool","width":1.0,"depth":1.0,"height":2.0}], "instances":[]
        })
    );
    assert!(!fixture.0.join("layout.png").exists());
}

#[test]
fn floor_alone_has_an_image() {
    let fixture = Fixture::new(
        "floor",
        "version 1; render iso; scale 8; canvas (4,3,1); floor wood;",
    );
    let data = fixture.preview(&["draft.scene", "-o", "layout.png"]);
    assert_eq!(data["image"], true);
    assert_eq!(data["instances"], json!([]));
    assert!(fixture.0.join("layout.png").is_file());
}

#[test]
fn invalid_layout_requests_have_no_stdout_or_png() {
    let fixture = Fixture::new(
        "invalid",
        "version 1; render iso; scale 8; place missing at (0,0,0);",
    );
    for (args, code) in [
        (&["draft.scene"][..], 2),
        (&["draft.model", "-o", "layout.png"], 2),
        (&["draft.scene", "-o", "draft.scene"], 2),
        (&["draft.scene", "-o", "layout.png"], 1),
    ] {
        let result = fixture.run(args);
        assert_eq!(result.status.code(), Some(code));
        assert_eq!(result.stdout, b"");
        let expected = if code == 1 {
            "error[E0301]"
        } else {
            "iso-scene:"
        };
        assert!(String::from_utf8_lossy(&result.stderr).contains(expected));
    }
    assert!(!fixture.0.join("layout.png").exists());
}
