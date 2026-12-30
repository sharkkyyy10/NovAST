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
    let mut refs: Vec<novast_engine::index::SymId> = ws.index.referrers.get(leaf).cloned().unwrap_or_default();
    refs.extend(ws.index.member_referrers.get(leaf).cloned().unwrap_or_default());
    refs.sort();
    refs.dedup();
    if refs.is_empty() {
        return format!("nothing references `{leaf}`");
    }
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
    let mut out = format!(
        "History replay: {} commits, {} needs: {} changed, {} newly used ({} more names could not be tied to a definition)  ({})\n\n",
        r.cases,
        r.needs,
        r.needs - r.used,
        r.used,
        r.unresolved,
        r.repo
    );
    out.push_str("budget  method     recall  edit-recall  predicted  avg tokens  max tokens  avg ms\n");
    out.push_str("------  --------  -------  -----------  ---------  ----------  ----------  ------\n");
    let mut budgets: Vec<u32> = r.scores.iter().map(|s| s.budget).collect();
    budgets.sort();
    budgets.dedup();
    for b in budgets {
        for s in r.scores.iter().filter(|s| s.budget == b) {
            out.push_str(&format!(
                "{:>6}  {:<8}  {:>6.1}%  {:>10.1}%  {:>9}  {:>10.0}  {:>10}  {:>6.1}\n",
                b,
                s.method,
                s.recall * 100.0,
                s.edit_recall * 100.0,
                s.mean_coverage.map(|c| format!("{:.1}%", c * 100.0)).unwrap_or_else(|| "-".into()),
                s.mean_tokens,
                s.max_tokens,
                s.mean_ms
            ));
        }
    }
    out.push_str("\nrecall: definitions the commit changed or newly used that the context showed in any form.\n");
    out.push_str("edit-recall: definitions the commit changed that the context showed in full.\n");
    out.push_str("predicted: coverage the learned model expected; close to recall = calibrated.\n");
    out.push_str("novast = default; learned = packed by learned values; ppr = packed by rank scores.\n");
    out
}

pub fn tune_text(t: &TuneResult) -> String {
    format!(
        "tuned at {} tokens ({} trials) — objective = recall + 0.25 × edit-recall\n  fit set  ({} commits): {:.3} → {:.3}  (rank weights)\n  held out ({} commits): {:.3} → {:.3}  (rank weights)\n  held out, prior model: {:.3}\n  held out, model fit on this repo: {:.3}  (packing by {})\n  held-out calibration: predicted coverage {:.1}% vs measured recall {:.1}%\n\n{}",
        t.budget,
        t.trials,
        t.train_cases,
        t.train_before,
        t.train_after,
        t.holdout_cases,
        t.holdout_before,
        t.holdout_after,
        t.holdout_prior,
        t.holdout_learned,
        if t.learned_values { "learned values" } else { "rank scores" },
        t.holdout_predicted * 100.0,
        t.holdout_recall * 100.0,
        t.config.to_toml()
    )
}

pub fn explain(c: &novast_engine::Context) -> String {
    let mut rows: Vec<&novast_engine::context::Included> = c.included.iter().collect();
    rows.sort_by(|a, b| b.p_need.unwrap_or(2.0).partial_cmp(&a.p_need.unwrap_or(2.0)).unwrap_or(std::cmp::Ordering::Equal));
    let mut out = String::from("\n  p(need)  p(edit)  mode       definition\n");
    for i in rows {
        let f = |p: Option<f64>| p.map(|x| format!("{:>6.1}%", x * 100.0)).unwrap_or_else(|| "  forced".into());
        out.push_str(&format!(
            "  {}  {}  {:<9}  {}::{}\n",
            f(i.p_need),
            f(i.p_edit),
            format!("{:?}", i.mode).to_lowercase(),
            i.file,
            i.symbol
        ));
    }
    if !c.already_shown.is_empty() {
        out.push_str(&format!("  already shown, skipped: {}\n", c.already_shown.len()));
    }
    out
}

pub fn compression_text(c: &novast_engine::bench::CompressionReport) -> String {
    let mut out = format!("\nCompression at {} tokens ({} commits; repository = {} tokens):\n", c.budget, c.cases, c.repo_tokens);
    out.push_str("level  recall  edit-recall  sent   files it drew on  reduction vs files  vs repo  aliased\n");
    for l in &c.levels {
        out.push_str(&format!(
            "{:<5}  {:>5.1}%  {:>10.1}%  {:>5.0}  {:>16.0}  {:>17.1}%  {:>6.2}%  {:>6.0}%\n",
            format!("{:?}", l.level).to_lowercase(),
            l.recall * 100.0,
            l.edit_recall * 100.0,
            l.mean_tokens,
            l.mean_file_tokens,
            l.vs_files * 100.0,
            l.vs_repo * 100.0,
            l.aliased * 100.0
        ));
    }
    let o = &c.output;
    if o.edits > 0 {
        let pct = |x: u64| 100.0 * (1.0 - x as f64 / o.file_rewrite.max(1) as f64);
        out.push_str(&format!(
            "\nOutput for the {} definitions those commits changed:\n  rewrite whole files   {:>8} tokens\n  replace_symbol        {:>8} tokens  ({:.1}% less)\n  edit_symbol           {:>8} tokens  ({:.1}% less)\n",
            o.edits,
            o.file_rewrite,
            o.replace_symbol,
            pct(o.replace_symbol),
            o.edit_symbol,
            pct(o.edit_symbol)
        ));
    }
    out
}

pub fn pager_text(p: &novast_engine::bench::PagerReport) -> String {
    let mut out = format!(
        "\nPull vs push ({} commits; pointer = {}-token base + {}-token table of contents):\n",
        p.cases, p.base_budget, p.toc_budget
    );
    out.push_str("method                      recall  edit-recall  tokens sent\n");
    for s in &p.scores {
        out.push_str(&format!("{:<26}  {:>5.1}%  {:>10.1}%  {:>11.0}\n", s.method, s.recall * 100.0, s.edit_recall * 100.0, s.mean_tokens));
    }
    out.push_str("oracle agent = expands exactly what the commit needed (upper bound for a pulling agent).\n");
    out
}

pub fn mechanical_text(m: &novast_engine::bench::MechanicalReport) -> String {
    let mut out = format!(
        "\nIdentifier-only changes: {} of {} commits changed nothing but identifiers ({:.1}%); `novast rename` reproduced {} of them byte for byte.\n",
        m.renames,
        m.scanned,
        100.0 * m.renames as f64 / m.scanned.max(1) as f64,
        m.reproduced
    );
    for e in m.examples.iter().take(10) {
        out.push_str(&format!("  {e}\n"));
    }
    out
}

pub fn missing_text(m: &[novast_engine::task::Missing], touched: usize) -> String {
    if m.is_empty() {
        return format!("nothing seems to be missing from this change ({touched} files)\n");
    }
    let mut out = String::from("usually changed together with this, but not in it:\n");
    for x in m {
        out.push_str(&format!("  {:>3.0}%  {}  (with {} in {} past commits)\n", x.confidence * 100.0, x.file, x.because, x.together));
    }
    out
}

pub fn missing_bench_text(m: &novast_engine::bench::MissingReport) -> String {
    let mut out = format!("\nForgotten files: {} commits, {} files hidden one at a time (older history only)\n", m.commits, m.hidden);
    out.push_str(&format!("  found first     {:>5.1}%   (always guessing the busiest file: {:.1}%)\n", m.hit1 * 100.0, m.popular1 * 100.0));
    out.push_str(&format!(
        "  found in top 3  {:>5.1}%   (always guessing the busiest three: {:.1}%)\n",
        m.hit3 * 100.0,
        m.popular3 * 100.0
    ));
    for (t, c, f) in &m.thresholds {
        out.push_str(&format!(
            "  warn at ≥{:.0}%: catches {:>5.1}% of hidden files; warns on {:>5.1}% of complete commits\n",
            t * 100.0,
            c * 100.0,
            f * 100.0
        ));
    }
    out
}

pub fn locate_text(places: &[novast_engine::task::Place]) -> String {
    if places.is_empty() {
        return "no file matches these words\n".into();
    }
    let mut out = String::new();
    for p in places {
        let syms: Vec<String> = p.symbols.iter().map(|(s, l)| format!("{s}:{l}")).collect();
        let why = if p.from_history > 0.5 { "  [similar past commits]" } else { "" };
        out.push_str(&format!("{}  {}{why}\n", p.file, syms.join(" ")));
    }
    out
}

pub fn locate_bench_text(rows: &[novast_engine::bench::LocateScore], n: usize) -> String {
    let mut out = format!("\nLocate: find a file the commit changed, from its subject line alone ({n} commits)\n");
    out.push_str("method          first   top 3  top 10\n");
    for r in rows {
        out.push_str(&format!("{:<14}  {:>4.0}%   {:>4.0}%   {:>4.0}%\n", r.method, r.hit[0] * 100.0, r.hit[1] * 100.0, r.hit[2] * 100.0));
    }
    out
}
