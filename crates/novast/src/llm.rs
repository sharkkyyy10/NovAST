//! Minimal chat client for OpenAI-compatible and Anthropic-style APIs, and the
//! edit loop that feeds rejected edits back to the model until they validate.

use anyhow::{anyhow, bail, Context as _, Result};
use novast_engine::weave::{self, FileChange, EDIT_PROTOCOL};
use novast_engine::Workspace;
use serde_json::{json, Value};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    OpenAi,
    Anthropic,
}

#[derive(Clone, Debug)]
pub struct Llm {
    pub provider: Provider,
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    pub max_tokens: u32,
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

impl Llm {
    /// Configuration from `NOVAST_PROVIDER`, `NOVAST_BASE_URL`, `NOVAST_MODEL`, `NOVAST_API_KEY`.
    pub fn from_env() -> Result<Llm> {
        let provider = match env("NOVAST_PROVIDER").as_deref().map(str::to_ascii_lowercase).as_deref() {
            None | Some("openai") | Some("openai-compatible") => Provider::OpenAi,
            Some("anthropic") => Provider::Anthropic,
            Some(other) => bail!("unknown NOVAST_PROVIDER `{other}` (use `openai` or `anthropic`)"),
        };
        let model = env("NOVAST_MODEL").ok_or_else(|| anyhow!("set NOVAST_MODEL to the model id to use"))?;
        let (default_base, key_var) = match provider {
            Provider::OpenAi => ("https://api.openai.com/v1", "OPENAI_API_KEY"),
            Provider::Anthropic => ("https://api.anthropic.com", "ANTHROPIC_API_KEY"),
        };
        let base_url = env("NOVAST_BASE_URL").unwrap_or_else(|| default_base.to_string()).trim_end_matches('/').to_string();
        let api_key = env("NOVAST_API_KEY").or_else(|| env(key_var));
        if api_key.is_none() && env("NOVAST_BASE_URL").is_none() {
            bail!("set NOVAST_API_KEY (or {key_var}), or NOVAST_BASE_URL for a local server");
        }
        let max_tokens = env("NOVAST_MAX_TOKENS").and_then(|v| v.parse().ok()).unwrap_or(8192);
        Ok(Llm { provider, base_url, model, api_key, max_tokens })
    }

    pub fn chat(&self, system: &str, messages: &[(String, String)]) -> Result<String> {
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(600)).build();
        let msgs: Vec<Value> = messages.iter().map(|(r, c)| json!({"role": r, "content": c})).collect();
        let (url, body, req) = match self.provider {
            Provider::OpenAi => {
                let mut all = vec![json!({"role": "system", "content": system})];
                all.extend(msgs);
                let url = format!("{}/chat/completions", self.base_url);
                let mut req = agent.post(&url).set("content-type", "application/json");
                if let Some(k) = &self.api_key {
                    req = req.set("authorization", &format!("Bearer {k}"));
                }
                (url, json!({"model": self.model, "messages": all, "temperature": 0, "max_tokens": self.max_tokens}), req)
            }
            Provider::Anthropic => {
                let url = if self.base_url.ends_with("/v1") {
                    format!("{}/messages", self.base_url)
                } else {
                    format!("{}/v1/messages", self.base_url)
                };
                let mut req = agent.post(&url).set("content-type", "application/json").set("anthropic-version", "2023-06-01");
                if let Some(k) = &self.api_key {
                    req = req.set("x-api-key", k);
                }
                (url, json!({"model": self.model, "system": system, "messages": msgs, "max_tokens": self.max_tokens}), req)
            }
        };
        let resp = match req.send_string(&body.to_string()) {
            Ok(r) => r,
            Err(ureq::Error::Status(code, r)) => {
                let text = r.into_string().unwrap_or_default();
                bail!("{url} returned HTTP {code}: {}", text.chars().take(500).collect::<String>())
            }
            Err(e) => return Err(anyhow!("request to {url} failed: {e}")),
        };
        let v: Value = serde_json::from_str(&resp.into_string()?).context("response is not JSON")?;
        let text = match self.provider {
            Provider::OpenAi => v["choices"][0]["message"]["content"].as_str().map(str::to_string),
            Provider::Anthropic => v["content"]
                .as_array()
                .map(|parts| parts.iter().filter(|p| p["type"] == "text").filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("")),
        };
        text.filter(|t| !t.is_empty())
            .ok_or_else(|| anyhow!("response had no text: {}", v.to_string().chars().take(300).collect::<String>()))
    }
}

pub const SYSTEM: &str = "You are a precise code editor working inside a repository. You receive compressed context: \
files after `##` headers, with omitted code shown as ⋮. Make the smallest correct change that fulfils the request.";

pub struct EditOutcome {
    pub changes: Vec<FileChange>,
    pub attempts: usize,
    /// Signature changes whose callers are still not updated after the follow-up.
    pub drift: Vec<weave::Drift>,
}

/// Ask for edits, validate them, and feed every rejection back until they apply. When
/// the edits change a signature other code uses, the model gets one follow-up turn to
/// update those callers.
pub fn edit_loop(
    llm: &Llm,
    ws: &Workspace,
    context: &str,
    aliases: &[(String, String)],
    request: &str,
    retries: usize,
    log: &mut dyn FnMut(&str),
) -> Result<EditOutcome> {
    let system = format!("{SYSTEM}\n\n{EDIT_PROTOCOL}");
    let mut messages = vec![("user".to_string(), format!("# Context\n{context}\n# Request\n{request}"))];
    let mut drift_asked = false;
    let mut last_ok: Option<Vec<FileChange>> = None;
    for attempt in 1..=retries + 2 {
        log(&format!("asking {} (attempt {attempt})", llm.model));
        let reply = llm.chat(&system, &messages)?;
        // Model output may use the context's aliases: expand them back to real names.
        let expanded = novast_engine::alias::expand(&reply, aliases);
        let feedback = match weave::parse_edits(&expanded) {
            Err(e) => format!("Your reply could not be used: {e}. Reply with only the JSON array of edits."),
            Ok(edits) if edits.is_empty() && last_ok.is_none() => {
                "The edit list was empty. Reply with the JSON array of edits that fulfils the request.".to_string()
            }
            Ok(edits) if edits.is_empty() => {
                let changes = last_ok.take().unwrap_or_default();
                let drift = weave::drift(ws, &changes);
                return Ok(EditOutcome { changes, attempts: attempt, drift });
            }
            Ok(edits) => match weave::plan(ws, &edits) {
                Ok(changes) => {
                    let drift = weave::drift(ws, &changes);
                    if drift.is_empty() || drift_asked {
                        return Ok(EditOutcome { changes, attempts: attempt, drift });
                    }
                    drift_asked = true;
                    last_ok = Some(changes);
                    let list: Vec<String> = drift.iter().map(|d| format!("- {d}")).collect();
                    log(&format!("{} signature change(s) with callers outside the edit; asking for follow-up", drift.len()));
                    format!(
                        "The edits are valid, but they change definitions other code depends on:\n{}\n\
                         Reply with the COMPLETE JSON array (your previous edits plus edits updating those callers). \
                         If the callers need no change, reply with [].",
                        list.join("\n")
                    )
                }
                Err(e) => format!("These edits were rejected:\n{e}\nFix every problem and reply with the complete corrected JSON array."),
            },
        };
        log(&format!("feedback: {}", feedback.lines().next().unwrap_or("")));
        messages.push(("assistant".to_string(), reply));
        messages.push(("user".to_string(), feedback));
    }
    if let Some(changes) = last_ok {
        let drift = weave::drift(ws, &changes);
        return Ok(EditOutcome { changes, attempts: retries + 2, drift });
    }
    bail!("no valid edits after {} attempts", retries + 2)
}
