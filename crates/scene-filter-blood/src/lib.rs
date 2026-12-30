//! Blood custom graphical filter integration for `iso-scene`.
//!
//! Architecture:
//! - User `.blood` filters are compiled once per content hash into native
//!   executables using Blood's capability sandbox (`caps: []` on user code,
//!   `caps: [.Stdio]` on the thin protocol runner, no FFI or `std.Unsafe`).
//! - Compiled workers live in a content-addressed cache and stay alive across
//!   frames, views, rotations and animation frames via a framed binary protocol
//!   (`ISBF` v1) over stdin/stdout pipes.
//! - Zero `unsafe` code in Rust (`#![forbid(unsafe_code)]` preserved workspace-wide).
//! - Explicit [`TrustMode::Trusted`] opt-in is required before any Blood code
//!   is compiled or executed.

pub mod compiler;
pub mod config;
mod hash;
pub mod protocol;
mod worker;

use std::sync::Mutex;
use std::time::Duration;

use scene_render::Image;
use scene_render::gbuffer::{ChannelMask, Gbuffer, GbufferFilter};

pub use compiler::{
    CompiledFilter, ISO_FILTER_LIB_SOURCE, blood_available, blood_version, compile_filter,
    default_cache_dir, find_blood,
};
pub use config::{
    FilterLimits, FilterSpec, TrustMode, is_console_bypassed, load_config, parse_param,
};
pub use protocol::{FILTER_API_VERSION, PROTOCOL_VERSION};

use worker::WorkerPool;

/// Per-stage compile and execution timing statistics.
#[derive(Clone, Debug)]
pub struct StageStats {
    pub path: std::path::PathBuf,
    pub cache_hit: bool,
    pub compile_duration: Duration,
    pub frames_run: u64,
    pub total_exec_duration: Duration,
}

struct Stage {
    spec: FilterSpec,
    compiled: CompiledFilter,
    pool: WorkerPool,
    exec_stats: Mutex<(u64, Duration)>,
}

/// Compiled, warm chain of one or more Blood graphical filters.
///
/// Implements [`GbufferFilter`] (`Send + Sync`) so sprite sheets, animations
/// and multi-rotation renders reuse warm worker processes across frames.
pub struct BloodFilterChain {
    stages: Vec<Stage>,
    required_channels: ChannelMask,
}

impl BloodFilterChain {
    /// Compile (or load from cache) and initialize a chain of Blood filters.
    ///
    /// # Errors
    ///
    /// Returns an error if `trust != TrustMode::Trusted`, if `specs` is empty
    /// or exceeds `limits.max_filters`, if Blood is unavailable, or if any
    /// filter fails to compile or complete the `HELLO` handshake.
    pub fn compile(
        specs: &[FilterSpec],
        trust: TrustMode,
        limits: &FilterLimits,
    ) -> Result<Self, String> {
        if trust != TrustMode::Trusted {
            return Err(
                "refusing to run custom Blood filters outside trusted mode; \
                 enable trusted mode explicitly (`--trust-filters` or trusted workspace setting)"
                    .to_owned(),
            );
        }
        if specs.is_empty() {
            return Err("filter chain requires at least one filter".to_owned());
        }
        if specs.len() > limits.max_filters {
            return Err(format!(
                "filter chain has {} filters, exceeding the limit of {}",
                specs.len(),
                limits.max_filters
            ));
        }

        let mut stages = Vec::with_capacity(specs.len());
        let mut required = ChannelMask::NONE;

        for spec in specs {
            let compiled = compile_filter(
                &spec.path,
                limits.cache_dir.as_deref(),
                limits.compile_timeout,
            )?;
            let pool = WorkerPool::new(
                spec.path.clone(),
                compiled.binary_path.clone(),
                limits.clone(),
            )?;
            required = required.union(pool.required_channels());
            stages.push(Stage {
                spec: spec.clone(),
                compiled,
                pool,
                exec_stats: Mutex::new((0, Duration::ZERO)),
            });
        }

        Ok(Self {
            stages,
            required_channels: required,
        })
    }

    /// Snapshot of compilation and execution timing per stage.
    #[must_use]
    pub fn stats(&self) -> Vec<StageStats> {
        self.stages
            .iter()
            .map(|stage| {
                let (frames_run, total_exec_duration) =
                    stage.exec_stats.lock().map_or((0, Duration::ZERO), |g| *g);
                StageStats {
                    path: stage.spec.path.clone(),
                    cache_hit: stage.compiled.cache_hit,
                    compile_duration: stage.compiled.compile_duration,
                    frames_run,
                    total_exec_duration,
                }
            })
            .collect()
    }

    /// Run this already-compiled filter chain with per-stage parameter overrides
    /// without recompiling or restarting the warm Blood worker processes.
    ///
    /// Stages that are a true no-op (`console.blood` with `mix <= 0`) are
    /// bypassed without modifying pixels.
    ///
    /// # Errors
    ///
    /// Returns an error if `per_stage_params.len() != self.stages.len()` or if
    /// any stage fails to execute.
    pub fn apply_with_params(
        &self,
        gbuffer: &Gbuffer,
        per_stage_params: &[Vec<(String, String)>],
    ) -> Result<Image, String> {
        if per_stage_params.len() != self.stages.len() {
            return Err(format!(
                "expected {} parameter sets for filter chain, got {}",
                self.stages.len(),
                per_stage_params.len()
            ));
        }
        let mut current_image: Option<Image> = None;
        for (stage, params) in self.stages.iter().zip(per_stage_params) {
            if stage.compiled.bundled_console && config::zero_mix(params) {
                continue;
            }
            let stage_gb;
            let input = if let Some(prev) = &current_image {
                stage_gb = gbuffer.with_rgba_stage(prev);
                &stage_gb
            } else {
                gbuffer
            };
            let (image, elapsed) = stage.pool.run_frame(input, params)?;
            if let Ok(mut guard) = stage.exec_stats.lock() {
                guard.0 += 1;
                guard.1 += elapsed;
            }
            current_image = Some(image);
        }
        if let Some(image) = current_image {
            return Ok(image);
        }
        // Every stage was bypassed (e.g., Console at mix=0): return the exact
        // pass-through lit+alpha image without touching RGB.
        let count = gbuffer.pixel_count();
        let mut rgba = vec![0_u8; count * 4];
        let has_lit = gbuffer.lit.len() == count * 3;
        let has_albedo = gbuffer.albedo.len() == count * 3;
        let has_alpha = gbuffer.alpha.len() == count;
        for i in 0..count {
            let a = if has_alpha { gbuffer.alpha[i] } else { 255 };
            if a == 0 {
                continue;
            }
            let rgb = if has_lit {
                &gbuffer.lit[i * 3..i * 3 + 3]
            } else if has_albedo {
                &gbuffer.albedo[i * 3..i * 3 + 3]
            } else {
                &[0, 0, 0][..]
            };
            rgba[i * 4] = rgb[0];
            rgba[i * 4 + 1] = rgb[1];
            rgba[i * 4 + 2] = rgb[2];
            rgba[i * 4 + 3] = a;
        }
        Ok(Image {
            width: gbuffer.width,
            height: gbuffer.height,
            rgba,
        })
    }
}

/// View over a compiled [`BloodFilterChain`] bound to per-call parameter overrides.
///
/// Lets long-lived servers (such as MCP) reuse compiled binaries and warm worker
/// processes across calls that change only numeric filter parameters.
pub struct BoundFilterChain<'a> {
    chain: &'a BloodFilterChain,
    params: &'a [Vec<(String, String)>],
}

impl<'a> BoundFilterChain<'a> {
    #[must_use]
    pub fn new(chain: &'a BloodFilterChain, params: &'a [Vec<(String, String)>]) -> Self {
        Self { chain, params }
    }
}

impl GbufferFilter for BoundFilterChain<'_> {
    fn required_channels(&self) -> ChannelMask {
        self.chain.required_channels()
    }

    fn apply(&self, gbuffer: &Gbuffer) -> Result<Image, String> {
        self.chain.apply_with_params(gbuffer, self.params)
    }
}

impl GbufferFilter for BloodFilterChain {
    fn required_channels(&self) -> ChannelMask {
        self.required_channels
    }

    fn apply(&self, gbuffer: &Gbuffer) -> Result<Image, String> {
        let params: Vec<Vec<(String, String)>> =
            self.stages.iter().map(|s| s.spec.params.clone()).collect();
        self.apply_with_params(gbuffer, &params)
    }
}
