//! Exact token-budget packing.
//!
//! Every candidate symbol is an *item* with several renderings (signature, full body),
//! each with a token cost and a value. Items live inside *gates* — files and containers —
//! whose header must be paid once before any item inside can be shown. This is a
//! multiple-choice knapsack with tree-shaped dependencies; it is solved exactly by
//! dynamic programming over the budget (pseudo-polynomial). Budgets above
//! `MAX_CELLS` tokens are quantized by rounding every cost *up*, so the solution
//! never exceeds the budget.

pub const MAX_CELLS: u32 = 4096;

#[derive(Clone, Debug)]
pub struct Item {
    /// Alternative renderings: (token cost, value). Omitting the item is always allowed.
    pub options: Vec<(u32, f64)>,
}

#[derive(Clone, Debug, Default)]
pub struct Gate {
    pub header: u32,
    /// Value gained just by opening the gate (e.g. showing a class header).
    pub open_value: f64,
    pub items: Vec<usize>,
    pub children: Vec<Gate>,
    /// Caller's key for this gate, reported back in `Solution::open`.
    pub key: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Solution {
    /// Chosen option per item, `None` when omitted.
    pub choice: Vec<Option<usize>>,
    /// Keys of opened gates.
    pub open: Vec<usize>,
    pub value: f64,
    pub weight: u32,
}

enum Stage {
    Item { item: usize, choice: Vec<u8> },
    Child { take: Vec<bool>, rec: GateRec },
}

struct GateRec {
    key: usize,
    header: usize,
    stages: Vec<Stage>,
}

struct Solver<'a> {
    items: &'a [Item],
    unit: u32,
    cells: usize,
}

const NEG: f64 = f64::NEG_INFINITY;

impl Solver<'_> {
    fn q(&self, w: u32) -> usize {
        w.div_ceil(self.unit) as usize
    }

    fn gate(&self, g: &Gate, base: &[f64]) -> (Vec<f64>, GateRec) {
        let h = self.q(g.header);
        let mut t = vec![NEG; self.cells];
        for c in h..self.cells {
            if base[c - h] > NEG {
                t[c] = base[c - h] + g.open_value;
            }
        }
        let mut stages = Vec::new();
        for &it in &g.items {
            let opts: Vec<(usize, f64)> = self.items[it].options.iter().map(|&(w, v)| (self.q(w), v)).collect();
            let mut choice = vec![0u8; self.cells];
            let prev = t.clone();
            for c in 0..self.cells {
                for (k, &(w, v)) in opts.iter().enumerate() {
                    if w <= c && prev[c - w] > NEG && prev[c - w] + v > t[c] {
                        t[c] = prev[c - w] + v;
                        choice[c] = (k + 1) as u8;
                    }
                }
            }
            stages.push(Stage::Item { item: it, choice });
        }
        for child in &g.children {
            let (tc, rec) = self.gate(child, &t);
            let mut take = vec![false; self.cells];
            for c in 0..self.cells {
                if tc[c] > t[c] {
                    t[c] = tc[c];
                    take[c] = true;
                }
            }
            stages.push(Stage::Child { take, rec });
        }
        (t, GateRec { key: g.key, header: h, stages })
    }

    fn rebuild(&self, rec: &GateRec, mut c: usize, sol: &mut Solution) -> usize {
        for stage in rec.stages.iter().rev() {
            match stage {
                Stage::Item { item, choice } => {
                    let k = choice[c] as usize;
                    if k > 0 {
                        sol.choice[*item] = Some(k - 1);
                        c -= self.q(self.items[*item].options[k - 1].0);
                    }
                }
                Stage::Child { take, rec } => {
                    if take[c] {
                        c = self.rebuild(rec, c, sol);
                    }
                }
            }
        }
        sol.open.push(rec.key);
        c - rec.header
    }
}

/// Maximize total value subject to total cost ≤ `capacity`.
pub fn solve(gates: &[Gate], items: &[Item], capacity: u32) -> Solution {
    let unit = capacity.div_ceil(MAX_CELLS).max(1);
    let cells = (capacity / unit) as usize + 1;
    let s = Solver { items, unit, cells };
    let mut dp = vec![0.0; cells];
    let mut recs = Vec::new();
    for g in gates {
        let (t, rec) = s.gate(g, &dp);
        let mut take = vec![false; cells];
        for c in 0..cells {
            if t[c] > dp[c] {
                dp[c] = t[c];
                take[c] = true;
            }
        }
        recs.push((take, rec));
    }
    let mut sol = Solution { choice: vec![None; items.len()], ..Default::default() };
    let mut c = cells - 1;
    sol.value = dp[c];
    for (take, rec) in recs.iter().rev() {
        if take[c] {
            c = s.rebuild(rec, c, &mut sol);
        }
    }
    sol.open.sort_unstable();
    sol.weight = weight_of(gates, items, &sol);
    sol
}

/// Exact token cost of a solution (headers of opened gates + chosen options).
pub fn weight_of(gates: &[Gate], items: &[Item], sol: &Solution) -> u32 {
    fn walk(g: &Gate, sol: &Solution, total: &mut u32) {
        if sol.open.binary_search(&g.key).is_ok() {
            *total += g.header;
        }
        for c in &g.children {
            walk(c, sol, total);
        }
    }
    let mut total = 0;
    for g in gates {
        walk(g, sol, &mut total);
    }
    for (i, ch) in sol.choice.iter().enumerate() {
        if let Some(k) = ch {
            total += items[i].options[*k].0;
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            self.0 >> 33
        }
        fn range(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    /// Brute force over every assignment; gates must be open for their items.
    fn brute(gates: &[Gate], items: &[Item], cap: u32) -> f64 {
        let n = items.len();
        let mut parent_gate: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut gate_info: Vec<(u32, f64, Option<usize>)> = Vec::new();
        fn reg(g: &Gate, parent: Option<usize>, info: &mut Vec<(u32, f64, Option<usize>)>, pg: &mut Vec<Vec<usize>>) {
            let id = info.len();
            info.push((g.header, g.open_value, parent));
            for &it in &g.items {
                let mut chain = vec![id];
                let mut p = parent;
                while let Some(x) = p {
                    chain.push(x);
                    p = info[x].2;
                }
                pg[it] = chain;
            }
            for c in &g.children {
                reg(c, Some(id), info, pg);
            }
        }
        for g in gates {
            reg(g, None, &mut gate_info, &mut parent_gate);
        }
        let ng = gate_info.len();
        let mut best = 0.0f64;
        let combos: usize = items.iter().map(|i| i.options.len() + 1).product();
        for gm in 0..(1usize << ng) {
            // a gate may only be open if its parent is open
            if (0..ng).any(|g| gm >> g & 1 == 1 && gate_info[g].2.map(|p| gm >> p & 1 == 0).unwrap_or(false)) {
                continue;
            }
            let base_w: u32 = (0..ng).filter(|g| gm >> g & 1 == 1).map(|g| gate_info[g].0).sum();
            let base_v: f64 = (0..ng).filter(|g| gm >> g & 1 == 1).map(|g| gate_info[g].1).sum();
            for mut code in 0..combos {
                let (mut w, mut v, mut ok) = (base_w, base_v, true);
                for (i, it) in items.iter().enumerate() {
                    let k = code % (it.options.len() + 1);
                    code /= it.options.len() + 1;
                    if k > 0 {
                        if parent_gate[i].iter().any(|g| gm >> g & 1 == 0) {
                            ok = false;
                            break;
                        }
                        w += it.options[k - 1].0;
                        v += it.options[k - 1].1;
                    }
                }
                if ok && w <= cap && v > best {
                    best = v;
                }
            }
        }
        best
    }

    #[test]
    fn matches_brute_force_on_random_instances() {
        let mut r = Lcg(42);
        for _ in 0..300 {
            let n = 1 + r.range(6) as usize;
            let items: Vec<Item> = (0..n)
                .map(|_| {
                    let sig = 1 + r.range(20) as u32;
                    let full = sig + r.range(40) as u32;
                    let v = 1.0 + r.range(100) as f64;
                    Item { options: vec![(sig, v * 0.6), (full, v)] }
                })
                .collect();
            // random gate tree: root-level gates, some nested
            let mut gates = vec![Gate { header: r.range(10) as u32, key: 0, ..Default::default() }];
            let mut inner = Gate { header: r.range(10) as u32, open_value: r.range(5) as f64, key: 1, ..Default::default() };
            let mut other = Gate { header: 0, key: 2, ..Default::default() };
            for i in 0..n {
                match r.range(3) {
                    0 => gates[0].items.push(i),
                    1 => inner.items.push(i),
                    _ => other.items.push(i),
                }
            }
            gates[0].children.push(inner);
            gates.push(other);
            let cap = r.range(120) as u32;
            let sol = solve(&gates, &items, cap);
            let expect = brute(&gates, &items, cap);
            assert!((sol.value - expect).abs() < 1e-9, "dp {} vs brute {}", sol.value, expect);
            assert!(sol.weight <= cap, "weight {} > cap {}", sol.weight, cap);
        }
    }

    #[test]
    fn quantized_budgets_never_overflow() {
        let mut r = Lcg(7);
        for _ in 0..50 {
            let items: Vec<Item> = (0..80)
                .map(|_| {
                    let s = 5 + r.range(300) as u32;
                    Item { options: vec![(s, 1.0 + r.range(10) as f64), (s * 4, 2.0 + r.range(20) as f64)] }
                })
                .collect();
            let gate = Gate { header: 17, items: (0..80).collect(), ..Default::default() };
            let cap = 20_000 + r.range(60_000) as u32;
            let sol = solve(&[gate], &items, cap);
            assert!(sol.weight <= cap);
            assert!(sol.value > 0.0);
        }
    }
}
