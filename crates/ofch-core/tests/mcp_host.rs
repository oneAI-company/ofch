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

#[test]
fn a_change_needs_a_yes_and_nothing_gets_around_it() {
    if std::env::var_os("AS_AGENT").is_some() {
        return;
    }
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
