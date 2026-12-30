//! Print what the measure counts and what it leaves out: audit <repo> <commits>
use novast_engine::bench::{collect, Options};
fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let o = Options { commits: a[2].parse()?, ..Default::default() };
    for c in collect(std::path::Path::new(&a[1]), &o, &Default::default())? {
        println!(
            "{}",
            serde_json::json!({"commit": c.commit, "subject": c.subject, "target": format!("{}::{:?}", c.file, c.target),
            "modified": c.modified, "used": c.used, "unresolved": c.unresolved})
        );
    }
    Ok(())
}
