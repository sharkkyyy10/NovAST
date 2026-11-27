//! Learned relevance: calibrated probabilities that a candidate definition is needed
//! for an edit at the cursor (`need`) and that it will itself be edited (`edit`).
//!
//! Trained by logistic regression on git-history replay, so the packer can maximize
//! *expected recall* and report how much of the likely-needed code a context covers.

use serde::{Deserialize, Serialize};

pub const FEATURES: [&str; 21] = [
    "bias",
    "log_rank_score",
    "rank_score",
    "sqrt_rank_score",
    "rank_top3",
    "rank_top10",
    "rank_top30",
    "rank_top100",
    "same_file",
    "same_file_within_20_rows",
    "same_file_within_80_rows",
    "same_directory",
    "cochange",
    "target_uses_it",
    "it_uses_target",
    "kind_function",
    "kind_container",
    "kind_type_or_var",
    "log_size",
    "name_specificity",
    "test_path",
];
pub const NF: usize = FEATURES.len();

pub type Features = [f64; NF];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Model {
    /// Weights for P(needed).
    pub need: Vec<f64>,
    /// Weights for P(edited by the same change).
    pub edit: Vec<f64>,
    /// Expected number of needs that fall outside the candidate set (for coverage).
    pub outside: f64,
    /// Value of a full body = P(need) + edit_weight × P(edit).
    pub edit_weight: f64,
    /// Linear recalibration of raw coverage, fit on replayed commits.
    pub coverage_scale: f64,
    pub coverage_bias: f64,
    /// Number of training examples behind these weights (0 = untrained).
    pub trained_on: usize,
    /// Pack by learned values instead of rank scores. Set by training only when it
    /// wins on held-out commits; coverage estimates are produced either way.
    pub values: bool,
}

impl Default for Model {
    fn default() -> Self {
        // Prior trained on four repositories (Python, Rust/JS, JS/TS; 160 commits) with
        // `novast train`. Per-repository training (`novast bench --tune --write`) replaces it.
        Model {
            need: PRIOR_NEED.to_vec(),
            edit: PRIOR_EDIT.to_vec(),
            outside: PRIOR_OUTSIDE,
            edit_weight: PRIOR_EDIT_WEIGHT,
            coverage_scale: PRIOR_COVERAGE.0,
            coverage_bias: PRIOR_COVERAGE.1,
            trained_on: PRIOR_N,
            values: false,
        }
    }
}

include!("prior.rs");

pub fn sigmoid(z: f64) -> f64 {
    if z >= 0.0 {
        1.0 / (1.0 + (-z).exp())
    } else {
        let e = z.exp();
        e / (1.0 + e)
    }
}

fn dot(w: &[f64], x: &Features) -> f64 {
    w.iter().zip(x.iter()).map(|(a, b)| a * b).sum()
}

impl Model {
    pub fn is_valid(&self) -> bool {
        self.need.len() == NF && self.edit.len() == NF
    }
    pub fn p_need(&self, x: &Features) -> f64 {
        sigmoid(dot(&self.need, x))
    }
    pub fn p_edit(&self, x: &Features) -> f64 {
        sigmoid(dot(&self.edit, x))
    }
    pub fn calibrate(&self, raw: f64) -> f64 {
        (self.coverage_scale * raw + self.coverage_bias).clamp(0.0, 1.0)
    }
}

#[derive(Clone, Debug)]
pub struct Sample {
    pub x: Features,
    pub need: bool,
    pub edit: bool,
}

/// L2-regularized logistic regression, full-batch Adam. Unweighted, so outputs stay
/// calibrated probabilities rather than scores.
pub fn fit(samples: &[Sample], label: impl Fn(&Sample) -> bool, l2: f64, iters: usize) -> Vec<f64> {
    let mut w = vec![0.0; NF];
    if samples.is_empty() {
        return w;
    }
    let pos = samples.iter().filter(|s| label(s)).count() as f64;
    let base = (pos.max(0.5) / (samples.len() as f64 - pos).max(0.5)).ln();
    w[0] = base;
    let (mut m, mut v) = (vec![0.0; NF], vec![0.0; NF]);
    let (b1, b2, lr, eps) = (0.9, 0.999, 0.05, 1e-8);
    let n = samples.len() as f64;
    for t in 1..=iters {
        let mut g = [0.0; NF];
        for s in samples {
            let err = sigmoid(dot(&w, &s.x)) - if label(s) { 1.0 } else { 0.0 };
            for (gi, xi) in g.iter_mut().zip(s.x.iter()) {
                *gi += err * xi;
            }
        }
        for i in 0..NF {
            g[i] = g[i] / n + if i == 0 { 0.0 } else { l2 * w[i] };
            m[i] = b1 * m[i] + (1.0 - b1) * g[i];
            v[i] = b2 * v[i] + (1.0 - b2) * g[i] * g[i];
            let mh = m[i] / (1.0 - b1.powi(t as i32));
            let vh = v[i] / (1.0 - b2.powi(t as i32));
            w[i] -= lr * mh / (vh.sqrt() + eps);
        }
    }
    w
}

/// Mean log loss of `w` on `samples` for `label`.
pub fn log_loss(w: &[f64], samples: &[Sample], label: impl Fn(&Sample) -> bool) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let s: f64 = samples
        .iter()
        .map(|s| {
            let p = sigmoid(dot(w, &s.x)).clamp(1e-9, 1.0 - 1e-9);
            if label(s) {
                -p.ln()
            } else {
                -(1.0 - p).ln()
            }
        })
        .sum();
    s / samples.len() as f64
}

/// Train both heads. `outside` is the mean count of needs per query with no candidate.
pub fn train(samples: &[Sample], outside: f64) -> Model {
    let need = fit(samples, |s| s.need, 1e-3, 600);
    let edit = fit(samples, |s| s.edit, 1e-3, 600);
    Model { need, edit, outside, edit_weight: 1.0, coverage_scale: 1.0, coverage_bias: 0.0, trained_on: samples.len(), values: false }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learns_a_separable_signal_and_stays_calibrated() {
        let mut samples = Vec::new();
        let mut seed = 1u64;
        for i in 0..4000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let r = (seed >> 33) as f64 / (1u64 << 31) as f64;
            let mut x = [0.0; NF];
            x[0] = 1.0;
            // feature 6 = same_file; P(need) = 0.6 when set, else 0.1
            x[6] = (i % 2) as f64;
            let p = if x[6] > 0.5 { 0.6 } else { 0.1 };
            samples.push(Sample { x, need: r < p, edit: false });
        }
        let w = fit(&samples, |s| s.need, 0.0, 800);
        let mut a = [0.0; NF];
        a[0] = 1.0;
        let p0 = sigmoid(dot(&w, &a));
        a[6] = 1.0;
        let p1 = sigmoid(dot(&w, &a));
        assert!((p0 - 0.1).abs() < 0.03, "p0 {p0}");
        assert!((p1 - 0.6).abs() < 0.03, "p1 {p1}");
    }

    #[test]
    fn prior_is_well_formed() {
        let m = Model::default();
        assert!(m.is_valid());
        let mut x = [0.0; NF];
        x[0] = 1.0;
        let p = m.p_need(&x);
        assert!(p > 0.0 && p < 1.0);
    }
}
