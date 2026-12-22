//! Shared model-provider inference and verified Terminal-Bench 2.1 savings math.

pub const DEFAULT_CLOUD_URL: &str = "https://ofch.oneai.company";
pub const DEFAULT_RELAY_URL: &str = "https://relay.oneai.company";
pub const DEFAULT_CC_MULT: f64 = 2.28;
pub const DEFAULT_AG_MULT: f64 = 4.72;

pub fn provider_for_model(model: &str) -> &'static str {
    let m = model.trim().to_lowercase();
    if m.starts_with("anthropic.")
        || m.starts_with("us.anthropic.")
        || m.starts_with("eu.anthropic.")
        || m.starts_with("apac.anthropic.")
        || m.starts_with("global.anthropic.")
        || m.starts_with("amazon.")
        || m.starts_with("us.amazon.")
        || m.starts_with("eu.amazon.")
    {
        "bedrock"
    } else if m.starts_with("claude-") || m.contains("opus") || m.contains("sonnet") || m.contains("haiku") {
        "anthropic"
    } else if m.starts_with("gpt-") || m.starts_with("o3") || m.starts_with("o4") {
        "openai"
    } else {
        "vertex"
    }
}

pub fn fmt_usd_short(v: f64) -> String {
    if v >= 10.0 { format!("${v:.1}") }
    else if v >= 0.1 { format!("${v:.2}") }
    else { format!("${v:.3}") }
}
