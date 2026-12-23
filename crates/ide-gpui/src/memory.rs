//! The memory indicator of the status bar (the web's `MemoryStatus.tsx`): the footprint of the IDE process and
//! of the processes it started, sampled off the UI thread. Hidden by default; the status bar menu shows it.

use std::time::Duration;

/// Status bar widget id, as the web's `MEMORY_WIDGET` (`appearance.statusBarWidgets`).
pub const WIDGET: &str = "perf.memory";
/// How often the indicator samples (`METRICS_INTERVAL_MS`).
pub const INTERVAL: Duration = Duration::from_secs(5);

const KB: f64 = 1024.;
const MB: f64 = KB * 1024.;
const GB: f64 = MB * 1024.;

fn trim(n: f64) -> String {
    let s = format!("{n:.1}");
    s.strip_suffix(".0").map(str::to_owned).unwrap_or(s)
}

/// `512B`, `12K`, `412M`, `1.9G` (binary units, as IDEA's indicator and the web's `formatBytes`).
pub fn format_bytes(bytes: u64) -> String {
    let b = bytes as f64;
    if b < KB {
        return format!("{bytes}B");
    }
    if b < MB {
        return format!("{}K", (b / KB).round());
    }
    let m = (b / MB).round();
    if m < 1024. { format!("{m}M") } else { format!("{}G", trim(b / GB)) }
}

/// `560 MB`, `1.1 GB` (the web's `formatSize`).
pub fn format_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b < KB {
        return format!("{bytes} B");
    }
    if b < MB {
        return format!("{} KB", (b / KB).round());
    }
    let m = (b / MB).round();
    if m < 1024. { format!("{m} MB") } else { format!("{} GB", trim(b / GB)) }
}

/// One reading of the indicator.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sample {
    /// The IDE process itself.
    pub app: u64,
    /// Language servers, runs, terminals and other processes it started.
    pub processes: u64,
}

impl Sample {
    /// Status bar text: `KaryoForge 560M`.
    pub fn label(&self) -> String {
        format!("KaryoForge {}", format_bytes(self.app))
    }

    /// Tooltip: `KaryoForge 560 MB · processes 80 MB`.
    pub fn tooltip(&self) -> String {
        let mut text = format!("KaryoForge {}", format_size(self.app));
        if self.processes > 0 {
            text.push_str(&format!(" \u{b7} processes {}", format_size(self.processes)));
        }
        text.push_str(". Click to release free memory");
        text
    }
}

/// How busy the machine the project runs on is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Machine {
    /// `None` on the first reading, which has nothing to compare with.
    pub cpu: Option<f32>,
    /// Used and total bytes.
    pub memory: Option<(u64, u64)>,
    /// Free and total bytes of the project's volume.
    pub disk: Option<(u64, u64)>,
}

impl Machine {
    pub fn of(m: &ide_host::ops::host_metrics::HostMetrics) -> Self {
        Self {
            cpu: m.cpu_percent,
            memory: m.memory_used_bytes.zip(m.memory_total_bytes).filter(|(_, total)| *total > 0),
            disk: m.disk_available_bytes.zip(m.disk_total_bytes).filter(|(_, total)| *total > 0),
        }
    }

    /// Less than 2 GB or 2% of the volume is free: builds start to fail.
    pub fn low_disk(&self) -> bool {
        self.disk.is_some_and(|(free, total)| (free as f64) < 2. * GB || (free as f64) < total as f64 * 0.02)
    }

    /// After the footprint in the status bar: `CPU 12% · RAM 61%`, and the free space while it is low.
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        parts.extend(self.cpu.map(|c| format!("CPU {c:.0}%")));
        parts.extend(self.memory.map(|(used, total)| format!("RAM {:.0}%", used as f64 / total as f64 * 100.)));
        if self.low_disk() {
            parts.extend(
                self.disk
                    .map(|(free, _)| crate::locale::message("{size} free", "size", &format_size(free)).to_string()),
            );
        }
        parts.join(" \u{b7} ")
    }

    pub fn tooltip(&self) -> String {
        let of = |a: u64, b: u64| format!("{} / {}", format_size(a), format_size(b));
        let mut parts = Vec::new();
        parts.extend(self.cpu.map(|c| format!("CPU {c:.0}%")));
        parts.extend(self.memory.map(|(used, total)| format!("RAM {}", of(used, total))));
        parts.extend(
            self.disk.map(|(free, total)| format!("{} {}", crate::locale::text("Free disk space:"), of(free, total))),
        );
        parts.join(" \u{b7} ")
    }
}

/// Reads the footprint of this process and its descendants; blocking, call off the UI thread.
pub fn sample() -> Option<Sample> {
    use ide_workspace::memory::{ProcessTable, footprint_bytes};
    let me = std::process::id();
    let app = footprint_bytes(me)?;
    let table = ProcessTable::snapshot();
    let processes = table.tree(me).into_iter().filter(|pid| *pid != me).filter_map(footprint_bytes).sum();
    Some(Sample { app, processes })
}

/// What a click does: reads, hands the pages the allocator freed back to the OS, then reads again.
pub fn collect() -> (Option<Sample>, Option<Sample>) {
    let before = sample();
    ide_core::memory::release_free_pages();
    (before, sample())
}

/// The notice after a click: how much the IDE process gave back (zero too).
pub fn released(before: Sample, after: Sample) -> String {
    format!("Released {} of memory", format_size(before.app.saturating_sub(after.app)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn sizes_read_as_the_web_formats_them() {
        assert_eq!(format_bytes(512), "512B");
        assert_eq!(format_bytes(12 * 1024), "12K");
        assert_eq!(format_bytes(412 * 1024 * 1024), "412M");
        assert_eq!(format_bytes((1.9 * GB) as u64), "1.9G");
        assert_eq!(format_bytes((1023.6 * MB) as u64), "1G");
        assert_eq!(format_size(560 * 1024 * 1024), "560 MB");
        assert_eq!(format_size((1.1 * GB) as u64), "1.1 GB");
        let s = Sample { app: 560 << 20, processes: 80 << 20 };
        assert_eq!(s.label(), "KaryoForge 560M");
        assert!(s.tooltip().starts_with("KaryoForge 560 MB \u{b7} processes 80 MB"));
        let after = Sample { app: 500 << 20, processes: 80 << 20 };
        assert_eq!(released(s, after), "Released 60 MB of memory");
        assert_eq!(released(after, s), "Released 0 B of memory", "a footprint that grew released nothing");
    }

    #[test]
    fn the_machine_shows_its_load_and_warns_of_a_full_disk() {
        let gb = |n: u64| n << 30;
        let mut m = Machine { cpu: Some(12.4), memory: Some((gb(4), gb(16))), disk: Some((gb(100), gb(500))) };
        assert_eq!(m.label(), "CPU 12% \u{b7} RAM 25%");
        assert_eq!(m.tooltip(), "CPU 12% \u{b7} RAM 4 GB / 16 GB \u{b7} Free disk space: 100 GB / 500 GB");
        m.disk = Some((gb(1), gb(500)));
        assert!(m.low_disk());
        assert_eq!(m.label(), "CPU 12% \u{b7} RAM 25% \u{b7} 1 GB free");
        assert_eq!(Machine::default().label(), "");
    }

    #[test]
    fn this_process_has_a_footprint() {
        let s = sample().expect("a sample of this process");
        assert!(s.app > 1 << 20, "{s:?}");
    }
}
