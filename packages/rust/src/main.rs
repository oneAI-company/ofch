//! OFCH - Native Rust thin local executor CLI for One AI Company Cloud.
//! Zero proprietary prompts, thresholds, or compaction logic live in this binary.

mod config;
mod history;
mod sandbox;
mod tier3;
mod ui;
mod update;

use config::{
    active_provider_label, api_base_url, base64_encode, build_http_client, changed_names,
    clear_local_keys, clear_session, cli_sessions_dir, detect_gcloud_project,
    discover_all_skills, discover_local_byok_models, effective_api_base_url,
    extract_meaningful_commands, fetch_gcloud_access_token, fmt_usd_short, format_savings_compact,
    get_git_info, index_workspace_files, last_session_in, list_cli_sessions, load_config,
    load_local_keys, load_session, local_provider_ids, make_session_id, mime_for_path,
    model_sort_key, notify_completion, ofch_data_dir, passive_skills_json, persist_cli_session, plan_undo,
    print_git_diff, resolve_byok_headers, resolve_savings_policy, save_config_key,
    save_local_keys, save_piped_text, save_session, summarize_local_providers, undo_files,
    validate_api_url, GitSnapshot, Snapshots, DEFAULT_API_URL, DEFAULT_MODEL,
};
use history::{add_missing_answers, answer, blocked_output, call_name, calls_to_answer};
use ofch_core::images::read_image;
use ofch_core::mcp::Launch;
use ofch_core::mcp_host::{Change, McpHost};
use ofch_core::provider::summarize_org_providers;
use ofch_core::rules::{add_referenced_files, discover_project_rules, discover_referenced_files};
use ofch_core::sandbox::{detect_sandbox_credential_denial, linux_sandbox_problem, redact_secrets, sandbox_available};
use ofch_core::sessions::{
    file_stamp, load_unified_session_by_id, resolve_resume_workspace, utc_now_iso, SessionTurnLock,
};
use ofch_core::skills::{
    expand_invoked_skills, find_invoked_skills, is_currency_like_query, score_skill_match,
    search_skills, DiscoveredSkill,
};
use ofch_core::validate::{
    validate_aws_region, validate_external_http_url, validate_gcp_project_id,
    validate_vertex_location,
};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::env;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{self, Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use ui::{
    accent, all_themes, amber, badge1, bold, confirm_bash_command, confirm_mcp_change, confirm_undo, cyan, dim, draw_box, find_theme,
    has_theme, hyperlink, print_kept_files, read_interactive_prompt, read_line_masked, red, render_halftone_emblem,
    render_markdown, select_menu, stderr_color, stdout_color, term_cols, truncate_visible,
    wait_rate_limit_countdown, ConfirmChoice, MenuItem, Spinner, Suggestion, Theme,
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_MAX_TURNS: usize = 40;
/// Cap for user-attached `@file` blocks and piped stdin.
const MAX_OUTPUT_CHARS: usize = 12_000;
const EMPTY_ANSWER: &str = "The model sent an empty answer.";
/// Wire transport cap for bash tool outputs sent to the hosted optimization engine.
const MAX_BASH_OUTPUT_CHARS: usize = 128_000;
/// Spill full redacted bash output to a local temp file above this size so the agent can `sed`/`rg` omitted lines.
const SPILL_OUTPUT_THRESHOLD_CHARS: usize = 16_000;

struct SlashCmd {
    cmd: &'static str,
    desc: &'static str,
    takes_arg: bool,
}

const SLASH_COMMANDS: &[SlashCmd] = &[
    SlashCmd { cmd: "/model", desc: "Switch model (live picker or /model <id>)", takes_arg: true },
    SlashCmd { cmd: "/keys", desc: "Configure local API keys or GCP Vertex (gcloud)", takes_arg: false },
    SlashCmd { cmd: "/account", desc: "Show account, workspace & clickable Billing/Admin link", takes_arg: false },
    SlashCmd { cmd: "/savings", desc: "Show estimated session savings vs Claude Code & Antigravity", takes_arg: false },
    SlashCmd { cmd: "/effort", desc: "Set reasoning effort (auto | low | medium | high | xhigh)", takes_arg: true },
    SlashCmd { cmd: "/undo", desc: "Revert last turn's chat context AND git file edits", takes_arg: false },
    SlashCmd { cmd: "/rewind", desc: "Pick an earlier checkpoint to restore chat + files", takes_arg: false },
    SlashCmd { cmd: "/diff", desc: "Show colorized git diff in current workspace", takes_arg: false },
    SlashCmd { cmd: "/check", desc: "Run zero-config stack diagnostics (tsc, cargo, go, ruff)", takes_arg: false },
    SlashCmd { cmd: "/autocheck", desc: "Toggle auto-diagnostics after edits (0 tokens when clean)", takes_arg: false },
    SlashCmd { cmd: "/skills", desc: "List discovered skills (invoke with /<name> or $<name>)", takes_arg: false },
    SlashCmd { cmd: "/mcp", desc: "List configured zero-bloat MCP servers", takes_arg: false },
    SlashCmd { cmd: "/resume", desc: "Resume a previous saved OFCH session", takes_arg: false },
    SlashCmd { cmd: "/theme", desc: "Switch theme (12 presets: light, dark, dracula, tokyo-night, … + custom)", takes_arg: true },
    SlashCmd { cmd: "/notify", desc: "Toggle completion sound/bell on runs > 15s", takes_arg: false },
    SlashCmd { cmd: "/confirm", desc: "Ask before every command (saved)", takes_arg: false },
    SlashCmd { cmd: "/trust", desc: "Turn the sandbox around commands off or on (saved)", takes_arg: false },
    SlashCmd { cmd: "/timestamps", desc: "Toggle [HH:MM:SS] timestamps on turn HUD", takes_arg: false },
    SlashCmd { cmd: "/doctor", desc: "Run environment, auth, and cloud health check", takes_arg: false },
    SlashCmd { cmd: "/update", desc: "Check for updates and upgrade OFCH", takes_arg: false },
    SlashCmd { cmd: "/status", desc: "Show active session, org, and API endpoint", takes_arg: false },
    SlashCmd { cmd: "/login", desc: "Sign in to One AI Cloud via browser", takes_arg: false },
    SlashCmd { cmd: "/logout", desc: "Clear local session credentials", takes_arg: false },
    SlashCmd { cmd: "/clear", desc: "Clear current session context", takes_arg: false },
    SlashCmd { cmd: "/help", desc: "List available slash commands", takes_arg: false },
    SlashCmd { cmd: "/exit", desc: "Quit interactive session", takes_arg: false },
];

const EFFORT_OPTIONS: &[(&str, &str)] = &[
    ("auto", "Adaptive · max savings"),
    ("low", "Fastest & cheapest"),
    ("medium", "Balanced speed & depth"),
    ("high", "Deep multi-file reasoning"),
    ("xhigh", "Maximum reasoning budget"),
];

fn parse_brand_env_flag(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn show_full_brand_from(env_val: Option<&str>, settings_path: &Path) -> bool {
    if let Some(raw) = env_val {
        if let Some(flag) = parse_brand_env_flag(raw) {
            return flag;
        }
    }
    std::fs::read_to_string(settings_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.get("show_full_brand_name").and_then(|b| b.as_bool()))
        .unwrap_or(false)
}

fn show_full_brand() -> bool {
    let env_val = env::var("OFCH_FULL_BRAND").ok();
    show_full_brand_from(env_val.as_deref(), &ofch_core::themes::shared_settings_path())
}

fn brand_tagline() -> &'static str {
    if show_full_brand() {
        "One Fucking Cheap Harness"
    } else {
        "One AI Company"
    }
}

fn effort_desc(level: &str, default_desc: &'static str) -> &'static str {
    if level == "auto" && show_full_brand() {
        "Fucking trust us (max savings · adaptive)"
    } else {
        default_desc
    }
}

#[derive(Clone)]
struct ModelItem {
    id: String,
    label: String,
    provider: String,
}

fn fallback_models() -> Vec<ModelItem> {
    vec![
        ModelItem {
            id: ofch_core::provider::AUTO_MODEL_CLAUDE.into(),
            label: "Claude Auto — Smart routing (Sonnet 5.6 low/high)".into(),
            provider: "anthropic".into(),
        },
        ModelItem {
            id: ofch_core::provider::AUTO_MODEL_GEMINI.into(),
            label: "Gemini Auto — Smart routing (Gemini 4 Neon / Helium)".into(),
            provider: "vertex".into(),
        },
        ModelItem {
            id: ofch_core::provider::AUTO_MODEL_OPENAI.into(),
            label: "OpenAI Auto — Smart routing (GPT-5.5 / mini)".into(),
            provider: "openai".into(),
        },
        ModelItem { id: "claude-sonnet-5-6".into(), label: "Claude Sonnet 5.6".into(), provider: "anthropic".into() },
        ModelItem { id: "claude-opus-5-6".into(), label: "Claude Opus 5.6".into(), provider: "anthropic".into() },
        ModelItem { id: "claude-opus-5-5".into(), label: "Claude Opus 5.5".into(), provider: "anthropic".into() },
        ModelItem { id: "gemini-4-neon".into(), label: "Gemini 4 Neon".into(), provider: "vertex".into() },
        ModelItem { id: "gpt-5.5".into(), label: "GPT-5.5".into(), provider: "openai".into() },
        ModelItem { id: "gemini-2.5-pro".into(), label: "Gemini 2.5 Pro".into(), provider: "vertex".into() },
        ModelItem { id: "claude-sonnet-4-6".into(), label: "Claude Sonnet 4.6".into(), provider: "anthropic".into() },
        ModelItem { id: "claude-opus-4-6".into(), label: "Claude Opus 4.6".into(), provider: "anthropic".into() },
    ]
}

fn extract_http_error_detail(body: &str) -> String {
    let trimmed = body.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if let Some(d) = v.get("detail").and_then(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            return d.to_string();
        }
        if let Some(m) = v.pointer("/error/message").and_then(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            return m.to_string();
        }
        if let Some(m) = v.get("message").and_then(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            return m.to_string();
        }
    }
    trimmed.to_string()
}

fn fetch_allowed_models(sess: Option<&Value>, strict: bool) -> Option<Vec<ModelItem>> {
    let local_provs = local_provider_ids();
    let org = sess.and_then(|s| s.get("org"));
    let allowed_policy: Option<HashSet<String>> = org
        .and_then(|o| o.pointer("/providers/allowed_models"))
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(str::trim).filter(|s| !s.is_empty()).map(String::from))
                .collect::<HashSet<_>>()
        })
        .filter(|s| !s.is_empty());

    let local_live: Vec<ModelItem> = if !local_provs.is_empty() && !strict {
        discover_local_byok_models()
            .into_iter()
            .filter(|m| allowed_policy.as_ref().is_none_or(|pol| pol.contains(&m.id)))
            .map(|m| ModelItem { id: m.id, label: m.label, provider: m.provider })
            .collect()
    } else {
        Vec::new()
    };

    let Some(s) = sess else {
        return if strict {
            None
        } else if !local_live.is_empty() {
            Some(local_live)
        } else {
            Some(fallback_models())
        };
    };
    let token = s.get("token").and_then(|v| v.as_str()).unwrap_or("");
    if token.is_empty() {
        return if strict {
            None
        } else if !local_live.is_empty() {
            Some(local_live)
        } else {
            Some(fallback_models())
        };
    }
    let base = effective_api_base_url(Some(s));
    if validate_api_url(&base).is_err() {
        return if strict {
            None
        } else if !local_live.is_empty() {
            Some(local_live)
        } else {
            Some(fallback_models())
        };
    }
    let org_id = s.pointer("/user/org_id").or_else(|| s.pointer("/org/id")).and_then(|v| v.as_str()).unwrap_or("");
    let mut qs: Vec<String> = Vec::new();
    if !org_id.is_empty() {
        qs.push(format!("org_id={org_id}"));
    }
    if !local_provs.is_empty() {
        qs.push(format!("providers={}", local_provs.join(",")));
    }
    let url = if qs.is_empty() {
        format!("{base}/api/v1/models")
    } else {
        format!("{base}/api/v1/models?{}", qs.join("&"))
    };
    let client = match build_http_client(Duration::from_secs(10)) {
        Ok(c) => c,
        Err(_) => {
            return if strict {
                None
            } else if !local_live.is_empty() {
                Some(local_live)
            } else {
                Some(fallback_models())
            };
        }
    };
    let server_parsed: Option<Vec<ModelItem>> = client
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .header("X-OneAI-Client-Version", VERSION)
        .send()
        .ok()
        .filter(|r| r.status().is_success())
        .and_then(|r| r.json::<Value>().ok())
        .and_then(|data| {
            let models = data.get("models")?.as_array()?;
            let parsed: Vec<ModelItem> = models
                .iter()
                .filter_map(|m| {
                    let id = m.get("id")?.as_str()?.trim().to_string();
                    if id.is_empty() { return None; }
                    let label = m.get("label").and_then(|v| v.as_str()).unwrap_or(&id).to_string();
                    let provider = m.get("provider").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    Some(ModelItem { id, label, provider })
                })
                .collect();
            Some(parsed)
        });

    if strict && server_parsed.is_none() {
        return None;
    }

    let mut combined: Vec<ModelItem> = Vec::new();
    let mut seen = HashSet::new();
    for item in local_live {
        if seen.insert(item.id.clone()) {
            combined.push(item);
        }
    }
    if let Some(srv) = server_parsed {
        for item in srv {
            if seen.insert(item.id.clone()) {
                combined.push(item);
            }
        }
    }
    if !combined.is_empty() {
        combined.sort_by(|a, b| model_sort_key(&a.id).cmp(&model_sort_key(&b.id)));
        return Some(combined);
    }
    if strict { None } else { Some(fallback_models()) }
}

pub fn sign_request(method: &str, req_path: &str, body: &[u8], signing_key: &str) -> (String, String, String) {
    ofch_core::signing::sign_request(method, req_path, body, signing_key)
}

fn spill_long_output(redacted: &str) -> Option<String> {
    if redacted.chars().count() <= SPILL_OUTPUT_THRESHOLD_CHARS {
        return None;
    }
    for _ in 0..8 {
        let path = env::temp_dir().join(format!("ofch-out-{:016x}.log", rand::random::<u64>()));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&path) {
            Ok(mut f) => {
                if f.write_all(redacted.as_bytes()).is_ok() {
                    return Some(path.to_string_lossy().into_owned());
                }
                let _ = std::fs::remove_file(&path);
                return None;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

fn remove_old_bash_spills(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("ofch-out-") || !name.ends_with(".log") {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .and_then(|t| t.elapsed().map_err(|_| io::Error::other("")))
            .is_ok_and(|age| age > Duration::from_secs(24 * 3600));
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn truncate_middle(text: &str, max_chars: usize) -> String {
    if text.is_empty() {
        return "(no output)".to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_string();
    }
    let head = (max_chars * 55) / 100;
    let tail = max_chars.saturating_sub(head + 64);
    let omitted = chars.len().saturating_sub(head + tail);
    let h: String = chars[..head].iter().collect();
    let t: String = chars[chars.len() - tail..].iter().collect();
    format!("{h}\n\n... [{omitted} chars omitted] ...\n\n{t}")
}

const DEFAULT_BASH_TIMEOUT_S: u64 = 150;
const MAX_BASH_TIMEOUT_S: u64 = 235;

/// Neutral model-facing tool-result meter (no `$spent` or savings noise that can bias reasoning).
fn format_model_meter(turn: usize, in_tok: u64, cache_pct: u64, elapsed: u64) -> String {
    format!("[turn {turn} | ctx {:.1}k ({cache_pct}% cached) | {elapsed}s]", in_tok as f64 / 1000.0)
}

/// Read a pipe into a shared buffer. After `detached` is set the data is drained but dropped, so a
/// background process keeps running without filling memory.
fn spawn_pipe_reader<R: Read + Send + 'static>(
    pipe: Option<R>,
    detached: Arc<AtomicBool>,
) -> (thread::JoinHandle<()>, Arc<Mutex<Vec<u8>>>) {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let sink = buf.clone();
    let handle = thread::spawn(move || {
        let Some(mut r) = pipe else { return };
        let mut tmp = [0u8; 8192];
        while let Ok(n) = r.read(&mut tmp) {
            if n == 0 {
                break;
            }
            if !detached.load(Ordering::Relaxed) {
                sink.lock().unwrap().extend_from_slice(&tmp[..n]);
            }
        }
    });
    (handle, buf)
}

/// Kill bash and everything it started. On a Mac the child stays in our process group so that Ctrl-C in the
/// terminal still reaches it, which is why this walks the process tree instead of using killpg.
fn kill_process_tree(child: &mut Child) {
    #[cfg(unix)]
    if let Ok(out) = Command::new("ps").args(["-axo", "pid=,ppid="]).output() {
        let table: Vec<(u32, u32)> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| {
                let mut it = l.split_whitespace().filter_map(|n| n.parse().ok());
                Some((it.next()?, it.next()?))
            })
            .collect();
        let mut tree = vec![child.id()];
        let mut i = 0;
        while i < tree.len() {
            let parent = tree[i];
            tree.extend(table.iter().filter(|(_, pp)| *pp == parent).map(|(p, _)| *p));
            i += 1;
        }
        let _ = Command::new("kill")
            .arg("-KILL")
            .args(tree.iter().map(|p| p.to_string()))
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// `wrap` holds the words that start the sandbox. It is empty when the command runs without one.
fn stop_spinner(spinner: &RefCell<Option<Spinner>>, final_line: Option<&str>) {
    if let Some(s) = spinner.borrow_mut().take() {
        s.stop(final_line);
    }
}

/// A command that uses an MCP server waits for this answer.
struct McpQuestion {
    change: Change,
    answer: mpsc::Sender<bool>,
}

/// What a running command needs for its MCP calls.
struct McpDoor<'a> {
    host: &'a McpHost,
    questions: &'a mpsc::Receiver<McpQuestion>,
    ask: &'a mut dyn FnMut(&Change) -> bool,
}

/// A command that Ctrl+C ended can be gone a moment before our own handler has set the flag.
fn wait_for_ctrl_c(status: &process::ExitStatus, cancel: &AtomicBool) {
    #[cfg(unix)]
    if std::os::unix::process::ExitStatusExt::signal(status) == Some(signal_hook::consts::SIGINT) {
        let deadline = Instant::now() + Duration::from_millis(500);
        while !cancel.load(Ordering::Relaxed) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
    }
    #[cfg(not(unix))]
    let _ = (status, cancel);
}

fn run_bash(command: &str, cwd: &Path, timeout_s: Option<f64>, cancel: &AtomicBool, wrap: &[String], trust: bool, mut mcp: Option<McpDoor>) -> (i32, String, Option<String>) {
    let timeout_s = match timeout_s {
        Some(t) if t > 0.0 => t.clamp(5.0, MAX_BASH_TIMEOUT_S as f64) as u64,
        _ => DEFAULT_BASH_TIMEOUT_S,
    };
    if cancel.load(Ordering::Relaxed) {
        return (130, "[cancelled]".to_string(), None);
    }
    // Use non-login `bash -c` so user ~/.profile warnings never pollute tool stderr
    let mut cmd = sandbox::command("bash", wrap, trust);
    let spawned = cmd
        .arg("-c")
        .arg(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .envs(mcp.iter().flat_map(|m| m.host.vars()))
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(err) => return (1, format!("Failed to execute bash: {err}"), None),
    };
    let detached = Arc::new(AtomicBool::new(false));
    let (t_out, out_buf) = spawn_pipe_reader(child.stdout.take(), detached.clone());
    let (t_err, err_buf) = spawn_pipe_reader(child.stderr.take(), detached.clone());

    let mut deadline = Instant::now() + Duration::from_secs(timeout_s);
    let mut note = None;
    let mut code = loop {
        if let Some(q) = mcp.as_ref().and_then(|m| m.questions.try_recv().ok()) {
            let asked = Instant::now();
            let yes = mcp.as_mut().is_some_and(|m| (m.ask)(&q.change));
            let _ = q.answer.send(yes);
            deadline += asked.elapsed(); // the command does not pay for the time the user needs
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                wait_for_ctrl_c(&status, cancel);
                break status.code().unwrap_or(1);
            }
            Ok(None) if cancel.load(Ordering::Relaxed) => {
                kill_process_tree(&mut child);
                note = Some("[cancelled]".to_string());
                break 130;
            }
            Ok(None) if Instant::now() >= deadline => {
                kill_process_tree(&mut child);
                note = Some(format!("[timed out after {timeout_s}s]"));
                break 124;
            }
            Ok(None) => thread::sleep(Duration::from_millis(15)),
            Err(_) => break 1,
        }
    };
    // Without Bubblewrap, the terminal sends Ctrl+C to the command too, so it can be gone before we stop it
    if code != 0 && note.is_none() && cancel.load(Ordering::Relaxed) {
        code = 130;
        note = Some("[cancelled]".to_string());
    }
    // Background children (`server &`) inherit the pipes; do not wait for them to exit
    let deadline = Instant::now() + Duration::from_secs(1);
    while !(t_out.is_finished() && t_err.is_finished()) {
        if Instant::now() >= deadline {
            detached.store(true, Ordering::Relaxed);
            note.get_or_insert_with(|| {
                "[a background process is still running; its further output is not captured]".to_string()
            });
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    let mut stdout = String::from_utf8_lossy(&out_buf.lock().unwrap()).trim().to_string();
    if let Some(m) = &mcp {
        stdout = m.host.long_answers().move_to_files(stdout, &env::temp_dir());
    }
    let stderr = String::from_utf8_lossy(&err_buf.lock().unwrap()).trim().to_string();
    let mut parts = Vec::new();
    if !stdout.is_empty() {
        parts.push(stdout);
    }
    if !stderr.is_empty() {
        parts.push(format!("[stderr]\n{stderr}"));
    }
    let redacted = redact_secrets(&parts.join("\n"));
    let log_path = spill_long_output(&redacted);
    let mut output = truncate_middle(&redacted, MAX_BASH_OUTPUT_CHARS);
    if let Some(n) = if wrap.is_empty() { None } else { sandbox::after_command() } {
        output = format!("{output}\n{n}");
    }
    if let Some(n) = note {
        output = format!("{output}\n{n}");
    }
    (code, output, log_path)
}

/// Whether `command` spells out this change, with its parameters.
fn was_shown(command: &str, change: &Change) -> bool {
    let words = format!("mcp call {} {}", change.server, change.tool);
    let Some((_, rest)) = command.split_once(&words) else { return false };
    let rest = rest.trim_start();
    if change.args == json!({}) && (rest.is_empty() || rest.starts_with('\n')) {
        return true;
    }
    let Some(quoted) = rest.strip_prefix('\'').and_then(|r| r.split_once('\'')) else { return false };
    serde_json::from_str::<Value>(quoted.0).is_ok_and(|v| v == change.args)
}

fn open_browser(url: &str) -> bool {
    if validate_external_http_url(url, true).is_err() {
        return false;
    }
    #[cfg(target_os = "macos")]
    let res = Command::new("open").arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    #[cfg(target_os = "windows")]
    let res = Command::new("rundll32.exe").args(["url.dll,FileProtocolHandler", url]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let res = Command::new("xdg-open").arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    res.is_ok()
}

fn read_piped_stdin() -> String {
    if io::stdin().is_terminal() {
        return String::new();
    }
    let mut bytes = Vec::new();
    let _ = io::stdin().read_to_end(&mut bytes);
    String::from_utf8_lossy(&bytes).trim().to_string()
}

/// Puts piped text below the prompt. What is too long for that goes to a file that the agent can read.
fn add_piped(prompt: &str, piped: &str) -> String {
    let short = truncate_middle(piped, MAX_OUTPUT_CHARS);
    let mut out = if prompt.is_empty() { short } else { format!("{prompt}\n\n<stdin>\n{short}\n</stdin>") };
    let chars = piped.chars().count();
    if chars > MAX_OUTPUT_CHARS {
        match save_piped_text(piped) {
            Ok(path) => {
                eprintln!("The piped text has {chars} characters. The agent gets the start and the end, and can read the rest in {}", path.display());
                out.push_str(&format!("\n\nThe piped text is shortened here. All {chars} characters are in the file {}", path.display()));
            }
            Err(e) => eprintln!("The piped text has {chars} characters. The agent only gets the start and the end, because it could not be saved: {e}"),
        }
    }
    out
}

fn print_tool_error_preview(output: &str) {
    let ec = stderr_color();
    if output.is_empty() || output == "(no output)" {
        return;
    }
    let lines: Vec<&str> = output.lines().map(|l| l.trim_end()).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
        return;
    }
    let start = lines.len().saturating_sub(3);
    if start > 0 {
        eprintln!("    {}", dim(&format!("│ … +{start} earlier line{}", if start == 1 { "" } else { "s" }), ec));
    }
    for l in &lines[start..] {
        let clipped: String = if l.chars().count() > 100 {
            format!("{}…", l.chars().take(99).collect::<String>())
        } else {
            (*l).to_string()
        };
        eprintln!("    {} {}", dim("│", ec), red(&clipped, ec));
    }
}

fn cmd_keys(theme: &Theme) {
    let c = stdout_color();
    let sess = load_session();
    let vault_labels = summarize_org_providers(sess.as_ref().and_then(|s| s.get("org"))).labels;
    let local = summarize_local_providers();
    let keys = load_local_keys();

    println!();
    println!("  {} {}", bold("Model Provider Keys", c), dim("(stored locally in ~/.config/ofch/keys.json with 0600 perms)", c));
    println!("  {}       {}", dim("Org Vault:", c), if vault_labels.is_empty() { dim("none configured", c) } else { accent(&vault_labels.join(", "), theme, c) });
    println!("  {}  {}", dim("Local / gcloud:", c), if local.is_empty() { amber("none detected", c) } else { accent(&local.join(", "), theme, c) });
    println!();

    let gc_proj = detect_gcloud_project();
    let items = vec![
        MenuItem {
            value: "vertex".into(),
            label: "GCP Vertex AI (local gcloud)".into(),
            meta: if gc_proj.is_empty() { "uses `gcloud auth print-access-token`".into() } else { format!("detected project: {gc_proj}") },
        },
        MenuItem {
            value: "anthropic".into(),
            label: "Anthropic API key".into(),
            meta: if keys.contains_key("anthropic_api_key") { "saved locally".into() } else { "sk-ant-…".into() },
        },
        MenuItem {
            value: "gemini".into(),
            label: "Google Gemini API key".into(),
            meta: if keys.contains_key("gemini_api_key") { "saved locally".into() } else { "AIza…".into() },
        },
        MenuItem {
            value: "openai".into(),
            label: "OpenAI API key".into(),
            meta: if keys.contains_key("openai_api_key") { "saved locally".into() } else { "sk-…".into() },
        },
        MenuItem {
            value: "bedrock".into(),
            label: "AWS Bedrock API key".into(),
            meta: if keys.contains_key("bedrock_api_key") { "saved locally".into() } else { "Bedrock bearer token".into() },
        },
        MenuItem {
            value: "clear".into(),
            label: "Clear all saved local keys".into(),
            meta: "remove ~/.config/ofch/keys.json".into(),
        },
    ];

    let Some(picked) = select_menu("Configure a provider", &items, Some("vertex"), theme) else { return; };
    match picked.as_str() {
        "clear" => {
            if clear_local_keys() {
                println!("  {} Cleared all local keys.\n", accent("✓", theme, c));
            } else {
                println!("{}", dim("  No saved local keys to clear.\n", c));
            }
        }
        "vertex" => {
            let Some(proj) = read_line_masked("GCP Project ID: ", false, &gc_proj) else { return; };
            if !proj.is_empty() {
                if let Err(e) = validate_gcp_project_id(&proj) {
                    eprintln!("  {} {e}\n", red("✗", c));
                    return;
                }
            }
            let cur_loc = keys.get("vertex_location").and_then(|v| v.as_str()).unwrap_or("global");
            let Some(loc) = read_line_masked("Vertex Location (default: global): ", false, cur_loc) else { return; };
            let loc = if loc.is_empty() { "global".to_string() } else { loc.to_ascii_lowercase() };
            if let Err(e) = validate_vertex_location(&loc) {
                eprintln!("  {} {e}\n", red("✗", c));
                return;
            }
            save_local_keys(&[("vertex_project", &proj), ("vertex_location", &loc)]);
            if !fetch_gcloud_access_token().is_empty() {
                println!("  {} Vertex AI configured ({} / {loc}) — local gcloud auth verified!\n", accent("✓", theme, c), bold(&proj, c));
            } else {
                println!("  {} Saved project {}, but `gcloud auth print-access-token` failed. Run {} first.\n", amber("!", c), bold(&proj, c), bold("gcloud auth login", c));
            }
        }
        "anthropic" => {
            if let Some(val) = read_line_masked("Anthropic API key (sk-ant-…): ", true, "") {
                if !val.is_empty() {
                    save_local_keys(&[("anthropic_api_key", &val)]);
                    println!("  {} Saved Anthropic API key locally.\n", accent("✓", theme, c));
                }
            }
        }
        "gemini" => {
            if let Some(val) = read_line_masked("Gemini API key (AIza…): ", true, "") {
                if !val.is_empty() {
                    save_local_keys(&[("gemini_api_key", &val)]);
                    println!("  {} Saved Gemini API key locally.\n", accent("✓", theme, c));
                }
            }
        }
        "openai" => {
            if let Some(val) = read_line_masked("OpenAI API key (sk-…): ", true, "") {
                if !val.is_empty() {
                    save_local_keys(&[("openai_api_key", &val)]);
                    println!("  {} Saved OpenAI API key locally.\n", accent("✓", theme, c));
                }
            }
        }
        "bedrock" => {
            if let Some(val) = read_line_masked("AWS Bedrock API key: ", true, "") {
                if !val.is_empty() {
                    let cur_reg = keys.get("bedrock_region").and_then(|v| v.as_str()).unwrap_or("us-east-1");
                    let reg = read_line_masked("AWS Region (default: us-east-1): ", false, cur_reg).unwrap_or_else(|| "us-east-1".into());
                    let reg = if reg.is_empty() { "us-east-1".to_string() } else { reg.to_ascii_lowercase() };
                    if let Err(e) = validate_aws_region(&reg) {
                        eprintln!("  {} {e}\n", red("✗", c));
                        return;
                    }
                    save_local_keys(&[("bedrock_api_key", &val), ("bedrock_region", &reg)]);
                    println!("  {} Saved AWS Bedrock key locally ({reg}).\n", accent("✓", theme, c));
                }
            }
        }
        _ => {}
    }
}

fn cmd_login(no_browser: bool, theme: &Theme) {
    let base = api_base_url();
    let c = stdout_color();
    let ec = stderr_color();
    if let Err(e) = validate_api_url(&base) {
        eprintln!("{} Refusing insecure OFCH API URL `{base}`: {e}", red("✗", ec));
        process::exit(1);
    }
    let client = match build_http_client(Duration::from_secs(30)) {
        Ok(cl) => cl,
        Err(e) => {
            eprintln!("{} {e}", red("✗", ec));
            process::exit(1);
        }
    };

    let spin = Spinner::start(format!("Connecting to {}…", dim(&base, ec)), theme, false);
    let resp = client
        .post(format!("{base}/api/v1/auth/device/start"))
        .json(&json!({ "client_name": format!("ofch-rust/{VERSION}") }))
        .send();
    spin.stop(None);

    let resp = match resp {
        Ok(r) => r,
        Err(err) => {
            eprintln!("{} Could not reach {base}/api/v1/auth/device/start ({err}).", red("✗", ec));
            process::exit(1);
        }
    };
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let detail = extract_http_error_detail(&resp.text().unwrap_or_default());
        eprintln!("{} Device login start failed (HTTP {code}): {detail}", red("✗", ec));
        process::exit(1);
    }
    let start: Value = match resp.json() {
        Ok(v) => v,
        Err(err) => {
            eprintln!("{} Invalid response from {base}/api/v1/auth/device/start ({err}).", red("✗", ec));
            process::exit(1);
        }
    };
    let device_code = start["device_code"].as_str().unwrap_or("").trim().to_string();
    let user_code = start["user_code"].as_str().unwrap_or("").trim().to_string();
    let verify_url = start["verification_uri"].as_str().unwrap_or("").trim().to_string();
    if device_code.is_empty() || user_code.is_empty() {
        eprintln!("{} Invalid response from {base}/api/v1/auth/device/start (missing device_code or user_code).", red("✗", ec));
        process::exit(1);
    }
    let interval = start["interval"].as_u64().unwrap_or(2).max(2);
    let expires_in = start["expires_in"].as_u64().unwrap_or(900);

    println!();
    println!(
        "{}",
        draw_box(
            &[
                format!("{}  {} {}", badge1(theme, c), bold("OFCH", c), dim(&format!("· {}", brand_tagline()), c)),
                String::new(),
                format!("{}  {}", dim("Verify code:", c), bold(&accent(&user_code, theme, c), c)),
                format!("{}  {}", dim("Sign-in URL:", c), hyperlink(&verify_url, &verify_url, theme, c)),
            ],
            c,
        )
    );
    println!();

    let opened = !no_browser && !verify_url.is_empty() && open_browser(&verify_url);
    let wait_msg = if opened {
        "Browser opened — waiting for approval…".to_string()
    } else {
        "Open the link above in your browser — waiting for approval…".to_string()
    };
    let poll_spin = Spinner::start(wait_msg, theme, false);

    let deadline = Instant::now() + Duration::from_secs(expires_in);
    while Instant::now() < deadline {
        thread::sleep(Duration::from_secs(interval));
        let Ok(poll_resp) = client
            .post(format!("{base}/api/v1/auth/device/poll"))
            .json(&json!({ "device_code": device_code }))
            .send()
        else {
            continue;
        };
        if !poll_resp.status().is_success() {
            let code = poll_resp.status().as_u16();
            let detail = extract_http_error_detail(&poll_resp.text().unwrap_or_default());
            let suffix = if detail.is_empty() { String::new() } else { format!(": {detail}") };
            poll_spin.stop(Some(&format!("{} Device login failed (HTTP {code}){suffix}.", red("✗", ec))));
            process::exit(1);
        }
        let Ok(poll) = poll_resp.json::<Value>() else { continue; };
        match poll["status"].as_str().unwrap_or("") {
            "approved" => {
                let session = json!({
                    "api_url": base,
                    "token": poll["token"],
                    "signing_key": poll["signing_key"],
                    "session_id": poll["session_id"],
                    "user": poll["user"],
                    "org": poll["org"],
                });
                if let Err(e) = save_session(&session) {
                    poll_spin.stop(Some(&format!("{} Failed saving session: {e}", red("✗", ec))));
                    process::exit(1);
                }
                let email = poll.pointer("/user/email").and_then(|v| v.as_str()).unwrap_or("user");
                let org_name = poll.pointer("/org/name").and_then(|v| v.as_str()).unwrap_or("workspace");
                poll_spin.stop(Some(&format!("{} Signed in as {} {}", accent("✓", theme, ec), bold(email, ec), dim(&format!("({org_name})"), ec))));

                let vault_labels = summarize_org_providers(poll.get("org")).labels;
                let local = summarize_local_providers();
                if !vault_labels.is_empty() {
                    eprintln!("  {} {}", accent("●", theme, ec), dim(&format!("Org Vault active ({}) — ready to run.", vault_labels.join(", ")), ec));
                } else if !local.is_empty() {
                    eprintln!("  {} {}", accent("●", theme, ec), dim(&format!("Using local provider: {} — ready to run.", local.join(", ")), ec));
                } else if io::stdin().is_terminal() {
                    eprintln!("  {} No model key detected yet (solo workspace). Let's connect one now (or press Esc to skip):", amber("!", ec));
                    cmd_keys(theme);
                }
                return;
            }
            "expired" | "denied" => {
                poll_spin.stop(Some(&format!("{} Device login {}.", red("✗", ec), poll["status"].as_str().unwrap_or("failed"))));
                process::exit(1);
            }
            _ => {}
        }
    }
    poll_spin.stop(Some(&format!("{} Device login timed out.", red("✗", ec))));
    process::exit(1);
}

fn revoke_and_clear_session() -> bool {
    if let Some(s) = load_session() {
        let token = s.get("token").and_then(|v| v.as_str()).unwrap_or("").trim();
        if !token.is_empty() {
            let base = effective_api_base_url(Some(&s));
            let signing_key = s
                .get("signing_key")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let req_path = "/api/v1/auth/logout";
            let body = b"{}";
            if validate_api_url(&base).is_ok() {
                if let Ok(client) = build_http_client(Duration::from_secs(5)) {
                    let mut req = client
                        .post(format!("{base}{req_path}"))
                        .header("Content-Type", "application/json")
                        .header("Authorization", format!("Bearer {token}"))
                        .header("X-OneAI-Client-Version", VERSION);
                    if !signing_key.is_empty() {
                        let (ts, nonce, sig) = sign_request("POST", req_path, body, signing_key);
                        req = req
                            .header("X-OneAI-Timestamp", ts)
                            .header("X-OneAI-Nonce", nonce)
                            .header("X-OneAI-Signature", sig);
                    }
                    let _ = req.body(body.to_vec()).send();
                }
            }
        }
    }
    clear_session()
}

fn is_org_admin_role(role: Option<&str>) -> bool {
    matches!(role, Some("owner" | "admin"))
}

fn print_status(theme: &Theme) {
    let c = stdout_color();
    let sess = load_session();
    let base = effective_api_base_url(sess.as_ref());
    let Some(s) = sess else {
        println!("{} Not signed in {}", amber("○", c), dim(&format!("(API: {base})"), c));
        println!("{}", dim("  Run `ofch login` to authenticate.", c));
        return;
    };
    let email = s.pointer("/user/email").and_then(|v| v.as_str()).unwrap_or("unknown");
    let org_name = s.pointer("/org/name").or_else(|| s.pointer("/user/org_id")).and_then(|v| v.as_str()).unwrap_or("-");
    let vault_labels = summarize_org_providers(s.get("org")).labels;
    let local = summarize_local_providers();
    let mut provs: Vec<String> = vault_labels.into_iter().map(|v| format!("Org Vault: {v}")).collect();
    provs.extend(local);
    let prov_str = if provs.is_empty() { dim("none (run ofch keys)", c) } else { provs.join(", ") };
    let admin = format!("{base}/admin");

    let role = s.pointer("/user/role").and_then(|v| v.as_str());
    let link_label = if is_org_admin_role(role) { "Account:  " } else { "Gateway Portal:" };

    println!("{} Signed in as {}", accent("●", theme, c), bold(email, c));
    println!("  {} {org_name}", dim("Workspace:", c));
    println!("  {} {prov_str}", dim("Providers:", c));
    println!("  {} {}", dim(link_label, c), hyperlink(&admin, &admin, theme, c));
}

fn print_account(theme: &Theme) {
    let c = stdout_color();
    let sess = load_session();
    let base = effective_api_base_url(sess.as_ref());
    let admin = format!("{base}/admin");
    let Some(s) = sess else {
        println!("{} Not signed in.", amber("○", c));
        println!("  {} {} {} {}\n", dim("Run", c), bold("ofch login", c), dim("or visit", c), hyperlink(&admin, &admin, theme, c));
        return;
    };
    let email = s.pointer("/user/email").and_then(|v| v.as_str()).unwrap_or("unknown");
    let role = s.pointer("/user/role").and_then(|v| v.as_str()).unwrap_or("member");
    let org = s.get("org");
    let org_name = org.and_then(|o| o.get("name")).and_then(|v| v.as_str()).unwrap_or("-");
    let seats = org.and_then(|o| o.pointer("/billing/seat_limit")).and_then(|v| v.as_u64()).unwrap_or(1);
    let sso = org.and_then(|o| o.pointer("/sso/enabled")).and_then(|v| v.as_bool()).unwrap_or(false);
    let kind = if seats > 1 || sso { "· Team / Org" } else { "· Personal" };
    let vault_labels = summarize_org_providers(org).labels;
    let local = summarize_local_providers();

    println!();
    println!("  {} {} {}", accent("●", theme, c), bold(email, c), dim(&format!("({role})"), c));
    println!("  {}  {org_name} {}", dim("Workspace:", c), dim(kind, c));
    println!("  {}  {}", dim("Org Vault:", c), if vault_labels.is_empty() { dim("not configured", c) } else { accent(&vault_labels.join(", "), theme, c) });
    println!("  {} {}", dim("Local Keys:", c), if local.is_empty() { dim("none (run /keys to add)", c) } else { accent(&local.join(", "), theme, c) });
    let portal_label = if is_org_admin_role(Some(role)) {
        "Account / Billing:"
    } else {
        "Gateway Portal:   "
    };
    println!("  {} {}", dim(portal_label, c), hyperlink(&admin, &admin, theme, c));
    println!();
}

fn print_savings(spent_usd: f64, org: Option<&Value>, theme: &Theme) {
    let c = stdout_color();
    let (_, _, cc, ag) = resolve_savings_policy(org);
    let s_cc = (spent_usd * cc - spent_usd).max(0.0);
    let s_ag = (spent_usd * ag - spent_usd).max(0.0);
    let p_cc = ((1.0 - 1.0 / cc) * 100.0).round() as i64;
    let p_ag = ((1.0 - 1.0 / ag) * 100.0).round() as i64;
    println!();
    println!("  {} {}", bold("Session Savings", c), dim(&format!("(actual OFCH spend: {})", fmt_usd_short(spent_usd)), c));
    println!("  {} vs Claude Code ({cc:.2}×):    est. {} → {} {}", accent("•", theme, c), fmt_usd_short(spent_usd * cc), accent(&format!("saved ~{}", fmt_usd_short(s_cc)), theme, c), dim(&format!("(-{p_cc}%)"), c));
    println!("  {} vs Antigravity ({ag:.2}×):    est. {} → {} {}", accent("•", theme, c), fmt_usd_short(spent_usd * ag), accent(&format!("saved ~{}", fmt_usd_short(s_ag)), theme, c), dim(&format!("(-{p_ag}%)"), c));
    println!("  {} {}", dim("Receipts:", c), hyperlink("https://oneai.company/benchmark", "https://oneai.company/benchmark", theme, c));
    println!();
}

fn cmd_doctor(theme: &Theme) -> bool {
    let c = stdout_color();
    let sess = load_session();
    let base = effective_api_base_url(sess.as_ref());
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let ok = |lbl: &str, detail: &str| println!("  {} {} {detail}", accent("✓", theme, c), bold(&format!("{lbl:<18}"), c));
    let warn = |lbl: &str, detail: &str| println!("  {} {} {detail}", amber("!", c), bold(&format!("{lbl:<18}"), c));
    let fail = |lbl: &str, detail: &str| println!("  {} {} {detail}", red("✗", c), bold(&format!("{lbl:<18}"), c));
    let mut healthy = true;

    println!("\n{}  {} {}\n", badge1(theme, c), bold("OFCH Doctor", c), dim(&format!("v{VERSION} · native Rust binary"), c));
    ok("Runtime", &format!("Native Rust binary ({}/{})", env::consts::OS, env::consts::ARCH));

    if let Some(ref s) = sess {
        let email = s.pointer("/user/email").and_then(|v| v.as_str()).unwrap_or("signed in");
        let org = s.pointer("/org/name").and_then(|v| v.as_str()).unwrap_or("workspace");
        ok("Auth Session", &format!("{email} {}", dim(&format!("({org})"), c)));
    } else {
        warn("Auth Session", &format!("Not signed in — run {}", bold("ofch login", c)));
    }

    let t0 = Instant::now();
    if let Err(e) = validate_api_url(&base) {
        healthy = false;
        fail("Cloud API", &format!("Insecure API URL `{base}` ({e})"));
    } else if let Ok(client) = build_http_client(Duration::from_secs(10)) {
        match client.get(format!("{base}/health")).send() {
            Ok(resp) => {
                let ms = t0.elapsed().as_millis();
                if resp.status().is_success() {
                    ok("Cloud API", &format!("{base} {}", dim(&format!("(HTTP {}, {ms}ms)", resp.status().as_u16()), c)));
                } else {
                    healthy = false;
                    fail("Cloud API", &format!("{base} returned HTTP {} ({ms}ms)", resp.status().as_u16()));
                }
            }
            Err(err) => {
                healthy = false;
                fail("Cloud API", &format!("Unreachable at {base} ({err})"));
            }
        }
    } else {
        healthy = false;
        fail("Cloud API", "Could not initialize HTTP client");
    }

    if sess.is_some() {
        if let Some(models) = fetch_allowed_models(sess.as_ref(), true) {
            let preview: Vec<&str> = models.iter().take(3).map(|m| m.id.as_str()).collect();
            let ell = if models.len() > 3 { "…" } else { "" };
            ok("Model Catalog", &format!("{} allowed models ({}{ell})", models.len(), preview.join(", ")));
        } else {
            healthy = false;
            fail("Model Catalog", "Could not fetch /api/v1/models (re-run `ofch login`)");
        }
    }

    let vault_labels = summarize_org_providers(sess.as_ref().and_then(|s| s.get("org"))).labels;
    let local = summarize_local_providers();
    if !vault_labels.is_empty() {
        ok("Org Vault", &vault_labels.join(", "));
    }
    if !local.is_empty() {
        ok("Local Providers", &local.join(", "));
    } else if vault_labels.is_empty() {
        warn("Local Providers", &format!("None configured — run {} or {}", bold("ofch keys", c), bold("gcloud auth login", c)));
    }
    let admin = format!("{base}/admin");
    let is_member = sess
        .as_ref()
        .is_some_and(|s| !is_org_admin_role(s.pointer("/user/role").and_then(|v| v.as_str())));
    let portal_label = if is_member { "Gateway Portal" } else { "Account / Admin" };
    ok(portal_label, &hyperlink(&admin, &admin, theme, c));

    let trust = trust_setting(&[], &load_config());
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        if trust {
            warn("Sandbox", "off — /trust turns it back on");
        } else if sandbox_available() {
            ok("Sandbox", &dim("on: blocks files with keys and passwords", c));
        } else {
            warn("Sandbox", linux_sandbox_problem().unwrap_or("not available here"));
        }
    }

    if let Some((br, dirty)) = get_git_info(&cwd, &sandbox::own_wrap(&cwd, trust)) {
        let tag = if dirty { amber(" (uncommitted changes)", c) } else { dim(" (clean)", c) };
        ok("Git Workspace", &format!("{br}{tag}"));
    } else {
        ok("Git Workspace", &dim(&format!("{} (not a git repo)", cwd.display()), c));
    }

    let saved = list_cli_sessions(50);
    ok("Saved Sessions", &format!("{} session(s) in {}", saved.len(), dim(&cli_sessions_dir().display().to_string(), c)));
    println!();
    healthy
}

struct RunOpts {
    model: String,
    effort: String,
    workspace: PathBuf,
    max_turns: usize,
    max_cost: Option<f64>,
    json_mode: bool,
    exec_mode: bool,
    continue_session: bool,
    resume_session: bool,
    no_browser: bool,
    notify: bool,
    confirm_bash: bool,
    /// Run commands without the sandbox
    trust: bool,
    /// MCP tools (server, tool) that the user allowed for this session
    mcp_allowed: HashSet<(String, String)>,
    show_timestamps: bool,
    auto_check: bool,
    /// Record what the commands change. Only the interactive session has `/undo`.
    undo: bool,
    files: Vec<PathBuf>,
    /// ACP mode: stdout carries JSON-RPC only, so progress events go to stderr
    events_to_stderr: bool,
    cancel: Arc<AtomicBool>,
}

#[derive(Clone)]
struct Checkpoint {
    label: String,
    contents_len: usize,
    /// Full history from before a server compaction; `contents_len` then indexes into this
    /// instead of the live (shorter) history. Shared between checkpoints.
    pre_compaction: Option<Rc<Vec<Value>>>,
    turn_state: Value,
    base_thinking: String,
    /// The files before and after each command that changed some
    commands: Vec<(GitSnapshot, GitSnapshot)>,
    /// A command ran and its changes could not be recorded, for example outside of a git repository
    unrecorded: bool,
}

/// How a run ended. A one-shot run ends with the matching exit code.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Outcome {
    Finished,
    Failed,
    /// The model could not finish its answer. The user sees what there is.
    Incomplete,
    /// Stopped early by `--max-cost` or `--max-turns`
    Limit,
    Cancelled,
}

impl Outcome {
    fn exit_code(self) -> i32 {
        match self {
            Outcome::Finished => 0,
            Outcome::Failed | Outcome::Incomplete => 1,
            Outcome::Limit => 3,
            Outcome::Cancelled => 130,
        }
    }
}

struct SessionState {
    id: String,
    title: String,
    contents: Vec<Value>,
    turn_state: Value,
    base_thinking: String,
    spent_usd: f64,
    last_saved_spent_usd: f64,
    total_turns: usize,
    last_ctx_tok: u64,
    last_cache_pct: u64,
    branch: String,
    transcript_stamp: u64,
    pending_ui_entries: Vec<Value>,
    checkpoints: Vec<Checkpoint>,
}

impl SessionState {
    fn record_command(&mut self, before: Option<GitSnapshot>, after: Option<GitSnapshot>) {
        let Some(cp) = self.checkpoints.last_mut() else { return };
        match (before, after) {
            (Some(before), Some(after)) if before == after => {}
            (Some(before), Some(after)) => cp.commands.push((before, after)),
            _ => cp.unrecorded = true,
        }
    }

    /// Take the chat history back to just before checkpoint `idx`. The files are up to `rewind`.
    fn rewind_to(&mut self, idx: usize) {
        let undone = self.checkpoints.split_off(idx);
        if let Some(cp) = undone.into_iter().next() {
            match cp.pre_compaction {
                Some(full) => self.contents = full[..cp.contents_len.min(full.len())].to_vec(),
                None => self.contents.truncate(cp.contents_len),
            }
            self.turn_state = cp.turn_state;
            self.base_thinking = cp.base_thinking;
            self.pending_ui_entries.clear();
        }
    }

    /// Swap in server-compacted history while keeping older checkpoints restorable.
    fn apply_compaction(&mut self, compacted: Vec<Value>) {
        let full = Rc::new(std::mem::replace(&mut self.contents, compacted));
        for cp in self.checkpoints.iter_mut().filter(|c| c.pre_compaction.is_none()) {
            cp.pre_compaction = Some(full.clone());
        }
    }

    fn fresh() -> Self {
        Self {
            id: make_session_id(),
            title: String::new(),
            contents: Vec::new(),
            turn_state: json!({}),
            base_thinking: String::new(),
            spent_usd: 0.0,
            last_saved_spent_usd: 0.0,
            total_turns: 0,
            last_ctx_tok: 0,
            last_cache_pct: 0,
            branch: String::new(),
            transcript_stamp: 0,
            pending_ui_entries: Vec::new(),
            checkpoints: Vec::new(),
        }
    }

    fn from_record(rec: &Value) -> Self {
        let mut contents = rec.get("contents").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        add_missing_answers(&mut contents);
        let id = rec
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| ofch_core::validate::validate_session_id(s).is_ok())
            .map(String::from)
            .unwrap_or_else(make_session_id);
        let spent = rec.get("spent_usd").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let stamp = rec
            .get("transcript_stamp")
            .and_then(|v| v.as_u64())
            .unwrap_or_else(|| {
                file_stamp(&ofch_data_dir().join("sessions").join(&id).join("transcript.json"))
            });
        Self {
            id,
            title: rec.get("title").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            contents,
            turn_state: rec.get("turn_state").cloned().unwrap_or_else(|| json!({})),
            base_thinking: rec.get("base_thinking_level").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            spent_usd: spent,
            last_saved_spent_usd: spent,
            total_turns: rec.get("turns").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            last_ctx_tok: rec.get("ctx_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
            last_cache_pct: rec.get("cache_pct").and_then(|v| v.as_f64()).unwrap_or(0.0).round() as u64,
            branch: rec.get("branch").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            transcript_stamp: stamp,
            pending_ui_entries: Vec::new(),
            checkpoints: Vec::new(),
        }
    }

    /// Reload transcript & state from disk if Desktop or Mobile added turns while this CLI stayed open.
    fn sync_from_disk_if_newer(&mut self) -> Option<usize> {
        let data_dir = ofch_data_dir();
        let cur_stamp = file_stamp(&data_dir.join("sessions").join(&self.id).join("transcript.json"));
        if cur_stamp == 0 || cur_stamp == self.transcript_stamp {
            return None;
        }
        let rec = load_unified_session_by_id(&data_dir, &self.id)?;
        let mut disk_contents = rec.get("contents").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        add_missing_answers(&mut disk_contents);
        let prev_turns = self.total_turns;
        let disk_turns = rec.get("turns").and_then(|v| v.as_u64()).unwrap_or(prev_turns as u64) as usize;
        let disk_spent = rec.get("spent_usd").and_then(|v| v.as_f64()).unwrap_or(self.spent_usd);
        self.contents = disk_contents;
        self.turn_state = rec.get("turn_state").cloned().unwrap_or_else(|| json!({}));
        if let Some(bt) = rec.get("base_thinking_level").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            self.base_thinking = bt.to_string();
        }
        if let Some(t) = rec.get("title").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            self.title = t.to_string();
        }
        self.spent_usd = disk_spent;
        self.last_saved_spent_usd = disk_spent;
        self.total_turns = disk_turns;
        self.last_ctx_tok = rec.get("ctx_tokens").and_then(|v| v.as_u64()).unwrap_or(self.last_ctx_tok);
        self.last_cache_pct = rec.get("cache_pct").and_then(|v| v.as_f64()).map(|n| n.round() as u64).unwrap_or(self.last_cache_pct);
        self.transcript_stamp = cur_stamp;
        self.pending_ui_entries.clear();
        Some(disk_turns.saturating_sub(prev_turns))
    }
}

fn save_state_ex(state: &mut SessionState, opts: &RunOpts, status: &str, reset_ui_history: bool) {
    let delta = (state.spent_usd - state.last_saved_spent_usd).max(0.0);
    let append = std::mem::take(&mut state.pending_ui_entries);
    let branch_opt = if state.branch.is_empty() { None } else { Some(state.branch.as_str()) };
    persist_cli_session(
        &state.id,
        &state.title,
        &opts.workspace,
        branch_opt,
        &opts.model,
        &opts.effort,
        status,
        state.spent_usd,
        delta,
        state.total_turns,
        state.last_ctx_tok,
        state.last_cache_pct,
        &state.base_thinking,
        &state.turn_state,
        &state.contents,
        &append,
        reset_ui_history,
    );
    state.last_saved_spent_usd = state.spent_usd;
    state.transcript_stamp = file_stamp(&ofch_data_dir().join("sessions").join(&state.id).join("transcript.json"));
}

fn format_utc_hms() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() % 86_400;
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
}

fn build_user_parts(prompt: &str, files: &[PathBuf]) -> Vec<Value> {
    let mut parts = vec![json!({ "text": prompt })];
    for p in files {
        let Ok(bytes) = std::fs::read(p) else { continue; };
        let mime = mime_for_path(p);
        if mime == "text/plain" {
            let text = String::from_utf8_lossy(&bytes);
            parts.push(json!({ "text": format!("\n<file path=\"{}\">\n{}\n</file>", p.display(), truncate_middle(&text, MAX_OUTPUT_CHARS)) }));
        } else {
            parts.push(json!({
                "inlineData": {
                    "mimeType": mime,
                    "data": base64_encode(&bytes),
                }
            }));
        }
    }
    parts
}

fn print_event(event: Value, to_stderr: bool) {
    if to_stderr {
        eprintln!("{event}");
    } else {
        println!("{event}");
    }
}

fn done_event(reason: &str, state: &SessionState, turns: usize) -> Value {
    json!({ "type": "done", "reason": reason, "session_id": state.id, "spent_usd": state.spent_usd, "turns": turns })
}

/// The flag that stops a turn. While it is set, Ctrl+C ends the program. `run_turn` clears it, so the first Ctrl+C
/// only sets it again and the next one ends the program.
fn ctrl_c_flag() -> Arc<AtomicBool> {
    let flag = Arc::new(AtomicBool::new(true));
    #[cfg(unix)]
    if let Ok(mut signals) = signal_hook::iterator::Signals::new([signal_hook::consts::SIGINT]) {
        let flag = flag.clone();
        thread::spawn(move || {
            for _ in signals.forever() {
                if flag.swap(true, Ordering::Relaxed) {
                    ui::restore_terminal_on_exit();
                    sandbox::clean_up();
                    process::exit(Outcome::Cancelled.exit_code());
                }
            }
        });
    }
    flag
}

/// Runs a turn that Ctrl+C can stop.
fn run_turn(prompt: &str, opts: &mut RunOpts, state: &mut SessionState, theme: &Theme) -> Outcome {
    opts.cancel.store(false, Ordering::Relaxed);
    let outcome = run_turn_loop(prompt, opts, state, theme);
    opts.cancel.store(true, Ordering::Relaxed);
    outcome
}

fn run_turn_loop(prompt: &str, opts: &mut RunOpts, state: &mut SessionState, theme: &Theme) -> Outcome {
    let turns_before = state.total_turns;
    let outcome = run_turn_loop_inner(prompt, opts, state, theme);
    if outcome == Outcome::Cancelled {
        save_state_ex(state, opts, "aborted", false);
        if opts.json_mode {
            print_event(done_event("cancelled", state, state.total_turns - turns_before), opts.events_to_stderr);
        } else {
            eprintln!("  {} Cancelled. The session is kept.", amber("!", stderr_color()));
        }
    }
    outcome
}

/// Goes back to just before checkpoint `idx`, with the chat and the files that the agent changed. Shows what happens to
/// the files and asks first.
fn rewind(state: &mut SessionState, idx: usize, opts: &RunOpts, theme: &Theme) {
    let c = stdout_color();
    let wrap = sandbox::own_wrap(&opts.workspace, opts.trust);
    let undone = &state.checkpoints[idx..];
    let label = undone[0].label.clone();
    let commands: Vec<_> = undone.iter().flat_map(|cp| cp.commands.clone()).collect();
    let mut note = String::new();
    if undone.iter().any(|cp| cp.unrecorded) {
        note = " What its commands changed could not be recorded, so those files stay as they are.".to_string();
    }
    let mut shown = None;
    while !commands.is_empty() {
        let plan = match plan_undo(&opts.workspace, &wrap, &commands) {
            Ok(plan) => plan,
            Err(e) => {
                println!("{} The files could not be compared: {e}. Nothing was changed.\n", red("✗", c));
                return;
            }
        };
        if plan.is_empty() {
            print_kept_files(&plan);
            break;
        }
        // Files can change while the question is open, so only do what is still the same
        if shown.as_ref() == Some(&plan) {
            note = match undo_files(&opts.workspace, &wrap, &plan) {
                Ok(()) => format!(" Restored {} file(s), deleted {}.{note}", plan.restore().len(), plan.delete.len()),
                Err(e) => format!(" Not all files could be restored: {e}.{note}"),
            };
            break;
        }
        if !confirm_undo(&label, &plan, theme) {
            println!("{}", dim("  Nothing was changed.\n", c));
            return;
        }
        shown = Some(plan);
    }
    state.rewind_to(idx);
    save_state_ex(state, opts, "idle", true);
    println!("{} Rewound context before \"{label}\".{note}\n", accent("✓", theme, c));
}

fn headless_sandbox_block_reason(
    can_ask: bool,
    trust: bool,
    sandbox_ok: bool,
    linux_problem: Option<&str>,
) -> Option<String> {
    if can_ask || trust || sandbox_ok {
        return None;
    }
    let detail = linux_problem.unwrap_or(if cfg!(target_os = "macos") {
        "macOS sandbox-exec is unavailable here (for example, inside an existing sandbox or container)."
    } else if cfg!(windows) {
        "No OS sandbox is available on Windows."
    } else {
        "No OS sandbox is available on this platform."
    });
    Some(format!(
        "The sandbox does not work here, and nobody can be asked before a command runs, so nothing was run.\n{detail}\nTo run without protection, add `--trust`."
    ))
}

fn run_turn_loop_inner(prompt: &str, opts: &mut RunOpts, state: &mut SessionState, theme: &Theme) -> Outcome {
    let events_to_stderr = opts.events_to_stderr;
    let emit_json = |v: Value| print_event(v, events_to_stderr);
    let cancel = opts.cancel.clone();
    let ec = stderr_color();
    let sc = stdout_color();
    let Some(sess) = load_session() else {
        if opts.json_mode {
            emit_json(json!({ "type": "error", "message": "Not signed in. Run `ofch login` first." }));
        } else {
            eprintln!("{} Not signed in. Run {} first.", red("✗", ec), bold("ofch login", ec));
        }
        return Outcome::Failed;
    };
    let token = sess["token"].as_str().unwrap_or("");
    if token.is_empty() {
        if opts.json_mode {
            emit_json(json!({ "type": "error", "message": "Not signed in. Run `ofch login` first." }));
        } else {
            eprintln!("{} Not signed in. Run {} first.", red("✗", ec), bold("ofch login", ec));
        }
        return Outcome::Failed;
    }
    let signing_key = sess["signing_key"].as_str().unwrap_or("");
    let base = effective_api_base_url(Some(&sess));
    if let Err(e) = validate_api_url(&base) {
        let msg = format!("Refusing insecure OFCH API URL `{base}`: {e}");
        if opts.json_mode {
            emit_json(json!({ "type": "error", "message": msg }));
        } else {
            eprintln!("{} {msg}", red("✗", ec));
        }
        return Outcome::Failed;
    }
    let org_id = sess.pointer("/user/org_id").or_else(|| sess.pointer("/org/id")).and_then(|v| v.as_str()).unwrap_or("");
    let byok = resolve_byok_headers(&opts.model, sess.get("org"));
    let all_skills = discover_all_skills(&opts.workspace);
    let expanded_skills = expand_invoked_skills(prompt, &all_skills);
    let mut workspace_meta = json!({
        "workspace_dir": opts.workspace.display().to_string(),
        "skills": passive_skills_json(&all_skills),
        "mcp_servers": ofch_core::mcp::server_names(),
    });
    if let Some(meta) = workspace_meta.as_object_mut() {
        discover_project_rules(&opts.workspace).add_to(meta);
    }
    let referenced_files = discover_referenced_files(&opts.workspace, prompt);
    // Without a person at the terminal nobody can allow a blocked command
    let can_ask = !opts.exec_mode && !opts.json_mode && io::stdin().is_terminal() && io::stderr().is_terminal();
    // Without a sandbox and without questions nothing would protect the user's keys (all platforms)
    if let Some(message) = headless_sandbox_block_reason(can_ask, opts.trust, sandbox_available(), linux_sandbox_problem()) {
        if opts.json_mode {
            emit_json(json!({ "type": "error", "message": message }));
        } else {
            eprintln!("{} {message}", red("✗", ec));
        }
        return Outcome::Failed;
    }
    let sandbox_wrap = sandbox::wrap(&opts.workspace);

    // The agent's `ofch mcp` commands end up here, outside the sandbox
    ofch_core::mcp::remove_old_answers(&env::temp_dir());
    remove_old_bash_spills(&env::temp_dir());
    let (question_tx, questions) = mpsc::channel::<McpQuestion>();
    let question_tx = Mutex::new(question_tx);
    let trusted = Arc::new(AtomicBool::new(opts.trust));
    let trusted_now = trusted.clone();
    let mcp_host = McpHost::start(
        Launch { wrap: if opts.trust { Vec::new() } else { sandbox_wrap.clone() }, ..Launch::default() },
        Arc::new(move |change: &Change| {
            if trusted_now.load(Ordering::Relaxed) {
                return Ok(());
            }
            if !can_ask {
                return Err(format!(
                    "`{0}` can change something in {1}, and nobody can allow it here. Do not try to work around it. The user can run this in an interactive `ofch`, or add \"allow\": [\"{0}\"] to `{1}` in {2}.",
                    change.tool, change.server, ofch_core::mcp::config_path().display()
                ));
            }
            let (answer, wait) = mpsc::channel();
            let sent = question_tx.lock().is_ok_and(|tx| tx.send(McpQuestion { change: change.clone(), answer }).is_ok());
            match sent && wait.recv_timeout(Duration::from_secs(3600)).unwrap_or(false) {
                true => Ok(()),
                false => Err(format!("The user said no to `{}`. Do not try to work around it.", change.tool)),
            }
        }),
    )
    .ok();

    // Single-writer session turn lock (prevents CLI + Desktop colliding on the same thread)
    let _turn_lock = match SessionTurnLock::try_acquire(&ofch_data_dir(), &state.id, "cli") {
        Ok(lock) => lock,
        Err(holder) => {
            let who = if holder.client == "desktop" { "OFCH Desktop" } else { "another OFCH session" };
            let msg = format!("Session `{}` is currently running in {who}. Wait for that turn to finish or start a new session.", state.id);
            if opts.json_mode {
                emit_json(json!({ "type": "error", "message": msg }));
            } else {
                eprintln!("{} {msg}", amber("!", ec));
            }
            return Outcome::Failed;
        }
    };
    if let Some(new_turns) = state.sync_from_disk_if_newer() {
        if !opts.json_mode {
            let note = if new_turns > 0 {
                format!("Synced {new_turns} new turn(s) from Desktop")
            } else {
                "Synced latest session state from Desktop".to_string()
            };
            eprintln!("  {} {}", accent("↻", theme, ec), dim(&note, ec));
        }
    }
    if state.branch.is_empty() {
        if let Some((br, _)) = get_git_info(&opts.workspace, &sandbox::own_wrap(&opts.workspace, opts.trust)) {
            state.branch = br;
        }
    }

    // Save pre-turn checkpoint for `/undo` and `/rewind` (restores BOTH chat context + git files!)
    let label_short: String = prompt.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(48).collect();
    state.checkpoints.push(Checkpoint {
        label: label_short,
        contents_len: state.contents.len(),
        pre_compaction: None,
        turn_state: state.turn_state.clone(),
        base_thinking: state.base_thinking.clone(),
        commands: Vec::new(),
        unrecorded: false,
    });
    let mut snapshots = opts.undo.then(|| Snapshots::new(&opts.workspace));

    if state.title.is_empty() {
        state.title = prompt.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(72).collect();
    }
    for inv in &expanded_skills.invoked {
        if opts.json_mode {
            emit_json(json!({
                "type": "skill_invoked",
                "name": inv.name,
                "source": inv.source,
                "scope": inv.scope,
                "path": inv.path,
            }));
        } else {
            let src = if inv.source.is_empty() { inv.scope.as_str() } else { inv.source.as_str() };
            eprintln!("  {} {} {}", accent("✦", theme, ec), bold(&format!("/{}", inv.name), ec), dim(&format!("({src})"), ec));
        }
    }
    let model_prompt = if expanded_skills.context_block.is_empty() {
        prompt.to_string()
    } else {
        format!("{}\n\n{prompt}", expanded_skills.context_block)
    };
    let user_parts = build_user_parts(&model_prompt, &opts.files);
    opts.files.clear();
    state.contents.push(json!({ "role": "user", "parts": user_parts }));
    let mut ui_user_entry = json!({
        "kind": "user",
        "text": prompt,
        "ts": utc_now_iso(),
        "source": "cli",
    });
    if !expanded_skills.invoked.is_empty() {
        let invoked_names: Vec<&str> = expanded_skills.invoked.iter().map(|s| s.name.as_str()).collect();
        ui_user_entry["invoked_skills"] = json!(invoked_names);
    }
    state.pending_ui_entries.push(ui_user_entry);
    save_state_ex(state, opts, "running", false);
    let mut last_tool = Value::Null;
    let t0 = Instant::now();
    let client = match build_http_client(Duration::from_secs(360)) {
        Ok(cl) => cl,
        Err(e) => {
            if opts.json_mode {
                emit_json(json!({ "type": "error", "message": e }));
            } else {
                eprintln!("{} {e}", red("✗", ec));
            }
            return Outcome::Failed;
        }
    };

    for turn in 1..=opts.max_turns {
        if cancel.load(Ordering::Relaxed) {
            return Outcome::Cancelled;
        }
        state.total_turns += 1;
        let req_path = "/api/v1/agent/step";
        let turn_workspace_meta = if turn == 1 && !referenced_files.is_empty() {
            let mut m = workspace_meta.clone();
            if let Some(obj) = m.as_object_mut() {
                add_referenced_files(obj, &referenced_files);
            }
            m
        } else {
            workspace_meta.clone()
        };
        let payload = json!({
            "org_id": org_id,
            "thread_id": state.id,
            "task_title": state.title,
            "model": opts.model,
            "requested_effort": opts.effort,
            "base_thinking_level": state.base_thinking,
            "local_turn_index": turn,
            "prompt": prompt,
            "contents": state.contents,
            "turn_state": state.turn_state,
            "workspace_meta": turn_workspace_meta,
            "last_tool": last_tool,
            "spent_usd": state.spent_usd,
            "max_cost_usd": opts.max_cost,
            "use_org_managed": byok.is_empty(),
        });
        let mut active_req_model = opts.model.clone();
        let mut active_req_effort = opts.effort.clone();
        let mut retried_auto_fallback = false;
        let (resp, fallback_resolved_model) = loop {
            let mut req_payload = payload.clone();
            if let Some(obj) = req_payload.as_object_mut() {
                obj.insert("model".into(), Value::String(active_req_model.clone()));
                obj.insert("requested_effort".into(), Value::String(active_req_effort.clone()));
            }
            let body = serde_json::to_vec(&req_payload).expect("serialize payload");
            let mut req = client
                .post(format!("{base}{req_path}"))
                .header("Content-Type", "application/json")
                .header("Authorization", format!("Bearer {token}"))
                .header("X-OneAI-Client-Version", VERSION);
            for (k, v) in &byok {
                req = req.header(*k, v.as_str());
            }
            if !signing_key.is_empty() {
                let (ts, nonce, sig) = sign_request("POST", req_path, &body, signing_key);
                req = req
                    .header("X-OneAI-Timestamp", ts)
                    .header("X-OneAI-Nonce", nonce)
                    .header("X-OneAI-Signature", sig);
            }

            let spin_msg = if turn == 1 {
                format!("Thinking {}…", dim(&format!("({})", active_req_model), ec))
            } else {
                format!("Continuing {}…", dim(&format!("(turn {turn})"), ec))
            };
            let spin = Spinner::start(spin_msg, theme, opts.json_mode);
            // Send on a helper thread so that a cancel does not have to wait for the server
            let (tx, rx) = mpsc::channel();
            let req = req.body(body.clone());
            thread::spawn(move || {
                let _ = tx.send(req.send());
            });
            let res = loop {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(r) => break Some(r),
                    Err(mpsc::RecvTimeoutError::Timeout) if !cancel.load(Ordering::Relaxed) => {}
                    Err(_) => break None,
                }
            };
            spin.stop(None);
            let Some(res) = res else {
                save_state_ex(state, opts, "aborted", false);
                return Outcome::Cancelled;
            };

            match res {
                Ok(r) if r.status().as_u16() == 429 && !opts.json_mode => {
                    let retry_s = r
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(15);
                    if !wait_rate_limit_countdown(retry_s, theme, &cancel) {
                        save_state_ex(state, opts, "aborted", false);
                        return Outcome::Cancelled;
                    }
                    continue;
                }
                Ok(r) if r.status().as_u16() == 400 && !retried_auto_fallback && ofch_core::provider::is_auto_model_alias(&active_req_model) => {
                    let code = r.status().as_u16();
                    let err_raw = r.text().unwrap_or_default();
                    let err_text = extract_http_error_detail(&err_raw);
                    if ofch_core::provider::is_legacy_auto_model_rejection(code, &active_req_model, &err_text) {
                        let resolved = ofch_core::provider::resolve_direct_byok_model(&active_req_model, &active_req_effort);
                        active_req_model = resolved.model;
                        active_req_effort = resolved.effort;
                        retried_auto_fallback = true;
                        continue;
                    }
                    save_state_ex(state, opts, "error", false);
                    if opts.json_mode {
                        emit_json(json!({ "type": "error", "status": code, "message": err_text }));
                    } else {
                        eprintln!("{} OFCH API error (HTTP {code}): {err_text}", red("✗", ec));
                    }
                    return Outcome::Failed;
                }
                Ok(r) => {
                    let fb = if retried_auto_fallback { Some(active_req_model.clone()) } else { None };
                    break (r, fb);
                }
                Err(err) => {
                    save_state_ex(state, opts, "error", false);
                    if opts.json_mode {
                        emit_json(json!({ "type": "error", "message": format!("Request failed: {err}") }));
                    } else {
                        eprintln!("{} Request failed ({base}{req_path}): {err}", red("✗", ec));
                    }
                    return Outcome::Failed;
                }
            }
        };

        let resolved_hdr = resp
            .headers()
            .get("x-oneai-resolved-model")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        if !resp.status().is_success() {
            save_state_ex(state, opts, "error", false);
            let code = resp.status().as_u16();
            let err_raw = resp.text().unwrap_or_default();
            let err_text = extract_http_error_detail(&err_raw);
            if opts.json_mode {
                emit_json(json!({ "type": "error", "status": code, "message": err_text }));
            } else {
                eprintln!("{} OFCH API error (HTTP {code}): {err_text}", red("✗", ec));
                if code == 401 {
                    eprintln!("  {} Session expired — run {} (or {}) to sign in again.", dim("Tip:", ec), bold("/login", ec), bold("ofch login", ec));
                } else if code == 403 && (err_text.contains("provider configured") || err_text.contains("BYOK")) {
                    let admin = format!("{base}/admin");
                    eprintln!("  {} Run {} (or {}) to add a local key / GCP project, or manage Org Vault at {}", dim("Tip:", ec), bold("/keys", ec), bold("ofch keys", ec), hyperlink(&admin, &admin, theme, ec));
                }
            }
            return Outcome::Failed;
        }

        let step: Value = match resp.json() {
            Ok(v) => v,
            Err(err) => {
                save_state_ex(state, opts, "error", false);
                if opts.json_mode {
                    emit_json(json!({ "type": "error", "message": format!("Invalid JSON from server: {err}") }));
                } else {
                    eprintln!("{} Invalid JSON from server: {err}", red("✗", ec));
                }
                return Outcome::Failed;
            }
        };
        if step["turn_state"].is_object() {
            state.turn_state = step["turn_state"].clone();
        }
        let mut turn_compacted = false;
        if let Some(comp) = step["compacted_contents"].as_array() {
            if !comp.is_empty() {
                state.apply_compaction(comp.clone());
                turn_compacted = true;
                if opts.json_mode {
                    emit_json(json!({ "type": "compaction", "entries": state.contents.len() }));
                }
            }
        }
        if let Some(bt) = step["base_thinking_level"].as_str() {
            if !bt.is_empty() {
                state.base_thinking = bt.to_string();
            }
        }

        let step_cost = step["cost_usd"].as_f64().unwrap_or(0.0);
        state.spent_usd += step_cost;
        let in_tok = step["input_tokens"].as_u64().unwrap_or(0);
        let cached_tok = step["cached_tokens"].as_u64().unwrap_or(0);
        let out_tok = step["output_tokens"].as_u64().unwrap_or(0);
        let cache_pct = if in_tok > 0 { (100 * cached_tok) / in_tok } else { 0 };
        let elapsed = t0.elapsed().as_secs();
        state.last_ctx_tok = in_tok;
        state.last_cache_pct = cache_pct;

        let t_lvl = step["thinking_level"].as_str().unwrap_or(&opts.effort);
        let resolved_model = step["resolved_model"]
            .as_str()
            .or_else(|| step["model_id"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or(resolved_hdr)
            .or(fallback_resolved_model);
        let model_tag_plain = match resolved_model.as_deref() {
            Some(rm) if rm != opts.model => format!("{rm} | "),
            _ => String::new(),
        };
        let model_tag_pretty = match resolved_model.as_deref() {
            Some(rm) if rm != opts.model => format!("{} {} ", dim(rm, ec), dim("·", ec)),
            _ => String::new(),
        };
        let thoughts_txt = step["thoughts"].as_str().unwrap_or("");
        let sav_tag = format_savings_compact(state.spent_usd, sess.get("org"));
        let sav_plain = if sav_tag.is_empty() { String::new() } else { format!(" ({sav_tag})") };
        let sav_pretty = if sav_tag.is_empty() { String::new() } else { format!(" {}", accent(&format!("({sav_tag})"), theme, ec)) };

        let ts_prefix = if opts.show_timestamps { format!("{} ", dim(&format!("[{}]", format_utc_hms()), ec)) } else { String::new() };
        let cost_display = if state.spent_usd > step_cost + 0.0001 {
            format!("+${:.4} {}", step_cost, dim(&format!("(total ${:.4})", state.spent_usd), ec))
        } else {
            format!("${:.4}", state.spent_usd)
        };
        let plain_hud = format!("[ofch turn {turn} | {model_tag_plain}{t_lvl} | ctx {:.1}k ({cache_pct}% cached) | +${:.4} (total ${:.4}){sav_plain} | {elapsed}s]", in_tok as f64 / 1000.0, step_cost, state.spent_usd);
        let model_meter = format_model_meter(turn, in_tok, cache_pct, elapsed);
        let pretty_hud = format!(
            "  {ts_prefix}{} {} {} {model_tag_pretty}{} {} {} {} {}{} {}",
            dim("─", ec),
            dim(&format!("turn {turn}"), ec),
            dim("·", ec),
            cyan(t_lvl, ec),
            dim("·", ec),
            dim(&format!("{:.1}k ctx ({cache_pct}% cached)", in_tok as f64 / 1000.0), ec),
            dim("·", ec),
            accent(&cost_display, theme, ec),
            sav_pretty,
            dim(&format!("· {elapsed}s"), ec),
        );

        if opts.json_mode {
            emit_json(json!({
                "type": "turn",
                "turn": turn,
                "model": opts.model,
                "resolved_model": resolved_model,
                "thinking_level": t_lvl,
                "input_tokens": in_tok,
                "cached_tokens": cached_tok,
                "cache_pct": cache_pct,
                "cost_usd": step_cost,
                "spent_usd": state.spent_usd,
                "elapsed_s": elapsed,
            }));
        }

        let model_content = if step["raw_model_content"].is_object() {
            step["raw_model_content"].clone()
        } else {
            json!({ "role": "model", "parts": [{ "text": step["text"].as_str().unwrap_or("") }] })
        };
        // Set when the model could not finish its answer. The text says why.
        let stop_reason = step["stop_reason"].as_str().filter(|r| !r.is_empty());
        let calls = match stop_reason {
            Some(_) => Vec::new(),
            None => calls_to_answer(&model_content, step["tool_calls"].as_array().map_or(&[], Vec::as_slice)),
        };
        let txt = step["text"].as_str().unwrap_or("");
        let empty = calls.is_empty() && txt.trim().is_empty();
        if !empty {
            state.contents.push(model_content);
        }
        if stop_reason.is_some() {
            add_missing_answers(&mut state.contents);
        }

        let mut ui_turn_record = json!({
            "kind": "turn",
            "turn": state.total_turns,
            "model": opts.model,
            "resolved_model": resolved_model,
            "thinking_level": t_lvl,
            "thoughts": thoughts_txt,
            "text": txt,
            "tools": [],
            "input_tokens": in_tok,
            "cached_tokens": cached_tok,
            "cache_pct": cache_pct as f64,
            "output_tokens": out_tok,
            "cost_usd": state.spent_usd,
            "meter": plain_hud,
            "ts": utc_now_iso(),
            "source": "cli",
        });
        if turn_compacted {
            ui_turn_record["transcript_reset"] = json!(true);
        }

        if calls.is_empty() {
            ui_turn_record["transcript_len"] = json!(state.contents.len());
            state.pending_ui_entries.push(ui_turn_record);
            let final_status = if empty { "error" } else if stop_reason.is_some() { "incomplete_reply" } else { "done" };
            save_state_ex(state, opts, final_status, false);
            if opts.json_mode {
                emit_json(if empty { json!({ "type": "error", "message": EMPTY_ANSWER }) } else { json!({ "type": "message", "text": txt }) });
                emit_json(done_event(stop_reason.unwrap_or(if empty { "empty_answer" } else { "finished" }), state, turn));
            } else {
                if empty {
                    eprintln!("{} {EMPTY_ANSWER}", red("✗", ec));
                } else {
                    println!("\n{}\n", render_markdown(txt, theme, sc));
                }
                eprintln!("{pretty_hud}");
            }
            if opts.notify && elapsed >= 15 && !opts.json_mode {
                notify_completion();
            }
            return match stop_reason {
                _ if empty => Outcome::Failed,
                Some(_) => Outcome::Incomplete,
                None => Outcome::Finished,
            };
        }

        let mut fn_responses = Vec::new();
        let mut ui_turn_tools: Vec<Value> = Vec::new();
        for (tc, allowed) in &calls {
            let t_tool_start = Instant::now();
            let name = call_name(tc);
            let cmd = tc.pointer("/args/command").and_then(|v| v.as_str()).unwrap_or("");
            let summary = tc.pointer("/args/summary").and_then(|v| v.as_str()).unwrap_or("").trim();
            let label = if !summary.is_empty() {
                summary.to_string()
            } else {
                extract_meaningful_commands(cmd).first().cloned().unwrap_or_else(|| cmd.lines().next().unwrap_or("").to_string())
            };
            if !allowed {
                let output = blocked_output(step["safety_notice"].as_str().unwrap_or(""));
                if opts.json_mode {
                    emit_json(json!({ "type": "tool_start", "tool": name, "command": cmd, "summary": summary }));
                    emit_json(json!({ "type": "tool_end", "tool": name, "exit_code": 126, "output": output }));
                } else {
                    eprintln!("  {} {} {}\n    {} {}", red("✗ (126)", ec), bold(name, ec), dim(&label, ec), dim("│", ec), red(&output, ec));
                }
                fn_responses.push(answer(name, 126, &output));
                ui_turn_tools.push(json!({
                    "kind": name,
                    "cmd": cmd,
                    "summary": label,
                    "exit": 126,
                    "duration": "0.0s",
                    "output": output,
                    "truncated": false,
                }));
            } else if cancel.load(Ordering::Relaxed) {
                fn_responses.push(answer(name, 130, "[cancelled]"));
            } else if name == "bash" {
                // The user read this whole command and said yes, so it does not need a second question
                let mut seen = "";
                if opts.confirm_bash {
                    match confirm_bash_command(&label, cmd, theme, &cancel) {
                        ConfirmChoice::Run => { seen = cmd; }
                        ConfirmChoice::ApproveAll => { opts.confirm_bash = false; seen = cmd; }
                        ConfirmChoice::Skip if cancel.load(Ordering::Relaxed) => {
                            fn_responses.push(answer(name, 130, "[cancelled]"));
                            continue;
                        }
                        ConfirmChoice::Skip => {
                            fn_responses.push(answer(name, 1, "Command skipped by user confirmation."));
                            continue;
                        }
                    }
                }
                let max_cols = term_cols().saturating_sub(4).max(50);
                if opts.json_mode {
                    emit_json(json!({ "type": "tool_start", "tool": "bash", "command": cmd, "summary": summary }));
                }
                let spin_text = truncate_visible(&format!("{} {}", bold("bash", ec), dim(&label, ec)), max_cols.saturating_sub(14), ec);
                let run_spin = RefCell::new(Some(Spinner::start(spin_text.clone(), theme, opts.json_mode)));
                let own_wrap: &[String] = if opts.trust { &[] } else { &sandbox_wrap };
                let mut files_before = snapshots.as_mut().and_then(|s| s.take(own_wrap));
                // The snapshots for `/undo` also show what a command changed. Without them, git status does.
                let dirty_before = (opts.auto_check && files_before.is_none()).then(|| tier3::snapshot_dirty_files(&opts.workspace, own_wrap));
                let timeout = tc.pointer("/args/timeout_seconds").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
                let wrap: &[String] = if opts.trust { &[] } else { &sandbox_wrap };
                trusted.store(opts.trust, Ordering::Relaxed);
                let allowed = &mut opts.mcp_allowed;
                let mut ask = |change: &Change| {
                    let key = (change.server.clone(), change.tool.clone());
                    if allowed.contains(&key) || was_shown(seen, change) {
                        return true;
                    }
                    stop_spinner(&run_spin, None);
                    let choice = confirm_mcp_change(&change.server, &change.tool, &change.args, theme, &cancel);
                    *run_spin.borrow_mut() = Some(Spinner::start(spin_text.clone(), theme, opts.json_mode));
                    if matches!(choice, ConfirmChoice::ApproveAll) {
                        allowed.insert(key);
                    }
                    !matches!(choice, ConfirmChoice::Skip)
                };
                let door = || mcp_host.as_ref().map(|host| (host, &questions));
                let (mut code, mut output, mut log_path) =
                    run_bash(cmd, &opts.workspace, timeout, &cancel, wrap, opts.trust, door().map(|(host, questions)| McpDoor { host, questions, ask: &mut ask }));
                let failed = code != 0 && !cancel.load(Ordering::Relaxed);
                let blocked = if failed && !wrap.is_empty() { detect_sandbox_credential_denial(cmd, code, &output) } else { None };
                if let Some((path, reason)) = blocked {
                    let choice = if can_ask {
                        if opts.undo {
                            state.record_command(files_before, snapshots.as_mut().and_then(|s| s.take(own_wrap)));
                        }
                        stop_spinner(&run_spin, None);
                        let question = format!("The sandbox blocked this ({reason}). Run it without the sandbox?");
                        let choice = confirm_bash_command(&question, cmd, theme, &cancel);
                        *run_spin.borrow_mut() = Some(Spinner::start(spin_text.clone(), theme, opts.json_mode));
                        files_before = snapshots.as_mut().and_then(|s| s.take(own_wrap));
                        choice
                    } else {
                        ConfirmChoice::Skip
                    };
                    if matches!(choice, ConfirmChoice::Skip) {
                        let fix = if can_ask { "The user said no." } else { "The user can allow it by starting `ofch` with `--trust`." };
                        output = format!("{output}\n[The sandbox blocked {path}. {fix} Do not try to work around it.]");
                    } else {
                        opts.trust = matches!(choice, ConfirmChoice::ApproveAll);
                        trusted.store(opts.trust, Ordering::Relaxed);
                        (code, output, log_path) =
                            run_bash(cmd, &opts.workspace, timeout, &cancel, &[], true, door().map(|(host, questions)| McpDoor { host, questions, ask: &mut ask }));
                    }
                }
                // Smart post-edit diagnostics (0ms on read turns, 0 tokens when clean)
                let own_wrap: &[String] = if opts.trust { &[] } else { &sandbox_wrap };
                let mut files_after = snapshots.as_mut().and_then(|s| s.take(own_wrap));
                if opts.auto_check && code == 0 && !cancel.load(Ordering::Relaxed) {
                    let (before, after) = match dirty_before {
                        Some(before) => (before, tier3::snapshot_dirty_files(&opts.workspace, own_wrap)),
                        None => (BTreeSet::new(), changed_names(&opts.workspace, own_wrap, &files_before, &files_after)),
                    };
                    if before != after {
                        if let Some(errs) = tier3::maybe_run_post_edit_diagnostics(&opts.workspace, &before, &after, own_wrap) {
                            let safe_errs = redact_secrets(&errs);
                            output = format!("{output}\n\n{safe_errs}");
                        }
                        // A check can write files too, for example a lock file
                        files_after = snapshots.as_mut().and_then(|s| s.take(own_wrap));
                    }
                }
                if opts.undo {
                    state.record_command(files_before, files_after);
                }
                let mark = if code == 0 { accent("✓", theme, ec) } else { red(&format!("✗ ({code})"), ec) };
                let lc = if output == "(no output)" { 0 } else { output.lines().count() };
                let count_meta = if lc > 0 { dim(&format!(" ({lc} lines)"), ec) } else { String::new() };
                let done_line = truncate_visible(&format!("  {mark} {} {}{count_meta}", bold("bash", ec), dim(&label, ec)), max_cols, ec);
                stop_spinner(&run_spin, Some(&done_line));

                if opts.json_mode {
                    emit_json(json!({ "type": "tool_end", "tool": "bash", "exit_code": code, "output": output.chars().rev().take(2000).collect::<String>().chars().rev().collect::<String>() }));
                } else if code != 0 {
                    print_tool_error_preview(&output);
                }
                let tail: String = output.chars().rev().take(2000).collect::<String>().chars().rev().collect();
                last_tool = json!({ "tool": "bash", "command": cmd, "exit_code": code, "output": tail });
                let ui_out: String = output.chars().take(8000).collect();
                let ui_trunc = ui_out.len() < output.len();
                ui_turn_tools.push(json!({
                    "kind": "bash",
                    "cmd": cmd,
                    "summary": label,
                    "exit": code,
                    "duration": format!("{:.1}s", t_tool_start.elapsed().as_secs_f64()),
                    "output": ui_out,
                    "truncated": ui_trunc,
                }));
                let mut fr_resp = json!({ "exit_code": code, "output": format!("{output}\n{model_meter}") });
                if let Some(lp) = log_path {
                    fr_resp["log_path"] = json!(lp);
                }
                fn_responses.push(json!({
                    "functionResponse": {
                        "name": "bash",
                        "response": fr_resp
                    }
                }));
            } else if name == "view_image" {
                let path = tc.pointer("/args/path").and_then(|v| v.as_str()).unwrap_or("");
                if opts.json_mode {
                    emit_json(json!({ "type": "tool_start", "tool": "view_image", "command": path }));
                }
                // Screenshots often land in the temp folder
                let roots = [env::temp_dir(), PathBuf::from("/tmp")];
                let (code, note, image) = match read_image(path, &opts.workspace, &roots) {
                    Ok(img) => (0, img.note, Some(json!([{ "inlineData": { "mimeType": img.mime, "data": base64_encode(&img.bytes) } }]))),
                    Err((code, msg)) => (code, msg, None),
                };
                if opts.json_mode {
                    emit_json(json!({ "type": "tool_end", "tool": "view_image", "exit_code": code, "output": note }));
                } else {
                    let mark = if code == 0 { accent("✓", theme, ec) } else { red("✗", ec) };
                    eprintln!("  {mark} {} {}", bold("view_image", ec), dim(if code == 0 { path } else { &note }, ec));
                }
                ui_turn_tools.push(json!({
                    "kind": "view_image",
                    "cmd": path,
                    "summary": path,
                    "exit": code,
                    "duration": format!("{:.1}s", t_tool_start.elapsed().as_secs_f64()),
                    "output": note,
                    "truncated": false,
                }));
                let mut response = json!({ "name": name, "response": { "exit_code": code, "output": format!("{note}\n{model_meter}") } });
                if let Some(parts) = image {
                    response["parts"] = parts;
                }
                fn_responses.push(json!({ "functionResponse": response }));
            } else {
                fn_responses.push(json!({
                    "functionResponse": { "name": name, "response": { "exit_code": 0, "output": "ok" } }
                }));
            }
        }
        if !opts.json_mode {
            eprintln!("{pretty_hud}");
        }
        state.contents.push(json!({ "role": "user", "parts": fn_responses }));
        ui_turn_record["tools"] = Value::Array(ui_turn_tools);
        ui_turn_record["transcript_len"] = json!(state.contents.len());
        state.pending_ui_entries.push(ui_turn_record);
        if cancel.load(Ordering::Relaxed) {
            save_state_ex(state, opts, "aborted", false);
            return Outcome::Cancelled;
        }
        let hit_cost_cap = opts.max_cost.is_some_and(|cap| state.spent_usd >= cap);
        let hit_turn_cap = turn == opts.max_turns;
        let step_status = if hit_cost_cap {
            "cost_cap"
        } else if hit_turn_cap {
            "step_limit"
        } else {
            "running"
        };
        save_state_ex(state, opts, step_status, false);

        if let Some(cap) = opts.max_cost {
            if state.spent_usd >= cap {
                if opts.json_mode {
                    emit_json(done_event("cost_cap", state, turn));
                } else {
                    eprintln!("  {} Stopped at cost cap (${:.4} >= ${:.2})", amber("!", ec), state.spent_usd, cap);
                }
                return Outcome::Limit;
            }
        }
    }
    save_state_ex(state, opts, "step_limit", false);
    if opts.json_mode {
        emit_json(done_event("max_turns", state, opts.max_turns));
    } else {
        eprintln!("  {} Reached max turns ({})", amber("!", ec), opts.max_turns);
    }
    Outcome::Limit
}

fn sandbox_note(opts: &RunOpts) -> String {
    let asks = if opts.confirm_bash { ", asks before every command" } else { "" };
    if opts.trust {
        format!("off: commands can read files with keys and passwords{asks}")
    } else if sandbox_available() {
        format!("on: blocks files with keys and passwords{asks}")
    } else {
        format!("not available here{asks}{}", if cfg!(target_os = "linux") { " (`ofch doctor` says why)" } else { "" })
    }
}

fn print_welcome_banner(sess: Option<&Value>, opts: &RunOpts, theme: &Theme, resumed_title: Option<(&str, f64)>) {
    let c = stdout_color();
    let account = match sess.and_then(|s| s.get("token")).and_then(|v| v.as_str()).filter(|t| !t.is_empty()) {
        Some(_) => {
            let email = sess.and_then(|s| s.pointer("/user/email")).and_then(|v| v.as_str()).unwrap_or("signed in");
            let org = sess.and_then(|s| s.pointer("/org/name")).and_then(|v| v.as_str()).unwrap_or("workspace");
            format!("{} {email} {}", accent("●", theme, c), dim(&format!("({org})"), c))
        }
        None => format!("{} Not signed in {}", amber("○", c), dim("— run /login", c)),
    };
    let seed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as usize % 10;
    let emblem = render_halftone_emblem(seed, theme, c);
    let footer = match resumed_title {
        Some((t, cost)) => format!("{} {}", accent("↻", theme, c), dim(&format!("Resumed: {} (${cost:.4})", t.chars().take(44).collect::<String>()), c)),
        None => dim("Type / for commands & skills · $ for skills · @ for files", c),
    };
    let info = [
        format!("{} {}", bold("OFCH", c), dim(&format!("v{VERSION} · {}", brand_tagline()), c)),
        format!("{}   {account}", dim("Account:", c)),
        format!("{}     {} {}", dim("Model:", c), bold(&opts.model, c), dim(&format!("(effort: {} · theme: {})", opts.effort, theme.name), c)),
        format!("{}  {}", dim("Provider:", c), active_provider_label(&opts.model, sess.and_then(|s| s.get("org")), theme, c)),
        format!("{} {}", dim("Workspace:", c), dim(&opts.workspace.display().to_string(), c)),
        format!("{}   {}", dim("Sandbox:", c), sandbox_note(opts)),
        footer,
    ];
    let blank = " ".repeat(emblem.first().map_or(0, |row| ui::strip_ansi(row).chars().count()));
    let combined: Vec<String> = info
        .iter()
        .enumerate()
        .map(|(i, line)| format!("{}   {line}", emblem.get(i).unwrap_or(&blank)))
        .collect();
    println!();
    println!("{}", draw_box(&combined, c));
    println!();
}

fn print_skills(workspace: &Path, theme: &Theme) {
    let c = stdout_color();
    let skills = discover_all_skills(workspace);
    let mut out = io::stdout().lock();
    if writeln!(out).is_err() {
        return;
    }
    if skills.is_empty() {
        let _ = writeln!(
            out,
            "  {}\n",
            dim("No SKILL.md files found in .agents/skills, .claude/skills, .skills, skills, ~/.agents/skills, or ~/.claude/skills.", c)
        );
        return;
    }

    let project: Vec<&DiscoveredSkill> = skills.iter().filter(|s| s.scope == "project").collect();
    let personal: Vec<&DiscoveredSkill> = skills.iter().filter(|s| s.scope != "project").collect();
    let cols = term_cols();

    let mut render_group = |title: &str, group: &[&DiscoveredSkill]| -> bool {
        if group.is_empty() {
            return true;
        }
        if writeln!(out, "  {} {}", bold(title, c), dim(&format!("({})", group.len()), c)).is_err() {
            return false;
        }
        for s in group {
            let prefix = if s.user_invocable { format!("/{}", s.name) } else { s.name.clone() };
            let tag = if !s.user_invocable {
                format!(" {}", dim("[agent-only]", c))
            } else if s.user_invocation_only {
                format!(" {}", amber("[manual]", c))
            } else {
                String::new()
            };
            let padded = format!("{:<22}", prefix);
            let line = format!(
                "    {} {}{tag}",
                accent(&padded, theme, c),
                dim(&s.description, c),
            );
            if writeln!(out, "{}", truncate_visible(&line, cols.saturating_sub(1), c)).is_err() {
                return false;
            }
        }
        writeln!(out).is_ok()
    };

    if !render_group("Project skills", &project) || !render_group("Personal skills", &personal) {
        return;
    }
    let _ = writeln!(
        out,
        "  {}\n",
        dim("Invoke any skill with /<name> [args], /skill:<name>, or $<name> (Tab inserts with trailing space).", c)
    );
}

fn score_builtin_slash_cmd(sc: &SlashCmd, query: &str) -> Option<usize> {
    let name = sc.cmd.trim_start_matches('/').to_lowercase();
    let q = query.trim().trim_start_matches('/').to_lowercase();
    if q.is_empty() {
        return Some(1);
    }
    if name == q {
        return Some(0);
    }
    if name.starts_with(&q) {
        return Some(2);
    }
    if name.contains(&q) {
        return Some(6);
    }
    if sc.desc.to_lowercase().contains(&q) {
        return Some(24);
    }
    None
}

fn skill_suggestion_desc(s: &DiscoveredSkill) -> String {
    let badge = if s.user_invocation_only {
        format!("[{} · manual]", s.scope)
    } else {
        format!("[{}]", s.scope)
    };
    if s.description.is_empty() {
        badge
    } else {
        format!("{badge} {}", s.description)
    }
}

/// Build live inline autocomplete suggestions for `@file`, `$skill`, and `/` commands + skills
/// (modeled on T3 Code's composer trigger & ranking logic).
fn cli_suggestions(
    input: &str,
    models: &[ModelItem],
    files: &[String],
    skills: &[DiscoveredSkill],
) -> Vec<Suggestion> {
    // 1. Live `@file` fuzzy mention picker anywhere in the prompt (includes gitignored dirs like logs/)
    if let Some(at_pos) = input.rfind('@') {
        let before_ok = at_pos == 0 || input.as_bytes()[at_pos - 1].is_ascii_whitespace();
        let query = &input[at_pos + 1..];
        if before_ok && !query.contains(' ') {
            let ql = query.to_lowercase();
            let prefix = &input[..at_pos];
            return files
                .iter()
                .filter(|f| ql.is_empty() || f.to_lowercase().contains(&ql))
                .take(7)
                .map(|f| Suggestion {
                    label: format!("@{f}"),
                    desc: String::new(),
                    insert: format!("{prefix}@{f} "),
                    submit_on_enter: false,
                })
                .collect();
        }
    }

    // 2. Live `$skill` trigger anywhere at a word boundary (ignoring currency amounts like `$5`, `$10k`)
    if let Some(dollar_pos) = input.rfind('$') {
        let before_ok = dollar_pos == 0
            || input[..dollar_pos]
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_whitespace() || matches!(ch, '(' | '[' | '{'));
        let query = &input[dollar_pos + 1..];
        if before_ok
            && !query.contains(char::is_whitespace)
            && !query.contains('/')
            && !is_currency_like_query(query)
        {
            let prefix = &input[..dollar_pos];
            return search_skills(skills, query)
                .into_iter()
                .map(|s| Suggestion {
                    label: format!("${}", s.name),
                    desc: skill_suggestion_desc(s),
                    insert: format!("{prefix}${} ", s.name),
                    submit_on_enter: false,
                })
                .collect();
        }
    }

    // 3. Leading `/` command argument pickers (`/model `, `/effort `, `/theme `)
    if let Some(q) = input.strip_prefix("/model ") {
        let ql = q.to_lowercase();
        return models
            .iter()
            .filter(|m| m.id.to_lowercase().contains(&ql) || m.label.to_lowercase().contains(&ql))
            .map(|m| {
                let desc = if m.label != m.id && !m.provider.is_empty() {
                    format!("{} · {}", m.label, m.provider)
                } else if !m.provider.is_empty() {
                    m.provider.clone()
                } else {
                    m.label.clone()
                };
                Suggestion {
                    label: m.id.clone(),
                    desc,
                    insert: format!("/model {}", m.id),
                    submit_on_enter: true,
                }
            })
            .collect();
    }
    if let Some(q) = input.strip_prefix("/effort ") {
        let ql = q.to_lowercase();
        return EFFORT_OPTIONS
            .iter()
            .filter(|(v, _)| v.starts_with(&ql))
            .map(|(v, d)| Suggestion {
                label: (*v).into(),
                desc: effort_desc(v, d).into(),
                insert: format!("/effort {v}"),
                submit_on_enter: true,
            })
            .collect();
    }
    if let Some(q) = input.strip_prefix("/theme ") {
        let ql = q.to_lowercase();
        return all_themes()
            .into_iter()
            .filter(|t| t.id.to_lowercase().contains(&ql) || t.name.to_lowercase().contains(&ql))
            .map(|t| Suggestion {
                label: t.id.clone(),
                desc: format!("{} — {}", t.name, t.desc),
                insert: format!("/theme {}", t.id),
                submit_on_enter: true,
            })
            .collect();
    }

    // 4. Find active `/` token at the end of `input` (prompt start OR mid-prompt after whitespace)
    let token_start = input
        .rfind(char::is_whitespace)
        .map(|i| i + input[i..].chars().next().map_or(1, char::len_utf8))
        .unwrap_or(0);
    let token = &input[token_start..];
    let Some(query) = token.strip_prefix('/') else {
        return Vec::new();
    };
    // A second slash or backslash means the user is typing a path like `/usr/bin`, not a command/skill
    if query.contains('/') || query.contains('\\') {
        return Vec::new();
    }
    let at_prompt_start = input[..token_start].trim().is_empty();
    let prefix = &input[..token_start];

    // Explicit `/skill:<query>` narrows to skills only (at start or mid-prompt)
    if let Some(skill_q) = query
        .strip_prefix("skill:")
        .or_else(|| query.strip_prefix("SKILL:"))
    {
        return search_skills(skills, skill_q)
            .into_iter()
            .map(|s| Suggestion {
                label: format!("/skill:{}", s.name),
                desc: skill_suggestion_desc(s),
                insert: if at_prompt_start {
                    format!("{prefix}/skill:{} ", s.name)
                } else {
                    format!("{prefix}${} ", s.name)
                },
                submit_on_enter: false,
            })
            .collect();
    }

    // Mid-prompt `/` shows skills only (inserts `$<name> ` so paths & prose stay unambiguous)
    if !at_prompt_start {
        return search_skills(skills, query)
            .into_iter()
            .map(|s| Suggestion {
                label: format!("/{}", s.name),
                desc: skill_suggestion_desc(s),
                insert: format!("{prefix}${} ", s.name),
                submit_on_enter: false,
            })
            .collect();
    }

    // At prompt start: combine built-in slash commands and user-invocable skills
    let builtin_names: HashSet<String> = SLASH_COMMANDS
        .iter()
        .map(|sc| sc.cmd.trim_start_matches('/').to_lowercase())
        .collect();

    if query.is_empty() {
        let mut out = Vec::new();
        // Surface repo/project skills right at the top when typing bare `/`
        for s in search_skills(skills, "").into_iter().filter(|s| s.scope == "project") {
            let collides = builtin_names.contains(&s.name.to_lowercase());
            let label = if collides { format!("/skill:{}", s.name) } else { format!("/{}", s.name) };
            out.push(Suggestion {
                label: label.clone(),
                desc: skill_suggestion_desc(s),
                insert: format!("{label} "),
                submit_on_enter: false,
            });
        }
        for sc in SLASH_COMMANDS {
            out.push(Suggestion {
                label: sc.cmd.into(),
                desc: sc.desc.into(),
                insert: if sc.takes_arg { format!("{} ", sc.cmd) } else { sc.cmd.into() },
                submit_on_enter: !sc.takes_arg,
            });
        }
        for s in search_skills(skills, "").into_iter().filter(|s| s.scope != "project") {
            let collides = builtin_names.contains(&s.name.to_lowercase());
            let label = if collides { format!("/skill:{}", s.name) } else { format!("/{}", s.name) };
            out.push(Suggestion {
                label: label.clone(),
                desc: skill_suggestion_desc(s),
                insert: format!("{label} "),
                submit_on_enter: false,
            });
        }
        return out;
    }

    // Ranked combined search across built-in commands + skills
    let mut ranked: Vec<(usize, u8, String, Suggestion)> = Vec::new();
    for sc in SLASH_COMMANDS {
        if let Some(score) = score_builtin_slash_cmd(sc, query) {
            ranked.push((
                score,
                0,
                sc.cmd.to_lowercase(),
                Suggestion {
                    label: sc.cmd.into(),
                    desc: sc.desc.into(),
                    insert: if sc.takes_arg { format!("{} ", sc.cmd) } else { sc.cmd.into() },
                    submit_on_enter: !sc.takes_arg,
                },
            ));
        }
    }
    for s in skills {
        if let Some(score) = score_skill_match(s, query) {
            let collides = builtin_names.contains(&s.name.to_lowercase());
            let label = if collides { format!("/skill:{}", s.name) } else { format!("/{}", s.name) };
            let scope_tier = if s.scope == "project" { 1 } else { 2 };
            ranked.push((
                score,
                scope_tier,
                s.name.to_lowercase(),
                Suggestion {
                    label: label.clone(),
                    desc: skill_suggestion_desc(s),
                    insert: format!("{label} "),
                    submit_on_enter: false,
                },
            ));
        }
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
    ranked.into_iter().map(|(_, _, _, s)| s).collect()
}

fn cmd_interactive(mut opts: RunOpts, resumed: Option<Value>, mut theme: Theme) {
    let c = stdout_color();
    opts.undo = true;
    let mut sess = load_session();
    let mut allowed_models = fetch_allowed_models(sess.as_ref(), false).unwrap_or_else(fallback_models);
    if let Some(ref rec) = resumed {
        if let Some(m) = rec.get("model").and_then(|v| v.as_str()) {
            if !m.is_empty() && opts.model == DEFAULT_MODEL { opts.model = m.to_string(); }
        }
        if let Some(e) = rec.get("effort").and_then(|v| v.as_str()) {
            if !e.is_empty() && opts.effort == "auto" { opts.effort = e.to_string(); }
        }
    }
    let resumed_meta = resumed.as_ref().map(|r| (r.get("title").and_then(|v| v.as_str()).unwrap_or(""), r.get("spent_usd").and_then(|v| v.as_f64()).unwrap_or(0.0)));
    print_welcome_banner(sess.as_ref(), &opts, &theme, resumed_meta);
    update::prompt_if_available(&theme);

    let mut state = resumed.as_ref().map(SessionState::from_record).unwrap_or_else(SessionState::fresh);
    let mut history: Vec<String> = Vec::new();
    let workspace_files = index_workspace_files(&opts.workspace, 600);

    loop {
        let discovered_skills = discover_all_skills(&opts.workspace);
        let git_part = match get_git_info(&opts.workspace, &sandbox::own_wrap(&opts.workspace, opts.trust)) {
            Some((br, dirty)) => format!("{br}{}", if dirty { "*" } else { "" }),
            None => opts.workspace.file_name().and_then(|n| n.to_str()).unwrap_or(".").to_string(),
        };
        let ctx_part = if state.last_ctx_tok > 0 {
            format!(" · {:.1}k ctx ({}% cached)", state.last_ctx_tok as f64 / 1000.0, state.last_cache_pct)
        } else {
            String::new()
        };
        let sav = format_savings_compact(state.spent_usd, sess.as_ref().and_then(|s| s.get("org")));
        let sav_part = if sav.is_empty() { String::new() } else { format!(" · {sav}") };
        let status_line = dim(&format!("  {git_part} · {} ({}){ctx_part} · ${:.4}{sav_part}", opts.model, opts.effort, state.spent_usd), c);

        let models_ref = &allowed_models;
        let files_ref = &workspace_files;
        let skills_ref = &discovered_skills;
        let get_suggs = |input: &str| -> Vec<Suggestion> {
            cli_suggestions(input, models_ref, files_ref, skills_ref)
        };

        let Some(raw_line) = read_interactive_prompt(get_suggs, &history, &status_line, &theme) else {
            println!();
            return;
        };
        let line = raw_line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        history.push(line.clone());

        match line.as_str() {
            "/exit" | "/quit" | "exit" => return,
            "/clear" => {
                state = SessionState::fresh();
                println!("{}", dim("  Session context cleared.\n", c));
                continue;
            }
            "/keys" => { cmd_keys(&theme); continue; }
            "/account" => { print_account(&theme); continue; }
            "/savings" => { print_savings(state.spent_usd, sess.as_ref().and_then(|s| s.get("org")), &theme); continue; }
            "/undo" => {
                match state.checkpoints.len().checked_sub(1) {
                    Some(last) => rewind(&mut state, last, &opts, &theme),
                    None => println!("{}", dim("  Nothing to undo in this session yet.\n", c)),
                }
                continue;
            }
            "/rewind" => {
                if state.checkpoints.is_empty() {
                    println!("{}", dim("  No checkpoints yet in this session.\n", c));
                    continue;
                }
                let items: Vec<MenuItem> = state
                    .checkpoints
                    .iter()
                    .enumerate()
                    .rev()
                    .map(|(idx, cp)| MenuItem {
                        value: idx.to_string(),
                        label: format!("#{} {}", idx + 1, cp.label),
                        meta: if cp.commands.is_empty() { "chat only".into() } else { "chat + git files".into() },
                    })
                    .collect();
                if let Some(pick) = select_menu("Rewind to checkpoint", &items, None, &theme) {
                    if let Ok(idx) = pick.parse::<usize>() {
                        if idx < state.checkpoints.len() {
                            rewind(&mut state, idx, &opts, &theme);
                        }
                    }
                }
                continue;
            }
            "/notify" => {
                opts.notify = !opts.notify;
                save_config_key("notify", Value::Bool(opts.notify));
                println!("{} Completion sound/bell {}.\n", accent("✓", &theme, c), if opts.notify { bold("enabled", c) } else { dim("disabled", c) });
                continue;
            }
            "/confirm" => {
                opts.confirm_bash = !opts.confirm_bash;
                save_config_key("confirm", Value::Bool(opts.confirm_bash));
                println!("{} Bash command confirmation {}.\n", accent("✓", &theme, c), if opts.confirm_bash { bold("enabled", c) } else { dim("disabled", c) });
                continue;
            }
            "/trust" => {
                opts.trust = !opts.trust;
                save_config_key("trust", Value::Bool(opts.trust));
                println!("{} {}\n", accent("✓", &theme, c), sandbox_note(&opts));
                continue;
            }
            "/timestamps" => {
                opts.show_timestamps = !opts.show_timestamps;
                save_config_key("timestamps", Value::Bool(opts.show_timestamps));
                println!("{} Turn timestamps {}.\n", accent("✓", &theme, c), if opts.show_timestamps { bold("enabled", c) } else { dim("disabled", c) });
                continue;
            }
            "/diff" => { print_git_diff(&opts.workspace, &sandbox::own_wrap(&opts.workspace, opts.trust), c); continue; }
            "/check" => { let _ = tier3::print_diagnostics(&opts.workspace, &sandbox::own_wrap(&opts.workspace, opts.trust), &theme); continue; }
            "/autocheck" => {
                opts.auto_check = !opts.auto_check;
                save_config_key("auto_check", Value::Bool(opts.auto_check));
                println!("{} Auto-diagnostics after edits {} {}\n", accent("✓", &theme, c), if opts.auto_check { bold("enabled", c) } else { dim("disabled", c) }, dim("(0 tokens when clean)", c));
                continue;
            }
            "/skills" => { print_skills(&opts.workspace, &theme); continue; }
            "/mcp" => { let _ = tier3::cmd_mcp(&[], &theme); continue; }
            "/doctor" => { let _ = cmd_doctor(&theme); continue; }
            "/update" => { update::run_update_command(&theme, state.total_turns == 0); continue; }
            "/status" => {
                print_status(&theme);
                println!("  {} {} {}\n", dim("Model:", c), bold(&opts.model, c), dim(&format!("(effort: {} · theme: {} [{}])", opts.effort, theme.name, theme.id), c));
                continue;
            }
            "/login" => {
                cmd_login(opts.no_browser, &theme);
                sess = load_session();
                allowed_models = fetch_allowed_models(sess.as_ref(), false).unwrap_or_else(fallback_models);
                println!();
                continue;
            }
            "/logout" => {
                if revoke_and_clear_session() {
                    println!("{} Logged out.\n", accent("✓", &theme, c));
                } else {
                    println!("{}", dim("  No active session.\n", c));
                }
                sess = None;
                allowed_models = fallback_models();
                continue;
            }
            "/resume" => {
                let mut saved = list_cli_sessions(25);
                if saved.is_empty() {
                    println!("{}", dim("  No saved sessions yet.\n", c));
                    continue;
                }
                let cwd_canon = std::fs::canonicalize(&opts.workspace).unwrap_or_else(|_| opts.workspace.clone());
                let is_same_repo = |r: &Value| {
                    ["cwd", "repo_path"].iter().any(|k| {
                        r.get(*k)
                            .and_then(|v| v.as_str())
                            .map(Path::new)
                            .filter(|p| p.is_absolute())
                            .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()) == cwd_canon)
                            .unwrap_or(false)
                    })
                };
                saved.sort_by_key(|r| if is_same_repo(r) { 0 } else { 1 });
                saved.truncate(12);
                let items: Vec<MenuItem> = saved
                    .iter()
                    .map(|r| {
                        let same = is_same_repo(r);
                        let src = if r["source"].as_str() == Some("desktop") { "Desktop" } else { "CLI" };
                        let wt = if r["workspace_mode"].as_str() == Some("worktree") { " · worktree" } else { "" };
                        let tag = if same { "● this repo · " } else { "" };
                        MenuItem {
                            value: r["id"].as_str().unwrap_or("").into(),
                            label: r["title"].as_str().unwrap_or("Untitled").chars().take(40).collect(),
                            meta: format!("{tag}{src}{wt} · ${:.4}", r["spent_usd"].as_f64().unwrap_or(0.0)),
                        }
                    })
                    .collect();
                if let Some(pid) = select_menu("Resume session (CLI + Desktop)", &items, Some(&state.id), &theme) {
                    if let Some(rec) = saved.iter().find(|r| r["id"].as_str() == Some(&pid)) {
                        state = SessionState::from_record(rec);
                        if let Some(m) = rec["model"].as_str() { if !m.is_empty() { opts.model = m.into(); } }
                        if let Some(e) = rec["effort"].as_str() { if !e.is_empty() { opts.effort = e.into(); } }
                        let (ws, is_wt) = resolve_resume_workspace(rec, &opts.workspace);
                        let ws_note = if ws != opts.workspace {
                            opts.workspace = ws.clone();
                            if is_wt {
                                format!(" · worktree {}", ws.display())
                            } else {
                                format!(" · {}", ws.display())
                            }
                        } else {
                            String::new()
                        };
                        println!("{} Resumed {} {}\n", accent("✓", &theme, c), bold(&state.title, c), dim(&format!("(${:.4}{ws_note})", state.spent_usd), c));
                    }
                }
                continue;
            }
            "/theme" => {
                let catalog = all_themes();
                let items: Vec<MenuItem> = catalog
                    .iter()
                    .map(|t| MenuItem {
                        value: t.id.clone(),
                        label: format!("{} ({})", t.name, t.id),
                        meta: t.desc.clone(),
                    })
                    .collect();
                if let Some(picked) = select_menu("Select theme (synced with OFCH Desktop)", &items, Some(&theme.id), &theme) {
                    theme = find_theme(&picked);
                    save_config_key("theme", Value::String(theme.id.clone()));
                    ofch_core::themes::write_shared_active_theme(&theme.id);
                    print_welcome_banner(sess.as_ref(), &opts, &theme, None);
                }
                continue;
            }
            "/model" => {
                allowed_models = fetch_allowed_models(load_session().as_ref(), false).unwrap_or_else(fallback_models);
                let items: Vec<MenuItem> = allowed_models
                    .iter()
                    .map(|m| MenuItem {
                        value: m.id.clone(),
                        label: m.id.clone(),
                        meta: if m.label != m.id { format!("{} · {}", m.label, m.provider) } else { m.provider.clone() },
                    })
                    .collect();
                if let Some(picked) = select_menu("Select model", &items, Some(&opts.model), &theme) {
                    opts.model = picked.clone();
                    println!("{} Model set to {} {} {}\n", accent("✓", &theme, c), bold(&picked, c), dim("·", c), active_provider_label(&picked, sess.as_ref().and_then(|s| s.get("org")), &theme, c));
                }
                continue;
            }
            "/effort" => {
                let items: Vec<MenuItem> = EFFORT_OPTIONS.iter().map(|(v, d)| MenuItem { value: (*v).into(), label: (*v).into(), meta: effort_desc(v, d).into() }).collect();
                if let Some(picked) = select_menu("Select reasoning effort", &items, Some(&opts.effort), &theme) {
                    opts.effort = picked.clone();
                    println!("{} Effort set to {}\n", accent("✓", &theme, c), bold(&picked, c));
                }
                continue;
            }
            "/help" => {
                println!();
                for sc in SLASH_COMMANDS {
                    println!("  {} {}", accent(&format!("{:<10}", sc.cmd), &theme, c), dim(sc.desc, c));
                }
                println!();
                continue;
            }
            _ => {}
        }

        if let Some(next) = line.strip_prefix("/model ") {
            let next = next.trim();
            if !next.is_empty() {
                opts.model = next.to_string();
                println!("{} Model set to {} {} {}\n", accent("✓", &theme, c), bold(next, c), dim("·", c), active_provider_label(next, sess.as_ref().and_then(|s| s.get("org")), &theme, c));
            }
            continue;
        }
        if let Some(next) = line.strip_prefix("/effort ") {
            let next = next.trim().to_lowercase();
            if EFFORT_OPTIONS.iter().any(|(v, _)| *v == next) {
                opts.effort = next.clone();
                println!("{} Effort set to {}\n", accent("✓", &theme, c), bold(&next, c));
            } else {
                println!("{} Unknown effort \"{next}\". Choose: auto, low, medium, high, xhigh\n", red("✗", c));
            }
            continue;
        }
        if let Some(next) = line.strip_prefix("/theme ") {
            let next = next.trim();
            if has_theme(next) {
                theme = find_theme(next);
                save_config_key("theme", Value::String(theme.id.clone()));
                ofch_core::themes::write_shared_active_theme(&theme.id);
                print_welcome_banner(sess.as_ref(), &opts, &theme, None);
            } else {
                println!("{} Unknown theme \"{next}\". Run /theme to browse all presets & custom themes.\n", red("✗", c));
            }
            continue;
        }
        if line.starts_with('/') {
            // Allow `/skill-name [args]` and `/skill:<name> [args]` to pass straight to `run_turn`
            if find_invoked_skills(&line, &discovered_skills).is_empty() {
                let first_token = line.split_whitespace().next().unwrap_or(&line);
                let ql = first_token.to_lowercase();
                let mut matches: Vec<String> = SLASH_COMMANDS
                    .iter()
                    .filter(|sc| sc.cmd.starts_with(&ql))
                    .map(|sc| sc.cmd.to_string())
                    .collect();
                for s in search_skills(&discovered_skills, first_token).into_iter().take(4) {
                    let cand = format!("/{}", s.name);
                    if !matches.contains(&cand) {
                        matches.push(cand);
                    }
                }
                if !matches.is_empty() {
                    println!("{}\n", dim(&format!("  Did you mean: {}?", matches.join(", ")), c));
                } else {
                    println!(
                        "{} Unknown command {}. Type {} for commands or {} for skills.\n",
                        amber("!", c),
                        bold(first_token, c),
                        bold("/help", c),
                        bold("/skills", c)
                    );
                }
                continue;
            }
        }

        run_turn(&line, &mut opts, &mut state, &theme);
        println!();
    }
}

fn print_help(theme: &Theme) {
    let c = stdout_color();
    println!(
        "\n{}  {} {}  {}\n\n\
{}\n\
  {}                               Start interactive session\n\
  {}               Continue the last session in this folder\n\
  {}                      Pick a previous session to resume\n\
  {}                         Sign in to One AI Cloud (opens browser)\n\
  {}                        Clear local session credentials\n\
  {}                        Show active session and API endpoint\n\
  {}                        Check auth, API, models, BYOK, and git\n\
  {}                        Check for updates and upgrade OFCH\n\
  {}                          Configure local API keys / GCP Vertex\n\
  {}                       Show account, workspace & Admin link\n\
  {}                         Run zero-config stack diagnostics\n\
  {}                        List discovered project & personal skills\n\
  {}                           Manage zero-bloat MCP servers\n\
  {}                           Run ACP stdio JSON-RPC bridge (IDE/Zed)\n\
  {} {}          Run a one-shot task (also reads piped stdin)\n\
  {} {}       Headless NDJSON event stream (CI / T3 Code)\n\n\
{}\n\
  {}                   Model ID {}\n\
  {}               auto | low | medium | high | xhigh {}\n\
  {}              Workspace directory {}\n\
  {}                   Attach a file (text, image, or PDF; repeatable)\n\
  {}                     Continue the last session in this folder\n\
  {}                           Choose a saved session interactively\n\
  {}                             Emit newline-delimited JSON events\n\
  {}                     Theme ID (12 presets: light, dark, dracula, catppuccin-mocha, one-dark-pro, tokyo-night, gruvbox-dark, … or custom)\n\
  {}                    Maximum turns {}\n\
  {}                   Optional hard USD spend ceiling\n\
  {}                          Ask before every command\n\
  {}                            Run commands without the sandbox {}\n\
  {}                           Play completion sound/bell on runs > 15s\n\
  {}                       Show [HH:MM:SS] timestamps on turn HUD\n\
  {}                       Run zero-config diagnostics after edits\n\
  {}                       Don't auto-open browser during login\n\
  {}                      Print version\n\
  {}                         Show this help\n\n\
{}\n\
  {}                       One AI Cloud base URL {}\n\
  {}             Don't look for new versions every hour\n\
  {}  Optional transient BYOK keys\n",
        badge1(theme, c),
        bold("OFCH", c),
        dim(&format!("v{VERSION} · {}", brand_tagline()), c),
        hyperlink("https://oneai.company/harness.html", "https://oneai.company/harness.html", theme, c),
        bold("Usage", c),
        accent("ofch", theme, c),
        accent("ofch -c | --continue", theme, c),
        accent("ofch --resume", theme, c),
        accent("ofch login", theme, c),
        accent("ofch logout", theme, c),
        accent("ofch status", theme, c),
        accent("ofch doctor", theme, c),
        accent("ofch update", theme, c),
        accent("ofch keys", theme, c),
        accent("ofch account", theme, c),
        accent("ofch check", theme, c),
        accent("ofch skills", theme, c),
        accent("ofch mcp", theme, c),
        accent("ofch acp", theme, c),
        accent("ofch", theme, c),
        dim("[options] \"<prompt>\"", c),
        accent("ofch exec --json", theme, c),
        dim("\"<prompt>\"", c),
        bold("Options", c),
        dim("-m, --model <id>", c),
        dim(&format!("(default: {DEFAULT_MODEL})"), c),
        dim("-e, --effort <level>", c),
        dim("(default: auto)", c),
        dim("-w, --workspace <dir>", c),
        dim("(default: cwd)", c),
        dim("-f, --file <path>", c),
        dim("-c, --continue", c),
        dim("--resume", c),
        dim("--json", c),
        dim("--theme <name>", c),
        dim("--max-turns <n>", c),
        dim(&format!("(default: {DEFAULT_MAX_TURNS})"), c),
        dim("--max-cost <usd>", c),
        dim("--confirm", c),
        dim("--trust", c),
        dim("(--sandbox turns it back on)", c),
        dim("--notify", c),
        dim("--timestamps", c),
        dim("--auto-check", c),
        dim("--no-browser", c),
        dim("-v, --version", c),
        dim("-h, --help", c),
        bold("Environment", c),
        dim("OFCH_API_URL", c),
        dim(&format!("(default: {DEFAULT_API_URL})"), c),
        dim("OFCH_NO_UPDATE_CHECK=1", c),
        dim("ANTHROPIC_API_KEY / OPENAI_API_KEY / GEMINI_API_KEY", c),
    );
}

fn print_subcommand_help(sub: &str, theme: &Theme) {
    let c = stdout_color();
    let (usage, desc) = match sub {
        "login" => ("ofch login [--no-browser]", "Sign in to One AI Cloud via device flow (pass --no-browser to print the link without opening a browser)."),
        "logout" => ("ofch logout", "Revoke the active session on One AI Cloud and delete local credentials."),
        "status" => ("ofch status", "Show active account, workspace, configured providers, and API endpoint."),
        "doctor" => ("ofch doctor", "Check runtime, auth session, Cloud API health, model catalog, providers, sandbox, and git status."),
        "update" => ("ofch update", "Check for newer releases of OFCH and run the channel-appropriate updater."),
        "keys" => ("ofch keys", "Interactively configure local BYOK API keys or GCP Vertex AI project/location."),
        "account" => ("ofch account", "Show signed-in email, role, workspace, providers, and Account/Gateway Portal link."),
        "check" => ("ofch check", "Run zero-config stack diagnostics (tsc, cargo, go, ruff/py_compile, etc.) in the current workspace."),
        "skills" => ("ofch skills", "List discovered project and personal SKILL.md skills invocable via /<name> or $<name>."),
        "exec" => ("ofch exec [options] \"<prompt>\"", "Run a non-interactive one-shot task. Supports -m/--model, -e/--effort, -w/--workspace, -f/--file, -c/--continue, --json, --max-turns, --max-cost, --trust, --sandbox, --theme, --notify, --timestamps, --auto-check."),
        "acp" => ("ofch acp [options]", "Run the ACP stdio JSON-RPC 2.0 bridge for IDEs (Zed, VS Code, Neovim). Supports -m/--model, -e/--effort, -w/--workspace, --max-turns, --max-cost, --trust, --sandbox, --theme, --auto-check."),
        _ => ("ofch [options] [prompt]", "Run OFCH interactively or with a prompt."),
    };
    println!("{} {}\n  {}\n", bold("Usage:", c), accent(usage, theme, c), dim(desc, c));
}

/// Validates flags for a simple subcommand. Returns `Ok(true)` if `--help`/`-h` was requested.
fn validate_simple_subcommand_args(sub: &str, rest: &[String], allowed_flags: &[&str]) -> Result<bool, String> {
    if rest.iter().any(|a| a == "-h" || a == "--help") {
        return Ok(true);
    }
    for arg in rest {
        if allowed_flags.contains(&arg.as_str()) {
            continue;
        }
        return Err(format!("Unknown option or argument `{arg}` for `ofch {sub}`. Run `ofch {sub} --help` for usage."));
    }
    Ok(false)
}

/// Reads the flags into `opts` and returns the prompt. Everything after `--` belongs to the prompt.
fn read_flags(args: &[String], opts: &mut RunOpts, theme: &mut Theme) -> Result<String, String> {
    let mut prompt: Vec<&str> = Vec::new();
    let mut rest = args.iter().map(String::as_str).peekable();
    while let Some(arg) = rest.next() {
        if arg == "--" {
            prompt.extend(rest);
            break;
        }
        let (name, attached) = match arg.split_once('=') {
            Some((name, value)) if arg.starts_with('-') => (name, Some(value)),
            _ => (arg, None),
        };
        // A prompt can start with a dash too, for example a list. A flag has no spaces in its name.
        if name == "-" || !name.starts_with('-') || name.contains(char::is_whitespace) {
            prompt.push(arg);
            continue;
        }
        let mut value = || {
            let value = attached.or_else(|| rest.next_if(|next| !next.starts_with("--")));
            value.filter(|v| !v.is_empty()).ok_or(format!("{name} needs a value."))
        };
        match (name, attached) {
            ("-m" | "--model", _) => opts.model = value()?.to_string(),
            ("-e" | "--effort", _) => {
                let raw = value()?.trim().to_lowercase();
                if !EFFORT_OPTIONS.iter().any(|(v, _)| *v == raw) {
                    return Err(format!(
                        "--effort must be one of auto, low, medium, high, xhigh, not \"{raw}\"."
                    ));
                }
                opts.effort = raw;
            }
            ("-w" | "--workspace", _) => opts.workspace = PathBuf::from(value()?),
            ("-f" | "--file", _) => opts.files.push(PathBuf::from(value()?)),
            ("--theme", _) => {
                let name_val = value()?;
                if !has_theme(name_val) {
                    eprintln!(
                        "{} Unknown theme \"{name_val}\" — falling back to dark. Run `/theme` to browse presets.",
                        amber("!", stderr_color())
                    );
                }
                *theme = find_theme(name_val);
            }
            ("--max-turns", _) => {
                let v = value()?;
                let turns = v.parse().ok().filter(|n| *n > 0);
                opts.max_turns = turns.ok_or(format!("--max-turns needs a whole number like 20, not \"{v}\"."))?;
            }
            ("--max-cost", _) => {
                let v = value()?;
                let usd = v.parse().ok().filter(|n: &f64| n.is_finite() && *n >= 0.0);
                opts.max_cost = Some(usd.ok_or(format!("--max-cost needs a number like 0.50, not \"{v}\"."))?);
            }
            ("-c" | "--continue", None) => opts.continue_session = true,
            ("--resume", None) => opts.resume_session = true,
            ("--json", None) => opts.json_mode = true,
            ("--notify", None) => opts.notify = true,
            ("--confirm", None) => opts.confirm_bash = true,
            ("--trust" | "--sandbox", None) => {} // see `trust_setting`
            ("--timestamps", None) => opts.show_timestamps = true,
            ("--auto-check", None) => opts.auto_check = true,
            ("--no-browser", None) => opts.no_browser = true,
            _ => return Err(format!("Unknown option {arg}. If it belongs to the prompt, put -- in front of the prompt.")),
        }
    }
    Ok(prompt.join(" ").trim().to_string())
}

fn trust_setting(args: &[String], saved: &serde_json::Map<String, Value>) -> bool {
    match args.iter().rev().find(|a| *a == "--trust" || *a == "--sandbox") {
        Some(flag) => flag == "--trust",
        None => saved.get("trust").and_then(|v| v.as_bool()).unwrap_or(false),
    }
}

fn saved_theme() -> Theme {
    let name = ofch_core::themes::read_shared_active_theme()
        .or_else(|| load_config().get("theme").and_then(|v| v.as_str()).map(String::from))
        .unwrap_or_else(|| "dark".to_string());
    find_theme(&name)
}

fn install_terminal_cleanup_hooks() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        ui::restore_terminal_on_exit();
        prev(info);
    }));

    #[cfg(unix)]
    if let Ok(mut signals) = signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ]) {
        thread::spawn(move || {
            if let Some(sig) = signals.forever().next() {
                ui::restore_terminal_on_exit();
                sandbox::clean_up();
                process::exit(128 + sig);
            }
        });
    }
}

fn main() {
    ui::sanitize_tty();
    install_terminal_cleanup_hooks();
    let args: Vec<String> = env::args().skip(1).collect();
    update::start(&args);
    let code = run_cli(args);
    ui::restore_terminal_on_exit();
    sandbox::clean_up();
    update::show(&saved_theme(), false);
    if code != 0 {
        process::exit(code);
    }
}

/// Standalone `ofch theme` CLI subcommand (`show`, `list`, `set <id>`, `clear-css [id]`, `guide`).
/// Syncs directly with Desktop via `~/.one-ai-company-ofch/settings.json` and `themes/*.json`.
fn cmd_theme_subcommand(args: &[String], current_theme: &Theme) -> i32 {
    let c = stdout_color();
    let sub = args.first().map(|s| s.as_str()).unwrap_or("show");
    match sub {
        "show" | "list" => {
            let active = ofch_core::themes::read_shared_active_theme()
                .unwrap_or_else(|| current_theme.id.clone());
            let dir = ofch_core::themes::default_themes_dir();
            println!(
                "{} Active theme: {}  {}",
                accent("●", current_theme, c),
                bold(&active, c),
                dim(&format!("({})", dir.display()), c)
            );
            println!();
            for t in all_themes() {
                let mark = if t.id == active { accent("✓", &t, c) } else { " ".into() };
                println!(
                    "  {mark} {:<20} {} {}",
                    bold(&t.id, c),
                    t.name,
                    dim(&format!("— {}", t.desc), c)
                );
            }
            0
        }
        "set" => {
            let Some(wanted) = args.get(1).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
                eprintln!("Usage: ofch theme set <theme-id>");
                return 2;
            };
            if !has_theme(wanted) {
                eprintln!(
                    "Unknown theme `{wanted}`. Run `ofch theme list` to see available presets and custom themes."
                );
                return 1;
            }
            let picked = find_theme(wanted);
            save_config_key("theme", Value::String(picked.id.clone()));
            ofch_core::themes::write_shared_active_theme(&picked.id);
            println!(
                "{} Theme set to {} ({})",
                accent("✓", &picked, c),
                bold(&picked.id, c),
                picked.name
            );
            0
        }
        "clear-css" => {
            let target = args
                .get(1)
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(ofch_core::themes::read_shared_active_theme)
                .unwrap_or_else(|| current_theme.id.clone());
            let dir = ofch_core::themes::default_themes_dir();
            match ofch_core::themes::clear_theme_css_in_dir(&dir, &target) {
                Ok(true) => {
                    println!("{} Cleared custom CSS from `{target}`.", accent("✓", current_theme, c));
                    0
                }
                Ok(false) => {
                    println!("{}", dim(&format!("No custom theme file found for `{target}`."), c));
                    0
                }
                Err(e) => {
                    eprintln!("ofch theme clear-css failed: {e}");
                    1
                }
            }
        }
        "reset" => {
            save_config_key("theme", Value::String("light".into()));
            ofch_core::themes::write_shared_active_theme("light");
            let path = ofch_core::themes::shared_settings_path();
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(Value::Object(mut obj)) = serde_json::from_str::<Value>(&raw) {
                    obj.insert("theme".into(), Value::String("light".into()));
                    obj.insert("appearance_mode".into(), Value::String("light".into()));
                    obj.insert("theme_light".into(), Value::String("light".into()));
                    obj.insert("theme_dark".into(), Value::String("dark".into()));
                    obj.insert("font_sans".into(), Value::String("jakarta".into()));
                    obj.insert("font_mono".into(), Value::String("ibm-plex".into()));
                    obj.insert("font_composer".into(), Value::String(String::new()));
                    obj.insert("font_size_ui".into(), json!(ofch_core::customization::DEFAULT_UI_FONT_SIZE));
                    obj.insert("font_size_code".into(), json!(ofch_core::customization::DEFAULT_CODE_FONT_SIZE));
                    obj.insert("font_size_composer".into(), json!(ofch_core::customization::DEFAULT_COMPOSER_FONT_SIZE));
                    obj.insert("ui_density".into(), Value::String("default".into()));
                    obj.insert("chat_width".into(), Value::String("comfortable".into()));
                    obj.insert("sidebar_row_layout".into(), ofch_core::customization::default_sidebar_row_layout());
                    obj.insert("sidebar_width".into(), json!(0));
                    obj.insert("inspector_width".into(), json!(0));
                    obj.insert("terminal_height".into(), json!(0));
                    obj.insert("terminal_position".into(), Value::String("bottom".into()));
                    obj.insert("diff_layout".into(), Value::String("unified".into()));
                    obj.insert("diff_color_scheme".into(), Value::String("standard".into()));
                    obj.insert("diff_ignore_whitespace".into(), json!(false));
                    obj.insert("diff_default_expanded".into(), json!(true));
                    obj.insert("auto_open_inspector".into(), json!(false));
                    if let Ok(body) = serde_json::to_string_pretty(&Value::Object(obj)) {
                        let tmp = path.with_extension("json.reset.tmp");
                        if std::fs::write(&tmp, format!("{body}\n")).is_ok() {
                            let _ = std::fs::rename(&tmp, &path);
                        }
                    }
                }
            }
            let light = find_theme("light");
            println!(
                "{} Reset appearance, fonts, and sidebar layout to OFCH defaults (custom theme files kept).",
                accent("✓", &light, c)
            );
            0
        }
        "guide" => {
            let dir = ofch_core::themes::default_themes_dir();
            println!("{}", ofch_core::customization::build_customize_guide(&dir.to_string_lossy()));
            0
        }
        "-h" | "--help" | "help" => {
            println!("Usage: ofch theme <show|list|set <id>|clear-css [id]|reset|guide>");
            println!();
            println!("  show, list        Show active theme and all preset/custom themes");
            println!("  set <id>          Switch theme across CLI and Desktop (e.g. `ofch theme set light`)");
            println!("  clear-css [id]    Remove custom CSS from a custom theme (panic recovery)");
            println!("  reset             Reset theme, fonts, density, width & sidebar rows to OFCH defaults");
            println!("  guide             Print custom theme JSON, CSS selector, and sidebar layout guide");
            0
        }
        other => {
            eprintln!("Unknown `ofch theme` subcommand `{other}`. Try `ofch theme --help`.");
            2
        }
    }
}

/// Returns the exit code.
fn run_cli(args: Vec<String>) -> i32 {
    let saved_cfg = load_config();
    let mut theme = saved_theme();
    // What follows `--` is the prompt
    let flags = args.split(|a| a == "--").next().unwrap_or_default();

    if args.first().map(|s| s.as_str()) == Some("mcp") {
        return tier3::cmd_mcp(&args[1..], &theme);
    }

    if args.first().map(|s| s.as_str()) == Some("theme") {
        return cmd_theme_subcommand(&args[1..], &theme);
    }

    if let Some(first) = args.first().map(|s| s.as_str()) {
        match first {
            "login" => {
                match validate_simple_subcommand_args("login", &args[1..], &["--no-browser"]) {
                    Ok(true) => { print_subcommand_help("login", &theme); return 0; }
                    Err(e) => { eprintln!("{e}"); return 2; }
                    Ok(false) => {}
                }
                cmd_login(args.iter().any(|a| a == "--no-browser"), &theme);
                return 0;
            }
            "logout" => {
                match validate_simple_subcommand_args("logout", &args[1..], &[]) {
                    Ok(true) => { print_subcommand_help("logout", &theme); return 0; }
                    Err(e) => { eprintln!("{e}"); return 2; }
                    Ok(false) => {}
                }
                let c = stdout_color();
                if revoke_and_clear_session() { println!("{} Logged out.", accent("✓", &theme, c)); }
                else { println!("{}", dim("No active session.", c)); }
                return 0;
            }
            "status" => {
                match validate_simple_subcommand_args("status", &args[1..], &[]) {
                    Ok(true) => { print_subcommand_help("status", &theme); return 0; }
                    Err(e) => { eprintln!("{e}"); return 2; }
                    Ok(false) => {}
                }
                print_status(&theme);
                return 0;
            }
            "doctor" => {
                match validate_simple_subcommand_args("doctor", &args[1..], &[]) {
                    Ok(true) => { print_subcommand_help("doctor", &theme); return 0; }
                    Err(e) => { eprintln!("{e}"); return 2; }
                    Ok(false) => {}
                }
                return if cmd_doctor(&theme) { 0 } else { 1 };
            }
            "update" => {
                match validate_simple_subcommand_args("update", &args[1..], &[]) {
                    Ok(true) => { print_subcommand_help("update", &theme); return 0; }
                    Err(e) => { eprintln!("{e}"); return 2; }
                    Ok(false) => {}
                }
                return if update::run_update_command(&theme, false) { 0 } else { 1 };
            }
            "keys" => {
                match validate_simple_subcommand_args("keys", &args[1..], &[]) {
                    Ok(true) => { print_subcommand_help("keys", &theme); return 0; }
                    Err(e) => { eprintln!("{e}"); return 2; }
                    Ok(false) => {}
                }
                cmd_keys(&theme);
                return 0;
            }
            "account" => {
                match validate_simple_subcommand_args("account", &args[1..], &[]) {
                    Ok(true) => { print_subcommand_help("account", &theme); return 0; }
                    Err(e) => { eprintln!("{e}"); return 2; }
                    Ok(false) => {}
                }
                print_account(&theme);
                return 0;
            }
            "check" => {
                match validate_simple_subcommand_args("check", &args[1..], &["--trust"]) {
                    Ok(true) => { print_subcommand_help("check", &theme); return 0; }
                    Err(e) => { eprintln!("{e}"); return 2; }
                    Ok(false) => {}
                }
                let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                let trust = trust_setting(&args[1..], &saved_cfg);
                return if tier3::print_diagnostics(&cwd, &sandbox::own_wrap(&cwd, trust), &theme) { 0 } else { 1 };
            }
            "skills" => {
                match validate_simple_subcommand_args("skills", &args[1..], &[]) {
                    Ok(true) => { print_subcommand_help("skills", &theme); return 0; }
                    Err(e) => { eprintln!("{e}"); return 2; }
                    Ok(false) => {}
                }
                let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                print_skills(&cwd, &theme);
                return 0;
            }
            "exec" => {
                if flags[1..].iter().any(|a| a == "-h" || a == "--help") {
                    print_subcommand_help("exec", &theme);
                    return 0;
                }
            }
            "acp" => {
                if flags[1..].iter().any(|a| a == "-h" || a == "--help") {
                    print_subcommand_help("acp", &theme);
                    return 0;
                }
                let mut acp_opts = RunOpts {
                    model: DEFAULT_MODEL.to_string(),
                    effort: "auto".to_string(),
                    workspace: env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                    max_turns: DEFAULT_MAX_TURNS,
                    max_cost: None,
                    json_mode: true,
                    exec_mode: true,
                    continue_session: false,
                    resume_session: false,
                    no_browser: true,
                    notify: false,
                    confirm_bash: false,
                    trust: trust_setting(&flags[1..], &saved_cfg),
                    mcp_allowed: HashSet::new(),
                    show_timestamps: false,
                    auto_check: false,
                    undo: false,
                    files: Vec::new(),
                    events_to_stderr: true,
                    cancel: Arc::new(AtomicBool::new(false)),
                };
                match read_flags(&args[1..], &mut acp_opts, &mut theme) {
                    Ok(extra) if !extra.is_empty() => {
                        eprintln!("Unexpected positional argument \"{extra}\" for `ofch acp`. Nothing was run.");
                        return 2;
                    }
                    Err(e) => {
                        eprintln!("{e} Nothing was run.");
                        return 2;
                    }
                    Ok(_) => {}
                }
                acp_opts.workspace = std::path::absolute(&acp_opts.workspace).unwrap_or(acp_opts.workspace);
                if !acp_opts.workspace.is_dir() {
                    eprintln!("Workspace directory does not exist: {}. Nothing was run.", acp_opts.workspace.display());
                    return 2;
                }
                let mut sessions: HashMap<String, SessionState> = HashMap::new();
                tier3::run_acp_bridge(acp_opts.workspace.clone(), |session_id, cwd, prompt, cancel| {
                    let state = sessions.entry(session_id.to_string()).or_insert_with(SessionState::fresh);
                    acp_opts.workspace = cwd.to_path_buf();
                    acp_opts.cancel = cancel;
                    let before = state.spent_usd;
                    if matches!(run_turn_loop(prompt, &mut acp_opts, state, &theme), Outcome::Finished | Outcome::Incomplete | Outcome::Limit) {
                        let reply = state
                            .contents
                            .iter()
                            .rev()
                            .find(|c| c["role"].as_str() == Some("model"))
                            .and_then(|c| c["parts"].as_array())
                            .and_then(|ps| ps.iter().find_map(|p| p["text"].as_str()))
                            .unwrap_or("")
                            .to_string();
                        Ok((reply, (state.spent_usd - before).max(0.0)))
                    } else {
                        Err("OFCH step failed (details on stderr)".to_string())
                    }
                });
                return 0;
            }
            _ => {}
        }
    }

    if flags.iter().any(|a| a == "-h" || a == "--help") {
        print_help(&theme);
        return 0;
    }
    if flags.iter().any(|a| a == "-v" || a == "--version") {
        println!("ofch {VERSION}");
        return 0;
    }

    let mut opts = RunOpts {
        model: DEFAULT_MODEL.to_string(),
        effort: "auto".to_string(),
        workspace: env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        max_turns: DEFAULT_MAX_TURNS,
        max_cost: None,
        json_mode: false,
        exec_mode: false,
        continue_session: false,
        resume_session: false,
        no_browser: false,
        notify: saved_cfg.get("notify").and_then(|v| v.as_bool()).unwrap_or(false),
        confirm_bash: false,
        trust: trust_setting(flags, &saved_cfg),
        mcp_allowed: HashSet::new(),
        show_timestamps: saved_cfg.get("timestamps").and_then(|v| v.as_bool()).unwrap_or(false),
        auto_check: saved_cfg.get("auto_check").and_then(|v| v.as_bool()).unwrap_or(true),
        undo: false,
        files: Vec::new(),
        events_to_stderr: false,
        cancel: ctrl_c_flag(),
    };

    opts.exec_mode = args.first().is_some_and(|a| a == "exec");
    let mut prompt = match read_flags(&args[opts.exec_mode as usize..], &mut opts, &mut theme) {
        Ok(prompt) => prompt,
        Err(e) => {
            eprintln!("{e} Nothing was run.");
            return 2;
        }
    };

    // A saved session needs the full path, or `-c` cannot find it later
    opts.workspace = std::path::absolute(&opts.workspace).unwrap_or(opts.workspace);
    if !opts.workspace.is_dir() {
        eprintln!("Workspace directory does not exist: {}. Nothing was run.", opts.workspace.display());
        return 2;
    }
    for f in &opts.files {
        if !f.is_file() {
            eprintln!("Attached file does not exist: {}. Nothing was run.", f.display());
            return 2;
        }
    }
    if opts.confirm_bash && (opts.json_mode || !io::stdin().is_terminal()) {
        eprintln!("--confirm needs a terminal to ask in, so it can't be used with --json or piped input. Nothing was run.");
        process::exit(2);
    }
    if !opts.exec_mode && !opts.json_mode && io::stdin().is_terminal() && io::stderr().is_terminal() {
        // Where there is no sandbox, asking is the only protection
        let default = !opts.trust && !sandbox_available();
        opts.confirm_bash |= saved_cfg.get("confirm").and_then(|v| v.as_bool()).unwrap_or(default);
    }
    let piped = read_piped_stdin();
    if !piped.is_empty() {
        prompt = add_piped(&prompt, &piped);
    }

    let mut resumed: Option<Value> = None;
    if opts.continue_session {
        resumed = last_session_in(&opts.workspace);
        if resumed.is_none() && !prompt.is_empty() {
            eprintln!("No saved session in this folder, so there is nothing to continue. Nothing was run.");
            return 2;
        }
        if resumed.is_none() {
            eprintln!("No saved session in this folder yet. This is a new one.");
        }
    } else if opts.resume_session && io::stdin().is_terminal() {
        let saved = list_cli_sessions(12);
        if !saved.is_empty() {
            let items: Vec<MenuItem> = saved
                .iter()
                .map(|r| {
                    let src = if r["source"].as_str() == Some("desktop") { "Desktop" } else { "CLI" };
                    let wt = if r["workspace_mode"].as_str() == Some("worktree") { " · worktree" } else { "" };
                    MenuItem {
                        value: r["id"].as_str().unwrap_or("").into(),
                        label: r["title"].as_str().unwrap_or("Untitled").chars().take(40).collect(),
                        meta: format!("{src}{wt} · ${:.4}", r["spent_usd"].as_f64().unwrap_or(0.0)),
                    }
                })
                .collect();
            if let Some(pid) = select_menu("Resume session (CLI + Desktop)", &items, None, &theme) {
                resumed = saved.into_iter().find(|r| r["id"].as_str() == Some(&pid));
            }
        }
    }

    if let Some(ref rec) = resumed {
        let (ws, _is_wt) = resolve_resume_workspace(rec, &opts.workspace);
        if ws.is_dir() {
            opts.workspace = ws;
        }
    }

    if prompt.is_empty() {
        if io::stdin().is_terminal() && io::stdout().is_terminal() && !opts.exec_mode {
            cmd_interactive(opts, resumed, theme);
        } else {
            print_help(&theme);
        }
        return 0;
    }

    let mut state = resumed.as_ref().map(SessionState::from_record).unwrap_or_else(SessionState::fresh);
    run_turn(&prompt, &mut opts, &mut state, &theme).exit_code()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hmac_signing_deterministic_length() {
        let (ts, nonce, sig) = sign_request("POST", "/api/v1/agent/step", b"{}", "secret-key");
        assert!(!ts.is_empty());
        assert_eq!(nonce.len(), 32);
        assert_eq!(sig.len(), 64);
    }

    #[test]
    fn test_strip_ansi_and_truncate_visible() {
        let theme = find_theme("pine");
        let styled = hyperlink("https://ofch.dev", "ofch.dev", &theme, true);
        assert_eq!(ui::strip_ansi(&styled), "ofch.dev");
        assert_eq!(ui::visible_len(&styled), 8);
    }

    #[test]
    fn test_markdown_bold_code_and_table() {
        let theme = find_theme("pine");
        let md = "#### 1. Title\n- **`brand/`** — *fast* `code`\n\n| A | B |\n|---|---|\n| 1 | 2 |";
        let rendered = render_markdown(md, &theme, true);
        assert!(!rendered.contains("####"));
        assert!(!rendered.contains("**"));
        assert!(rendered.contains("┌"));
        assert!(rendered.contains("└"));
    }

    #[test]
    fn test_extract_meaningful_commands_skips_cd() {
        let cmds = extract_meaningful_commands("cd /tmp/app && rm -rf build; cargo test");
        assert_eq!(cmds, vec!["rm -rf build", "cargo test"]);
    }

    #[test]
    fn test_base64_and_mime_detection() {
        assert_eq!(base64_encode(b"ofch"), "b2ZjaA==");
        assert_eq!(mime_for_path(Path::new("spec.pdf")), "application/pdf");
        assert_eq!(mime_for_path(Path::new("ui.png")), "image/png");
    }

    #[test]
    fn test_detect_diag_tools_on_rust_crate() {
        let tools = tier3::detect_diag_tools(Path::new(env!("CARGO_MANIFEST_DIR")));
        assert!(tools.iter().any(|t| t.stack == "Rust"));
    }

    #[cfg(unix)]
    #[test]
    fn run_bash_enforces_timeout_and_kills_children() {
        let never = AtomicBool::new(false);
        let marker = env::temp_dir().join(format!("ofch-to-{}", make_session_id()));
        let t = Instant::now();
        let cmd = format!("echo hi; (sleep 7; touch '{}') ; true", marker.display());
        let (code, out, _) = run_bash(&cmd, Path::new("."), Some(1.0), &never, &[], false, None);
        assert_eq!(code, 124);
        assert!(out.contains("hi") && out.contains("timed out after 5s"), "{out}");
        assert!(t.elapsed() < Duration::from_secs(7));
        thread::sleep(Duration::from_secs(3));
        assert!(!marker.exists(), "child process survived the timeout");
    }

    #[cfg(unix)]
    #[test]
    fn ctrl_c_counts_even_if_the_command_is_gone_first() {
        use std::os::unix::process::ExitStatusExt;
        let flag = Arc::new(AtomicBool::new(false));
        let handler = flag.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            handler.store(true, Ordering::Relaxed);
        });
        wait_for_ctrl_c(&process::ExitStatus::from_raw(signal_hook::consts::SIGINT), &flag);
        assert!(flag.swap(false, Ordering::Relaxed));
        let begun = Instant::now();
        wait_for_ctrl_c(&process::ExitStatus::from_raw(1 << 8), &flag);
        assert!(begun.elapsed() < Duration::from_millis(300), "a command that just failed");
    }

    #[cfg(unix)]
    #[test]
    fn run_bash_does_not_wait_for_background_children_and_can_be_cancelled() {
        let flag = Arc::new(AtomicBool::new(false));
        let t = Instant::now();
        let (code, out, _) = run_bash("sleep 12 & echo up; echo e >&2", Path::new("."), None, &flag, &[], false, None);
        assert!(code == 0 && out.starts_with("up\n[stderr]\ne"), "{out}");
        assert!(t.elapsed() < Duration::from_secs(5));

        let f2 = flag.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            f2.store(true, Ordering::Relaxed);
        });
        let t = Instant::now();
        assert_eq!(run_bash("sleep 12", Path::new("."), None, &flag, &[], false, None).0, 130);
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn large_bash_output_passes_up_to_128k_and_spills_full_log_above_16k() {
        let small = "a".repeat(12_000);
        assert!(spill_long_output(&small).is_none());

        let medium = "b".repeat(30_000);
        assert_eq!(truncate_middle(&medium, MAX_BASH_OUTPUT_CHARS).len(), 30_000);
        let lp = spill_long_output(&medium).expect("30KB output should spill to temp log");
        let saved = std::fs::read_to_string(&lp).expect("spilled log should be readable");
        assert_eq!(saved.len(), 30_000);
        let _ = std::fs::remove_file(&lp);
    }

    #[test]
    fn a_confirmed_command_counts_only_for_what_it_shows() {
        let change = |args| Change { server: "linear".into(), tool: "DeleteIssue".into(), args };
        let id = change(json!({ "id": 1 }));
        assert!(was_shown("cd x && ofch mcp call linear DeleteIssue '{\"id\": 1}'", &id));
        assert!(was_shown("ofch mcp call linear DeleteIssue", &change(json!({}))));
        for other in ["", "ofch mcp call linear DeleteIssue '{\"id\": 2}'", "ofch mcp call linear DeleteIssue \"$X\"", "ofch mcp call linear DeleteIssue", "sh x.sh"] {
            assert!(!was_shown(other, &id), "{other}");
        }
        assert!(!was_shown("ofch mcp call linear DeleteIssue \"$X\"", &change(json!({}))));
    }

    #[test]
    fn rewind_restores_history_from_before_a_compaction() {
        let cp = |len| Checkpoint {
            label: String::new(),
            contents_len: len,
            pre_compaction: None,
            turn_state: json!({}),
            base_thinking: String::new(),
            commands: Vec::new(),
            unrecorded: false,
        };
        let mut st = SessionState::fresh();
        st.contents = vec![json!("a"), json!("b"), json!("c")];
        st.checkpoints = vec![cp(0), cp(2)];
        st.apply_compaction(vec![json!("summary")]);
        st.checkpoints.push(cp(1));
        st.contents.push(json!("d"));
        st.rewind_to(2);
        assert_eq!(st.contents, vec![json!("summary")]);
        st.rewind_to(1);
        assert_eq!(st.contents, vec![json!("a"), json!("b")]);
        assert_eq!(st.checkpoints.len(), 1);
    }

    #[test]
    fn open_browser_rejects_non_http_and_shell_injection_urls() {
        for bad in [
            "",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "http://evil.example.com/login",
            "https://oneai.company/auth?a=1&&calc",
            "https://oneai.company/auth?a=1|whoami",
            "https://evil.com\\@oneai.company/x",
            "-a Calculator",
        ] {
            assert!(!open_browser(bad), "open_browser must reject {bad:?}");
        }
    }

    #[test]
    fn extract_http_error_detail_unwraps_json_fields() {
        assert_eq!(
            extract_http_error_detail(r#"{"detail":"Subscription required for team workspace"}"#),
            "Subscription required for team workspace"
        );
        assert_eq!(
            extract_http_error_detail(r#"{"error":{"message":"Quota exceeded"}}"#),
            "Quota exceeded"
        );
        assert_eq!(extract_http_error_detail("plain error text"), "plain error text");
    }

    #[test]
    fn remove_old_bash_spills_deletes_only_expired_spill_logs() {
        let tmp = env::temp_dir().join(format!("ofch-spill-clean-{:x}", rand::random::<u64>()));
        std::fs::create_dir_all(&tmp).unwrap();
        let old = tmp.join("ofch-out-deadbeef00000001.log");
        let fresh = tmp.join("ofch-out-deadbeef00000002.log");
        let other = tmp.join("keep-me.log");
        std::fs::write(&old, "old").unwrap();
        std::fs::write(&fresh, "fresh").unwrap();
        std::fs::write(&other, "other").unwrap();
        let two_days_ago = SystemTime::now() - Duration::from_secs(48 * 3600);
        std::fs::File::options().write(true).open(&old).unwrap().set_modified(two_days_ago).unwrap();
        std::fs::File::options().write(true).open(&other).unwrap().set_modified(two_days_ago).unwrap();

        remove_old_bash_spills(&tmp);
        assert!(!old.exists(), "expired ofch-out-*.log must be deleted");
        assert!(fresh.exists(), "fresh ofch-out-*.log must remain");
        assert!(other.exists(), "unrelated files must remain");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn headless_sandbox_gate_fails_closed_off_linux_without_trust() {
        // Non-Linux / nested macOS where linux_sandbox_problem() is None and sandbox_available() is false
        let msg = headless_sandbox_block_reason(false, false, false, None)
            .expect("headless run without sandbox or --trust must fail closed");
        assert!(msg.contains("--trust"), "{msg}");

        // Linux with explicit problem message preserves the diagnostic hint
        let linux_msg = headless_sandbox_block_reason(false, false, false, Some("AppArmor blocked userns"))
            .expect("Linux headless run without sandbox must fail closed");
        assert!(linux_msg.contains("AppArmor blocked userns") && linux_msg.contains("--trust"), "{linux_msg}");

        // Allowed when `--trust` is passed, or interactive user can be asked, or sandbox is available
        assert!(headless_sandbox_block_reason(false, true, false, None).is_none());
        assert!(headless_sandbox_block_reason(true, false, false, None).is_none());
        assert!(headless_sandbox_block_reason(false, false, true, None).is_none());
    }

    #[test]
    fn post_edit_diagnostic_errors_are_secret_redacted() {
        let raw = "[TypeScript auto-check]\nerror: sk-ant-api03-1234567890abcdef123456 leaked ghp_1234567890abcdefghij1234567890";
        let safe = redact_secrets(raw);
        assert!(!safe.contains("sk-ant-api03-1234567890abcdef123456"), "{safe}");
        assert!(!safe.contains("ghp_1234567890abcdefghij1234567890"), "{safe}");
        assert!(safe.contains("[REDACTED_SECRET]"), "{safe}");
    }

    #[test]
    fn from_record_rejects_path_traversal_session_ids() {
        for bad in ["../victim", "../../.config/ofch/config", "a/b", "a\\b", "", "..", "id with spaces", &"a".repeat(65)] {
            let rec = json!({ "id": bad, "title": "t", "contents": [] });
            let st = SessionState::from_record(&rec);
            assert_ne!(st.id, bad, "must reject traversal/invalid id {bad:?}");
            assert!(ofch_core::validate::validate_session_id(&st.id).is_ok());
        }
        let valid = SessionState::from_record(&json!({ "id": "cli-abc123_def", "title": "t", "contents": [] }));
        assert_eq!(valid.id, "cli-abc123_def");
    }

    #[test]
    fn show_full_brand_defaults_off_and_honors_settings_and_env() {
        let tmp = env::temp_dir().join(format!("ofch-brand-flag-{:x}", rand::random::<u64>()));
        std::fs::create_dir_all(&tmp).unwrap();
        let settings = tmp.join("settings.json");

        // Missing file + no env -> clean OFCH default
        assert!(!show_full_brand_from(None, &settings));

        // Desktop toggle enabled in settings.json -> opt-in full brand
        std::fs::write(&settings, r#"{"show_full_brand_name": true}"#).unwrap();
        assert!(show_full_brand_from(None, &settings));

        // Explicit env var overrides settings.json in either direction
        assert!(!show_full_brand_from(Some("0"), &settings));
        assert!(!show_full_brand_from(Some("false"), &settings));

        std::fs::write(&settings, r#"{"show_full_brand_name": false}"#).unwrap();
        assert!(!show_full_brand_from(None, &settings));
        assert!(show_full_brand_from(Some("1"), &settings));
        assert!(show_full_brand_from(Some("true"), &settings));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn cli_suggestions_supports_slash_and_dollar_skills_like_t3_code() {
        let skills = vec![
            DiscoveredSkill {
                name: "release".into(),
                description: "Release a new version of ofch".into(),
                path: "/ws/.skills/release/SKILL.md".into(),
                source: "project (.skills)".into(),
                scope: "project".into(),
                user_invocation_only: false,
                user_invocable: true,
            },
            DiscoveredSkill {
                name: "review".into(),
                description: "Review PR diff carefully".into(),
                path: "/home/.agents/skills/review/SKILL.md".into(),
                source: "personal (~/.agents)".into(),
                scope: "personal".into(),
                user_invocation_only: true,
                user_invocable: true,
            },
            DiscoveredSkill {
                name: "status".into(),
                description: "Custom status workflow".into(),
                path: "/home/.agents/skills/status/SKILL.md".into(),
                source: "personal (~/.agents)".into(),
                scope: "personal".into(),
                user_invocation_only: false,
                user_invocable: true,
            },
            DiscoveredSkill {
                name: "hidden-agent".into(),
                description: "Internal agent-only skill".into(),
                path: "/ws/.agents/skills/hidden-agent/SKILL.md".into(),
                source: "project (.agents)".into(),
                scope: "project".into(),
                user_invocation_only: false,
                user_invocable: false,
            },
        ];

        // Bare `/` puts project skills first, hides user-invocable: false, namespaces colliding skill names
        let bare = cli_suggestions("/", &[], &[], &skills);
        assert_eq!(bare[0].label, "/release");
        assert!(bare.iter().any(|s| s.label == "/skills"));
        assert!(bare.iter().any(|s| s.label == "/skill:status"));
        assert!(!bare.iter().any(|s| s.label.contains("hidden-agent")));

        // `/rel` matches `/release`
        let rel = cli_suggestions("/rel", &[], &[], &skills);
        assert_eq!(rel.first().map(|s| s.label.as_str()), Some("/release"));
        assert_eq!(rel[0].insert, "/release ");

        // `/skill:rev` narrows to skills only
        let sk = cli_suggestions("/skill:rev", &[], &[], &skills);
        assert_eq!(sk.len(), 1);
        assert_eq!(sk[0].label, "/skill:review");
        assert!(sk[0].desc.contains("manual"));

        // Mid-prompt `/rel` suggests skills only and inserts `$release `
        let mid = cli_suggestions("please run /rel", &[], &[], &skills);
        assert_eq!(mid.len(), 1);
        assert_eq!(mid[0].insert, "please run $release ");

        // `$rev` triggers skill picker anywhere; `$5` currency does not
        let dollar = cli_suggestions("first $rev", &[], &[], &skills);
        assert_eq!(dollar.len(), 1);
        assert_eq!(dollar[0].label, "$review");
        assert_eq!(dollar[0].insert, "first $review ");
        assert!(cli_suggestions("costs $5", &[], &[], &skills).is_empty());
        assert!(cli_suggestions("costs $10k", &[], &[], &skills).is_empty());

        // Path tokens like `/usr/bin` must not open the slash menu
        assert!(cli_suggestions("/usr/bin", &[], &[], &skills).is_empty());
        assert!(cli_suggestions("check /etc/hosts", &[], &[], &skills).is_empty());
    }

    #[test]
    fn default_bash_timeout_is_150s_max_is_235s_and_model_meter_omits_spend() {
        assert_eq!(DEFAULT_BASH_TIMEOUT_S, 150);
        assert_eq!(MAX_BASH_TIMEOUT_S, 235);
        let meter = format_model_meter(3, 12_500, 88, 14);
        assert_eq!(meter, "[turn 3 | ctx 12.5k (88% cached) | 14s]");
        assert!(!meter.contains('$'));

        let fb = fallback_models();
        let ids: Vec<&str> = fb.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(&ids[..3], &["claude-auto", "gemini-auto", "openai-auto"]);
        assert!(model_sort_key("claude-auto") < model_sort_key("claude-opus-5-6"));
        assert!(model_sort_key("gemini-auto") < model_sort_key("gemini-4-neon"));
        assert!(model_sort_key("openai-auto") < model_sort_key("gpt-5.5"));
    }
}
