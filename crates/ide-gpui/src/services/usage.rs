//! A short series for the current visible selection. Missing counters stay
//! missing, so a partial Compose sample never looks like a drop to zero.
use super::*;
use ide_docker::DockerContainerStats;
use std::collections::{BTreeSet, VecDeque};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const SAMPLES: usize = 40;
type Sample = [Option<f64>; 4];

fn bytes(raw: &str) -> Option<f64> {
    let s = raw.trim();
    let end = s.find(|c: char| !c.is_ascii_digit() && c != '.')?;
    let value = s[..end].parse::<f64>().ok()?;
    let factor = match s[end..].trim().to_ascii_lowercase().as_str() {
        "b" => 1.,
        "kb" => 1e3,
        "mb" => 1e6,
        "gb" => 1e9,
        "tb" => 1e12,
        "pb" => 1e15,
        "kib" => 1024.,
        "mib" => 1024_f64.powi(2),
        "gib" => 1024_f64.powi(3),
        "tib" => 1024_f64.powi(4),
        "pib" => 1024_f64.powi(5),
        _ => return None,
    };
    (value * factor).is_finite().then_some(value * factor)
}

fn pair(raw: &str) -> Option<f64> {
    let (a, b) = raw.split_once('/')?;
    Some(bytes(a)? + bytes(b)?)
}

fn sum(stats: &[DockerContainerStats]) -> Sample {
    if stats.is_empty() {
        return [None; 4];
    }
    let mut out = [Some(0.); 4];
    for stat in stats {
        let cpu = stat
            .cpu_perc
            .trim()
            .strip_suffix('%')
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.);
        let mem = bytes(stat.mem_usage.split('/').next().unwrap_or_default());
        let row = [cpu, mem, pair(&stat.net_io), pair(&stat.block_io)];
        for (total, value) in out.iter_mut().zip(row) {
            *total = total.zip(value).map(|(a, b)| a + b);
        }
    }
    out
}

pub(super) fn members(node: &Node, containers: &[DockerContainer]) -> Vec<String> {
    containers
        .iter()
        .filter(|c| {
            c.state == "running"
                && match node {
                    Node::Project(p) => c.compose_project.as_ref() == Some(p),
                    Node::Service(p, s) => {
                        c.compose_project.as_ref() == Some(p) && c.compose_service.as_ref() == Some(s)
                    }
                    Node::Container(id) => &c.id == id,
                    Node::Docker | Node::Images | Node::Image(_) => false,
                }
        })
        .map(|c| c.id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[derive(Default)]
pub(super) struct Usage {
    visible: bool,
    ids: Vec<String>,
    selected: Option<Node>,
    samples: VecDeque<Sample>,
    stop: Arc<AtomicBool>,
    poll: Option<Task<()>>,
}
impl Drop for Usage {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl ServicesPanel {
    /// Current selection, oldest sample first. CPU percent, resident bytes,
    /// combined network bytes and combined block I/O bytes, in that order.
    pub fn usage_samples(&self) -> &VecDeque<[Option<f64>; 4]> {
        &self.usage.samples
    }

    pub(crate) fn usage_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if visible == self.usage.visible {
            return;
        }
        self.usage.visible = visible;
        self.restart_usage(cx);
    }

    pub(super) fn restart_usage(&mut self, cx: &mut Context<Self>) {
        let ids = if self.usage.visible && self.error.is_none() {
            self.selected.as_ref().map(|node| members(node, self.containers())).unwrap_or_default()
        } else {
            Vec::new()
        };
        let state = &mut self.usage;
        if state.ids == ids && state.selected == self.selected {
            return;
        }
        state.stop.store(true, Ordering::Release);
        state.poll = None;
        state.ids = ids.clone();
        state.selected = self.selected.clone();
        state.samples.clear();
        if ids.is_empty() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        state.stop = stop.clone();
        let backend = self.backend.clone();
        state.poll = Some(cx.spawn(async move |this, cx| {
            loop {
                let current = ids.clone();
                let cancelled = stop.clone();
                let Ok(task) = this.update(cx, |_, cx| {
                    backend.call_trusted(cx, move |host, _| async move {
                        let all = futures::stream::iter(current)
                            .map(|id| {
                                let host = host.clone();
                                let cancelled = cancelled.clone();
                                async move {
                                    if cancelled.load(Ordering::Acquire) {
                                        return None;
                                    }
                                    ops::docker::docker_container_stats(&host, DockerEndpoint::Default, id).await.ok()
                                }
                            })
                            .buffer_unordered(4)
                            .collect::<Vec<_>>()
                            .await;
                        Ok(all.into_iter().collect::<Option<Vec<_>>>().map(|stats| sum(&stats)).unwrap_or([None; 4]))
                    })
                }) else {
                    break;
                };
                let sample = task.await.unwrap_or([None; 4]);
                if stop.load(Ordering::Acquire) {
                    break;
                }
                if this
                    .update(cx, |this, cx| {
                        let samples = &mut this.usage.samples;
                        if samples.len() == SAMPLES {
                            samples.pop_front();
                        }
                        samples.push_back(sample);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(2)).await;
            }
        }));
    }

    pub(super) fn charts(&self, cx: &App) -> AnyElement {
        let p = *theme::palette(cx);
        let samples = &self.usage.samples;
        let Some(last) = samples.back() else {
            return div()
                .px_2()
                .py_1()
                .text_color(p.fg_muted)
                .child(if self.usage.ids.is_empty() {
                    "Metrics unavailable · No running container or Docker is offline"
                } else {
                    "Reading container metrics…"
                })
                .into_any_element();
        };
        let colors = [p.accent, p.success, p.warning, p.fg_secondary];
        div()
            .flex()
            .gap_2()
            .flex_none()
            .p_2()
            .debug_selector(|| "svc-charts".into())
            .children(["CPU", "Memory", "Network I/O", "Block I/O"].iter().enumerate().map(|(i, name)| {
                let max = samples.iter().filter_map(|s| s[i]).fold(if i == 0 { 100.0 } else { 1.0 }, f64::max);
                let value = match last[i] {
                    Some(v) if i == 0 => format!("{v:.1}%"),
                    Some(v) => format_bytes(v),
                    None => "Unavailable".to_owned(),
                };
                let bars = div().flex().items_end().h(px(38.)).bg(p.hover).children((0..SAMPLES).map(|j| {
                    let v = j.checked_sub(SAMPLES - samples.len()).and_then(|at| samples[at][i]);
                    div()
                        .flex_1()
                        .min_w_0()
                        .when_some(v, |bar, v| bar.h(relative((v / max).clamp(0., 1.) as f32)).bg(colors[i]))
                }));
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_color(p.fg_muted).truncate().child((*name).to_owned()))
                    .child(bars)
                    .child(div().truncate().child(value))
            }))
            .into_any_element()
    }
}

fn format_bytes(mut value: f64) -> String {
    for suffix in ["B", "KiB", "MiB", "GiB", "TiB"] {
        if value < 1024. || suffix == "TiB" {
            return format!("{value:.1} {suffix}");
        }
        value /= 1024.;
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    #[test]
    fn sums_compose_metrics_and_keeps_missing_counters_unavailable() {
        let mut sample = DockerContainerStats {
            cpu_perc: "2.4%".into(),
            mem_usage: "2MiB / 10GiB".into(),
            mem_perc: String::new(),
            net_io: "5kB / 2MB".into(),
            block_io: "4KiB / 0B".into(),
            pids: "1".into(),
        };
        assert_eq!(sum(&[sample.clone(), sample.clone()]), [Some(4.8), Some(4194304.), Some(4010000.), Some(8192.)]);
        sample.block_io = "--".into();
        sample.cpu_perc = "90%".into();
        assert_eq!(sum(&[sample]), [Some(90.), Some(2097152.), Some(2005000.), None]);
        assert_eq!(sum(&[]), [None; 4]);
    }
}
