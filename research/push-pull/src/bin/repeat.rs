//! Is the list the same every time? repeat <repo> <commits.txt> <scan> <times>
use novast_engine::bench::{collect, Options};
use novast_engine::context::{pointer, Request};
use rayon::prelude::*;
use std::collections::HashSet;
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let keep: HashSet<String> = std::fs::read_to_string(&a[2])?.lines().map(str::to_string).collect();
    let o = Options { commits: a[3].parse()?, ..Default::default() };
    let times: usize = a[4].parse()?;
    let mut cases = collect(std::path::Path::new(&a[1]), &o, &Default::default())?;
    cases.retain(|c| keep.contains(&c.commit));
    for with_task in [false, true] {
        let rows: Vec<(String, usize, usize)> = cases
            .par_iter()
            .map(|c| {
                let mut req = Request::new(c.file.clone(), c.line, 1000);
                req.history_from = c.position;
                req.task = with_task.then(|| c.subject.clone());
                let (mut texts, mut scores) = (HashSet::new(), HashSet::new());
                for _ in 0..times {
                    let p = pointer(&c.ws, &req, 1000).expect("pointer");
                    scores.insert(p.toc.iter().map(|e| (e.symbol.clone(), e.score.to_bits())).collect::<Vec<_>>());
                    texts.insert(p.text);
                }
                (c.commit.clone(), texts.len(), scores.len())
            })
            .collect();
        let changed: Vec<String> = rows.iter().filter(|r| r.1 > 1).map(|r| format!("{} ({})", &r.0[..9], r.1)).collect();
        let bits = rows.iter().filter(|r| r.2 > 1).count();
        println!(
            "task {with_task}: {} commits, {} with a changing list, {bits} with changing scores: {}",
            rows.len(),
            changed.len(),
            changed.join(" ")
        );
    }
    Ok(())
}
