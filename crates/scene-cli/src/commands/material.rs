//! Inspect and edit material controls without rewriting unrelated TOML.
use std::path::Path;
use std::process::ExitCode;

use serde_json::{Value, json};
use toml_edit::{DocumentMut, Item, TableLike, Value as Toml};

use crate::common::usage;

pub(super) fn inspect(path: &Path, edits: &Value) -> Result<Value, String> {
    let source = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let mut doc = source.parse::<DocumentMut>().map_err(|e| e.to_string())?;
    for (key, value) in edits
        .as_object()
        .ok_or("expected an object of material fields")?
    {
        let target: &mut dyn TableLike = if key == "strength" {
            doc.get_mut("texture")
                .and_then(Item::as_table_like_mut)
                .ok_or("missing texture table")?
        } else {
            doc.as_table_mut()
        };
        let mut replacement = match key.as_str() {
            "color" | "outline" => {
                let rgb = value.as_str().ok_or("expected a colour")?;
                if rgb.len() != 7
                    || !rgb.starts_with('#')
                    || !rgb[1..].bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return Err("expected #RRGGBB".into());
                }
                Toml::from(rgb)
            }
            "inner_outline_strength" | "specular" | "strength" => {
                let n = value.as_f64().ok_or("expected a number")?;
                if n < 0.0 || (key != "strength" && n > 1.0) {
                    return Err(format!("invalid {key}"));
                }
                Toml::from(n)
            }
            _ => return Err(format!("unknown material control {key}")),
        };
        if let Some(old) = target.get(key).and_then(Item::as_value) {
            *replacement.decor_mut() = old.decor().clone();
        }
        target.insert(key, Item::Value(replacement));
    }
    let texture = doc.get("texture").and_then(Item::as_table_like);
    let tex = |key| texture.and_then(|table| table.get(key));
    let image = tex("image").and_then(Item::as_str);
    let procedural = image.is_none()
        && matches!(
            tex("type").and_then(Item::as_str),
            Some("wood" | "fabric" | "glass")
        );
    #[allow(clippy::cast_precision_loss)]
    let number = |item: Option<&Item>, default| {
        item.and_then(|v| v.as_float().or_else(|| v.as_integer().map(|n| n as f64)))
            .unwrap_or(default)
    };
    // Keep the original text verbatim for optimistic concurrency checks.
    let mut edited = doc.to_string();
    if source.contains("\r\n") {
        edited = edited.replace("\r\n", "\n").replace('\n', "\r\n");
    }
    Ok(json!({
        "original":source, "edited":edited, "image":image,
        "values":{"color":doc.get("color").and_then(Item::as_str),
            "outline":doc.get("outline").and_then(Item::as_str).unwrap_or("#202126"),
            "inner_outline_strength":number(doc.get("inner_outline_strength"),1.0),
            "specular":number(doc.get("specular"),0.0),
            "strength":procedural.then(|| number(tex("strength"),0.08))}
    }))
}

pub(crate) fn material(args: &[String]) -> ExitCode {
    let [path, edits] = args else {
        return usage("material <file.toml> <JSON patch>");
    };
    let result = serde_json::from_str(edits)
        .map_err(|e| e.to_string())
        .and_then(|changes| inspect(Path::new(path), &changes));
    match result {
        Ok(value) => {
            println!("{value}");
            ExitCode::SUCCESS
        }
        Err(message) => usage(message),
    }
}
