//! Shared CLI parsing and trusted-mode compilation of Blood filter chains.

use std::path::PathBuf;
use std::time::Duration;

use scene_filter_blood::{
    BloodFilterChain, FilterLimits, FilterSpec, TrustMode, load_config, parse_param,
};

use crate::common::{Args, Parsed, usage};

/// Filter CLI arguments collected across `render`, `sprites` and `animate`.
#[derive(Default)]
pub(crate) struct FilterArgs {
    specs: Vec<FilterSpec>,
    pending_params: Vec<(String, String)>,
    config_path: Option<PathBuf>,
    trust_filters: bool,
    no_filters: bool,
    timeout_ms: Option<u64>,
}

impl FilterArgs {
    /// Consume one filter flag if `argument` matches; returns `Ok(true)` when handled.
    pub(crate) fn consume(&mut self, argument: &str, args: &mut Args) -> Parsed<bool> {
        match argument {
            "--filter" => {
                let path = PathBuf::from(args.value("--filter")?);
                let mut params = Vec::new();
                if self.specs.is_empty() && !self.pending_params.is_empty() {
                    params.append(&mut self.pending_params);
                }
                self.specs.push(FilterSpec { path, params });
                Ok(true)
            }
            "--filter-param" => {
                let raw = args.value("--filter-param")?;
                let pair = parse_param(&raw).map_err(usage)?;
                if let Some(last) = self.specs.last_mut() {
                    last.params.push(pair);
                } else {
                    self.pending_params.push(pair);
                }
                Ok(true)
            }
            "--filter-config" => {
                self.config_path = Some(PathBuf::from(args.value("--filter-config")?));
                Ok(true)
            }
            "--trust-filters" => {
                self.trust_filters = true;
                Ok(true)
            }
            "--no-filters" => {
                self.no_filters = true;
                Ok(true)
            }
            "--filter-timeout" => {
                let ms: u64 = args.parse(
                    "--filter-timeout",
                    |v: &u64| (100..=300_000).contains(v),
                    |v| format!("invalid filter timeout `{v}`; use 100..=300000 ms"),
                )?;
                self.timeout_ms = Some(ms);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Whether any filter was configured (ignoring `--no-filters`).
    pub(crate) fn requested(&self) -> bool {
        !self.no_filters
            && std::env::var("ISO_SCENE_DISABLE_FILTERS").ok().as_deref() != Some("1")
            && (!self.specs.is_empty() || self.config_path.is_some())
    }

    /// Compile (or load cached) filter workers, enforcing trusted mode for
    /// external pipeline configs.
    pub(crate) fn compile(&self) -> Parsed<Option<BloodFilterChain>> {
        if self.no_filters
            || std::env::var("ISO_SCENE_DISABLE_FILTERS").ok().as_deref() == Some("1")
        {
            return Ok(None);
        }

        let mut specs = Vec::new();
        if let Some(config) = &self.config_path {
            if !self.trust_filters {
                return Err(usage(format!(
                    "refusing to run filters from `{}` without `--trust-filters`; \
                     pass `--trust-filters` to explicitly allow executable Blood filters",
                    config.display()
                )));
            }
            let mut loaded = load_config(config).map_err(usage)?;
            specs.append(&mut loaded);
        }

        if !self.pending_params.is_empty() && self.specs.is_empty() && specs.is_empty() {
            return Err(usage(
                "`--filter-param` requires `--filter` or `--filter-config`",
            ));
        }
        if !self.pending_params.is_empty() && !specs.is_empty() {
            specs[0].params.extend(self.pending_params.iter().cloned());
        }
        specs.extend(self.specs.iter().cloned());

        if specs.is_empty() {
            return Ok(None);
        }

        // Skip the bundled Console before starting Blood. Other filters
        // (including missing files) still go through normal validation.
        specs.retain(|spec| !scene_filter_blood::is_console_bypassed(&spec.path, &spec.params));
        if specs.is_empty() {
            return Ok(None);
        }

        let mut limits = FilterLimits::default();
        if let Some(ms) = self.timeout_ms {
            limits.frame_timeout = Duration::from_millis(ms);
        }
        // Explicit CLI `--filter` flags or `--filter-config --trust-filters`
        // represent direct user opt-in.
        let chain =
            BloodFilterChain::compile(&specs, TrustMode::Trusted, &limits).map_err(|msg| {
                eprintln!("iso-scene: error[E0607]: {msg}");
                std::process::ExitCode::from(2)
            })?;
        Ok(Some(chain))
    }
}
