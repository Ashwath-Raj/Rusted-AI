//! Short-lived, read-only telemetry shared by the console and local Handoff.
//! The inference broker always rechecks headroom independently before load.
use super::{Duration, GpuTelemetry, Instant, MetricState};
use tokio::{process::Command, sync::Mutex, time::timeout};

const FRESH: Duration = Duration::from_secs(2);

#[derive(Clone)]
struct Reading {
    console: GpuTelemetry,
    free_mib: Option<u64>,
}

#[derive(Default)]
pub(super) struct Monitor(Mutex<Option<(Instant, Reading)>>);

impl Monitor {
    pub(super) fn invalidate(&self) {
        // Never block a release on a telemetry command. Concurrent readings
        // expire on their normal two-second deadline.
        if let Ok(mut cache) = self.0.try_lock() {
            *cache = None;
        }
    }

    async fn sample(&self) -> Reading {
        // Serialize a burst of navigations into one bounded diagnostic.
        let mut slot = self.0.lock().await;
        if let Some((at, reading)) = &*slot
            && at.elapsed() < FRESH
        {
            return reading.clone();
        }
        let reading = read().await;
        *slot = Some((Instant::now(), reading.clone()));
        reading
    }

    pub(super) async fn console(&self) -> GpuTelemetry {
        self.sample().await.console
    }

    pub(super) async fn free_mib(&self, refresh: bool) -> Option<u64> {
        if !refresh {
            // No process launch or waiting on unrelated project pages.
            let slot = self.0.try_lock().ok()?;
            let (at, reading) = slot.as_ref()?;
            return (at.elapsed() < FRESH).then_some(reading.free_mib).flatten();
        }
        timeout(Duration::from_millis(350), self.sample())
            .await
            .ok()?
            .free_mib
    }
}

fn missing(state: MetricState, reason: &str) -> Reading {
    Reading {
        console: GpuTelemetry {
            state,
            source: "nvidia-smi".into(),
            name: None,
            utilization_percent: None,
            vram_used_mib: None,
            vram_total_mib: None,
            gpu_temp_c: None,
            vram_temp_c: None,
            power_draw_w: None,
            reason: Some(reason.into()),
        },
        free_mib: None,
    }
}

async fn read() -> Reading {
    let mut cmd = Command::new("/usr/bin/nvidia-smi");
    cmd.env_clear().kill_on_drop(true).args([
        "--query-gpu=name,memory.used,memory.total,utilization.gpu,temperature.gpu,power.draw,memory.free",
        "--format=csv,noheader,nounits",
    ]);
    match rusted_inference::broker::selected_cuda_device() {
        Ok(Some(id)) => {
            cmd.arg(format!("--id={id}"));
        }
        Ok(None) => {}
        Err(_) => return missing(MetricState::Unavailable, "Select one CUDA device."),
    }
    match timeout(Duration::from_secs(2), cmd.output()).await {
        Ok(Ok(output)) if output.status.success() => {
            parse(&String::from_utf8_lossy(&output.stdout))
        }
        Ok(_) => missing(MetricState::Unavailable, "nvidia-smi unavailable"),
        Err(_) => missing(MetricState::Error, "nvidia-smi timed out"),
    }
}

fn parse(raw: &str) -> Reading {
    let mut sample = missing(MetricState::Error, "unexpected nvidia-smi CSV output");
    let mut headroom = None;
    for (i, line) in raw.lines().enumerate() {
        let cols: Vec<_> = line.split(',').map(str::trim).collect();
        let [name, used, total, util, temp, power, free] = cols.as_slice() else {
            return missing(MetricState::Error, "unexpected nvidia-smi CSV output");
        };
        if i == 0 {
            sample.console = GpuTelemetry {
                state: MetricState::Live,
                source: "nvidia-smi".into(),
                name: Some((*name).to_owned()),
                utilization_percent: util.parse().ok(),
                vram_used_mib: used.parse().ok(),
                vram_total_mib: total.parse().ok(),
                gpu_temp_c: temp.parse().ok(),
                vram_temp_c: None,
                power_draw_w: power.parse().ok(),
                reason: None,
            };
        }
        // Reserved device memory makes total - used an unsafe estimate.
        let Ok(free) = free.parse::<u64>() else {
            return sample;
        };
        headroom = Some(headroom.map_or(free, |n: u64| n.min(free)));
    }
    sample.free_mib = headroom;
    sample
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn loc_004_sample_is_bounded_shared_and_never_authorizes_load() {
        const DEVICE: &str = "GPU 0, 3163, 6144, 95, 68, 43.16, 2644";
        let single = parse(DEVICE);
        assert_eq!(single.free_mib, Some(2644));
        assert_eq!(single.console.vram_used_mib, Some(3163));
        let pair = parse(&format!("{DEVICE}\nGPU 1, 1024, 2048, 0, 56, N/A, 900\n"));
        assert_eq!(pair.free_mib, Some(900));
        assert_eq!(pair.console.name.as_deref(), Some("GPU 0"));
        assert!(parse(&format!("{DEVICE}\nother")).free_mib.is_none());
        assert!(parse(&DEVICE.replace("2644", "N/A")).free_mib.is_none());
        let monitor = Monitor::default();
        assert!(monitor.free_mib(false).await.is_none());
        *monitor.0.lock().await = Some((Instant::now(), pair.clone()));
        assert_eq!(monitor.free_mib(true).await, Some(900));
        assert_eq!(monitor.console().await, pair.console);
        *monitor.0.lock().await = Some((Instant::now() - FRESH, pair));
        assert!(monitor.free_mib(false).await.is_none());
    }
}
