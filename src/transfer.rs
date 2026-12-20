//! UI-side estimator. Sample verified bytes, never the staged (uncompressed) size.
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
use zenless_updater::DownloadProgress;

#[derive(Default)]
pub struct Transfer {
    pub progress: DownloadProgress,
    samples: VecDeque<(Instant, u64)>,
}

impl Transfer {
    pub fn sample(&mut self, progress: DownloadProgress, now: Instant) {
        if progress.paused || self.progress.paused || progress.downloaded < self.progress.downloaded
        {
            self.samples.clear();
        }
        self.progress = progress;
        if !progress.paused {
            while self
                .samples
                .front()
                .is_some_and(|(t, _)| now.duration_since(*t) > Duration::from_secs(6))
            {
                self.samples.pop_front();
            }
            self.samples.push_back((now, progress.downloaded));
        }
    }

    pub fn percent(&self) -> u64 {
        let p = self.progress;
        (p.downloaded.saturating_mul(100) / p.total.max(1)).min(100)
    }

    pub fn amount(&self) -> String {
        let p = self.progress;
        let (unit, scale) = if p.total >= 1_000_000_000 {
            ("GB", 1_000_000_000)
        } else if p.total >= 1_000_000 {
            ("MB", 1_000_000)
        } else {
            ("KB", 1000)
        };
        format!(
            "{} / {} {unit}",
            decimal(p.downloaded, scale),
            decimal(p.total, scale)
        )
    }

    pub fn estimates(&self) -> (String, String) {
        let unknown = ("— MB/s".into(), "ETA —".into());
        let (Some(&(start, initial)), Some(&(end, current))) =
            (self.samples.front(), self.samples.back())
        else {
            return unknown;
        };
        let ms = u64::try_from(end.duration_since(start).as_millis()).unwrap_or(u64::MAX);
        if ms < 500 {
            return unknown;
        }
        let rate = (current - initial).saturating_mul(1000) / ms;
        if rate == 0 {
            return unknown;
        }
        let remaining = self.progress.total.saturating_sub(current).div_ceil(rate);
        let speed = if rate >= 1_000_000 {
            format!("{} MB/s", decimal(rate, 1_000_000))
        } else {
            format!("{} KB/s", decimal(rate, 1000))
        };
        (
            speed,
            format!("ETA {}:{:02}", remaining / 60, remaining % 60),
        )
    }
}

fn decimal(n: u64, scale: u64) -> String {
    let tenths = (u128::from(n) * 10 + u128::from(scale) / 2) / u128::from(scale);
    if tenths % 10 == 0 {
        (tenths / 10).to_string()
    } else {
        format!("{}.{}", tenths / 10, tenths % 10)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pause_does_not_contribute_to_rate_or_eta() {
        let mut transfer = Transfer::default();
        let start = Instant::now();
        let mut progress = DownloadProgress {
            downloaded: 12_950_000_000,
            total: 20_000_000_000,
            paused: false,
        };
        transfer.sample(progress, start);
        progress.downloaded += 50_000_000;
        transfer.sample(progress, start + Duration::from_secs(2));
        assert_eq!(transfer.percent(), 65);
        assert_eq!(transfer.amount(), "13 / 20 GB");
        assert_eq!(transfer.estimates(), ("25 MB/s".into(), "ETA 4:40".into()));
        progress.paused = true;
        transfer.sample(progress, start + Duration::from_secs(3));
        assert!(transfer.samples.is_empty());
        progress.paused = false;
        transfer.sample(progress, start + Duration::from_secs(90));
        assert_eq!(transfer.estimates().1, "ETA —");
        progress.downloaded += 50_000_000;
        transfer.sample(progress, start + Duration::from_secs(91));
        assert_eq!(transfer.estimates().0, "50 MB/s");
    }
}
