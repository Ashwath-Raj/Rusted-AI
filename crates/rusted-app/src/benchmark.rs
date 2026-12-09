//! M6 performance measurement and benchmark instrumentation infrastructure.
//!
//! Records environment metadata, fixed fixture identifiers, and repeated-observation
//! statistics (median, p95, min, max, spread) across inference, VM/QMP, guest tools,
//! workspace broker, and SQLite transactions. Never fabricates benchmark results.

use rusted_types::CONTRACT_SCHEMA_VERSION;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// Hardware, OS, toolchain, model, and VM metadata recorded with every benchmark run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentProfile {
    /// Operating system and kernel release string.
    pub os_and_kernel: String,
    /// Host CPU model name.
    pub cpu_model: String,
    /// Total system RAM in MiB.
    pub total_ram_mib: u64,
    /// GPU device name, if present.
    pub gpu_name: Option<String>,
    /// GPU VRAM capacity in MiB, if present.
    pub gpu_vram_mib: Option<u64>,
    /// NVIDIA driver version string, if present.
    pub nvidia_driver_version: Option<String>,
    /// CUDA toolkit version string, if present.
    pub cuda_toolkit_version: Option<String>,
    /// Pinned Rust toolchain version.
    pub rust_toolchain: String,
    /// Pinned `mistral.rs` Git revision.
    pub mistralrs_revision: String,
    /// Model identifier (e.g. `google/gemma-4-E2B-it`).
    pub model_id: String,
    /// SHA-256 hex digest of the active GGUF model file.
    pub model_sha256: String,
    /// SHA-256 hex digest of the active BF16 vision projector file.
    pub projector_sha256: String,
    /// Configured model context length in tokens.
    pub context_length: u32,
    /// Configured sampling profile identifier.
    pub sampling_profile_id: String,
    /// Configured VM profile identifier.
    pub vm_profile_id: String,
}

/// Separate subsystem latency and throughput metrics tracked in M6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BenchmarkMetricKind {
    /// Cold model + projector load duration (ms).
    ModelColdLoadMs,
    /// Warm model inference duration (ms).
    WarmModelExecutionMs,
    /// Prompt processing duration (ms).
    PromptProcessingMs,
    /// Time to first visible output token (ms).
    TimeToFirstVisibleTokenMs,
    /// Token decode throughput (tokens/sec).
    TokenDecodeThroughputTokPerSec,
    /// Image decoding and limit-checked preprocessing duration (ms).
    ImagePreprocessingMs,
    /// Image-conditioned multimodal inference duration (ms).
    ImageConditionedInferenceMs,
    /// Guest screenshot capture duration (ms).
    ScreenshotCaptureMs,
    /// VM boot to QMP-ready duration (ms).
    VmBootMs,
    /// VM graceful shutdown duration (ms).
    VmShutdownMs,
    /// Individual QMP command round-trip latency (ms).
    QmpCommandLatencyMs,
    /// Guest shell execution latency (ms).
    GuestShellLatencyMs,
    /// Guest filesystem operation latency (ms).
    GuestFsOperationMs,
    /// GUI action + post-action observation cycle duration (ms).
    GuiActionObserveCycleMs,
    /// Workspace staging and copy-back duration (ms).
    WorkspaceStagingAndCopyBackMs,
    /// SQLite transactional state + audit commit latency (ms).
    SqliteTransactionLatencyMs,
    /// End-to-end task completion duration (ms).
    FullTaskDurationMs,
}

/// Summary statistics computed over repeated observations of a single metric.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MetricSummary {
    /// Number of recorded observations.
    pub count: usize,
    /// Minimum observed value.
    pub min: f64,
    /// Median (50th percentile) value.
    pub median: f64,
    /// 95th percentile value.
    pub p95: f64,
    /// Maximum observed value.
    pub max: f64,
    /// Interquartile range (`p75 - p25`) measuring spread.
    pub iqr_spread: f64,
}

/// Mutable collector of repeated observations for a single [`BenchmarkMetricKind`].
#[derive(Debug, Clone, Default)]
pub struct MetricRecorder {
    samples: Vec<f64>,
}

impl MetricRecorder {
    /// Records one finite, non-negative observation.
    pub fn record(&mut self, value: f64) {
        if value.is_finite() && value >= 0.0 {
            self.samples.push(value);
        }
    }

    /// Computes summary statistics; returns `None` if no valid samples were recorded.
    #[must_use]
    pub fn summarize(&self) -> Option<MetricSummary> {
        if self.samples.is_empty() {
            return None;
        }
        let mut sorted = self.samples.clone();
        sorted.sort_by(f64::total_cmp);
        let count = sorted.len();
        let min = sorted[0];
        let max = sorted[count - 1];
        let median = percentile(&sorted, 50.0);
        let p25 = percentile(&sorted, 25.0);
        let p75 = percentile(&sorted, 75.0);
        let p95 = percentile(&sorted, 95.0);
        Some(MetricSummary {
            count,
            min,
            median,
            p95,
            max,
            iqr_spread: (p75 - p25).max(0.0),
        })
    }
}

fn percentile(sorted: &[f64], pct: f64) -> f64 {
    if sorted.len() == 1 {
        return sorted[0];
    }
    let rank = (pct / 100.0) * ((sorted.len() - 1) as f64);
    let lower = rank.floor() as usize;
    let upper = rank.ceil() as usize;
    if lower == upper {
        sorted[lower]
    } else {
        let weight = rank - (lower as f64);
        sorted[lower] + weight * (sorted[upper] - sorted[lower])
    }
}

/// Monotonic wall-clock timer for instrumenting an individual operation.
#[derive(Debug)]
pub struct ScopedTimer {
    started: Instant,
}

impl ScopedTimer {
    /// Starts a monotonic timer.
    #[must_use]
    pub fn start() -> Self {
        Self {
            started: Instant::now(),
        }
    }

    /// Returns elapsed milliseconds as `f64`.
    #[must_use]
    pub fn elapsed_ms(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1000.0
    }
}

/// Complete, versioned M6 benchmark report produced from real repeated measurements.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BenchmarkReport {
    /// Schema version matching [`CONTRACT_SCHEMA_VERSION`].
    pub schema_version: u32,
    /// Fixed deterministic fixture identifier.
    pub fixture_id: String,
    /// Hardware/software environment profile.
    pub environment: EnvironmentProfile,
    /// Aggregated metric summaries keyed by [`BenchmarkMetricKind`].
    pub metrics: BTreeMap<BenchmarkMetricKind, MetricSummary>,
    /// UTC epoch seconds when the report was finalized.
    pub recorded_at_epoch_secs: u64,
}

/// Builder that accumulates repeated observations and emits a [`BenchmarkReport`].
#[derive(Debug, Clone)]
pub struct BenchmarkSuite {
    fixture_id: String,
    environment: EnvironmentProfile,
    recorders: BTreeMap<BenchmarkMetricKind, MetricRecorder>,
}

impl BenchmarkSuite {
    /// Creates a new [`BenchmarkSuite`] for a fixed fixture and environment profile.
    #[must_use]
    pub fn new(fixture_id: impl Into<String>, environment: EnvironmentProfile) -> Self {
        Self {
            fixture_id: fixture_id.into(),
            environment,
            recorders: BTreeMap::new(),
        }
    }

    /// Records a single sample for `kind`.
    pub fn record_sample(&mut self, kind: BenchmarkMetricKind, value: f64) {
        self.recorders.entry(kind).or_default().record(value);
    }

    /// Finalizes all recorded metrics into a [`BenchmarkReport`].
    #[must_use]
    pub fn finalize(&self) -> BenchmarkReport {
        let mut metrics = BTreeMap::new();
        for (kind, recorder) in &self.recorders {
            if let Some(summary) = recorder.summarize() {
                metrics.insert(*kind, summary);
            }
        }
        let recorded_at_epoch_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        BenchmarkReport {
            schema_version: CONTRACT_SCHEMA_VERSION,
            fixture_id: self.fixture_id.clone(),
            environment: self.environment.clone(),
            metrics,
            recorded_at_epoch_secs,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metric_recorder_computes_median_p95_and_iqr_spread() {
        let mut rec = MetricRecorder::default();
        for v in [10.0, 20.0, 30.0, 40.0, 50.0] {
            rec.record(v);
        }
        // Negative and non-finite inputs must be ignored.
        rec.record(-5.0);
        rec.record(f64::NAN);

        let summary = rec.summarize();
        assert!(summary.is_some());
        if let Some(s) = summary {
            assert_eq!(s.count, 5);
            assert!((s.min - 10.0).abs() < f64::EPSILON);
            assert!((s.median - 30.0).abs() < f64::EPSILON);
            assert!((s.max - 50.0).abs() < f64::EPSILON);
            assert!((s.iqr_spread - 20.0).abs() < f64::EPSILON);
        }
    }

    #[test]
    fn benchmark_suite_roundtrips_json() -> Result<(), Box<dyn std::error::Error>> {
        let env = EnvironmentProfile {
            os_and_kernel: "Ubuntu Linux".to_string(),
            cpu_model: "test-cpu".to_string(),
            total_ram_mib: 16384,
            gpu_name: Some("RTX 3050 6GB".to_string()),
            gpu_vram_mib: Some(6144),
            nvidia_driver_version: Some("595.99.02".to_string()),
            cuda_toolkit_version: Some("13.3".to_string()),
            rust_toolchain: "1.100.0".to_string(),
            mistralrs_revision: "465191d0b0a7e2432d327b0de06204ab3f94d3a2".to_string(),
            model_id: "google/gemma-4-E2B-it".to_string(),
            model_sha256: "71e6e8cb64a76da1a734fb8f6ba389d2784950d9902f5e87244fca0a15190c94"
                .to_string(),
            projector_sha256: "04125f8e2a1135824e48064c32157356704e6681a9f3af669af321a3c70c39d7"
                .to_string(),
            context_length: 2048,
            sampling_profile_id: "deterministic-temp0".to_string(),
            vm_profile_id: "ubuntu-desktop-isolated".to_string(),
        };
        let mut suite = BenchmarkSuite::new("fixture-text-ok", env);
        suite.record_sample(BenchmarkMetricKind::ModelColdLoadMs, 23871.0);
        suite.record_sample(BenchmarkMetricKind::TimeToFirstVisibleTokenMs, 28770.0);
        let report = suite.finalize();
        let encoded = serde_json::to_string(&report)?;
        let decoded: BenchmarkReport = serde_json::from_str(&encoded)?;
        assert_eq!(report.fixture_id, decoded.fixture_id);
        assert_eq!(report.metrics.len(), 2);
        Ok(())
    }
}
