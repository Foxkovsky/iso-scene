//! Resolve object declarations and preserve their library-relative paths.
//! This is an importer, separate from the renderer. The compiler validates
//! the generated source against the original library before any files move.
use super::{Parsed, usage};
use scene_syntax::{TokenKind, lexer::MAX_SOURCE_BYTES};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

fn read_source(path: &Path) -> Parsed<String> {
    let error = |e| format!("cannot read `{}`: {e}", path.display());
    if fs::metadata(path).map_err(error)?.len() > MAX_SOURCE_BYTES as u64 {
        return Err(format!("file too large: `{}`", path.display()));
    }
    fs::read_to_string(path).map_err(error)
}

fn library_files(root: &Path, output: &Path) -> Parsed<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut dirs = vec![PathBuf::new()];
    let skip = output.canonicalize().ok();
    while let Some(dir) = dirs.pop() {
        let path = root.join(&dir);
        let entries = fs::read_dir(&path)
            .map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
        for entry in entries {
            let entry = entry.map_err(usage)?;
            let kind = entry.file_type().map_err(usage)?;
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') {
                continue;
            }
            let relative = dir.join(&name);
            if kind.is_dir() {
                if name != "old" && name != "out" && skip.as_ref() != Some(&entry.path()) {
                    dirs.push(relative);
                }
            } else if kind.is_file() && relative.extension().is_some_and(|ext| ext == "model") {
                files.push(relative);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Declarations keep their original order (a `use` may depend on it).
/// The set is only used to copy and count each source file once.
#[derive(Default)]
pub(super) struct Library {
    pub root: Option<PathBuf>,
    pub includes: BTreeSet<String>,
    pub declarations: String,
}

pub(super) fn resolve(
    models: Option<&Path>,
    used: &BTreeSet<String>,
    output: &Path,
    scene_path: &Path,
) -> Parsed<Library> {
    use std::fmt::Write as _;
    let mut library = Library::default();
    let explicit = models.is_some_and(Path::is_file);
    if used.is_empty() && !explicit {
        return Ok(library);
    }
    let source = models
        .ok_or("`--models <dir|file.scene>` is required: the scene needs the .model files")?
        .canonicalize()
        .map_err(usage)?;
    if used.len() > scene_core::MAX_OBJECTS {
        return Err(usage("too many distinct models"));
    }
    for name in used {
        if !name.starts_with(|c: char| c == '_' || c.is_ascii_alphabetic())
            || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(format!("invalid model identifier `{name}`"));
        }
    }
    let mut missing = used.clone();
    let root = if explicit {
        if source.extension().is_none_or(|ext| ext != "scene") {
            return Err(usage("--models expects a model directory or a .scene file"));
        }
        if scene_path
            .canonicalize()
            .is_ok_and(|target| target == source)
        {
            return Err(usage("output would overwrite the source scene"));
        }
        let root = source.parent().ok_or("source scene has no directory")?;
        read_declarations(&source, root, &mut library, &mut missing)?;
        root
    } else {
        source.as_path()
    };
    for path in lookup(root, &missing, output)? {
        let _ = writeln!(library.declarations, "include \"{path}\";");
        library.includes.insert(path);
    }
    library.root = Some(root.to_path_buf());
    Ok(library)
}

fn object_names(tokens: &[scene_syntax::Token]) -> impl Iterator<Item = &String> {
    tokens
        .iter()
        .zip(tokens.iter().skip(1))
        .filter_map(|(first, second)| match (&first.kind, &second.kind) {
            (TokenKind::Object, TokenKind::Ident(name)) => Some(name),
            _ => None,
        })
}

/// Tiled owns positions and camera settings. Retain the source definitions
/// and effects that are not present in the map, never replay its placement
/// statements, loops or conditionals.
fn read_declarations(
    source: &Path,
    root: &Path,
    library: &mut Library,
    missing: &mut BTreeSet<String>,
) -> Parsed<()> {
    use scene_syntax::ast::ItemKind;
    let text = read_source(source)?;
    let program = scene_syntax::parse(&text)
        .map_err(|e| format!("{}: {}: {}", source.display(), e.code, e.message))?;
    let mut total = 0;
    for item in program.items {
        match item.kind {
            ItemKind::Include(include) => {
                let path = Path::new(&include.path);
                if path.is_absolute() || path.extension().is_none_or(|ext| ext != "model") {
                    return Err(format!("invalid model include `{}`", include.path));
                }
                let file = root.join(path);
                asset(root, &file)?;
                let model = read_source(&file)?;
                total += model.len();
                if total > scene_core::MAX_INCLUDED_BYTES {
                    return Err(usage("included models exceed the scene size limit"));
                }
                let tokens = scene_syntax::lex(&model).map_err(|e| e.message)?;
                for name in object_names(&tokens) {
                    missing.remove(name);
                }
                library.includes.insert(include.path);
            }
            ItemKind::Object(object) => {
                missing.remove(&object.name);
            }
            ItemKind::Material(_)
            | ItemKind::Floor(_)
            | ItemKind::Shadow(_)
            | ItemKind::Halo(_)
            | ItemKind::Animation(_) => {}
            _ => continue,
        }
        let declaration = text
            .get(item.span.start as usize..item.span.end as usize)
            .ok_or("invalid declaration span")?;
        library.declarations.push_str(declaration);
        library.declarations.push('\n');
    }
    Ok(())
}

fn lookup(root: &Path, used: &BTreeSet<String>, output: &Path) -> Parsed<BTreeSet<String>> {
    // Preserve the original flat-library path, without traversing unrelated rooms.
    let mut found = BTreeMap::new();
    for name in used {
        let path = PathBuf::from(format!("{name}.model"));
        if root
            .join(&path)
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
        {
            found.insert(name.clone(), vec![path]);
        }
    }
    if found.len() != used.len() {
        let missing: BTreeSet<_> = used
            .iter()
            .filter(|n| !found.contains_key(*n))
            .cloned()
            .collect();
        for path in library_files(root, output)? {
            // A draft elsewhere in the library must not block a valid import.
            let Ok(source) = read_source(&root.join(&path)) else {
                continue;
            };
            let Ok(tokens) = scene_syntax::lex(&source) else {
                continue;
            };
            for name in object_names(&tokens) {
                if missing.contains(name) {
                    found.entry(name.clone()).or_default().push(path.clone());
                }
            }
        }
    }
    let mut includes = BTreeSet::new();
    for name in used {
        let Some(paths) = found.get(name) else {
            return Err(format!("model `{name}` not found in `{}`", root.display()));
        };
        let [path] = paths.as_slice() else {
            return Err(format!(
                "ambiguous model `{name}` in {paths:?}; narrow --models to one room"
            ));
        };
        let path = path
            .to_str()
            .ok_or("model path is not UTF-8")?
            .replace(std::path::MAIN_SEPARATOR, "/");
        if path.contains(['"', '\\']) || path.chars().any(char::is_control) {
            return Err(format!("unsupported model path `{path}`"));
        }
        includes.insert(path);
    }
    Ok(includes)
}

pub(super) fn check_destination(root: &Path, relative: &Path) -> Parsed<()> {
    let target = root.join(relative);
    let mut path = root.to_path_buf();
    for part in relative.components() {
        if !matches!(part, Component::Normal(_) | Component::CurDir) {
            return Err(format!("invalid relative path `{}`", relative.display()));
        }
        path.push(part);
        match path.symlink_metadata() {
            Ok(meta) if path == target && meta.is_file() => {
                #[cfg(unix)]
                if std::os::unix::fs::MetadataExt::nlink(&meta) > 1 {
                    return Err(format!(
                        "refusing to overwrite hard-linked file `{}`",
                        path.display()
                    ));
                }
            }
            Ok(meta) if path != target && meta.is_dir() => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            _ => return Err(format!("invalid output path `{}`", path.display())),
        }
    }
    Ok(())
}

fn asset(root: &Path, file: &Path) -> Parsed<PathBuf> {
    let relative = file
        .strip_prefix(root)
        .map_err(|_| format!("asset outside models: `{}`", file.display()))?;
    if relative
        .components()
        .any(|c| matches!(c, Component::ParentDir))
        || !file.is_file()
        || file.canonicalize().map_err(usage)? != file
    {
        return Err(format!("missing or unsafe asset `{}`", file.display()));
    }
    Ok(relative.to_path_buf())
}

// Keep decals even on sibling objects that were not placed on the map.
fn collect_decals(
    root: &Path,
    dir: &Path,
    text: &str,
    files: &mut BTreeSet<PathBuf>,
) -> Parsed<()> {
    if !text.contains("decal") {
        return Ok(());
    }
    let tokens = scene_syntax::lex(text).map_err(|e| e.message)?;
    for (first, second) in tokens.iter().zip(tokens.iter().skip(1)) {
        if let (TokenKind::Decal, TokenKind::String(path)) = (&first.kind, &second.kind) {
            files.insert(asset(root, &dir.join(path))?);
        }
    }
    Ok(())
}

pub(super) fn restore(
    root: &Path,
    includes: &BTreeSet<String>,
    scene: &str,
    output: &Path,
) -> Parsed<()> {
    let root = root.canonicalize().map_err(usage)?;
    let input = scene_syntax::parse(scene).map_err(|e| e.message)?;
    let graph = scene_core::compile_scene(&input, &root, &root)
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    let mut files = BTreeSet::new();
    collect_decals(&root, &root, scene, &mut files)?;
    for name in includes {
        let file = root.join(name);
        files.insert(asset(&root, &file)?);
        collect_decals(
            &root,
            file.parent().unwrap_or(&root),
            &read_source(&file)?,
            &mut files,
        )?;
    }
    for file in graph.materials.values() {
        files.insert(asset(&root, file)?);
        let material = read_source(file)?
            .parse::<toml::Value>()
            .map_err(|e| format!("invalid material `{}`: {e}", file.display()))?;
        if let Some(texture) = material
            .get("texture")
            .and_then(|t| t.get("image"))
            .and_then(toml::Value::as_str)
        {
            if Path::new(texture).is_absolute() {
                return Err(format!("image must be relative: `{texture}`"));
            }
            files.insert(asset(&root, &file.with_file_name(texture))?);
        }
    }
    for path in &files {
        check_destination(output, path)?;
        if output.join(path).canonicalize().is_ok_and(|target| {
            target
                .strip_prefix(&root)
                .is_ok_and(|relative| files.contains(relative))
        }) {
            return Err(format!(
                "output would overwrite model source `{}`",
                path.display()
            ));
        }
    }
    for path in files {
        let target = output.join(&path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(usage)?;
        }
        fs::copy(root.join(path), &target)
            .map_err(|e| format!("cannot copy to `{}`: {e}", target.display()))?;
    }
    Ok(())
}
