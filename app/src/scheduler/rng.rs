//! Tiny deterministic RNG (SplitMix64). No external dependency, and seeded
//! everywhere, so generated calendars and playlists are reproducible in
//! tests and stable across restarts for a given seed.
//!
//! Increment 5 adds distribution samplers for the listening-habits
//! research (the listening-habits research §7): session lengths are Weibull or
//! log-normal [S family choice], per-track skip probability is Beta
//! [E concentration], start hours are categorical over the daily wave.

#[derive(Debug, Clone)]
pub struct Rng {
    state: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self {
            state: seed ^ 0x9E37_79B9_7F4A_7C15,
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in [0, 1).
    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Uniform integer in [lo, hi] (inclusive both ends).
    pub fn range_i64(&mut self, lo: i64, hi: i64) -> i64 {
        if hi <= lo {
            return lo;
        }
        lo + (self.next_u64() % ((hi - lo + 1) as u64)) as i64
    }

    pub fn range_usize(&mut self, lo: usize, hi: usize) -> usize {
        self.range_i64(lo as i64, hi as i64) as usize
    }

    /// Uniform minute count in [lo, hi] (inclusive both ends).
    pub fn range_u32(&mut self, lo: u32, hi: u32) -> u32 {
        self.range_i64(lo as i64, hi as i64) as u32
    }

    /// Standard normal via Box-Muller (one of the pair; simplicity over
    /// the cached-second-value optimisation).
    pub fn next_normal(&mut self) -> f64 {
        let u1 = self.next_f64().max(1e-12);
        let u2 = self.next_f64();
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }

    /// Log-normal sample with the given median and log-space sigma.
    /// Session lengths: sigma 0.7-1.0 [S, research §7].
    pub fn sample_lognormal(&mut self, median: f64, sigma: f64) -> f64 {
        (median.ln() + sigma * self.next_normal()).exp()
    }

    /// Weibull sample via inverse CDF. Session lengths: shape k 0.8-1.2
    /// drawn per user [S, research §7].
    pub fn sample_weibull(&mut self, k: f64, lambda: f64) -> f64 {
        let u = self.next_f64().min(1.0 - 1e-12);
        lambda * (-(1.0 - u).ln()).powf(1.0 / k)
    }

    /// Gamma sample (Marsaglia-Tsang), shape >= 0.01.
    fn sample_gamma(&mut self, shape: f64) -> f64 {
        if shape < 1.0 {
            // Boost to shape+1 and thin, the standard trick.
            let boosted = self.sample_gamma(shape + 1.0);
            return boosted * self.next_f64().max(1e-12).powf(1.0 / shape);
        }
        let d = shape - 1.0 / 3.0;
        let c = 1.0 / (9.0 * shape).sqrt();
        loop {
            let mut x = self.next_normal();
            let mut v = 1.0 + c * x;
            if v <= 0.0 {
                continue;
            }
            v = v * v * v;
            let u = self.next_f64().max(1e-12);
            x *= x;
            if u < 1.0 - 0.0331 * x * x || u.ln() < 0.5 * x + d * (1.0 - v + v.ln()) {
                return d * v;
            }
        }
    }

    /// Beta sample from two gamma draws. Per-track skip probability is
    /// Beta per user [E concentration, research §7].
    pub fn sample_beta(&mut self, alpha: f64, beta: f64) -> f64 {
        let x = self.sample_gamma(alpha.max(0.01));
        let y = self.sample_gamma(beta.max(0.01));
        if x + y <= 0.0 {
            return 0.5;
        }
        x / (x + y)
    }

    /// Index sampled in proportion to `weights`. All-zero weights yield 0.
    pub fn sample_categorical(&mut self, weights: &[f64]) -> usize {
        let total: f64 = weights.iter().sum();
        if total <= 0.0 {
            return 0;
        }
        let mut r = self.next_f64() * total;
        for (i, w) in weights.iter().enumerate() {
            r -= w;
            if r < 0.0 {
                return i;
            }
        }
        weights.len() - 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_sequence() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn ranges_stay_in_bounds() {
        let mut r = Rng::new(7);
        for _ in 0..1000 {
            let v = r.range_i64(4, 6);
            assert!((4..=6).contains(&v));
            let f = r.next_f64();
            assert!((0.0..1.0).contains(&f));
        }
    }

    #[test]
    fn distribution_samplers_have_the_right_shape() {
        let mut r = Rng::new(99);
        // Log-normal: sample mean above the median, always positive.
        let samples: Vec<f64> = (0..4000).map(|_| r.sample_lognormal(45.0, 0.85)).collect();
        let mean = samples.iter().sum::<f64>() / samples.len() as f64;
        assert!(mean > 45.0, "lognormal mean {mean}");
        assert!(samples.iter().all(|s| *s > 0.0));
        // Weibull k=1 is the exponential: mean near lambda.
        let samples: Vec<f64> = (0..4000).map(|_| r.sample_weibull(1.0, 50.0)).collect();
        let mean = samples.iter().sum::<f64>() / samples.len() as f64;
        assert!((42.0..58.0).contains(&mean), "weibull mean {mean}");
        // Beta(2, 5) mean is 2/7.
        let samples: Vec<f64> = (0..4000).map(|_| r.sample_beta(2.0, 5.0)).collect();
        let mean = samples.iter().sum::<f64>() / samples.len() as f64;
        assert!((0.24..0.34).contains(&mean), "beta mean {mean}");
        assert!(samples.iter().all(|s| (0.0..=1.0).contains(s)));
        // Categorical honours weights.
        let mut counts = [0usize; 3];
        for _ in 0..3000 {
            counts[r.sample_categorical(&[1.0, 2.0, 1.0])] += 1;
        }
        assert!(counts[1] > counts[0] && counts[1] > counts[2]);
    }
}
