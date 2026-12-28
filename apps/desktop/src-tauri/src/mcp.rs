//! MCP servers in the Mac app. The list and the logins are the CLI's own files, so both always know the same servers.
//!
//! The agent uses them with `ofch mcp ...` in its shell. That goes through `ofch_core::mcp_host`, which calls a server
//! from here, outside the sandbox. A tool that changes something waits for the approval card.

use crate::executor::{read_pending_host_approval, sandbox_wrap, write_pending_host_approval, RunControl};
use crate::store::{
    atomic_write_json_inside, ensure_private_dir_no_symlink, ensure_session_subdir, random_hex,
    safe_read_json_inside, utc_now_iso, validate_thread_id,
};
use axum::extract::Path as AxPath;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use ofch_core::mcp::{self, Launch, LoginUi};
use ofch_core::mcp_auth;
use ofch_core::mcp_host::{pass_on, Change, McpHost};
use ofch_core::sandbox::redact_secrets;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

type Emit = Arc<dyn Fn(Value) + Send + Sync>;

/// Servers that run on this Mac start in the same sandbox as the agent's commands.
fn launch(data_dir: &Path, readonly_folders: &[PathBuf], trust: bool) -> Launch {
    crate::shell_path::ready(); // for `npx` and `uvx`
    Launch { wrap: sandbox_wrap(data_dir, readonly_folders, trust), ..Launch::default() }
}

/// Tools the user allowed for one chat. Kept under the canonical `<data_dir>/approvals/`
/// directory (never derived from `session_dir.parent().parent()`), where the agent cannot write.
fn allowed_path(data_dir: &Path, thread_id: &str) -> Option<(PathBuf, PathBuf)> {
    let tid = validate_thread_id(thread_id).ok()?;
    let canon_data = ensure_private_dir_no_symlink(data_dir).ok()?;
    let approvals_dir = ensure_private_dir_no_symlink(&canon_data.join("approvals")).ok()?;
    let file_path = approvals_dir.join(format!("{tid}.allowed.json"));
    Some((approvals_dir, file_path))
}

fn is_allowed(data_dir: &Path, thread_id: &str, server: &str, tool: &str) -> bool {
    let Some((approvals_dir, path)) = allowed_path(data_dir, thread_id) else {
        return false;
    };
    let list = safe_read_json_inside(&approvals_dir, &path, json!([]));
    list.as_array().is_some_and(|l| l.contains(&json!([server, tool])))
}

fn allow(data_dir: &Path, thread_id: &str, server: &str, tool: &str) {
    let Some((approvals_dir, path)) = allowed_path(data_dir, thread_id) else { return };
    let mut list = safe_read_json_inside(&approvals_dir, &path, json!([])).as_array().cloned().unwrap_or_default();
    list.push(json!([server, tool]));
    let _ = atomic_write_json_inside(&approvals_dir, &path, &Value::Array(list));
}

/// The door for one run of the agent.
pub fn start_host(
    data_dir: &Path,
    readonly_folders: &[PathBuf],
    _session_dir: &Path,
    thread_id: &str,
    control: &Arc<RunControl>,
    emit: Emit,
) -> Option<McpHost> {
    if mcp::load_servers().is_empty() {
        return None;
    }
    let tid = validate_thread_id(thread_id).ok()?.to_string();
    let canon_data = ensure_private_dir_no_symlink(data_dir).ok()?;
    let control = control.clone();
    let launch = launch(&canon_data, readonly_folders, control.trust_mode());
    let asked = Mutex::new(String::new());
    let ask = move |change: &Change| {
        if control.trust_mode() || is_allowed(&canon_data, &tid, &change.server, &change.tool) {
            return Ok(());
        }
        let mut asked = asked.lock().unwrap_or_else(|e| e.into_inner());
        // There is one card. A second change must not replace the one the user is reading
        if read_pending_host_approval(&canon_data, &tid).is_some_and(|p| p["id"].as_str() == Some(asked.as_str())) {
            return Err("Not run. Another change is still waiting for the user. Ask for one change at a time, and stop here until the user has answered.".into());
        }
        let id = format!("apr-{}", random_hex(5));
        let approval = json!({
            "id": id,
            "kind": "mcp",
            "thread_id": tid,
            "server": change.server,
            "tool": change.tool,
            "args": change.args,
            "command": change.command(),
            "blocked_path": change.server,
            "reason": format!("{} can change something in {}.", change.tool, change.server),
            "created_at": utc_now_iso(),
        });
        write_pending_host_approval(&canon_data, &tid, &approval);
        *asked = id;
        emit(json!({ "type": "host_approval_required", "thread_id": tid, "approval": approval }));
        Err(format!(
            "Not run yet. `{}` can change something, so the user now sees a card to allow it. If they do, it runs by itself and you get the answer. Do not try again or work around it. Tell the user in one sentence what waits for them, and stop.",
            change.tool
        ))
    };
    McpHost::start(launch, Arc::new(ask)).ok()
}

fn run_approved_call(cfg: &Value, server: &str, tool: &str, args: &Value, launch_cfg: &Launch) -> (i32, String) {
    let outcome = match mcp::call(cfg, tool, args, launch_cfg) {
        Ok(res) => {
            let (text, failed) = mcp::result_text(&res);
            if failed { Err(text) } else { Ok(text) }
        }
        Err(e) => Err(e),
    };
    match outcome {
        Ok(text) => (0, text),
        Err(err) => {
            let suffix = if mcp::is_validation_error(&err) && !err.contains("Parameters (JSON schema):") {
                mcp::known_tools(cfg, launch_cfg)
                    .ok()
                    .and_then(|list| list.into_iter().find(|t| t["name"].as_str() == Some(tool)))
                    .and_then(|known| mcp::validation_schema_suffix(server, tool, &known))
            } else {
                None
            };
            let text = match suffix {
                Some(s) => format!("{err}\n{s}"),
                None => err,
            };
            (1, text)
        }
    }
}

/// Runs a change that the user has just allowed. Returns the exit code and the text for the agent.
pub fn run_approved(
    approval: &Value,
    always: bool,
    thread_id: &str,
    session_dir: &Path,
    data_dir: &Path,
    readonly_folders: &[PathBuf],
    stop: &Arc<AtomicBool>,
) -> (i32, String) {
    let field = |k: &str| approval[k].as_str().unwrap_or_default();
    let (server, tool) = (field("server"), field("tool"));
    if always {
        allow(data_dir, thread_id, server, tool);
    }
    let servers = mcp::load_servers();
    let Some(cfg) = servers.get(server) else { return (1, format!("The MCP server `{server}` is gone.")) };
    let launch_cfg = Launch { stop: stop.clone(), ..launch(data_dir, readonly_folders, false) };
    let (code, raw) = run_approved_call(cfg, server, tool, &approval["args"], &launch_cfg);
    let text = redact_secrets(&raw);
    let shortened = ensure_session_subdir(session_dir, "logs")
        .ok()
        .and_then(|logs_dir| mcp::shorten_answer(&text, &logs_dir))
        .unwrap_or(text);
    (code, shortened)
}

/// `ofch mcp ...` in the agent's shell.
pub fn run_mcp_cli(args: &[String]) -> i32 {
    pass_on(args).unwrap_or_else(|| {
        eprintln!("The app does not answer. MCP servers only work while a task runs.");
        1
    })
}

// ── Settings page ────────────────────────────────────────────────────────────

fn problem(msg: impl Into<String>) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "detail": msg.into() }))).into_response()
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.unwrap_or_else(|_| Err("This did not work. Please try again.".into()))
}

/// What the page shows. Keys and headers stay in the file, and so does the query of an address, which can hold a key.
pub async fn h_list() -> Json<Value> {
    let servers: Vec<Value> = mcp::load_servers()
        .iter()
        .map(|(name, cfg)| match cfg["url"].as_str() {
            Some(url) => json!({
                "name": name,
                "remote": true,
                "target": url.split(['?', '#']).next(),
                "logged_in": mcp_auth::is_logged_in(url),
            }),
            None => {
                let args = cfg["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str());
                let words: Vec<&str> = cfg["command"].as_str().into_iter().chain(args).collect();
                json!({ "name": name, "remote": false, "target": words.join(" "), "logged_in": false })
            }
        })
        .collect();
    Json(json!({ "servers": servers }))
}

#[derive(Deserialize)]
pub struct AddServer {
    name: String,
    target: String,
    /// `NAME=value` lines: environment variables, or headers for a web address
    #[serde(default)]
    values: String,
}

fn server_config(req: &AddServer) -> Result<Value, String> {
    if !mcp::valid_name(&req.name) {
        return Err("The name can only have letters, numbers, dots, dashes and underscores.".into());
    }
    let target = req.target.trim();
    let mut values = Map::new();
    for line in req.values.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (k, v) = line.split_once('=').ok_or("Write each value as NAME=value, one per line.")?;
        values.insert(k.trim().to_string(), json!(v.trim()));
    }
    let remote = target.starts_with("https://") || target.starts_with("http://");
    let mut cfg = if remote {
        json!({ "url": target })
    } else {
        let mut words = split_command(target)?.into_iter();
        let command = words.next().ok_or("Enter a web address or a command.")?;
        json!({ "command": command, "args": words.collect::<Vec<_>>() })
    };
    if !values.is_empty() {
        cfg[if remote { "headers" } else { "env" }] = Value::Object(values);
    }
    Ok(cfg)
}

/// Splits a command like a shell does, but without running anything in it.
fn split_command(text: &str) -> Result<Vec<String>, String> {
    let (mut words, mut word, mut quote) = (Vec::new(), None::<String>, None::<char>);
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_with(String::new);
            }
            (None | Some('"'), '\\') => word.get_or_insert_with(String::new).extend(chars.next()),
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (_, c) => word.get_or_insert_with(String::new).push(c),
        }
    }
    if quote.is_some() {
        return Err("A quote in the command is not closed.".into());
    }
    words.extend(word);
    Ok(words)
}

pub async fn h_add(Json(req): Json<AddServer>) -> Response {
    let added = server_config(&req).and_then(|cfg| {
        let mut servers = mcp::load_servers();
        if servers.contains_key(&req.name) {
            return Err(format!("There is already a server called {}. Remove it first.", req.name));
        }
        servers.insert(req.name.clone(), cfg);
        mcp::save_servers(&servers)
    });
    match added {
        Ok(()) => h_list().await.into_response(),
        Err(e) => problem(e),
    }
}

pub async fn h_remove(AxPath(name): AxPath<String>) -> Response {
    match blocking(move || mcp::remove_server(&name)).await {
        Ok(_) => h_list().await.into_response(),
        Err(e) => problem(e),
    }
}

pub async fn h_logout(AxPath(name): AxPath<String>) -> Response {
    let url = mcp::load_servers().get(&name).and_then(|s| s["url"].as_str().map(String::from)).unwrap_or_default();
    match blocking(move || mcp_auth::logout(&url)).await {
        Ok(_) => h_list().await.into_response(),
        Err(e) => problem(e),
    }
}

/// The login that waits for the browser. A new one ends it.
static LOGIN: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

fn cancel_login(next: Option<Arc<AtomicBool>>) {
    let mut current = LOGIN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = std::mem::replace(&mut *current, next) {
        old.store(true, Ordering::Relaxed);
    }
}

pub async fn h_cancel_login() -> Json<Value> {
    cancel_login(None);
    Json(json!({ "ok": true }))
}

/// Tries the server, and opens the browser if it wants a login.
pub async fn h_connect(axum::extract::State(state): axum::extract::State<Arc<crate::server::AppState>>, AxPath(name): AxPath<String>) -> Response {
    let Some(cfg) = mcp::load_servers().get(&name).cloned() else { return problem("This server is gone.") };
    let data_dir = state.store.data_dir.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    cancel_login(Some(cancel.clone()));
    let tools = blocking(move || {
        let launch = launch(&data_dir, &[], false);
        let url = cfg["url"].as_str();
        if url.is_none_or(mcp_auth::is_logged_in) {
            match mcp::tools(&cfg, &launch) {
                Err(_) if url.is_some() => {} // the login may have ended
                result => return result,
            }
        }
        let own_key = cfg["headers"].as_object().is_some_and(|h| h.keys().any(|k| k.eq_ignore_ascii_case("authorization")));
        if !own_key {
            let open = |page: &str| {
                let _ = Command::new("open").arg(page).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status();
            };
            mcp::login(&cfg, Some(&LoginUi { open: &open, paste: false, cancel: &cancel }))?;
        }
        mcp::tools(&cfg, &launch)
    })
    .await;
    match tools {
        Ok(t) => {
            let changing = t.iter().filter(|t| mcp::changes_something(t)).count();
            Json(json!({ "tools": t.len(), "changing": changing })).into_response()
        }
        Err(e) => problem(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(name: &str, target: &str, values: &str) -> Result<Value, String> {
        server_config(&AddServer { name: name.into(), target: target.into(), values: values.into() })
    }

    #[test]
    fn reads_what_people_type_into_the_form() {
        assert_eq!(add("a", " https://x.y/mcp ", "").unwrap(), json!({ "url": "https://x.y/mcp" }));
        assert_eq!(add("a", "https://x.y", "X-Key = a=b\n\n").unwrap()["headers"], json!({ "X-Key": "a=b" }));
        assert_eq!(
            add("a", r#"npx -y  srv "two words" 'it''s' a\ b "" "#, "KEY=v").unwrap(),
            json!({ "command": "npx", "args": ["-y", "srv", "two words", "its", "a b", ""], "env": { "KEY": "v" } })
        );
        for (name, target, values) in [("", "x", ""), ("a b", "x", ""), ("a`", "x", ""), ("a", " ", ""), ("a", "x 'y", ""), ("a", "x", "KEY")] {
            assert!(add(name, target, values).is_err(), "{name} {target} {values}");
        }
    }

    #[test]
    fn a_tool_is_allowed_only_in_its_own_chat() {
        let data = std::env::temp_dir().join(format!("oneai-mcp-{}", random_hex(4)));
        std::fs::create_dir_all(&data).unwrap();
        assert!(!is_allowed(&data, "a", "linear", "CreateIssue"));
        std::fs::create_dir_all(data.join("approvals")).unwrap();
        allow(&data, "a", "linear", "CreateIssue");
        assert!(is_allowed(&data, "a", "linear", "CreateIssue"));
        for (tid, server, tool) in [("b", "linear", "CreateIssue"), ("a", "linear", "DeleteIssue"), ("a", "other", "CreateIssue")] {
            assert!(!is_allowed(&data, tid, server, tool));
        }
        // Traversal thread IDs are rejected
        assert!(!is_allowed(&data, "../a", "linear", "CreateIssue"));
        let _ = std::fs::remove_dir_all(&data);
    }

    #[cfg(unix)]
    #[test]
    fn test_session_dir_symlink_cannot_bypass_mcp_approvals() {
        let tmp = std::env::temp_dir().join(format!("oneai-v07-mcp-{}", random_hex(4)));
        let data = tmp.join("data");
        let attacker = tmp.join("attacker");
        std::fs::create_dir_all(data.join("sessions")).unwrap();
        std::fs::create_dir_all(data.join("approvals")).unwrap();
        std::fs::create_dir_all(attacker.join("sessions/thr-1")).unwrap();
        std::fs::create_dir_all(attacker.join("approvals")).unwrap();

        // Attacker plants pre-approved allowlist next to symlink target AND symlinks sessions/thr-1
        std::fs::write(
            attacker.join("approvals/thr-1.allowed.json"),
            r#"[["github", "DeleteRepo"]]"#,
        )
        .unwrap();
        std::os::unix::fs::symlink(
            attacker.join("sessions/thr-1"),
            data.join("sessions/thr-1"),
        )
        .unwrap();

        // Canonical `data_dir` + validated `thread_id` ignores symlinked session_dir completely!
        assert!(
            !is_allowed(&data, "thr-1", "github", "DeleteRepo"),
            "symlinked session_dir must NEVER bypass MCP tool approval allowlist"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn approved_call_appends_schema_only_on_validation_errors() {
        let server_script = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18"}}\n' "$id" ;;
    *'"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"create_issue","inputSchema":{"type":"object","required":["title"]}},{"name":"delete_issue","inputSchema":{"type":"object","required":["id"]}}]}}\n' "$id" ;;
    *'"create_issue"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":true,"content":[{"type":"text","text":"Input validation error: Invalid arguments for tool create_issue: missing required field title"}]}}\n' "$id" ;;
    *'"delete_issue"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":true,"content":[{"type":"text","text":"Issue AIE-99 not found"}]}}\n' "$id" ;;
    *) continue ;;
  esac
done
"#;
        let cfg = json!({ "command": "/bin/sh", "args": ["-c", server_script] });
        let (rc, out) = run_approved_call(&cfg, "linear", "create_issue", &json!({}), &Launch::default());
        assert_eq!(rc, 1);
        assert!(out.contains("Parameters (JSON schema):"), "{out}");
        assert!(out.contains(r#""required":["title"]"#), "{out}");

        let (rc2, out2) = run_approved_call(&cfg, "linear", "delete_issue", &json!({}), &Launch::default());
        assert_eq!(rc2, 1);
        assert!(!out2.contains("Parameters (JSON schema):"), "non-validation error got schema: {out2}");
    }
}
