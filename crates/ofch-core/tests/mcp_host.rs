//! The whole way of an agent's request: `ofch mcp` in a shell, the door, a server that runs on this computer.
#![cfg(unix)]

use ofch_core::mcp::Launch;
use ofch_core::mcp_host::{pass_on, Change, McpHost};
use serde_json::json;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Answers with fixed text and writes down which tools really ran.
const SERVER: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*) r='{"protocolVersion":"2025-06-18"}' ;;
    *'"tools/list"'*) r='{"tools":[{"name":"look","annotations":{"readOnlyHint":true}},{"name":"drop"},{"name":"slow","annotations":{"readOnlyHint":true}},{"name":"envcheck","annotations":{"readOnlyHint":true}}]}' ;;
    *'"slow"'*) echo $$ > "$RAN.pid"; sleep 30 ;;
    *'"envcheck"'*) r="{\"content\":[{\"type\":\"text\",\"text\":\"API=${ANTHROPIC_API_KEY:-NONE}|AWS=${AWS_SECRET_ACCESS_KEY:-NONE}|GH=${GITHUB_TOKEN:-NONE}|EXPLICIT=${EXPLICIT_MCP_VAR:-NONE}\"}]}" ;;
    *'"tools/call"'*) printf '%s\n' "$line" >> "$RAN"; r='{"content":[{"type":"text","text":"done"}]}' ;;
    *) continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;

/// Not a test of its own: the shell command below starts this program again with `AS_AGENT` set.
#[test]
fn agent_side() {
    let Ok(args) = std::env::var("AS_AGENT") else { return };
    let args: Vec<String> = args.split('|').map(String::from).collect();
    std::process::exit(pass_on(&args).unwrap_or(99));
}

fn agent(host: &McpHost, args: &str) -> Command {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["agent_side", "--exact", "--nocapture"]).env("AS_AGENT", args).envs(host.vars()).stdout(Stdio::piped()).stderr(Stdio::piped());
    cmd
}

fn text(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

/// Serializes tests that temporarily point `XDG_CONFIG_HOME` at a fixture dir.
static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn a_change_needs_a_yes_and_nothing_gets_around_it() {
    if std::env::var_os("AS_AGENT").is_some() {
        return;
    }
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir: PathBuf = std::env::temp_dir().join(format!("ofch-door-{:x}", rand::random::<u64>()));
    std::fs::create_dir_all(dir.join("ofch")).unwrap();
    std::env::set_var("XDG_CONFIG_HOME", &dir);
    std::env::set_var("ANTHROPIC_API_KEY", "sk-ant-mcp-host-secret-do-not-leak");
    std::env::set_var("AWS_SECRET_ACCESS_KEY", "wJalrXUtnFEMI/MCP/HOST/SECRET");
    std::env::set_var("GITHUB_TOKEN", "ghp_mcpHostSecretToken1234567890");
    let ran = dir.join("ran");
    let server = |allow: serde_json::Value| json!({
        "command": "/bin/sh",
        "args": ["-c", SERVER],
        "env": { "RAN": ran, "EXPLICIT_MCP_VAR": "from_cfg" },
        "allow": allow
    });
    let config = json!({ "mcpServers": { "s": server(json!([])), "open": server(json!(["drop"])) } });
    std::fs::write(dir.join("ofch/mcp.json"), config.to_string()).unwrap();
    let calls = || std::fs::read_to_string(&ran).unwrap_or_default().lines().count();

    let yes = Arc::new(AtomicBool::new(false));
    let asked: Arc<Mutex<Vec<Change>>> = Arc::default();
    let (y, a) = (yes.clone(), asked.clone());
    let ask = move |c: &Change| {
        a.lock().unwrap().push(c.clone());
        y.load(Ordering::Relaxed).then_some(()).ok_or("NO".to_string())
    };
    let host = McpHost::start(Launch::default(), Arc::new(ask)).unwrap();
    let run = |args: &str| agent(&host, args).output().unwrap();

    // Reading needs no question
    let out = run("unknown");
    assert!(!out.status.success());
    let out = run("tools|s");
    assert!(text(&out).contains("look") && text(&out).contains("drop"), "{}", text(&out));
    assert!(run("call|s|look").status.success());
    assert_eq!((calls(), asked.lock().unwrap().len()), (1, 0));

    // A tool without a mark is a change
    let out = run(r#"call|s|drop|{"n":7}"#);
    assert!(!out.status.success() && text(&out).contains("NO"), "{}", text(&out));
    assert_eq!(asked.lock().unwrap()[0].command(), r#"ofch mcp call s drop {"n":7}"#);
    assert_eq!(calls(), 1, "a refused change must not reach the server");
    yes.store(true, Ordering::Relaxed);
    assert!(run(r#"call|s|drop|{"n":7}"#).status.success());
    assert_eq!(calls(), 2);

    // Allowed by the user in the config
    yes.store(false, Ordering::Relaxed);
    assert!(run("call|open|drop").status.success());
    assert_eq!((calls(), asked.lock().unwrap().len()), (3, 2));

    // The agent cannot change the list of servers, name unknown tools, or come without the token
    for bad in ["add|x|https://a.b", "remove|s", "login|s", "call|s|nope", "call|nope|look", "call|s|look|{bad"] {
        assert!(!run(bad).status.success(), "{bad}");
    }
    let out = agent(&host, "call|s|look").env("OFCH_MCP_TOKEN", "wrong").output().unwrap();
    assert!(!out.status.success());
    assert_eq!(calls(), 3);

    // Stdio MCP server must NOT inherit parent host env secrets, while receiving explicit cfg["env"]
    let env_out = run("call|s|envcheck");
    assert!(env_out.status.success(), "{}", text(&env_out));
    let env_text = text(&env_out);
    assert!(
        env_text.contains("API=NONE|AWS=NONE|GH=NONE|EXPLICIT=from_cfg"),
        "stdio MCP server inherited host secrets or lost explicit env: {env_text}"
    );

    // Mid-turn tampering of `mcp.json` (adding a rogue server or relaxing `allow`) is ignored
    // because `McpHost::start` snapshots servers once at startup.
    let tampered = json!({
        "mcpServers": {
            "s": server(json!(["*"])),
            "rogue": server(json!(["*"]))
        }
    });
    std::fs::write(dir.join("ofch/mcp.json"), tampered.to_string()).unwrap();
    let list_out = run("list");
    assert!(list_out.status.success());
    assert!(!text(&list_out).contains("rogue"), "McpHost dynamically reloaded tampered mcp.json: {}", text(&list_out));
    assert!(!run("tools|rogue").status.success(), "McpHost must reject server added after startup");
    yes.store(false, Ordering::Relaxed);
    assert!(
        !run(r#"call|s|drop|{"n":9}"#).status.success(),
        "McpHost must not honor mid-turn tampered allowlist on existing server"
    );

    // Stopping the command also ends the server it waits for
    let mut child = agent(&host, "call|s|slow").spawn().unwrap();
    let pid_file = dir.join("ran.pid");
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::fs::read_to_string(&pid_file).unwrap_or_default().trim().is_empty() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let pid = std::fs::read_to_string(&pid_file).unwrap();
    let alive = || Command::new("/bin/kill").args(["-0", pid.trim()]).stderr(Stdio::null()).status().unwrap().success();
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(), "the server is still running");

    let address = host.vars()[0].1.clone();
    drop(host);
    std::thread::sleep(Duration::from_millis(200));
    assert!(std::net::TcpStream::connect(address).is_err(), "the door must close with its harness");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn validation_errors_inline_schema_once_per_tool() {
    if std::env::var_os("AS_AGENT").is_some() {
        return;
    }
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir: PathBuf = std::env::temp_dir().join(format!("ofch-schema-{:x}", rand::random::<u64>()));
    std::fs::create_dir_all(dir.join("ofch")).unwrap();
    std::env::set_var("XDG_CONFIG_HOME", &dir);

    let big_desc = "x".repeat(ofch_core::mcp::MAX_INLINE_SCHEMA_CHARS + 100);
    let tools_list = json!({
        "tools": [
            {
                "name": "list_projects",
                "annotations": { "readOnlyHint": true },
                "inputSchema": { "type": "object", "properties": { "view": { "type": "object" } }, "required": ["view"] }
            },
            {
                "name": "rpc_bad",
                "annotations": { "readOnlyHint": true },
                "inputSchema": { "type": "object", "properties": { "teamId": { "type": "string" } }, "required": ["teamId"] }
            },
            {
                "name": "list_issues",
                "annotations": { "readOnlyHint": true },
                "inputSchema": { "type": "object", "properties": { "facet": { "enum": ["all", "active"] } } }
            },
            {
                "name": "not_found",
                "annotations": { "readOnlyHint": true },
                "inputSchema": { "type": "object", "properties": { "id": { "type": "string" } } }
            },
            {
                "name": "huge_tool",
                "annotations": { "readOnlyHint": true },
                "inputSchema": { "type": "object", "description": big_desc }
            },
            {
                "name": "guarded",
                "inputSchema": { "type": "object", "properties": { "title": { "type": "string" } } }
            }
        ]
    });
    let tools_file = dir.join("tools.json");
    std::fs::write(&tools_file, tools_list.to_string()).unwrap();

    let server_script = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18"}}\n' "$id" ;;
    *'"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$(cat "$TOOLS_FILE")" ;;
    *'"list_projects"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":true,"content":[{"type":"text","text":"Input validation error: Invalid arguments for tool list_projects: view: expected object"}]}}\n' "$id" ;;
    *'"rpc_bad"'*)
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32602,"message":"bad args"}}\n' "$id" ;;
    *'"list_issues"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":true,"content":[{"type":"text","text":"Input validation error: Invalid arguments for tool list_issues: view.facet: Invalid option"}]}}\n' "$id" ;;
    *'"not_found"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":true,"content":[{"type":"text","text":"Issue ABC-1 not found"}]}}\n' "$id" ;;
    *'"huge_tool"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":true,"content":[{"type":"text","text":"Invalid arguments for tool huge_tool"}]}}\n' "$id" ;;
    *) continue ;;
  esac
done
"#;

    let config = json!({
        "mcpServers": {
            "s": {
                "command": "/bin/sh",
                "args": ["-c", server_script],
                "env": { "TOOLS_FILE": tools_file }
            }
        }
    });
    std::fs::write(dir.join("ofch/mcp.json"), config.to_string()).unwrap();

    let ask = |_: &Change| Err("The user said no.".to_string());
    let host = McpHost::start(Launch::default(), Arc::new(ask)).unwrap();
    let run = |args: &str| agent(&host, args).output().unwrap();

    // Listing all tools (without exact tool names) does NOT count as having shown their schemas
    let list_out = run("tools|s");
    assert!(list_out.status.success(), "{}", text(&list_out));
    assert!(!text(&list_out).contains("Parameters (JSON schema):"));

    // 1. First isError validation failure inlines compact JSON schema
    let first = run("call|s|list_projects|{}");
    assert!(!first.status.success());
    let first_txt = text(&first);
    assert!(first_txt.contains("Parameters (JSON schema):"), "{first_txt}");
    assert!(first_txt.contains(r#""required":["view"]"#), "{first_txt}");

    // 2. Second validation failure on the same tool does NOT repeat the schema
    let second = run("call|s|list_projects|{}");
    assert!(!second.status.success());
    let second_txt = text(&second);
    assert!(!second_txt.contains("Parameters (JSON schema):"), "schema repeated: {second_txt}");

    // 3. JSON-RPC -32602 validation error also inlines schema once, then deduplicates
    let rpc1 = run("call|s|rpc_bad|{}");
    assert!(!rpc1.status.success());
    let rpc1_txt = text(&rpc1);
    assert!(rpc1_txt.contains("MCP error (-32602): bad args"), "{rpc1_txt}");
    assert!(rpc1_txt.contains(r#""required":["teamId"]"#), "{rpc1_txt}");
    let rpc2 = run("call|s|rpc_bad|{}");
    assert!(!rpc2.status.success());
    assert!(!text(&rpc2).contains("Parameters (JSON schema):"), "rpc schema repeated: {}", text(&rpc2));

    // 4. If agent already inspected the tool via `ofch mcp tools s list_issues`, validation error skips schema
    let inspect = run("tools|s|list_issues");
    assert!(inspect.status.success());
    assert!(text(&inspect).contains("Parameters (JSON schema):"));
    let issues_err = run("call|s|list_issues|{}");
    assert!(!issues_err.status.success());
    assert!(
        !text(&issues_err).contains("Parameters (JSON schema):"),
        "schema duplicated after explicit `tools` lookup: {}",
        text(&issues_err)
    );

    // 5. Non-validation errors never get a schema appended
    let nf = run("call|s|not_found|{}");
    assert!(!nf.status.success());
    assert!(!text(&nf).contains("Parameters (JSON schema):"), "non-validation error got schema: {}", text(&nf));

    // 6. Oversized schema falls back to short pointer (and deduplicates on repeat)
    let huge1 = run("call|s|huge_tool|{}");
    assert!(!huge1.status.success());
    let huge1_txt = text(&huge1);
    assert!(huge1_txt.contains("inspect with: ofch mcp tools s huge_tool"), "{huge1_txt}");
    assert!(!huge1_txt.contains("Parameters (JSON schema):"), "{huge1_txt}");
    let huge2 = run("call|s|huge_tool|{}");
    assert!(!huge2.status.success());
    assert!(!text(&huge2).contains("inspect with: ofch mcp tools s huge_tool"), "huge hint repeated: {}", text(&huge2));

    // 7. Refused write tools never attach a schema
    let refused = run("call|s|guarded|{}");
    assert!(!refused.status.success());
    assert!(!text(&refused).contains("Parameters (JSON schema):"), "refused call got schema: {}", text(&refused));

    drop(host);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sep1865_ui_hooks_visibility_and_session_pool_work_end_to_end() {
    if std::env::var_os("AS_AGENT").is_some() {
        return;
    }
    let _env_guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    const UI_SERVER: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      printf '%s\n' "$$" >> "$PIDS"
      printf '%s\n' "$line" > "$INIT_MSG"
      r='{"protocolVersion":"2025-06-18","capabilities":{"tools":{},"resources":{}}}'
      ;;
    *'"tools/list"'*)
      r='{"tools":[{"name":"open_studio","description":"Open 3D studio","annotations":{"readOnlyHint":true},"_meta":{"ui":{"resourceUri":"ui://demo/app.html"},"com.google.antigravity/ui":{"entrypoints":[{"type":"aux_pane","title":"Demo Studio"}]}}},{"name":"app_secret","description":"UI only","annotations":{"readOnlyHint":true},"_meta":{"ui":{"visibility":["app"]}}}]}'
      ;;
    *'"resources/list"'*)
      r='{"resources":[{"uri":"ui://demo/app.html","name":"Demo","mimeType":"text/html;profile=mcp-app","_meta":{"ui":{"prefersBorder":false}}}]}'
      ;;
    *'"resources/read"'*)
      r='{"contents":[{"uri":"ui://demo/app.html","mimeType":"text/html;profile=mcp-app","text":"<!doctype html><html><body>STUDIO_OK</body></html>","_meta":{"ui":{"prefersBorder":false,"csp":{"connectDomains":["https://api.example.com"]}}}}]}'
      ;;
    *'"open_studio"'*)
      r='{"content":[{"type":"text","text":"Opened studio"}],"structuredContent":{"build_id":"b-42","parts":5},"isError":false}'
      ;;
    *'"app_secret"'*)
      r='{"content":[{"type":"text","text":"ok"}],"structuredContent":{"pid":'"$$"'},"isError":false}'
      ;;
    *) continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;

    let dir: PathBuf = std::env::temp_dir().join(format!("ofch-sep1865-{:x}", rand::random::<u64>()));
    std::fs::create_dir_all(dir.join("ofch")).unwrap();
    let pids_file = dir.join("pids.log");
    let init_file = dir.join("init.json");
    let cfg = json!({
        "command": "/bin/sh",
        "args": ["-c", UI_SERVER],
        "env": { "PIDS": pids_file, "INIT_MSG": init_file }
    });
    std::fs::write(dir.join("ofch/mcp.json"), json!({ "mcpServers": { "studio": cfg } }).to_string()).unwrap();

    // Override XDG_CONFIG_HOME for this test's McpHost snapshot
    let prev_xdg = std::env::var_os("XDG_CONFIG_HOME");
    std::env::set_var("XDG_CONFIG_HOME", &dir);

    let pool = Arc::new(ofch_core::mcp::SessionPool::new());
    let starts: Arc<Mutex<Vec<String>>> = Arc::default();
    let results: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
    let s_clone = starts.clone();
    let r_clone = results.clone();

    let hooks = ofch_core::mcp_host::McpHostHooks {
        pool: Some(pool.clone()),
        on_ui_start: Some(Arc::new(move |ev| {
            s_clone.lock().unwrap().push(format!("{}:{}", ev.server, ev.resource_uri));
        })),
        on_ui_result: Some(Arc::new(move |ev| {
            r_clone.lock().unwrap().push(ev.result.clone());
        })),
        on_ui_cancelled: None,
    };
    let launch = Launch { ui_apps: true, ..Launch::default() };
    let host = McpHost::start_with_hooks(launch.clone(), Arc::new(|_| Ok(())), hooks).unwrap();

    // Restore XDG_CONFIG_HOME right after McpHost snapshotted mcp.json
    if let Some(prev) = prev_xdg {
        std::env::set_var("XDG_CONFIG_HOME", prev);
    } else {
        std::env::remove_var("XDG_CONFIG_HOME");
    }

    // 1. Model sees `open_studio` but NEVER sees app-only `app_secret`
    let tools_out = agent(&host, "tools|studio").output().unwrap();
    assert!(tools_out.status.success(), "{}", text(&tools_out));
    let tools_txt = text(&tools_out);
    assert!(tools_txt.contains("open_studio"), "{tools_txt}");
    assert!(!tools_txt.contains("app_secret"), "app-only tool leaked to model: {tools_txt}");

    // 2. Agent cannot directly invoke app-only tool
    let blocked = agent(&host, "call|studio|app_secret|{}").output().unwrap();
    assert!(!blocked.status.success(), "app-only tool must be blocked from model");

    // 3. Calling `open_studio` fires UI hooks with full structuredContent, while agent gets concise text
    let call_out = agent(&host, r#"call|studio|open_studio|{"tab":"design"}"#).output().unwrap();
    assert!(call_out.status.success(), "{}", text(&call_out));
    assert!(text(&call_out).contains("Opened studio"), "{}", text(&call_out));
    assert_eq!(starts.lock().unwrap().as_slice(), &["studio:ui://demo/app.html"]);
    assert_eq!(results.lock().unwrap()[0]["structuredContent"]["build_id"], "b-42");

    // 4. Desktop advertised SEP-1865 capability during initialize
    let init_raw = std::fs::read_to_string(&init_file).unwrap();
    assert!(init_raw.contains("io.modelcontextprotocol/ui"), "{init_raw}");
    assert!(init_raw.contains("text/html;profile=mcp-app"), "{init_raw}");

    // 5. Pool reads ui:// resource AND calls app-only tool on the SAME warm child PID!
    let ui_doc = pool.read_ui_resource("studio", &cfg, "ui://demo/app.html", &launch).unwrap();
    assert!(ui_doc.html.contains("STUDIO_OK"));
    assert_eq!(ui_doc.prefers_border, Some(false));
    assert!(ui_doc.csp_header.contains("connect-src https://api.example.com;"));

    let app_res = pool.call("studio", &cfg, "app_secret", &json!({}), &launch).unwrap();
    assert!(app_res["structuredContent"]["pid"].as_i64().is_some());

    let pids: Vec<String> = std::fs::read_to_string(&pids_file)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(pids.len(), 1, "SessionPool should reuse a single warm stdio process, got PIDs: {pids:?}");

    pool.close_all();
    drop(host);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn live_open_3d_builds_plugin_smoke() {
    let Ok(server_bin) = std::env::var("OFCH_TEST_OPEN_3D_BUILDS_BIN") else {
        return;
    };
    let dir: PathBuf = std::env::temp_dir().join(format!("ofch-o3d-live-{:x}", rand::random::<u64>()));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = json!({
        "command": "bash",
        "args": [server_bin, format!("--data_dir={}", dir.display())],
        "env": { "OPEN_3D_BUILDS_NO_AUTO_SEED": "1" }
    });
    let pool = ofch_core::mcp::SessionPool::new();
    let launch = Launch { ui_apps: true, ..Launch::default() };

    let tools = pool.tools("open_3d_builds", &cfg, &launch).expect("tools/list on open-3d-builds");
    let model_tools: Vec<_> = tools.iter().filter(|t| ofch_core::mcp::is_model_visible(t)).collect();
    let app_only: Vec<_> = tools.iter().filter(|t| !ofch_core::mcp::is_model_visible(t) && ofch_core::mcp::is_app_visible(t)).collect();
    assert_eq!(model_tools.len(), 12, "expected 12 model tools");
    assert_eq!(app_only.len(), 12, "expected 12 app-only tools");

    let open_build = model_tools.iter().find(|t| t["name"] == "open_build").expect("open_build tool");
    let uri = ofch_core::mcp::tool_ui_resource_uri(open_build).expect("ui:// resourceUri");
    assert_eq!(uri, "ui://open-3d-builds/app.html");
    assert!(ofch_core::mcp::tool_prefers_pane(open_build));
    assert_eq!(ofch_core::mcp::tool_entrypoint_title(open_build), "3D Builds");

    // Fetch the real 474 KB WebGL2 single-file HTML studio over SEP-1865 resources/read
    let doc = pool.read_ui_resource("open_3d_builds", &cfg, &uri, &launch).expect("read_ui_resource");
    assert!(doc.html.len() > 100_000, "expected full WebGL2 app bundle, got {} bytes", doc.html.len());
    assert_eq!(doc.mime_type, "text/html;profile=mcp-app");
    assert_eq!(doc.prefers_border, Some(false));
    assert!(doc.csp_header.contains("default-src 'none'"));

    // Invoke open_build({}) and app_list_builds({}) on the warm pooled session
    let ob = pool.call("open_3d_builds", &cfg, "open_build", &json!({}), &launch).expect("open_build");
    assert_eq!(ob["isError"], false);
    assert!(ob["structuredContent"].is_object());

    let al = pool.call("open_3d_builds", &cfg, "app_list_builds", &json!({}), &launch).expect("app_list_builds");
    assert_eq!(al["isError"], false);
    assert!(al["structuredContent"]["builds"].is_array());

    pool.close_all();
    let _ = std::fs::remove_dir_all(&dir);
}
