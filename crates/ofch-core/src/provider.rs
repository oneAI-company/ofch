//! Shared model-provider inference, org provider/federation summary, and Terminal-Bench 2.1 savings math.

use serde_json::{json, Value};

pub const DEFAULT_CLOUD_URL: &str = "https://ofch.oneai.company";
pub const DEFAULT_RELAY_URL: &str = "https://relay.oneai.company";
pub const DEFAULT_CC_MULT: f64 = 2.28;
pub const DEFAULT_AG_MULT: f64 = 4.72;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrgProviderSummary {
    /// Active provider IDs: `"vertex"`, `"bedrock"`, `"anthropic"`, `"openai"`, `"gemini"`.
    pub ids: Vec<&'static str>,
    /// Human-readable display labels, e.g. `"Vertex AI (WIF Keyless · two-bed-one-gpu)"`.
    pub labels: Vec<String>,
    /// True when at least one active org provider uses keyless federation (GCP WIF or AWS IAM OIDC).
    pub has_keyless: bool,
    /// Active GCP project ID (possibly empty when redacted for member role) when Vertex AI uses keyless WIF.
    pub vertex_wif_project: Option<String>,
    /// Active AWS region (possibly empty) when Bedrock uses keyless IAM OIDC.
    pub bedrock_oidc_region: Option<String>,
}

impl OrgProviderSummary {
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids.iter().any(|p| *p == id)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "ids": self.ids,
            "labels": self.labels,
            "has_keyless": self.has_keyless,
            "vertex_wif_project": self.vertex_wif_project,
            "bedrock_oidc_region": self.bedrock_oidc_region,
        })
    }
}

fn str_field(obj: &Value, key: &str) -> String {
    obj.get(key)
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

fn bool_field(obj: &Value, key: &str) -> bool {
    obj.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

/// Summarize an organization's active providers from `/api/v1/orgs/{org_id}` (or device poll `org`).
///
/// Mirrors the server's `has_org_vertex_credentials` / `has_org_bedrock_credentials` rules so the
/// CLI and Desktop app stay in lockstep for keyless GCP WIF, AWS IAM OIDC, SA JSON, and Vault keys.
pub fn summarize_org_providers(org: Option<&Value>) -> OrgProviderSummary {
    let mut out = OrgProviderSummary::default();
    let Some(prov) = org.and_then(|o| o.get("providers")) else {
        return out;
    };

    if let Some(vtx) = prov.get("vertex").filter(|v| bool_field(v, "enabled")) {
        let project = str_field(vtx, "project");
        let wif_configured = bool_field(vtx, "wif_configured");
        let has_wif = wif_configured || !str_field(vtx, "wif_provider").is_empty();
        let has_sa = bool_field(vtx, "sa_configured");
        let mode = str_field(vtx, "auth_mode").to_lowercase();
        let uses_wif = (mode == "wif" && has_wif)
            || (mode != "sa_json" && has_wif && !has_sa)
            || (!has_sa && has_wif);

        if uses_wif && (wif_configured || !project.is_empty()) {
            out.ids.push("vertex");
            if project.is_empty() {
                out.labels.push("Vertex AI (WIF Keyless)".into());
            } else {
                out.labels.push(format!("Vertex AI (WIF Keyless · {project})"));
            }
            out.has_keyless = true;
            out.vertex_wif_project = Some(project);
        } else if has_sa {
            out.ids.push("vertex");
            if project.is_empty() {
                out.labels.push("Vertex AI (Service Account)".into());
            } else {
                out.labels.push(format!("Vertex AI ({project})"));
            }
        }
    }

    if let Some(bdr) = prov.get("bedrock").filter(|b| bool_field(b, "enabled")) {
        let region = str_field(bdr, "region");
        let has_oidc = bool_field(bdr, "oidc_configured") || !str_field(bdr, "role_arn").is_empty();
        let has_key = bool_field(bdr, "key_configured");
        let mode = str_field(bdr, "auth_mode").to_lowercase();
        let uses_oidc = (mode == "oidc" && has_oidc)
            || (mode != "api_key" && has_oidc && !has_key)
            || (!has_key && has_oidc);

        if uses_oidc {
            out.ids.push("bedrock");
            if region.is_empty() {
                out.labels.push("AWS Bedrock (IAM OIDC)".into());
            } else {
                out.labels.push(format!("AWS Bedrock (IAM OIDC · {region})"));
            }
            out.has_keyless = true;
            out.bedrock_oidc_region = Some(region);
        } else if has_key {
            out.ids.push("bedrock");
            if region.is_empty() {
                out.labels.push("AWS Bedrock".into());
            } else {
                out.labels.push(format!("AWS Bedrock ({region})"));
            }
        }
    }

    if prov.get("anthropic").is_some_and(|a| bool_field(a, "enabled") && bool_field(a, "key_configured")) {
        out.ids.push("anthropic");
        out.labels.push("Anthropic".into());
    }
    if prov.get("openai").is_some_and(|o| bool_field(o, "enabled") && bool_field(o, "key_configured")) {
        out.ids.push("openai");
        out.labels.push("OpenAI".into());
    }
    if prov.get("gemini").is_some_and(|g| bool_field(g, "enabled") && bool_field(g, "key_configured")) {
        out.ids.push("gemini");
        out.labels.push("Gemini API".into());
    }

    out
}

pub fn provider_for_model(model: &str) -> &'static str {
    let m = model.trim().to_lowercase();
    if m.starts_with("vertex/") {
        "vertex"
    } else if m.starts_with("anthropic.")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarizes_vertex_wif_and_bedrock_oidc() {
        let org = json!({
            "providers": {
                "vertex": {
                    "enabled": true,
                    "auth_mode": "wif",
                    "project": "two-bed-one-gpu",
                    "wif_configured": true,
                    "sa_configured": false
                },
                "bedrock": {
                    "enabled": true,
                    "auth_mode": "oidc",
                    "region": "eu-central-1",
                    "oidc_configured": true,
                    "key_configured": false
                },
                "anthropic": { "enabled": true, "key_configured": true }
            }
        });

        let summary = summarize_org_providers(Some(&org));
        assert_eq!(summary.ids, vec!["vertex", "bedrock", "anthropic"]);
        assert_eq!(
            summary.labels,
            vec![
                "Vertex AI (WIF Keyless · two-bed-one-gpu)",
                "AWS Bedrock (IAM OIDC · eu-central-1)",
                "Anthropic",
            ]
        );
        assert!(summary.has_keyless);
        assert_eq!(summary.vertex_wif_project.as_deref(), Some("two-bed-one-gpu"));
        assert_eq!(summary.bedrock_oidc_region.as_deref(), Some("eu-central-1"));
    }

    #[test]
    fn vertex_wif_detected_when_wif_configured_without_project_for_member_role() {
        let org = json!({
            "providers": {
                "vertex": {
                    "enabled": true,
                    "auth_mode": "wif",
                    "wif_configured": true,
                    "sa_configured": false
                }
            }
        });
        let summary = summarize_org_providers(Some(&org));
        assert_eq!(summary.ids, vec!["vertex"]);
        assert_eq!(summary.labels, vec!["Vertex AI (WIF Keyless)"]);
        assert!(summary.has_keyless);
        assert_eq!(summary.vertex_wif_project.as_deref(), Some(""));
    }

    #[test]
    fn vertex_wif_provider_string_alone_without_project_or_flag_is_ignored() {
        let org = json!({
            "providers": {
                "vertex": {
                    "enabled": true,
                    "auth_mode": "wif",
                    "wif_provider": "projects/123/locations/global/workloadIdentityPools/p/providers/q",
                    "project": "   ",
                    "wif_configured": false,
                    "sa_configured": false
                }
            }
        });
        let summary = summarize_org_providers(Some(&org));
        assert!(summary.is_empty());
        assert!(!summary.has_keyless);
    }

    #[test]
    fn summarizes_sanitized_member_org_providers_from_safe_booleans() {
        let org = json!({
            "id": "org-demo",
            "name": "Acme",
            "providers": {
                "vertex": { "enabled": true, "wif_configured": true, "sa_configured": false },
                "bedrock": { "enabled": true, "oidc_configured": true, "key_configured": false },
                "anthropic": { "enabled": true, "key_configured": true },
                "openai": { "enabled": true, "key_configured": true },
                "gemini": { "enabled": true, "key_configured": true }
            }
        });
        let summary = summarize_org_providers(Some(&org));
        assert_eq!(
            summary.ids,
            vec!["vertex", "bedrock", "anthropic", "openai", "gemini"]
        );
        assert_eq!(
            summary.labels,
            vec![
                "Vertex AI (WIF Keyless)",
                "AWS Bedrock (IAM OIDC)",
                "Anthropic",
                "OpenAI",
                "Gemini API",
            ]
        );
        assert!(summary.has_keyless);
        assert_eq!(summary.vertex_wif_project.as_deref(), Some(""));
        assert_eq!(summary.bedrock_oidc_region.as_deref(), Some(""));

        let sa_only = json!({
            "providers": {
                "vertex": { "enabled": true, "sa_configured": true, "wif_configured": false },
                "bedrock": { "enabled": true, "key_configured": true, "oidc_configured": false }
            }
        });
        let sa_summary = summarize_org_providers(Some(&sa_only));
        assert_eq!(sa_summary.ids, vec!["vertex", "bedrock"]);
        assert_eq!(sa_summary.labels, vec!["Vertex AI (Service Account)", "AWS Bedrock"]);
        assert!(!sa_summary.has_keyless);
    }

    #[test]
    fn summarizes_legacy_sa_json_and_api_keys() {
        let org = json!({
            "providers": {
                "vertex": {
                    "enabled": true,
                    "auth_mode": "sa_json",
                    "project": "corp-prod",
                    "sa_configured": true,
                    "wif_configured": false
                },
                "openai": { "enabled": true, "key_configured": true },
                "gemini": { "enabled": false, "key_configured": true }
            }
        });
        let summary = summarize_org_providers(Some(&org));
        assert_eq!(summary.ids, vec!["vertex", "openai"]);
        assert_eq!(summary.labels, vec!["Vertex AI (corp-prod)", "OpenAI"]);
        assert!(!summary.has_keyless);
        assert_eq!(summary.vertex_wif_project, None);
    }
}
