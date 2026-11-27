//! Human-readable output shared by the CLI and the MCP server.

use novast_engine::bench::{Report, TuneResult};
use novast_engine::Workspace;

pub fn symbol_text(ws: &Workspace, name: &str, file: Option<&str>) -> String {
    let hits = ws.index.lookup(name, file);
    if hits.is_empty() {
        return format!("no definition named `{name}`");
    }
    let mut out = String::new();
    for id in hits.iter().take(20) {
        let s = ws.index.sym(*id);
        let f = ws.index.file(*id);
        out.push_str(&format!("## {}:{}-{} {} ({})\n", f.path, s.start_row + 1, s.end_row + 1, s.qual, s.kind.label()));
        if let Some(t) = ws.text(id.0) {
            for r in s.start_row..=s.end_row {
                out.push_str(t.row(r));
                out.push('\n');
            }
        }
        out.push('\n');
    }
    if hits.len() > 20 {
        out.push_str(&format!("… {} more\n", hits.len() - 20));
    }
    out
}

pub fn references_text(ws: &Workspace, name: &str) -> String {
    let leaf = name.rsplit('.').next().unwrap_or(name);
    let Some(refs) = ws.index.referrers.get(leaf) else {
        return format!("nothing references `{leaf}`");
    };
    let mut lines: Vec<String> = refs
        .iter()
        .map(|id| {
            let s = ws.index.sym(*id);
            format!("{}:{}  {} ({})", ws.index.file(*id).path, s.start_row + 1, s.qual, s.kind.label())
        })
        .collect();
    lines.sort();
    let defs = ws.index.defs.get(leaf).map(|d| d.len()).unwrap_or(0);
    format!("{} references to `{leaf}` ({} definition{}):\n{}\n", lines.len(), defs, if defs == 1 { "" } else { "s" }, lines.join("\n"))
}

pub fn bench_table(r: &Report) -> String {
    let mut out = format!("History replay: {} commits, {} needs  ({})\n\n", r.cases, r.needs, r.repo);
    out.push_str("budget  method     recall  edit-recall  avg tokens  max tokens  avg ms\n");
    out.push_str("------  --------  -------  -----------  ----------  ----------  ------\n");
    let mut budgets: Vec<u32> = r.scores.iter().map(|s| s.budget).collect();
    budgets.sort();
    budgets.dedup();
    for b in budgets {
        for s in r.scores.iter().filter(|s| s.budget == b) {
            out.push_str(&format!(
                "{:>6}  {:<8}  {:>6.1}%  {:>10.1}%  {:>10.0}  {:>10}  {:>6.1}\n",
                b,
                s.method,
                s.recall * 100.0,
                s.edit_recall * 100.0,
                s.mean_tokens,
                s.max_tokens,
                s.mean_ms
            ));
        }
    }
    out.push_str("\nrecall: definitions the commit changed or newly used that the context showed in any form.\n");
    out.push_str("edit-recall: definitions the commit changed that the context showed in full.\n");
    out
}

pub fn tune_text(t: &TuneResult) -> String {
    format!(
        "tuned at {} tokens ({} trials) — objective = recall + 0.25 × edit-recall\n  fit set  ({} commits): {:.3} → {:.3}\n  held out ({} commits): {:.3} → {:.3}\n\n{}",
        t.budget,
        t.trials,
        t.train_cases,
        t.train_before,
        t.train_after,
        t.holdout_cases,
        t.holdout_before,
        t.holdout_after,
        t.config.to_toml()
    )
}
