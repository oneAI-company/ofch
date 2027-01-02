//! The door between the agent's shell and the MCP servers.
//!
//! The agent runs `ofch mcp ...` in a sandbox that cannot read our MCP settings and logins. That command only passes
//! the request on to the `ofch` or the Mac app that started it. There, outside the sandbox, a request that changes
//! something first needs a yes from the user. So the agent can neither skip the question nor take a login with it.

use crate::mcp::{self, Launch};
use crate::sandbox::redact_secrets;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

const ADDRESS_VAR: &str = "OFCH_MCP_HOST";
const TOKEN_VAR: &str = "OFCH_MCP_TOKEN";
const MAX_REQUEST: u64 = 8 * 1024 * 1024;

/// A request that creates, changes or deletes something.
#[derive(Clone, Debug)]
pub struct Change {
    pub server: String,
    pub tool: String,
    pub args: Value,
}

impl Change {
    /// The command as the agent could have typed it.
    pub fn command(&self) -> String {
        format!("ofch mcp call {} {} {}", self.server, self.tool, self.args)
    }
}

/// Emitted right before a tool with a SEP-1865 `ui://` resource begins executing.
#[derive(Clone, Debug)]
pub struct ToolUiStart {
    pub call_id: String,
    pub server: String,
    pub tool: Value,
    pub resource_uri: String,
    pub args: Value,
}

/// Emitted once a tool with a SEP-1865 `ui://` resource completes (with raw `CallToolResult`).
#[derive(Clone, Debug)]
pub struct ToolUiResult {
    pub call_id: String,
    pub server: String,
    pub tool: Value,
    pub resource_uri: String,
    pub args: Value,
    pub result: Value,
    pub is_error: bool,
}

/// Emitted if an in-flight UI tool call is stopped/cancelled before producing a result.
#[derive(Clone, Debug)]
pub struct ToolUiCancelled {
    pub call_id: String,
    pub server: String,
    pub tool_name: String,
    pub resource_uri: String,
    pub reason: String,
}

/// Optional host hooks for persistent session pooling and SEP-1865 MCP App UI lifecycle events.
#[derive(Clone, Default)]
pub struct McpHostHooks {
    pub pool: Option<Arc<mcp::SessionPool>>,
    pub on_ui_start: Option<Arc<dyn Fn(&ToolUiStart) + Send + Sync>>,
    pub on_ui_result: Option<Arc<dyn Fn(&ToolUiResult) + Send + Sync>>,
    pub on_ui_cancelled: Option<Arc<dyn Fn(&ToolUiCancelled) + Send + Sync>>,
}

/// `Err` holds what the agent is told instead of an answer.
pub type Ask = dyn Fn(&Change) -> Result<(), String> + Send + Sync;

/// Long answers of the command that runs right now.
#[derive(Default)]
pub struct LongAnswers(Mutex<Vec<String>>);

impl LongAnswers {
    fn add(&self, text: &str) {
        if mcp::is_long(text) {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).push(text.to_string());
        }
    }

    /// Moves the answers that a command printed as they are into files in `dir`. If the command filtered an answer,
    /// its output stays, and so does everything else it printed.
    pub fn move_to_files(&self, mut output: String, dir: &Path) -> String {
        for answer in std::mem::take(&mut *self.0.lock().unwrap_or_else(|e| e.into_inner())) {
            if output.contains(answer.trim_end()) {
                if let Some(short) = mcp::shorten_answer(&redact_secrets(&answer), dir) {
                    output = output.replacen(answer.trim_end(), &short, 1);
                }
            }
        }
        output
    }
}

pub struct McpHost {
    address: String,
    token: String,
    closed: Arc<AtomicBool>,
    answers: Arc<LongAnswers>,
}

impl McpHost {
    pub fn start(launch: Launch, ask: Arc<Ask>) -> std::io::Result<Self> {
        Self::start_with_hooks(launch, ask, McpHostHooks::default())
    }

    pub fn start_with_hooks(launch: Launch, ask: Arc<Ask>, hooks: McpHostHooks) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        // Snapshot `mcp.json` once at host startup so any tampered or case-variant file created
        // mid-turn can never be dynamically loaded into the running host.
        let servers = Arc::new(mcp::load_servers());
        let shown_schemas: Arc<Mutex<HashSet<(String, String)>>> = Arc::default();
        let host = Self {
            address: listener.local_addr()?.to_string(),
            token: hex::encode(rand::random::<[u8; 24]>()),
            closed: Arc::default(),
            answers: Arc::default(),
        };
        let (token, closed, answers) = (host.token.clone(), host.closed.clone(), host.answers.clone());
        let hooks = Arc::new(hooks);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if closed.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let (token, ask, answers, servers, shown_schemas, hooks) = (
                    token.clone(),
                    ask.clone(),
                    answers.clone(),
                    servers.clone(),
                    shown_schemas.clone(),
                    hooks.clone(),
                );
                let launch = Launch { stop: Arc::default(), ..launch.clone() };
                std::thread::spawn(move || serve(stream, &token, launch, &ask, &answers, &servers, &shown_schemas, &hooks));
            }
        });
        Ok(host)
    }

    /// For the environment of the agent's commands.
    pub fn vars(&self) -> [(&'static str, String); 2] {
        [(ADDRESS_VAR, self.address.clone()), (TOKEN_VAR, self.token.clone())]
    }

    pub fn long_answers(&self) -> Arc<LongAnswers> {
        self.answers.clone()
    }
}

impl Drop for McpHost {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(&self.address); // wakes the thread that waits for the next request
    }
}

fn serve(
    mut stream: TcpStream,
    token: &str,
    launch: Launch,
    ask: &Arc<Ask>,
    answers: &Arc<LongAnswers>,
    servers: &Arc<Map<String, Value>>,
    shown_schemas: &Arc<Mutex<HashSet<(String, String)>>>,
    hooks: &Arc<McpHostHooks>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    if BufReader::new((&stream).take(MAX_REQUEST)).read_line(&mut line).is_err() {
        return;
    }
    let request: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
    if request["token"].as_str() != Some(token) {
        return;
    }
    let args: Vec<String> = request["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(String::from)).collect();
    let stop = launch.stop.clone();
    let (tx, done) = mpsc::channel();
    let (ask, answers, servers, shown_schemas, hooks) =
        (ask.clone(), answers.clone(), servers.clone(), shown_schemas.clone(), hooks.clone());
    std::thread::spawn(move || {
        let _ = tx.send(answer(&args, &launch, &*ask, &answers, &servers, &shown_schemas, &hooks));
    });
    // If the command was stopped, nobody waits for the answer, and a change must not happen any more
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1)));
    let (code, text) = loop {
        match done.recv_timeout(Duration::from_millis(100)) {
            Ok(answer) => break answer,
            Err(mpsc::RecvTimeoutError::Disconnected) => break (1, "The request failed.".to_string()),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if matches!(stream.peek(&mut [0]), Ok(0)) {
            stop.store(true, Ordering::Relaxed);
            return;
        }
    };
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let _ = writeln!(stream, "{}", json!({ "code": code, "text": text }));
}

fn answer(
    args: &[String],
    launch: &Launch,
    ask: &Ask,
    answers: &LongAnswers,
    servers: &Map<String, Value>,
    shown_schemas: &Mutex<HashSet<(String, String)>>,
    hooks: &McpHostHooks,
) -> (i32, String) {
    let word = |i: usize| args.get(i).map(String::as_str);
    let find = |name: &str| {
        let known = || servers.keys().cloned().collect::<Vec<_>>().join(", ");
        servers.get(name).ok_or_else(|| format!("Unknown MCP server `{name}`. Known: {}", known()))
    };
    let list_tools = |name: &str, cfg: &Value| match &hooks.pool {
        Some(pool) => pool.known_tools(name, cfg, launch),
        None => mcp::known_tools(cfg, launch),
    };
    let call_tool = |name: &str, cfg: &Value, tool: &str, input: &Value| match &hooks.pool {
        Some(pool) => pool.call(name, cfg, tool, input, launch),
        None => mcp::call(cfg, tool, input, launch),
    };
    let result = match (word(0).unwrap_or("list"), word(1), word(2)) {
        ("list", ..) if servers.is_empty() => Ok("No MCP servers.".to_string()),
        ("list", ..) => Ok(servers.keys().cloned().collect::<Vec<_>>().join("\n")),
        ("tools", Some(name), _) => find(name).and_then(|cfg| list_tools(name, cfg)).map(|t| {
            let queries = &args[2..];
            let shown = mcp::exact_tool_queries(&t, queries);
            if !shown.is_empty() {
                let mut seen = shown_schemas.lock().unwrap_or_else(|e| e.into_inner());
                for tool_name in shown {
                    seen.insert((name.to_string(), tool_name));
                }
            }
            mcp::describe_tools(name, &t, queries, 200)
        }),
        ("call", Some(name), Some(tool)) => find(name).and_then(|cfg| {
            let input: Value = serde_json::from_str(word(3).unwrap_or("{}")).map_err(|e| format!("The parameters are not valid JSON: {e}"))?;
            let tools = list_tools(name, cfg)?;
            let known = tools.iter().find(|t| t["name"].as_str() == Some(tool));
            let known = known.ok_or_else(|| format!("`{name}` has no tool `{tool}`. See: ofch mcp tools {name}"))?;
            if !mcp::is_model_visible(known) {
                return Err(format!("`{tool}` is an app-only MCP tool (`visibility: [\"app\"]`) and cannot be called directly by the agent."));
            }
            if mcp::changes_something(known) && !always_allowed(cfg, tool) {
                ask(&Change { server: name.into(), tool: tool.into(), args: input.clone() })?;
            }
            if launch.stop.load(Ordering::Relaxed) {
                return Err("The command was stopped.".into());
            }
            let ui_uri = mcp::tool_ui_resource_uri(known);
            let call_id = format!("mcpui-{}", hex::encode(rand::random::<[u8; 6]>()));
            if let (Some(ref uri), Some(ref cb)) = (&ui_uri, &hooks.on_ui_start) {
                cb(&ToolUiStart {
                    call_id: call_id.clone(),
                    server: name.to_string(),
                    tool: known.clone(),
                    resource_uri: uri.clone(),
                    args: input.clone(),
                });
            }
            let outcome = match call_tool(name, cfg, tool, &input) {
                Ok(raw_res) => {
                    let (text, failed) = mcp::result_text(&raw_res);
                    if let (Some(ref uri), Some(ref cb)) = (&ui_uri, &hooks.on_ui_result) {
                        cb(&ToolUiResult {
                            call_id,
                            server: name.to_string(),
                            tool: known.clone(),
                            resource_uri: uri.clone(),
                            args: input,
                            result: raw_res,
                            is_error: failed,
                        });
                    }
                    answers.add(&text);
                    if failed { Err(text) } else { Ok(text) }
                }
                Err(err) => {
                    if let (Some(ref uri), Some(ref cb)) = (&ui_uri, &hooks.on_ui_cancelled) {
                        let reason = if launch.stop.load(Ordering::Relaxed) {
                            "user action".to_string()
                        } else {
                            err.clone()
                        };
                        cb(&ToolUiCancelled {
                            call_id,
                            server: name.to_string(),
                            tool_name: tool.to_string(),
                            resource_uri: uri.clone(),
                            reason,
                        });
                    }
                    Err(err)
                }
            };
            outcome.map_err(|err| maybe_append_schema(name, tool, known, err, shown_schemas))
        }),
        _ => Err("The agent can only use `ofch mcp list`, `tools` and `call`. The user has to do the rest: in a terminal, or in the Mac app under Settings > MCP servers.".into()),
    };
    result.map_or_else(|e| (1, e), |text| (0, text))
}

/// Appends the tool's JSON schema once per `(server, tool)` on argument validation errors so the agent can retry
/// without spending a separate `ofch mcp tools` round-trip.
fn maybe_append_schema(
    server: &str,
    tool_name: &str,
    tool: &Value,
    err: String,
    shown_schemas: &Mutex<HashSet<(String, String)>>,
) -> String {
    if !mcp::is_validation_error(&err) || err.contains("Parameters (JSON schema):") {
        return err;
    }
    let Some(suffix) = mcp::validation_schema_suffix(server, tool_name, tool) else {
        return err;
    };
    let mut seen = shown_schemas.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.insert((server.to_string(), tool_name.to_string())) {
        return err;
    }
    format!("{err}\n{suffix}")
}

/// `"allow": ["CreateIssue"]` or `["*"]` in `mcp.json`, for scripts that nobody watches.
fn always_allowed(cfg: &Value, tool: &str) -> bool {
    cfg["allow"].as_array().is_some_and(|list| list.iter().any(|t| t == tool || t == "*"))
}

/// Runs `ofch mcp <args>` for the agent. `None` if no harness started this command, or if it is gone.
pub fn pass_on(args: &[String]) -> Option<i32> {
    let mut stream = TcpStream::connect(std::env::var(ADDRESS_VAR).ok()?).ok()?;
    writeln!(stream, "{}", json!({ "token": std::env::var(TOKEN_VAR).ok()?, "args": args })).ok()?;
    let mut raw = String::new();
    let _ = stream.read_to_string(&mut raw);
    let Ok(reply) = serde_json::from_str::<Value>(&raw) else {
        eprintln!("The harness did not answer.");
        return Some(1);
    };
    let (code, text) = (reply["code"].as_i64().unwrap_or(1) as i32, reply["text"].as_str().unwrap_or(""));
    // No `println!`: it panics when the reader has seen enough, as in `| head`
    let _ = if code == 0 { writeln!(std::io::stdout(), "{text}") } else { writeln!(std::io::stderr(), "{text}") };
    Some(code)
}
