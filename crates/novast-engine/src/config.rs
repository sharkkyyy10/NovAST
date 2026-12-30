//! Tunable weights. Loaded from `<root>/.novast.toml` when present; `novast bench --tune`
//! fits them to the repository's own history.

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Rank {
    /// Restart probability of the personalized random walk.
    pub teleport: f64,
    /// Weight of "who references me" edges relative to "what I reference".
    pub reverse: f64,
    /// Multiplier for edges that stay inside one file.
    pub same_file: f64,
    /// Share of restart mass spread over the target's own file.
    pub file_share: f64,
    /// Share of restart mass spread over files that historically change with the target.
    pub cochange_share: f64,
    /// Names with more definitions than this are too ambiguous to link.
    pub max_defs: usize,
    pub iterations: usize,
    /// Weight of `obj.name` → free definition `name` links (vs. 1.0 for members).
    pub member_to_free: f64,
    /// Share of restart mass placed by the words of the task, when one is given.
    pub task_share: f64,
    /// Share of restart mass on files changed by past commits with a similar subject.
    pub memory_share: f64,
}

impl Default for Rank {
    fn default() -> Self {
        Rank {
            teleport: 0.3,
            reverse: 0.5,
            same_file: 1.5,
            file_share: 0.15,
            cochange_share: 0.15,
            max_defs: 12,
            iterations: 30,
            member_to_free: 1.0,
            task_share: 0.05,
            memory_share: 0.05,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Pack {
    /// Value of a signature relative to the full body.
    pub sig_value: f64,
    /// Value of a container header relative to the container's own score.
    pub header_value: f64,
    /// Candidates considered by the solver.
    pub candidates: usize,
    /// Largest share of the budget the target may take before it is windowed.
    pub target_share: f64,
    /// Extra value of showing a target-file definition in full, at distance 0 from the cursor.
    pub proximity: f64,
    /// Rows over which the proximity bonus decays by 1/e.
    pub proximity_rows: f64,
    /// Extra value of the full body of definitions the task's words point at. Off by
    /// default: in replay it raised edit-recall but cost more recall than it was worth.
    pub task_bonus: f64,
}

impl Default for Pack {
    fn default() -> Self {
        Pack {
            sig_value: 0.85,
            header_value: 0.5,
            candidates: 400,
            target_share: 0.6,
            proximity: 0.5,
            proximity_rows: 40.0,
            task_bonus: 0.0,
        }
    }
}

/// How shown code is encoded.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "lowercase")]
pub enum Compress {
    /// Exact source rows.
    None,
    /// Drop blank rows and comment rows inside function bodies.
    #[default]
    Safe,
    /// Also drop non-doc comments, and alias long identifiers (`α=generateHeatmap`),
    /// expanded back losslessly in model output.
    Max,
}

impl std::str::FromStr for Compress {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "none" => Ok(Compress::None),
            "safe" => Ok(Compress::Safe),
            "max" => Ok(Compress::Max),
            _ => Err(format!("unknown compression `{s}` (none | safe | max)")),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TokenizerKind {
    #[default]
    O200k,
    Cl100k,
    Chars,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct Config {
    pub rank: Rank,
    pub pack: Pack,
    pub tokenizer: TokenizerKind,
    pub compress: Compress,
    /// Learned relevance model; values come from it when it has been trained.
    pub model: crate::model::Model,
}

impl Config {
    pub const FILE: &'static str = ".novast.toml";

    /// `<root>/.novast.toml`, or the file named by `NOVAST_CONFIG` when set.
    pub fn load(root: &Path) -> anyhow::Result<Config> {
        let p = match std::env::var_os("NOVAST_CONFIG") {
            Some(f) if !f.is_empty() => std::path::PathBuf::from(f),
            _ => root.join(Self::FILE),
        };
        if !p.exists() {
            return Ok(Config::default());
        }
        let text = std::fs::read_to_string(&p)?;
        toml::from_str(&text).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()))
    }

    pub fn parse(text: &str) -> Result<Config, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }
}

pub fn to_toml<T: Serialize>(v: &T) -> anyhow::Result<String> {
    toml::to_string_pretty(v).map_err(|e| anyhow::anyhow!("{e}"))
}
