//! Blood compiler discovery, sandboxed workspace generation and content-addressed caching.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::hash::Sha256;
use crate::protocol::{FILTER_API_VERSION, PROTOCOL_VERSION};

/// Embedded shared Blood filter standard library (`namespace iso_filter`).
pub const ISO_FILTER_LIB_SOURCE: &str = include_str!("../../../filters/lib/iso_filter.blood");

const RUNNER_TEMPLATE: &str = r#"// Auto-generated iso-scene Blood filter worker harness (protocol v1).
namespace iso_runner

priv fn read_exact(mut rx: std.bytes.Bytes, need: u64) -> bool needs { std.sys.Stdio } fails { std.sys.IoError } {
    while rx.len() < need {
        let got = std.sys.Stdio.read_in(mut rx)?
        if got == 0u64 { return false }
    }
    true
}

priv fn send_msg(msg_type: u16, payload: [u8]) needs { std.sys.Stdio } fails { std.sys.IoError } {
    let hdr = std.bytes.Bytes.with_capacity(12u64)
    hdr.push_byte(73u8)  // I
    hdr.push_byte(83u8)  // S
    hdr.push_byte(66u8)  // B
    hdr.push_byte(70u8)  // F
    hdr.push_u16_le(iso_filter.PROTOCOL_VERSION)
    hdr.push_u16_le(msg_type)
    hdr.push_u32_le(payload.len().to_u32())
    std.sys.Stdio.write_out(hdr.view_of())?
    if payload.len() > 0u64 {
        std.sys.Stdio.write_out(payload)?
    }
}

priv fn send_error(msg: str) needs { std.sys.Stdio } fails { std.sys.IoError } {
    let b = std.bytes.Bytes.new()
    b.push_str(msg)
    send_msg(5u16, b.view_of())?
}

pub fn main() fails { std.sys.IoError } {
    provide { std.sys.Host } {
        let rx = std.bytes.Bytes.with_capacity(65536u64)
        let resp = std.bytes.Bytes.with_capacity(65536u64)
        let out_pixels: Vec<u8> = Vec.new<u8>()
        while true {
            if !read_exact(mut rx, 12u64)? { break }
            let h = rx.view_of()
            let ok_magic = h[0u64] == 73u8 && h[1u64] == 83u8 && h[2u64] == 66u8 && h[3u64] == 70u8
            let version = iso_filter.read_u16_le(h, 4u64)
            let msg_type = iso_filter.read_u16_le(h, 6u64)
            let plen = iso_filter.read_u32_le(h, 8u64).to_u64()
            rx.consume(12u64)
            if !ok_magic || version != iso_filter.PROTOCOL_VERSION {
                send_error("protocol magic or version mismatch")?
                break
            }
            if plen > 268435456u64 {
                send_error("payload exceeds 256 MiB limit")?
                break
            }
            if plen > 0u64 && !read_exact(mut rx, plen)? { break }
            let payload: Vec<u8> = if plen == 0u64 {
                Vec.new<u8>()
            } else if rx.len() == plen {
                let taken = std.mem.replace(mut rx, std.bytes.Bytes.new())
                taken.into_vec()
            } else {
                let v = Vec.with_capacity<u8>(plen)
                v.push_bytes(rx.view_of()[0u64..plen])
                rx.consume(plen)
                v
            }

            if msg_type == 1u16 {
                let m = {{NS}}.manifest()
                resp.clear()
                resp.push_u32_le(m.api_version)
                resp.push_u32_le(m.channels)
                send_msg(2u16, resp.view_of())?
            } else if msg_type == 3u16 {
                let decoded: Option<(iso_filter.Frame, iso_filter.Params)> = try {
                    .Some(iso_filter.decode_frame(move payload)?)
                } catch {
                    std.Malformed { at } => {
                        send_error("malformed frame packet at byte $at")?
                        .None
                    }
                }
                if decoded is .Some(pair) {
                    let frame = pair.0
                    let params = pair.1
                    let w = frame.width
                    let h_px = frame.height
                    let need = w * h_px * 4u64
                    if out_pixels.len() != need {
                        out_pixels = Vec.zeroed_u8(need)
                    } else {
                        for idx in 0u64..need {
                            out_pixels[idx] = 0u8
                        }
                    }
                    {{NS}}.apply(frame, params, mut out_pixels)
                    resp.clear()
                    resp.push_u32_le(w.to_u32())
                    resp.push_u32_le(h_px.to_u32())
                    resp.push_bytes(out_pixels.view_of())
                    send_msg(4u16, resp.view_of())?
                }
            } else if msg_type == 6u16 {
                break
            } else {
                send_error("unknown protocol message type")?
                break
            }
        }
    }
}
"#;

/// Metadata of a compiled (or cached) Blood filter binary.
#[derive(Clone, Debug)]
pub struct CompiledFilter {
    pub(crate) bundled_console: bool,
    pub source_path: PathBuf,
    pub binary_path: PathBuf,
    pub cache_key: String,
    pub cache_hit: bool,
    pub compile_duration: Duration,
}

/// Locate the `blood` compiler binary.
///
/// Honors `ISO_SCENE_BLOOD`, then searches `PATH` and `$HOME/.local/bin/blood`.
///
/// # Errors
///
/// Returns a clear error when `blood` is not installed or unreachable.
pub fn find_blood() -> Result<PathBuf, String> {
    if let Ok(explicit) = env::var("ISO_SCENE_BLOOD") {
        let path = PathBuf::from(&explicit);
        if path.is_file() {
            return Ok(path);
        }
        return Err(format!(
            "Blood compiler `{explicit}` (from ISO_SCENE_BLOOD) was not found"
        ));
    }
    if let Ok(paths) = env::var("PATH") {
        let exe = if cfg!(windows) { "blood.exe" } else { "blood" };
        for dir in env::split_paths(&paths) {
            let candidate = dir.join(exe);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    if let Ok(home) = env::var("HOME") {
        let candidate = PathBuf::from(home).join(".local/bin/blood");
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(
        "Blood compiler (`blood`) was not found in PATH; install Blood or omit `--filter` / pass `--no-filters`"
            .to_owned(),
    )
}

/// Check whether a working `blood` compiler is available.
#[must_use]
pub fn blood_available() -> bool {
    find_blood().is_ok()
}

/// Query the installed `blood --version` string.
///
/// # Errors
///
/// Returns an error if the `blood` executable cannot be run or exits with a failure status.
pub fn blood_version(blood: &Path) -> Result<String, String> {
    let out = Command::new(blood)
        .arg("--version")
        .output()
        .map_err(|e| format!("failed to run `{}`: {e}", blood.display()))?;
    if !out.status.success() {
        return Err(format!(
            "`{} --version` failed: {}",
            blood.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Resolve default cache directory (`ISO_SCENE_FILTER_CACHE`, `$XDG_CACHE_HOME`,
/// `$HOME/.cache`, or system temp dir).
#[must_use]
pub fn default_cache_dir() -> PathBuf {
    if let Ok(explicit) = env::var("ISO_SCENE_FILTER_CACHE") {
        if !explicit.is_empty() {
            return PathBuf::from(explicit);
        }
    }
    if let Ok(xdg) = env::var("XDG_CACHE_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("iso-scene/blood-filters");
        }
    }
    if let Ok(home) = env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".cache/iso-scene/blood-filters");
        }
    }
    env::temp_dir().join("iso-scene-blood-filters")
}

/// Extract and validate the first `namespace <ident[.ident...]>` from a Blood source file.
pub(crate) fn extract_namespace(source: &str, path: &Path) -> Result<String, String> {
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("namespace") {
            if rest.chars().next().is_some_and(char::is_whitespace) {
                let ns = rest.split_whitespace().next().unwrap_or("");
                if is_valid_namespace(ns) {
                    if ns == "iso_filter" || ns == "iso_runner" {
                        return Err(format!(
                            "filter `{}` cannot use reserved namespace `{ns}`",
                            path.display()
                        ));
                    }
                    return Ok(ns.to_owned());
                }
                return Err(format!(
                    "filter `{}` has invalid namespace `{ns}`",
                    path.display()
                ));
            }
        }
    }
    Err(format!(
        "filter `{}` must declare `namespace <name>`",
        path.display()
    ))
}

fn is_valid_namespace(ns: &str) -> bool {
    !ns.is_empty()
        && ns.split('.').all(|seg| {
            let mut chars = seg.chars();
            chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        })
}

/// Compile a Blood filter `.blood` file into a cached sandboxed worker binary.
///
/// The user filter package is compiled with `caps: []` and no `ffi` block, so
/// the Blood compiler statically rejects filesystem, network, process, env,
/// FFI and `std.Unsafe` access inside user filter code.
///
/// # Errors
///
/// Returns diagnostics if Blood is missing, the source cannot be read or
/// parsed, or compilation fails or times out.
pub fn compile_filter(
    source_path: &Path,
    cache_dir_override: Option<&Path>,
    compile_timeout: Duration,
) -> Result<CompiledFilter, String> {
    let source = fs::read_to_string(source_path)
        .map_err(|e| format!("cannot read filter `{}`: {e}", source_path.display()))?;
    let namespace = extract_namespace(&source, source_path)?;
    let bundled_console = crate::config::is_bundled_console(&source);
    let blood = find_blood()?;
    let version = blood_version(&blood)?;

    let mut hasher = Sha256::new();
    hasher.update(b"iso-scene-blood-filter-v");
    hasher.update(&PROTOCOL_VERSION.to_le_bytes());
    hasher.update(&FILTER_API_VERSION.to_le_bytes());
    hasher.update(b"\0");
    hasher.update(version.as_bytes());
    hasher.update(b"\0");
    hasher.update(ISO_FILTER_LIB_SOURCE.as_bytes());
    hasher.update(b"\0");
    hasher.update(RUNNER_TEMPLATE.as_bytes());
    hasher.update(b"\0");
    hasher.update(namespace.as_bytes());
    hasher.update(b"\0");
    hasher.update(source.as_bytes());
    let key = hasher.finish_hex();

    let cache_root = cache_dir_override.map_or_else(default_cache_dir, Path::to_path_buf);
    let entry_dir = cache_root.join(&key[..32]);
    let exe_name = if cfg!(windows) {
        "worker.exe"
    } else {
        "worker"
    };
    let binary_path = entry_dir.join(exe_name);

    if binary_path.is_file() {
        return Ok(CompiledFilter {
            bundled_console,
            source_path: source_path.to_path_buf(),
            binary_path,
            cache_key: key,
            cache_hit: true,
            compile_duration: Duration::ZERO,
        });
    }

    fs::create_dir_all(&entry_dir).map_err(|e| {
        format!(
            "cannot create filter cache directory `{}`: {e}",
            entry_dir.display()
        )
    })?;

    // Unique temporary workspace so concurrent processes building the same filter never collide.
    let nonce = format!(
        "build-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    );
    let work_dir = entry_dir.join(&nonce);
    let result = build_in_workspace(
        &blood,
        &work_dir,
        &binary_path,
        &namespace,
        &source,
        source_path,
        compile_timeout,
    );
    let _ = fs::remove_dir_all(&work_dir);
    let compile_duration = result?;

    Ok(CompiledFilter {
        bundled_console,
        source_path: source_path.to_path_buf(),
        binary_path,
        cache_key: key,
        cache_hit: false,
        compile_duration,
    })
}

fn write_workspace_files(work_dir: &Path, namespace: &str, source: &str) -> Result<(), String> {
    let lib_src = work_dir.join("lib/src");
    let filter_src = work_dir.join("filter/src");
    let runner_src = work_dir.join("runner/src");
    for dir in [&lib_src, &filter_src, &runner_src] {
        fs::create_dir_all(dir)
            .map_err(|e| format!("cannot prepare Blood build directory: {e}"))?;
    }

    fs::write(
        work_dir.join("workspace.blood"),
        "Workspace { members: [\"lib\", \"filter\", \"runner\"] }\n",
    )
    .map_err(|e| format!("cannot write workspace.blood: {e}"))?;

    fs::write(
        work_dir.join("lib/package.blood"),
        "Package {\n    name: \"iso_filter\"\n    caps: []\n}\n",
    )
    .map_err(|e| format!("cannot write lib/package.blood: {e}"))?;
    fs::write(lib_src.join("iso_filter.blood"), ISO_FILTER_LIB_SOURCE)
        .map_err(|e| format!("cannot write iso_filter.blood: {e}"))?;

    fs::write(
        work_dir.join("filter/package.blood"),
        "Package {\n    name: \"user_filter\"\n    caps: []\n    deps: [Dep { name: \"iso_filter\", caps: [] }]\n}\n",
    )
    .map_err(|e| format!("cannot write filter/package.blood: {e}"))?;
    fs::write(filter_src.join("filter.blood"), source)
        .map_err(|e| format!("cannot write filter source: {e}"))?;

    fs::write(
        work_dir.join("runner/package.blood"),
        "Package {\n    name: \"iso_runner\"\n    entry: \"iso_runner.main\"\n    caps: [.Stdio]\n    deps: [\n        Dep { name: \"iso_filter\", caps: [] }\n        Dep { name: \"user_filter\", caps: [] }\n    ]\n}\n",
    )
    .map_err(|e| format!("cannot write runner/package.blood: {e}"))?;
    let runner_code = RUNNER_TEMPLATE.replace("{{NS}}", namespace);
    fs::write(runner_src.join("main.blood"), runner_code)
        .map_err(|e| format!("cannot write runner/src/main.blood: {e}"))?;
    Ok(())
}

fn build_in_workspace(
    blood: &Path,
    work_dir: &Path,
    final_binary: &Path,
    namespace: &str,
    source: &str,
    source_path: &Path,
    timeout: Duration,
) -> Result<Duration, String> {
    write_workspace_files(work_dir, namespace, source)?;

    let tmp_out = work_dir.join(if cfg!(windows) {
        "worker.exe"
    } else {
        "worker"
    });
    let started = Instant::now();
    let mut child = Command::new(blood)
        .current_dir(work_dir)
        .args(["build", "iso_runner.main", "--release", "-o"])
        .arg(&tmp_out)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to launch `{}`: {e}", blood.display()))?;

    let mut stdout_handle = child.stdout.take();
    let mut stderr_handle = child.stderr.take();
    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut s) = stdout_handle {
            let _ = std::io::Read::read_to_end(s, &mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut s) = stderr_handle {
            let _ = std::io::Read::read_to_end(s, &mut buf);
        }
        buf
    });

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!(
                        "compiling Blood filter `{}` timed out after {} ms",
                        source_path.display(),
                        timeout.as_millis()
                    ));
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                let _ = child.kill();
                return Err(format!("failed waiting on Blood compiler: {e}"));
            }
        }
    };

    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    let elapsed = started.elapsed();

    if !status.success() {
        let err_text = String::from_utf8_lossy(&stderr);
        let out_text = String::from_utf8_lossy(&stdout);
        let combined = if err_text.trim().is_empty() {
            out_text.trim().to_owned()
        } else if out_text.trim().is_empty() {
            err_text.trim().to_owned()
        } else {
            format!("{}\n{}", err_text.trim(), out_text.trim())
        };
        let cleaned = combined.replace(
            "filter/src/filter.blood",
            &source_path.display().to_string(),
        );
        return Err(format!(
            "Blood filter `{}` failed to compile:\n{cleaned}",
            source_path.display()
        ));
    }

    if let Err(rename_err) = fs::rename(&tmp_out, final_binary) {
        if !final_binary.is_file() {
            fs::copy(&tmp_out, final_binary).map_err(|copy_err| {
                format!(
                    "cannot install compiled filter `{}`: {rename_err}; copy failed: {copy_err}",
                    final_binary.display()
                )
            })?;
        }
    }
    Ok(elapsed)
}
