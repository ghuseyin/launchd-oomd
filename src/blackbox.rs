//! What happened in the minute before a decision. Logged with the decision only, so that it can be judged later.
use std::collections::VecDeque;

const KEEP_SEC: f64 = 60.0;
const PER_LINE: usize = 10;

struct Sample {
    t: f64,
    in_mb: f64,
    out_mb: f64,
    level: i32,
    swap_gb: f64,
}

#[derive(Default)]
pub struct BlackBox(VecDeque<Sample>);

impl BlackBox {
    pub fn record(&mut self, t: f64, in_mb: f64, out_mb: f64, level: i32, swap_gb: f64) {
        self.0.push_back(Sample { t, in_mb, out_mb, level, swap_gb });
        while self.0.front().is_some_and(|s| t - s.t > KEEP_SEC) {
            self.0.pop_front();
        }
    }

    /// Empties the box: the next decision only adds what happened since this one.
    pub fn take_lines(&mut self, now: f64) -> Vec<String> {
        let line = |samples: &[Sample]| {
            let values = samples.iter().map(|s| format!("{:.0}/{:.0}/{}/{:.1}", s.in_mb, s.out_mb, s.level, s.swap_gb));
            format!("  {:.0}s before, in/out/level/swap: {}", now - samples[0].t, values.collect::<Vec<_>>().join(" "))
        };
        std::mem::take(&mut self.0).make_contiguous().chunks(PER_LINE).map(line).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_the_last_minute_once() {
        let mut b = BlackBox::default();
        (0..100).for_each(|t| b.record(t.into(), t.into(), 0.0, 50, 1.0));
        let lines = b.take_lines(99.0);
        assert_eq!(lines.len(), 7); // 39..=99
        assert!(lines[0].starts_with("  60s before, in/out/level/swap: 39/0/50/1.0 40/0/50/1.0 "), "{}", lines[0]);
        assert!(lines[6].ends_with(" 99/0/50/1.0"), "{}", lines[6]);
        assert!(b.take_lines(99.0).is_empty());
    }
}
