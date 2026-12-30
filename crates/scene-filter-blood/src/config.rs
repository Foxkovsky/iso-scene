//! Configuration, trust policy, resource limits and TOML filter pipelines.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Explicit security opt-in required before executing user Blood filter code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrustMode {
    /// Rejects execution of any external Blood filter code.
    #[default]
    Untrusted,
    /// Explicitly trusted by the user (CLI `--filter` / `--trust-filters`,
    /// trusted VS Code workspace + setting, or trusted MCP mode).
    Trusted,
}

/// One stage in a filter chain.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterSpec {
    pub path: PathBuf,
    pub params: Vec<(String, String)>,
}

/// Resource and safety limits for compiling and executing Blood filters.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterLimits {
    /// Maximum wall-clock time per rendered frame per filter stage.
    pub frame_timeout: Duration,
    /// Maximum wall-clock time for compiling one filter binary.
    pub compile_timeout: Duration,
    /// Maximum packet size and worker RSS memory budget in bytes.
    pub max_memory_bytes: usize,
    /// Maximum number of chained filters in one pipeline.
    pub max_filters: usize,
    /// Optional explicit cache directory override (defaults to XDG cache).
    pub cache_dir: Option<PathBuf>,
}

impl Default for FilterLimits {
    fn default() -> Self {
        Self {
            frame_timeout: Duration::from_secs(15),
            compile_timeout: Duration::from_secs(60),
            max_memory_bytes: 256 * 1024 * 1024,
            max_filters: 16,
            cache_dir: None,
        }
    }
}

/// Parse a `key=value` CLI parameter.
///
/// # Errors
///
/// Returns an error if `=` is missing or the key is empty.
pub fn parse_param(raw: &str) -> Result<(String, String), String> {
    let Some((key, value)) = raw.split_once('=') else {
        return Err(format!(
            "invalid filter parameter `{raw}`; expected `key=value`"
        ));
    };
    let key = key.trim();
    if key.is_empty() {
        return Err(format!(
            "invalid filter parameter `{raw}`; key must not be empty"
        ));
    }
    Ok((key.to_owned(), value.trim().to_owned()))
}

// The extension bundles its own copy. Match the actual source, allowing a
// checkout to use a different line ending from the packaged file.
pub(crate) fn is_bundled_console(source: &str) -> bool {
    const CONSOLE: &str = include_str!("../../../filters/console.blood");
    source.lines().eq(CONSOLE.lines())
}

/// Check a trusted stage before compilation. A project may supply an unrelated
/// filter named `console.blood` for which zero mix still changes pixels.
#[must_use]
pub fn is_console_bypassed(path: &Path, params: &[(String, String)]) -> bool {
    zero_mix(params) && fs::read_to_string(path).is_ok_and(|source| is_bundled_console(&source))
}

pub(crate) fn zero_mix(params: &[(String, String)]) -> bool {
    let last_mix = params
        .iter()
        .rev()
        .find(|(k, _)| k == "mix")
        .and_then(|(_, v)| v.trim().parse::<f64>().ok());
    matches!(last_mix, Some(m) if m.is_finite() && m <= 0.0)
}

/// Load a TOML filter pipeline configuration file.
///
/// Example format:
/// ```toml
/// [[filter]]
/// path = "filters/patina.blood"
/// [filter.params]
/// rust = 0.35
/// wear = 0.65
/// seed = 42
/// ```
///
/// # Errors
///
/// Returns a readable error on I/O, TOML syntax or schema mismatch.
pub fn load_config(path: &Path) -> Result<Vec<FilterSpec>, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("cannot read filter config `{}`: {e}", path.display()))?;
    let value: toml::Value = text
        .parse()
        .map_err(|e| format!("invalid TOML in `{}`: {e}", path.display()))?;
    let table = value
        .as_table()
        .ok_or_else(|| format!("`{}` must be a TOML table", path.display()))?;
    let entries = table
        .get("filter")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| {
            format!(
                "`{}` must define at least one `[[filter]]` table",
                path.display()
            )
        })?;
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let mut specs = Vec::with_capacity(entries.len());
    for (idx, entry) in entries.iter().enumerate() {
        let item = entry
            .as_table()
            .ok_or_else(|| format!("`filter[{idx}]` in `{}` must be a table", path.display()))?;
        let rel = item
            .get("path")
            .and_then(toml::Value::as_str)
            .ok_or_else(|| format!("`filter[{idx}]` in `{}` is missing `path`", path.display()))?;
        let filter_path = if Path::new(rel).is_absolute() {
            PathBuf::from(rel)
        } else {
            base.join(rel)
        };
        let mut params = Vec::new();
        if let Some(param_val) = item.get("params") {
            let ptable = param_val.as_table().ok_or_else(|| {
                format!(
                    "`filter[{idx}].params` in `{}` must be a table",
                    path.display()
                )
            })?;
            for (k, v) in ptable {
                let s = match v {
                    toml::Value::String(s) => s.clone(),
                    toml::Value::Integer(n) => n.to_string(),
                    toml::Value::Float(f) => f.to_string(),
                    toml::Value::Boolean(b) => b.to_string(),
                    _ => {
                        return Err(format!(
                            "`filter[{idx}].params.{k}` must be a string, number or boolean"
                        ));
                    }
                };
                params.push((k.clone(), s));
            }
        }
        specs.push(FilterSpec {
            path: filter_path,
            params,
        });
    }
    Ok(specs)
}
