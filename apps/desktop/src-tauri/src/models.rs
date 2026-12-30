//! Shared data models and display catalog for One AI Harness thin local executor.
//! Note: Zero proprietary orchestration prompts, thresholds, or classifiers live here.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DEFAULT_CLOUD_URL: &str = "https://ofch.oneai.company";
pub const DEFAULT_RELAY_URL: &str = "https://relay.oneai.company";
pub const DEFAULT_FALLBACK_MODEL: &str = "claude-auto";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelSpec {
    pub id: String,
    pub label: String,
    pub provider: String,
    pub input_per_1m: f64,
    pub cached_per_1m: f64,
    pub output_per_1m: f64,
}

/// Public fallback catalog used only when signed out or offline.
/// When signed in, live org-allowed models are fetched dynamically from `GET /api/v1/models`.
pub fn model_catalog() -> Vec<ModelSpec> {
    vec![
        ModelSpec {
            id: "claude-auto".into(),
            label: "Claude Auto — Smart routing (Sonnet 5.6 low/high)".into(),
            provider: "anthropic".into(),
            input_per_1m: 2.00,
            cached_per_1m: 0.10,
            output_per_1m: 10.00,
        },
        ModelSpec {
            id: "gemini-auto".into(),
            label: "Gemini Auto — Smart routing (Gemini 4 Neon / Helium)".into(),
            provider: "vertex".into(),
            input_per_1m: 3.00,
            cached_per_1m: 0.15,
            output_per_1m: 15.00,
        },
        ModelSpec {
            id: "openai-auto".into(),
            label: "OpenAI Auto — Smart routing (GPT-5.5 / mini)".into(),
            provider: "openai".into(),
            input_per_1m: 5.00,
            cached_per_1m: 0.50,
            output_per_1m: 30.00,
        },
        ModelSpec {
            id: "claude-sonnet-5-6".into(),
            label: "Claude Sonnet 5.6".into(),
            provider: "anthropic".into(),
            input_per_1m: 2.00,
            cached_per_1m: 0.10,
            output_per_1m: 10.00,
        },
        ModelSpec {
            id: "claude-opus-5-6".into(),
            label: "Claude Opus 5.6".into(),
            provider: "anthropic".into(),
            input_per_1m: 4.00,
            cached_per_1m: 0.20,
            output_per_1m: 20.00,
        },
        ModelSpec {
            id: "claude-opus-5-5".into(),
            label: "Claude Opus 5.5".into(),
            provider: "anthropic".into(),
            input_per_1m: 4.00,
            cached_per_1m: 0.20,
            output_per_1m: 20.00,
        },
        ModelSpec {
            id: "gemini-4-neon".into(),
            label: "Gemini 4 Neon".into(),
            provider: "vertex".into(),
            input_per_1m: 3.00,
            cached_per_1m: 0.15,
            output_per_1m: 15.00,
        },
        ModelSpec {
            id: "gpt-5.5".into(),
            label: "GPT-5.5".into(),
            provider: "openai".into(),
            input_per_1m: 5.00,
            cached_per_1m: 0.50,
            output_per_1m: 30.00,
        },
        ModelSpec {
            id: "gemini-2.5-pro".into(),
            label: "Gemini 2.5 Pro".into(),
            provider: "vertex".into(),
            input_per_1m: 1.25,
            cached_per_1m: 0.125,
            output_per_1m: 10.00,
        },
        ModelSpec {
            id: "gemini-2.5-flash".into(),
            label: "Gemini 2.5 Flash".into(),
            provider: "vertex".into(),
            input_per_1m: 0.30,
            cached_per_1m: 0.03,
            output_per_1m: 2.50,
        },
        ModelSpec {
            id: "claude-sonnet-4-6".into(),
            label: "Claude Sonnet 4.6".into(),
            provider: "anthropic".into(),
            input_per_1m: 3.00,
            cached_per_1m: 0.30,
            output_per_1m: 15.00,
        },
        ModelSpec {
            id: "claude-opus-4-6".into(),
            label: "Claude Opus 4.6".into(),
            provider: "anthropic".into(),
            input_per_1m: 5.00,
            cached_per_1m: 0.50,
            output_per_1m: 25.00,
        },
        ModelSpec {
            id: "anthropic.claude-sonnet-4-6-v1:0".into(),
            label: "Claude Sonnet 4.6 (Bedrock)".into(),
            provider: "bedrock".into(),
            input_per_1m: 3.00,
            cached_per_1m: 0.30,
            output_per_1m: 15.00,
        },
    ]
}

pub fn provider_for_model(model_id: &str) -> &'static str {
    ofch_core::provider::provider_for_model(model_id)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillMeta {
    pub name: String,
    pub description: String,
    pub path: String,
    pub source: String,
    pub scope: String,
    pub user_invocable: bool,
    pub user_invocation_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffLine {
    pub t: String,
    pub n: Value,
    pub s: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffFile {
    pub path: String,
    pub status: String,
    pub add: usize,
    pub del: usize,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffPayload {
    pub is_git: bool,
    pub branch: String,
    pub head_sha: String,
    pub files: Vec<DiffFile>,
    pub total_add: usize,
    pub total_del: usize,
}
