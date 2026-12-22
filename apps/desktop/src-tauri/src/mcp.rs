//! MCP servers in the Mac app. The list and the logins are the CLI's own files, so both always know the same servers.
//!
//! The agent uses them with `ofch mcp ...` in its shell. That goes through `ofch_core::mcp_host`, which calls a server
//! from here, outside the sandbox. A tool that changes something waits for the approval card.

use crate::executor::{read_pending_host_approval, sandbox_wrap, write_pending_host_approval, RunControl};
use crate::store::{atomic_write_json, random_hex, safe_read_json, utc_now_iso};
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
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

type Emit = Arc<dyn Fn(Value) + Send + Sync>;

/// An app opened from the Dock gets a short PATH without `npx` or `uvx`, so ask the user's own shell once.
fn shell_path() -> Option<OsString> {
    static PATH: OnceLock<Option<OsString>> = OnceLock::new();
    PATH.get_or_init(|| {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        let mut cmd = Command::new(shell);
        cmd.args(["-lic", "printf '\\n%s' \"$PATH\""]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(unix)]
        unsafe {
            std::os::unix::process::CommandExt::pre_exec(&mut cmd, || {
                libc::setsid();
                Ok(())
            });
        }
        let mut child = cmd.spawn().ok()?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while child.try_wait().ok()?.is_none() {
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let out = child.wait_with_output().ok()?.stdout;
        String::from_utf8_lossy(&out).lines().last().filter(|p| p.contains('/')).map(OsString::from)
    })
    .clone()
}

/// Servers that run on this Mac start in the same sandbox as the agent's commands.
fn launch(data_dir: &Path, readonly_folders: &[PathBuf], trust: bool) -> Launch {
    let local = mcp::load_servers().values().any(|s| s["command"].is_string());
    Launch {
        wrap: sandbox_wrap(data_dir, readonly_folders, trust),
        path: if local { shell_path() } else { None },
        ..Launch::default()
    }
}

/// Tools the user allowed for one chat. Kept next to the approvals, where the agent cannot write.
fn allowed_path(session_dir: &Path) -> Option<PathBuf> {
    let data_dir = session_dir.parent()?.parent()?;
    Some(data_dir.join("approvals").join(format!("{}.allowed.json", session_dir.file_name()?.to_string_lossy())))
}

fn is_allowed(session_dir: &Path, server: &str, tool: &str) -> bool {
    let list = allowed_path(session_dir).map(|p| safe_read_json(&p, json!([]))).unwrap_or_default();
    list.as_array().is_some_and(|l| l.contains(&json!([server, tool])))
}

fn allow(session_dir: &Path, server: &str, tool: &str) {
    let Some(path) = allowed_path(session_dir) else { return };
    let mut list = safe_read_json(&path, json!([])).as_array().cloned().unwrap_or_default();
    list.push(json!([server, tool]));
    let _ = atomic_write_json(&path, &Value::Array(list));
}

/// The door for one run of the agent.
pub fn start_host(
    data_dir: &Path,
    readonly_folders: &[PathBuf],
    session_dir: &Path,
    thread_id: &str,
    control: &Arc<RunControl>,
    emit: Emit,
) -> Option<McpHost> {
    if mcp::load_servers().is_empty() {
        return None;
    }
    let (session_dir, thread_id, control) = (session_dir.to_path_buf(), thread_id.to_string(), control.clone());
    let launch = launch(data_dir, readonly_folders, control.trust_mode());
    let asked = Mutex::new(String::new());
    let ask = move |change: &Change| {
        if control.trust_mode() || is_allowed(&session_dir, &change.server, &change.tool) {
            return Ok(());
        }
        let mut asked = asked.lock().unwrap_or_else(|e| e.into_inner());
        // There is one card. A second change must not replace the one the user is reading
        if read_pending_host_approval(&session_dir).is_some_and(|p| p["id"].as_str() == Some(asked.as_str())) {
            return Err("Not run. Another change is still waiting for the user. Ask for one change at a time, and stop here until the user has answered.".into());
        }
        let id = format!("apr-{}", random_hex(5));
        let approval = json!({
            "id": id,
            "kind": "mcp",
            "thread_id": thread_id,
            "server": change.server,
            "tool": change.tool,
            "args": change.args,
            "command": change.command(),
            "blocked_path": change.server,
            "reason": format!("{} can change something in {}.", change.tool, change.server),
            "created_at": utc_now_iso(),
        });
        write_pending_host_approval(&session_dir, &approval);
        *asked = id;
        emit(json!({ "type": "host_approval_required", "thread_id": thread_id, "approval": approval }));
        Err(format!(
            "Not run yet. `{}` can change something, so the user now sees a card to allow it. If they do, it runs by itself and you get the answer. Do not try again or work around it. Tell the user in one sentence what waits for them, and stop.",
            change.tool
        ))
    };
    McpHost::start(launch, Arc::new(ask)).ok()
}

/// Runs a change that the user has just allowed. Returns the exit code and the text for the agent.
pub fn run_approved(approval: &Value, always: bool, session_dir: &Path, data_dir: &Path) -> (i32, String) {
    let field = |k: &str| approval[k].as_str().unwrap_or_default();
    let (server, tool) = (field("server"), field("tool"));
    if always {
        allow(session_dir, server, tool);
    }
    let servers = mcp::load_servers();
    let Some(cfg) = servers.get(server) else { return (1, format!("The MCP server `{server}` is gone.")) };
    match mcp::call(cfg, tool, &approval["args"], &launch(data_dir, &[], false)) {
        Ok(res) => {
            let (text, failed) = mcp::result_text(&res);
            let text = redact_secrets(&text);
            (failed as i32, mcp::shorten_answer(&text, &session_dir.join("logs")).unwrap_or(text))
        }
        Err(e) => (1, e),
    }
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
        let (a, b) = (data.join("sessions/a"), data.join("sessions/b"));
        assert!(!is_allowed(&a, "linear", "CreateIssue"));
        std::fs::create_dir_all(data.join("approvals")).unwrap();
        allow(&a, "linear", "CreateIssue");
        assert!(is_allowed(&a, "linear", "CreateIssue"));
        for (s, server, tool) in [(&b, "linear", "CreateIssue"), (&a, "linear", "DeleteIssue"), (&a, "other", "CreateIssue")] {
            assert!(!is_allowed(s, server, tool));
        }
        let _ = std::fs::remove_dir_all(&data);
    }
}
