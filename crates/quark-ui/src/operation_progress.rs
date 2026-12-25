//! Truthful process-local progress metrics. A pause is a request, not an
//! assertion that every native worker or OS call has stopped.
use crate::{JobId, Progress};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const MAX_SAMPLES: usize = 32;
const SAMPLE_HORIZON: Duration = Duration::from_secs(3);
const MIN_RATE_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, Default)]
pub struct Metrics {
    pub wall: Duration,
    /// Wall time excluding intervals during which pause was requested.
    /// This is not measured CPU or exact active-worker time.
    pub without_pause_request: Duration,
    pub bytes_per_second: Option<f64>,
    pub eta: Option<Duration>,
}

#[derive(Default)]
pub struct Tracker {
    job: Option<JobId>,
    started: Option<Instant>,
    previous: Option<Instant>,
    previous_paused: bool,
    pause_duration: Duration,
    phase: String,
    samples: VecDeque<(Instant, u64)>,
    pub metrics: Metrics,
}
impl Tracker {
    pub fn observe(
        &mut self,
        id: JobId,
        started: Instant,
        now: Instant,
        progress: &Progress,
        pause_requested: bool,
        cancelled: bool,
    ) {
        if self.job != Some(id) {
            *self = Self {
                job: Some(id),
                started: Some(started),
                ..Self::default()
            };
        }
        if self.previous_paused {
            if let Some(previous) = self.previous {
                self.pause_duration = self
                    .pause_duration
                    .saturating_add(now.saturating_duration_since(previous));
            }
        }
        let phase_changed = self.phase != progress.phase;
        if phase_changed
            || pause_requested
            || cancelled
            || self.previous_paused
            || self
                .samples
                .back()
                .is_some_and(|(_, bytes)| progress.completed_bytes < *bytes)
        {
            self.samples.clear();
        }
        self.phase.clone_from(&progress.phase);
        self.previous = Some(now);
        self.previous_paused = pause_requested;
        if !pause_requested && !cancelled {
            self.samples.push_back((now, progress.completed_bytes));
            while self.samples.len() > MAX_SAMPLES
                || self.samples.front().is_some_and(|(instant, _)| {
                    now.saturating_duration_since(*instant) > SAMPLE_HORIZON
                })
            {
                self.samples.pop_front();
            }
        }
        let rate =
            self.samples
                .front()
                .zip(self.samples.back())
                .and_then(|((start, a), (end, b))| {
                    let elapsed = end.saturating_duration_since(*start);
                    let bytes = b.checked_sub(*a)?;
                    if elapsed < MIN_RATE_INTERVAL || bytes == 0 {
                        return None;
                    }
                    let rate = bytes as f64 / elapsed.as_secs_f64();
                    (rate.is_finite() && rate > 0.).then_some(rate)
                });
        let eta = rate.zip(progress.total_bytes).and_then(|(rate, total)| {
            if progress.completed_bytes > total {
                return None;
            }
            Duration::try_from_secs_f64((total - progress.completed_bytes) as f64 / rate).ok()
        });
        let wall = now.saturating_duration_since(self.started.unwrap_or(started));
        self.metrics = Metrics {
            wall,
            without_pause_request: wall.saturating_sub(self.pause_duration),
            bytes_per_second: rate,
            eta,
        };
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rolling_metrics_do_not_fabricate_eta_or_rate_during_pause() {
        let start = Instant::now();
        let mut tracker = Tracker::default();
        let mut progress = Progress {
            phase: "Reading".into(),
            completed_bytes: 0,
            total_bytes: Some(4000),
            ..Default::default()
        };
        tracker.observe(1, start, start, &progress, false, false);
        assert!(tracker.metrics.eta.is_none());
        progress.completed_bytes = 1000;
        tracker.observe(
            1,
            start,
            start + Duration::from_secs(1),
            &progress,
            false,
            false,
        );
        assert_eq!(tracker.metrics.bytes_per_second, Some(1000.));
        assert_eq!(tracker.metrics.eta, Some(Duration::from_secs(3)));
        tracker.observe(
            1,
            start,
            start + Duration::from_secs(2),
            &progress,
            true,
            false,
        );
        tracker.observe(
            1,
            start,
            start + Duration::from_secs(3),
            &progress,
            true,
            false,
        );
        assert!(tracker.metrics.bytes_per_second.is_none() && tracker.metrics.eta.is_none());
        assert_eq!(tracker.metrics.wall, Duration::from_secs(3));
        assert_eq!(
            tracker.metrics.without_pause_request,
            Duration::from_secs(2)
        );
        tracker.observe(
            1,
            start,
            start + Duration::from_secs(4),
            &progress,
            false,
            false,
        );
        assert!(tracker.metrics.bytes_per_second.is_none());
        tracker.observe(
            2,
            start + Duration::from_secs(4),
            start + Duration::from_secs(4),
            &progress,
            false,
            false,
        );
        assert_eq!(tracker.metrics.wall, Duration::ZERO);
        assert!(tracker.metrics.eta.is_none());
        tracker.clear();
        assert_eq!(tracker.metrics.wall, Duration::ZERO);
    }
}
