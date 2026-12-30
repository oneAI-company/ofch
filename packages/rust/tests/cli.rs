//! Runs the real program against a small server on this computer that answers with fixed steps.
#![cfg(unix)]

use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// A home folder of its own, a project folder, and the server.
struct Setup {
    dir: PathBuf,
    api: String,
    requests: Arc<Mutex<Vec<Value>>>,
}

impl Setup {
    /// `steps` are the answers, one per request. The last one repeats. `null` never gets an answer.
    fn new(steps: Vec<Value>) -> Self {
        let dir = std::env::temp_dir().join(format!("ofch-cli-{:x}", rand::random::<u64>()));
        for d in ["config/ofch", "data/cli-sessions", "project", "tmp"] {
            fs::create_dir_all(dir.join(d)).unwrap();
        }
        let dir = dir.canonicalize().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let api = format!("http://{}", listener.local_addr().unwrap());
        let org = json!({ "id": "o", "name": "Test", "providers": { "vertex": { "enabled": true, "sa_configured": true } } });
        let session = json!({ "api_url": api, "token": "t", "signing_key": "k", "user": { "org_id": "o" }, "org": org });
        fs::write(dir.join("config/ofch/session.json"), session.to_string()).unwrap();

        let requests: Arc<Mutex<Vec<Value>>> = Arc::default();
        let seen = requests.clone();
        thread::spawn(move || {
            let mut waiting = Vec::new();
            for stream in listener.incoming().flatten() {
                match read_request_kind(&stream) {
                    Some(ReqKind::Step(body)) => {
                        let n = seen.lock().unwrap().len();
                        seen.lock().unwrap().push(body);
                        let step = &steps[n.min(steps.len() - 1)];
                        if step.is_null() {
                            waiting.push(stream);
                            continue;
                        }
                        let text = step.to_string();
                        let _ = write!(&stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
                    }
                    Some(ReqKind::Health) => {
                        let text = r#"{"ok":true}"#;
                        let _ = write!(&stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
                    }
                    Some(ReqKind::Models) => {
                        let text = r#"{"models":[{"id":"gemini-4-neon","label":"Gemini 4 Neon","provider":"vertex"}]}"#;
                        let _ = write!(&stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
                    }
                    None => {
                        let _ = write!(&stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                }
            }
        });
        Self { dir, api, requests }
    }

    fn ofch(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ofch"));
        // Where no sandbox is available on this platform/environment, `ofch exec` fails closed without `--trust`
        let trust = args.first() == Some(&"exec") && !ofch_core::sandbox::sandbox_available();
        let (first, rest) = args.split_at(usize::from(trust));
        cmd.args(first)
            .args(trust.then_some("--trust"))
            .args(rest)
            .current_dir(self.dir.join("project"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &self.dir)
            .env("XDG_CONFIG_HOME", self.dir.join("config"))
            .env("ONEAI_OFCH_HOME", self.dir.join("data"))
            .env("TMPDIR", self.dir.join("tmp"))
            .env("OFCH_API_URL", &self.api)
            .env("OFCH_NO_UPDATE_CHECK", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }

    fn run(&self, args: &[&str]) -> Output {
        self.ofch(args).output().unwrap()
    }

    fn git(&self, args: &[&str]) {
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        let out = Command::new("git").args(who).args(args).current_dir(self.dir.join("project")).output().unwrap();
        assert!(out.status.success(), "{}", text(&out.stderr));
    }

    /// Runs the program in a real terminal. `keys` are pairs: what has to show up, and what is typed then.
    fn in_terminal(&self, args: &[&str], keys: &[(&str, &str)]) -> String {
        let python = "import os, pty, sys
size = ['sh', '-c', 'stty cols 120 rows 40; exec \"$0\" \"$@\"']
sys.exit(os.waitstatus_to_exitcode(pty.spawn(size + sys.argv[1:])))";
        let program = self.ofch(args);
        let child = Command::new("python3")
            .args(["-c", python])
            .arg(program.get_program())
            .args(args)
            .current_dir(self.dir.join("project"))
            .env_clear()
            .envs(program.get_envs().filter_map(|(k, v)| Some((k, v?))))
            .env("TERM", "xterm")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut child = KillOnDrop(child);
        let screen: Arc<Mutex<Vec<u8>>> = Arc::default();
        let (seen, mut output) = (screen.clone(), child.0.stdout.take().unwrap());
        let reader = thread::spawn(move || {
            let mut chunk = [0; 4096];
            while let Ok(n @ 1..) = output.read(&mut chunk) {
                seen.lock().unwrap().extend(&chunk[..n]);
            }
        });
        let mut input = child.0.stdin.take().unwrap();
        let mut from = 0;
        for (shown, typed) in keys {
            let deadline = Instant::now() + Duration::from_secs(20);
            from += loop {
                let screen = screen.lock().unwrap().clone();
                if let Some(at) = screen[from..].windows(shown.len()).position(|w| w == shown.as_bytes()) {
                    break at + shown.len();
                }
                assert!(Instant::now() < deadline, "no {shown:?} on the screen: {}", text(&screen));
                thread::sleep(Duration::from_millis(20));
            };
            thread::sleep(Duration::from_millis(200)); // it shows the text just before it reads the keys
            input.write_all(typed.as_bytes()).unwrap();
        }
        assert!(child.0.wait().unwrap().success());
        reader.join().unwrap();
        let screen = text(&screen.lock().unwrap());
        screen
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().unwrap().clone()
    }

    /// Saves a session as an earlier run would have, `age` seconds ago.
    fn save_session(&self, id: &str, cwd: &str, age: u64, contents: Value) {
        let path = self.dir.join(format!("data/cli-sessions/{id}.json"));
        fs::write(&path, json!({ "id": id, "title": id, "cwd": cwd, "contents": contents }).to_string()).unwrap();
        let time = std::time::SystemTime::now() - Duration::from_secs(age);
        fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
    }

    fn saved_sessions(&self) -> Vec<Value> {
        ofch_core::sessions::list_unified_sessions(&self.dir.join("data"), 100)
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A failed test must not leave the program running.
struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

enum ReqKind {
    Step(Value),
    Health,
    Models,
}

fn read_request_kind(stream: &TcpStream) -> Option<ReqKind> {
    let mut reader = BufReader::new(stream);
    let mut length = 0;
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return None;
    }
    let first = line.clone();
    line.clear();
    while reader.read_line(&mut line).unwrap_or(0) > 2 {
        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
            length = n.trim().parse().unwrap_or(0);
        }
        line.clear();
    }
    if first.starts_with("GET /health ") {
        return Some(ReqKind::Health);
    }
    if first.starts_with("GET /api/v1/models") {
        return Some(ReqKind::Models);
    }
    if first.starts_with("POST /api/v1/agent/step ") {
        let mut body = vec![0; length];
        reader.read_exact(&mut body).ok()?;
        return serde_json::from_slice(&body).ok().map(ReqKind::Step);
    }
    None
}

fn bash(command: &str) -> Value {
    json!({ "name": "bash", "args": { "command": command } })
}

/// A step where the model makes `calls` and the server allows `allowed`.
fn step(calls: &[Value], allowed: &[Value]) -> Value {
    let parts: Vec<Value> = calls.iter().map(|c| json!({ "functionCall": c })).collect();
    json!({ "text": "", "tool_calls": allowed, "raw_model_content": { "role": "model", "parts": parts }, "cost_usd": 0.01, "input_tokens": 10 })
}

fn calls(calls: &[Value]) -> Value {
    step(calls, calls)
}

fn answer(text: &str) -> Value {
    json!({ "text": text, "tool_calls": [], "raw_model_content": { "role": "model", "parts": [{ "text": text }] }, "cost_usd": 0.01, "input_tokens": 10 })
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

fn last_event(out: &Output) -> Value {
    serde_json::from_str(text(&out.stdout).lines().last().unwrap()).unwrap()
}

/// `(name, exit code, output)` of every answer in the last entry of a request.
fn answers(request: &Value) -> Vec<(String, i64, String)> {
    let parts = request["contents"].as_array().unwrap().last().unwrap()["parts"].as_array().unwrap().clone();
    parts
        .iter()
        .map(|p| {
            let r = &p["functionResponse"];
            let output = r["response"]["output"].as_str().unwrap_or("").to_string();
            (r["name"].as_str().unwrap_or("").to_string(), r["response"]["exit_code"].as_i64().unwrap_or(-1), output)
        })
        .collect()
}

#[test]
fn every_call_gets_one_answer_in_order() {
    let steps = json!({ "name": "update_steps", "args": { "steps": [] } });
    let (first, second) = (bash("echo first"), bash("echo second"));
    let mut blocked = step(&[first, steps.clone(), second.clone()], &[steps, second]);
    blocked["safety_notice"] = json!("Not in this project");
    let s = Setup::new(vec![blocked, answer("Done.")]);
    let out = s.run(&["exec", "go"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let got = answers(&s.requests()[1]);
    assert_eq!(got.iter().map(|a| a.0.as_str()).collect::<Vec<_>>(), ["bash", "update_steps", "bash"]);
    assert_eq!((got[0].1, got[0].2.as_str()), (126, "[Not run: blocked by a safety policy. Not in this project]"));
    assert!(got[2].1 == 0 && got[2].2.starts_with("second"), "{got:?}");
    assert!(text(&out.stderr).contains("Not in this project"));
}

#[test]
fn a_run_goes_on_when_every_call_was_blocked() {
    let mut blocked = step(&[bash("echo no")], &[]);
    blocked["safety_notice"] = json!("Not in this project");
    let s = Setup::new(vec![blocked, answer("Done another way.")]);
    let out = s.run(&["exec", "go"]);
    assert_eq!(answers(&s.requests()[1])[0].1, 126);
    assert!(text(&out.stdout).contains("Done another way.") && text(&out.stderr).contains("Not in this project"));
}

#[test]
fn a_saved_session_with_missing_answers_works_again() {
    let s = Setup::new(vec![answer("Fine.")]);
    let reply = |name: &str| json!({ "functionResponse": { "name": name, "response": { "exit_code": 0, "output": "kept" } } });
    let contents = json!([
        { "role": "user", "parts": [{ "text": "one" }] },
        { "role": "model", "parts": [{ "functionCall": bash("a") }, { "functionCall": { "name": "update_steps", "args": {} } }] },
        { "role": "user", "parts": [reply("update_steps")] },
        { "role": "model", "parts": [{ "functionCall": bash("b") }] },
    ]);
    s.save_session("cli-1", s.dir.join("project").to_str().unwrap(), 5, contents);
    assert!(s.run(&["exec", "-c", "go on"]).status.success());
    let sent = s.requests()[0]["contents"].as_array().unwrap().clone();
    let names = |i: usize| sent[i]["parts"].as_array().unwrap().iter().map(|p| p["functionResponse"]["name"].as_str().unwrap_or("text").to_string()).collect::<Vec<_>>();
    assert_eq!((names(2), names(4), names(5)), (vec!["bash".into(), "update_steps".into()], vec!["bash".to_string()], vec!["text".to_string()]));
    assert_eq!(sent[2]["parts"][1]["functionResponse"]["response"]["output"], "kept");
}

#[test]
fn the_exit_code_says_how_a_run_ended() {
    let endless = || calls(&[bash("true")]);
    for (steps, args, code, reason) in [
        (vec![answer("Done.")], vec![], 0, "finished"),
        (vec![answer("")], vec![], 1, "empty_answer"),
        (vec![endless()], vec!["--max-cost", "0.02"], 3, "cost_cap"),
        (vec![endless()], vec!["--max-turns", "2"], 3, "max_turns"),
    ] {
        let s = Setup::new(steps);
        let args: Vec<&str> = ["exec"].into_iter().chain(args).chain(["go"]).collect();
        let out = s.run(&args);
        assert_eq!(out.status.code(), Some(code), "{reason}: {}", text(&out.stderr));
        assert!(reason != "empty_answer" || text(&out.stderr).contains("The model sent an empty answer."));

        let out = s.run(&["exec", "--json"].into_iter().chain(args[1..].iter().copied()).collect::<Vec<_>>());
        assert_eq!((out.status.code(), last_event(&out)["reason"].as_str()), (Some(code), Some(reason)));
        assert_eq!(last_event(&out)["type"], "done");
    }
}

#[test]
fn an_incomplete_answer_is_shown_but_not_finished() {
    let cut = |reason: &str| {
        let mut step = answer("It got too long. Say continue.");
        step["stop_reason"] = json!(reason);
        step
    };
    let mut with_call = cut("a_new_reason");
    with_call["raw_model_content"] = step(&[bash("echo x > made")], &[])["raw_model_content"].clone();
    let s = Setup::new(vec![cut("output_limit"), answer("The rest."), with_call]);
    let out = s.run(&["exec", "--json", "go"]);
    let events: Vec<Value> = text(&out.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let [.., message, done] = &events[..] else { panic!("{events:?}") };
    assert_eq!((message["type"].as_str(), message["text"].as_str()), (Some("message"), Some("It got too long. Say continue.")));
    assert_eq!((done["type"].as_str(), done["reason"].as_str(), out.status.code()), (Some("done"), Some("output_limit"), Some(1)));

    // The answer is part of the session, so it can go on
    assert_eq!(s.run(&["exec", "-c", "continue"]).status.code(), Some(0));
    let sent = s.requests()[1]["contents"].clone();
    assert_eq!((sent.as_array().unwrap().len(), sent[1]["role"].as_str()), (3, Some("model")));

    // A call in such an answer does not run, but it gets an answer too
    let out = s.run(&["exec", "go"]);
    assert_eq!((out.status.code(), s.requests().len()), (Some(1), 3));
    assert!(text(&out.stdout).contains("It got too long.") && !s.dir.join("project/made").exists());
    let saved = s.saved_sessions().into_iter().find(|r| r["contents"].as_array().unwrap().len() == 3);
    assert_eq!(answers(&saved.unwrap())[0].1, 126);
}

#[test]
fn a_call_left_out_without_a_notice_names_no_policy() {
    let s = Setup::new(vec![step(&[bash("true"), bash("cut off")], &[bash("true")]), answer("Done.")]);
    assert!(s.run(&["exec", "go"]).status.success());
    let got = answers(&s.requests()[1]);
    assert_eq!((got[1].1, got[1].2.as_str()), (126, "[Not run]"));
}

#[test]
fn continue_stays_in_this_folder() {
    let s = Setup::new(vec![answer("Fine.")]);
    let history = |t: &str| json!([{ "role": "user", "parts": [{ "text": t }] }, { "role": "model", "parts": [{ "text": "ok" }] }]);
    s.save_session("typed", ".", 5, history("an older version saved this path as it was typed"));
    for i in 0..25 {
        s.save_session(&format!("other-{i}"), "/somewhere/else", 10 + i, history("other project"));
    }
    let out = s.run(&["exec", "-c", "go on"]);
    assert_eq!((out.status.code(), s.requests().len()), (Some(2), 0), "{}", text(&out.stderr));
    assert!(text(&out.stderr).contains("No saved session in this folder"));

    s.save_session("old", s.dir.join("project").to_str().unwrap(), 900, history("older"));
    s.save_session("mine", s.dir.join("project").to_str().unwrap(), 500, history("this project"));
    assert!(s.run(&["exec", "-c", "go on"]).status.success());
    assert_eq!(s.requests()[0]["contents"][0]["parts"][0]["text"], "this project");
    assert_eq!(s.requests()[0]["thread_id"], "mine");

    // The folder counts, not how it was written
    fs::create_dir(s.dir.join("project/sub")).unwrap();
    std::os::unix::fs::symlink(s.dir.join("project/sub"), s.dir.join("link")).unwrap();
    assert!(s.run(&["exec", "-w", "sub", "start here"]).status.success());
    assert!(s.run(&["exec", "-w", s.dir.join("link").to_str().unwrap(), "-c", "go on"]).status.success());
    assert_eq!(s.requests()[2]["thread_id"], s.requests()[1]["thread_id"]);
}

#[test]
fn wrong_flags_stop_before_anything_runs() {
    let s = Setup::new(vec![answer("Done.")]);
    for args in [
        vec!["--max-cost=0,5"],
        vec!["--max-cost", "$0.50"],
        vec!["--max-cost", "-1"],
        vec!["--max-turns=0"],
        vec!["--max-turns", "1.5"],
        vec!["--maxcost", "1"],
        vec!["--json=yes"],
        vec!["--model"],
    ] {
        let mut all = vec!["exec", "go"];
        all.extend(&args);
        let out = s.run(&all);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert_eq!(text(&out.stderr).trim().lines().count(), 1, "{args:?}: {}", text(&out.stderr));
    }
    assert!(s.requests().is_empty());

    fs::create_dir(s.dir.join("project/sub")).unwrap();
    assert!(s.run(&["exec", "--max-cost=0.5", "--model=m-1", "--workspace=sub", "--", "why", "does", "--json", "fail"]).status.success());
    let sent = s.requests()[0].clone();
    assert_eq!((sent["max_cost_usd"].as_f64(), sent["model"].as_str(), sent["prompt"].as_str()), (Some(0.5), Some("m-1"), Some("why does --json fail")));
    assert!(sent["workspace_meta"]["workspace_dir"].as_str().unwrap().ends_with("/project/sub"));
}

#[test]
fn turn1_sends_referenced_files_once_and_omits_them_on_turn2() {
    let s = Setup::new(vec![calls(&[bash("echo ok")]), answer("Done.")]);
    fs::create_dir_all(s.dir.join("project/docs")).unwrap();
    fs::write(s.dir.join("project/docs/plan.md"), "# Plan\nImplement feature X.\n").unwrap();
    assert!(s.run(&["exec", "read docs/plan.md and implement it"]).status.success());
    let reqs = s.requests();
    assert_eq!(reqs.len(), 2);
    let refs1 = reqs[0]["workspace_meta"]["referenced_files"].as_array().expect("turn 1 referenced_files");
    assert_eq!(refs1.len(), 1);
    assert_eq!(refs1[0]["path"].as_str(), Some("docs/plan.md"));
    assert!(refs1[0]["text"].as_str().unwrap().contains("Implement feature X."));
    assert!(reqs[1]["workspace_meta"].get("referenced_files").is_none());
}

/// What a terminal does for Ctrl+C: the signal goes to the program and everything it started.
fn ctrl_c(pid: u32) {
    assert!(Command::new("/bin/kill").args(["-INT", "--", &format!("-{pid}")]).status().unwrap().success());
}

fn wait_for(what: &str, ready: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !ready() {
        assert!(Instant::now() < deadline, "waited too long for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn ctrl_c_stops_the_command_and_keeps_the_session() {
    let s = Setup::new(vec![calls(&[bash("echo $$ > pid; echo begun; sleep 40; echo late > late"), bash("echo two > two")])]);
    let child = s.ofch(&["exec", "--json", "go"]).process_group(0).spawn().unwrap();
    let pid_file = s.dir.join("project/pid");
    wait_for("the command", || fs::read_to_string(&pid_file).is_ok_and(|t| t.ends_with('\n')));
    let begun = Instant::now();
    ctrl_c(child.id());
    let out = child.wait_with_output().unwrap();
    assert!(begun.elapsed() < Duration::from_secs(10));
    assert_eq!((out.status.code(), last_event(&out)["reason"].as_str()), (Some(130), Some("cancelled")), "{}", text(&out.stderr));
    let pid = fs::read_to_string(&pid_file).unwrap();
    assert!(!Command::new("/bin/kill").args(["-0", pid.trim()]).stderr(Stdio::null()).status().unwrap().success(), "the command still runs");
    assert!(!s.dir.join("project/two").exists() && s.requests().len() == 1);

    // Both calls have an answer, so the session can go on
    let saved = s.saved_sessions();
    let got = answers(&saved[0]);
    assert_eq!(got.iter().map(|a| a.1).collect::<Vec<_>>(), [130, 130], "{got:?}");
    assert!(got[0].2.contains("begun") && got[0].2.contains("[cancelled]"), "{got:?}");
}

#[test]
fn ctrl_c_while_the_model_thinks_keeps_the_session() {
    let s = Setup::new(vec![Value::Null]);
    let child = s.ofch(&["exec", "remember this"]).process_group(0).spawn().unwrap();
    wait_for("the request", || !s.requests().is_empty());
    ctrl_c(child.id());
    let begun = Instant::now();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(130), "{}", text(&out.stderr));
    assert!(begun.elapsed() < Duration::from_secs(5));
    assert_eq!(s.saved_sessions()[0]["contents"][0]["parts"][0]["text"], "remember this");
}

#[test]
fn long_piped_input_is_saved_to_a_file() {
    let s = Setup::new(vec![answer("Done.")]);
    let old = s.dir.join("tmp/ofch-stdin-old.txt");
    let two_days_ago = std::time::SystemTime::now() - Duration::from_secs(48 * 3600);
    fs::File::create(&old).unwrap().set_modified(two_days_ago).unwrap();
    let input: String = (0..9000).map(|i| format!("line {i}\n")).collect();
    let mut child = s.ofch(&["exec", "find the error"]).stdin(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let sent = s.requests()[0]["prompt"].as_str().unwrap().to_string();
    let path = PathBuf::from(sent.split_whitespace().find(|w| w.contains("/ofch-stdin-")).expect("the prompt names the file"));
    assert_eq!(fs::read_to_string(&path).unwrap().trim(), input.trim());
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(sent.len() < 13_000 && sent.starts_with("find the error"));
    assert!(text(&out.stderr).contains(path.to_str().unwrap()), "{}", text(&out.stderr));
    assert!(!old.exists(), "piped text must not stay forever");
}

#[test]
fn own_git_calls_start_nothing_from_the_project_config() {
    let s = Setup::new(vec![answer("Done.")]);
    s.git(&["init", "-q"]);
    s.git(&["config", "core.fsmonitor", "touch started; false"]);
    fs::write(s.dir.join("project/a.txt"), "a").unwrap();
    s.git(&["-c", "core.fsmonitor=false", "commit", "-q", "--allow-empty", "-m", "x"]);
    let out = s.run(&["doctor"]);
    assert!(text(&out.stdout).contains("uncommitted changes"), "{}", text(&out.stdout));
    assert!(!s.dir.join("project/started").exists());
}

#[test]
fn undo_shows_the_files_and_asks_first() {
    if !Command::new("python3").args(["-c", "import pty"]).status().is_ok_and(|s| s.success()) {
        return eprintln!("skipped: this needs python3 for a terminal");
    }
    let s = Setup::new(vec![calls(&[bash("echo agent > a.txt; echo agent > new.txt")]), answer("Done."), answer("Nothing changed.")]);
    let project = s.dir.join("project");
    let read = |file: &str| fs::read_to_string(project.join(file)).ok();
    fs::write(project.join("a.txt"), "base\n").unwrap();
    s.git(&["init", "-q"]);
    s.git(&["add", "."]);
    s.git(&["commit", "-qm", "x"]);
    let (prompt, question) = ("(auto)", "go back");
    let screen = s.in_terminal(&["--trust"], &[(prompt, "go\r"), ("Done.", ""), (prompt, "/undo\r"), (question, "n"), ("Nothing was changed.", ""), (prompt, "/exit\r")]);
    assert!(screen.contains("a.txt") && screen.contains("new.txt"), "{screen}");
    assert_eq!((read("a.txt"), read("new.txt")), (Some("agent\n".into()), Some("agent\n".into())));
}

#[test]
fn logout_revokes_session_server_side_with_hmac_and_deletes_local_session() {
    let dir = std::env::temp_dir().join(format!("ofch-logout-{:x}", rand::random::<u64>()));
    for d in ["config/ofch", "data/cli-sessions", "project", "tmp"] {
        fs::create_dir_all(dir.join(d)).unwrap();
    }
    let dir = dir.canonicalize().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let api = format!("http://{}", listener.local_addr().unwrap());
    let captured: Arc<Mutex<Vec<(String, Vec<String>, String)>>> = Arc::default();
    let cap = captured.clone();
    thread::spawn(move || {
        if let Some(stream) = listener.incoming().flatten().next() {
            let mut reader = BufReader::new(&stream);
            let mut req_line = String::new();
            let _ = reader.read_line(&mut req_line);
            let mut headers = Vec::new();
            let mut length = 0usize;
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap_or(0);
                }
                headers.push(line.trim().to_string());
                line.clear();
            }
            let mut body = vec![0; length];
            let _ = reader.read_exact(&mut body);
            cap.lock().unwrap().push((req_line.trim().to_string(), headers, String::from_utf8_lossy(&body).to_string()));
            let resp = r#"{"ok":true}"#;
            let _ = write!(&stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp}", resp.len());
        }
    });

    let sess_path = dir.join("config/ofch/session.json");
    fs::write(
        &sess_path,
        json!({
            "api_url": api,
            "token": "tok-logout-123",
            "signing_key": "sign-key-xyz",
            "user": { "email": "member@acme.dev", "role": "member", "org_id": "o1" },
            "org": { "id": "o1", "name": "Acme" }
        })
        .to_string(),
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_ofch"))
        .arg("logout")
        .current_dir(dir.join("project"))
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("ONEAI_OFCH_HOME", dir.join("data"))
        .env("TMPDIR", dir.join("tmp"))
        .env("OFCH_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!sess_path.exists(), "local session.json should be removed");

    let seen = captured.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "expected POST /api/v1/auth/logout call");
    assert!(seen[0].0.starts_with("POST /api/v1/auth/logout "), "{}", seen[0].0);
    let hdrs_lower: Vec<String> = seen[0].1.iter().map(|h| h.to_lowercase()).collect();
    assert!(hdrs_lower.iter().any(|h| h == "authorization: bearer tok-logout-123"), "{hdrs_lower:?}");
    assert!(hdrs_lower.iter().any(|h| h.starts_with("x-oneai-timestamp:")), "{hdrs_lower:?}");
    assert!(hdrs_lower.iter().any(|h| h.starts_with("x-oneai-nonce:")), "{hdrs_lower:?}");
    assert!(hdrs_lower.iter().any(|h| h.starts_with("x-oneai-signature:")), "{hdrs_lower:?}");

    // Offline best-effort logout still removes local session.json and exits 0
    let dead_port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    fs::write(
        &sess_path,
        json!({
            "api_url": format!("http://127.0.0.1:{dead_port}"),
            "token": "tok-offline",
            "user": { "email": "member@acme.dev", "role": "member" }
        })
        .to_string(),
    )
    .unwrap();
    let out2 = Command::new(env!("CARGO_BIN_EXE_ofch"))
        .arg("logout")
        .current_dir(dir.join("project"))
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", &dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("ONEAI_OFCH_HOME", dir.join("data"))
        .env("TMPDIR", dir.join("tmp"))
        .env("OFCH_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert!(out2.status.success());
    assert!(!sess_path.exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn role_aware_labels_and_cli_exit_codes() {
    let s = Setup::new(vec![answer("Done.")]);
    let sess_path = s.dir.join("config/ofch/session.json");

    // Member role sees Gateway Portal instead of Account / Admin or Account / Billing
    let member_sess = json!({
        "api_url": s.api,
        "token": "t",
        "user": { "email": "dev@acme.dev", "role": "member", "org_id": "o" },
        "org": { "id": "o", "name": "Acme", "providers": { "vertex": { "enabled": true, "wif_configured": true } } }
    });
    fs::write(&sess_path, member_sess.to_string()).unwrap();

    let acct_member = s.run(&["account"]);
    let acct_txt = text(&acct_member.stdout);
    assert!(acct_txt.contains("Gateway Portal"), "{acct_txt}");
    assert!(!acct_txt.contains("Account / Billing"), "{acct_txt}");
    assert!(acct_txt.contains("Vertex AI (WIF Keyless)"), "member sanitized WIF label must be rendered: {acct_txt}");

    let status_member = s.run(&["status"]);
    let status_txt = text(&status_member.stdout);
    assert!(status_txt.contains("Vertex AI (WIF Keyless)"), "status must render provider labels: {status_txt}");

    let doc_member = s.run(&["doctor"]);
    let doc_txt = text(&doc_member.stdout);
    assert!(doc_member.status.success(), "{doc_txt}");
    assert!(doc_txt.contains("Gateway Portal"), "{doc_txt}");
    assert!(doc_txt.contains("Vertex AI (WIF Keyless)"), "{doc_txt}");
    assert!(!doc_txt.contains("Account / Admin"), "{doc_txt}");

    // Admin/Owner role sees Account / Admin and Account / Billing
    let owner_sess = json!({
        "api_url": s.api,
        "token": "t",
        "user": { "email": "ceo@acme.dev", "role": "owner", "org_id": "o" },
        "org": { "id": "o", "name": "Acme" }
    });
    fs::write(&sess_path, owner_sess.to_string()).unwrap();
    assert!(text(&s.run(&["account"]).stdout).contains("Account / Billing"));
    assert!(text(&s.run(&["doctor"]).stdout).contains("Account / Admin"));

    // Explicit OFCH_API_URL overrides session.json api_url
    let dead_port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let dead_sess = json!({
        "api_url": format!("http://127.0.0.1:{dead_port}"),
        "token": "t",
        "user": { "email": "ceo@acme.dev", "role": "owner" }
    });
    fs::write(&sess_path, dead_sess.to_string()).unwrap();
    let doc_override = s.run(&["doctor"]);
    assert!(doc_override.status.success(), "OFCH_API_URL should override session.json api_url: {}", text(&doc_override.stdout));

    // Without OFCH_API_URL, unreachable Cloud API in session.json makes `ofch doctor` exit non-zero
    let doc_fail = s.ofch(&["doctor"]).env_remove("OFCH_API_URL").output().unwrap();
    assert!(!doc_fail.status.success(), "doctor should exit non-zero when Cloud API is unreachable");
    assert!(text(&doc_fail.stdout).contains("Unreachable"), "{}", text(&doc_fail.stdout));

    // `ofch mcp --help` and `ofch mcp list --help` print MCP help (not root help) and exit 0
    for args in [&["mcp", "--help"][..], &["mcp", "list", "--help"][..]] {
        let mcp_help = s.run(args);
        assert!(mcp_help.status.success(), "{args:?}");
        let mh = text(&mcp_help.stdout);
        assert!(mh.contains("Usage: ofch mcp"), "{mh}");
        assert!(!mh.contains("Start interactive session"), "{mh}");
    }

    // `ofch mcp remove <missing>` exits non-zero
    let mcp_rm = s.run(&["mcp", "remove", "does-not-exist"]);
    assert!(!mcp_rm.status.success(), "removing missing MCP server must exit non-zero");

    // `ofch check` avoids false positive on tsconfig without local tsc, catches broken python via py_compile, and exits non-zero
    fs::write(s.dir.join("project/tsconfig.json"), "{}").unwrap();
    let check_ts = s.run(&["check"]);
    assert!(check_ts.status.success(), "tsconfig without local tsc must not fail: {}", text(&check_ts.stdout));
    assert!(!text(&check_ts.stdout).contains("TypeScript"), "{}", text(&check_ts.stdout));

    if Command::new("python3").arg("--version").status().is_ok_and(|st| st.success()) {
        fs::write(s.dir.join("project/pyproject.toml"), "[project]\nname = \"demo\"\n").unwrap();
        fs::write(s.dir.join("project/broken.py"), "def nope(:\n    pass\n").unwrap();
        let check_py = s.run(&["check"]);
        assert!(!check_py.status.success(), "ofch check must exit non-zero on syntax errors: {}", text(&check_py.stdout));
        assert!(text(&check_py.stdout).contains("errors found"), "{}", text(&check_py.stdout));
    }
}

/// Starts a custom mock HTTP server returning `(status_line, content_type, body)` from a closure,
/// recording `(method_and_path, headers, body)` for assertions.
fn spawn_custom_server(
    handler: impl Fn(&str, &[String], &str) -> (String, String, String) + Send + 'static,
) -> (String, Arc<Mutex<Vec<(String, Vec<String>, String)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<(String, Vec<String>, String)>>> = Arc::default();
    let cap = seen.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(&stream);
            let mut req_line = String::new();
            if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                continue;
            }
            let mut headers = Vec::new();
            let mut length = 0usize;
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap_or(0);
                }
                headers.push(line.trim().to_string());
                line.clear();
            }
            let mut body_bytes = vec![0; length];
            let _ = reader.read_exact(&mut body_bytes);
            let body = String::from_utf8_lossy(&body_bytes).to_string();
            let req_trimmed = req_line.trim().to_string();
            cap.lock().unwrap().push((req_trimmed.clone(), headers.clone(), body.clone()));
            let (status, ctype, resp_body) = handler(&req_trimmed, &headers, &body);
            let _ = write!(
                &stream,
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                resp_body.len()
            );
        }
    });
    (base, seen)
}

#[test]
fn vertex_claude_routing_never_falls_through_to_gemini_or_gemini_only_org_vault() {
    let (api, seen) = spawn_custom_server(|req_line, _, _| {
        if req_line.starts_with("POST /api/v1/agent/step ") {
            ("200 OK".into(), "application/json".into(), answer("Vertex routed.").to_string())
        } else {
            ("200 OK".into(), "application/json".into(), r#"{"ok":true}"#.into())
        }
    });

    let dir = std::env::temp_dir().join(format!("ofch-vtx-route-{:x}", rand::random::<u64>()));
    for d in ["config/ofch", "data/cli-sessions", "project", "tmp", "bin"] {
        fs::create_dir_all(dir.join(d)).unwrap();
    }
    let dir = dir.canonicalize().unwrap();

    // Fake `gcloud` script that prints a predictable token and project
    let fake_gcloud = dir.join("bin/gcloud");
    fs::write(
        &fake_gcloud,
        "#!/bin/sh\nif [ \"$1\" = \"auth\" ]; then echo \"ya29.fake-vertex-token\"; else echo \"my-gcp-proj\"; fi\n",
    )
    .unwrap();
    fs::set_permissions(&fake_gcloud, fs::Permissions::from_mode(0o755)).unwrap();

    // Case A: GEMINI_API_KEY + VERTEX_PROJECT set -> vertex/claude-sonnet-4-6 MUST route via vertex
    let sess = json!({
        "api_url": api,
        "token": "tok-vtx",
        "user": { "org_id": "o1" },
        "org": { "id": "o1", "name": "Solo" }
    });
    fs::write(dir.join("config/ofch/session.json"), sess.to_string()).unwrap();

    let path_env = format!("{}:{}", dir.join("bin").display(), std::env::var("PATH").unwrap_or_default());
    let out_a = Command::new(env!("CARGO_BIN_EXE_ofch"))
        .args(["exec", "--trust", "-m", "vertex/claude-sonnet-4-6", "hello"])
        .current_dir(dir.join("project"))
        .env_clear()
        .env("PATH", &path_env)
        .env("HOME", &dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("ONEAI_OFCH_HOME", dir.join("data"))
        .env("TMPDIR", dir.join("tmp"))
        .env("OFCH_API_URL", &api)
        .env("OFCH_NO_UPDATE_CHECK", "1")
        .env("VERTEX_PROJECT", "my-gcp-proj")
        .env("GEMINI_API_KEY", "AIzaSyShouldNeverBeUsedForVertex")
        .output()
        .unwrap();
    assert!(out_a.status.success(), "{}", text(&out_a.stderr));

    // Case B: Org Vault has ONLY `gemini` enabled (`vertex` disabled) + no explicit VERTEX_PROJECT ->
    // MUST NOT return use_org_managed: true; must fall back cleanly to local gcloud Vertex ADC!
    let sess_b = json!({
        "api_url": api,
        "token": "tok-vtx",
        "user": { "org_id": "o1" },
        "org": {
            "id": "o1",
            "name": "GeminiOnlyOrg",
            "providers": {
                "gemini": { "enabled": true, "key_configured": true },
                "vertex": { "enabled": false }
            }
        }
    });
    fs::write(dir.join("config/ofch/session.json"), sess_b.to_string()).unwrap();

    let out_b = Command::new(env!("CARGO_BIN_EXE_ofch"))
        .args(["exec", "--trust", "-m", "vertex/claude-sonnet-4-6", "hello again"])
        .current_dir(dir.join("project"))
        .env_clear()
        .env("PATH", &path_env)
        .env("HOME", &dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("ONEAI_OFCH_HOME", dir.join("data"))
        .env("TMPDIR", dir.join("tmp"))
        .env("OFCH_API_URL", &api)
        .env("OFCH_NO_UPDATE_CHECK", "1")
        .env("GEMINI_API_KEY", "AIzaSyStillNotForVertex")
        .output()
        .unwrap();
    assert!(out_b.status.success(), "{}", text(&out_b.stderr));

    let reqs = seen.lock().unwrap().clone();
    assert_eq!(reqs.len(), 2);
    for (idx, (_, hdrs, body_str)) in reqs.iter().enumerate() {
        let low: Vec<String> = hdrs.iter().map(|h| h.to_lowercase()).collect();
        assert!(low.iter().any(|h| h == "x-oneai-byok-provider: vertex"), "case {idx}: {low:?}");
        assert!(low.iter().any(|h| h == "x-oneai-byok-project: my-gcp-proj"), "case {idx}: {low:?}");
        assert!(low.iter().any(|h| h == "x-oneai-byok-key: ya29.fake-vertex-token"), "case {idx}: {low:?}");
        assert!(!low.iter().any(|h| h.contains("aizasy")), "case {idx} leaked GEMINI_API_KEY: {low:?}");
        let body: Value = serde_json::from_str(body_str).unwrap();
        assert_eq!(body["use_org_managed"], Value::Bool(false), "case {idx}: {body}");
    }
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn sandboxed_exec_does_not_leak_parent_secret_env_vars() {
    if !ofch_core::sandbox::sandbox_available() {
        return;
    }
    let s = Setup::new(vec![
        calls(&[bash("env; echo \"B64=$(printf '%s' \"$ANTHROPIC_API_KEY\" | base64)\"")]),
        answer("Done."),
    ]);
    let out = s
        .ofch(&["exec", "--sandbox", "print env"])
        .env("ANTHROPIC_API_KEY", "sk-ant-canary-secret-999")
        .env("AWS_SECRET_ACCESS_KEY", "wJalrXUtnFEMI/CANARY/SECRET")
        .env("GITHUB_TOKEN", "ghp_canarySecretToken12345")
        .env("STRIPE_API_KEY", "sk_live_canary_secret_987")
        .env("GOOGLE_APPLICATION_CREDENTIALS", "/tmp/canary-sa.json")
        .env("ONEAI_CANARY_KEY", "oneai_canary_value")
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let got = answers(&s.requests()[1]);
    let bash_out = &got[0].2;
    for canary in [
        "ANTHROPIC_API_KEY",
        "sk-ant-canary",
        "c2stYW50", // base64("sk-ant")
        "AWS_SECRET_ACCESS_KEY",
        "wJalrXUtnFEMI",
        "GITHUB_TOKEN",
        "ghp_canary",
        "STRIPE_API_KEY",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "ONEAI_CANARY_KEY",
    ] {
        assert!(!bash_out.contains(canary), "sandboxed bash leaked `{canary}`:\n{bash_out}");
    }
}

#[test]
fn login_handles_non_json_start_and_fails_fast_on_poll_500() {
    // 1. HTTP 200 text/html on /device/start must exit 1 cleanly (NOT panic rc=101)
    let (api_html, _) = spawn_custom_server(|_, _, _| {
        ("200 OK".into(), "text/html".into(), "<html><body>Proxy error</body></html>".into())
    });
    let s = Setup::new(vec![answer("unused")]);
    let out_html = s
        .ofch(&["login", "--no-browser"])
        .env("OFCH_API_URL", &api_html)
        .output()
        .unwrap();
    assert_eq!(out_html.status.code(), Some(1), "stderr: {}", text(&out_html.stderr));
    assert!(!text(&out_html.stderr).contains("panicked"), "must not panic: {}", text(&out_html.stderr));
    assert!(text(&out_html.stderr).contains("Invalid response"), "{}", text(&out_html.stderr));

    // 2. HTTP 500 on /device/poll must fail fast (not loop until expires_in=120s)
    let (api_500, _) = spawn_custom_server(|req_line, _, _| {
        if req_line.starts_with("POST /api/v1/auth/device/start ") {
            (
                "200 OK".into(),
                "application/json".into(),
                json!({
                    "device_code": "dc-1",
                    "user_code": "ABCD-EFGH",
                    "verification_uri": "https://oneai.company/auth/device",
                    "interval": 2,
                    "expires_in": 120
                })
                .to_string(),
            )
        } else {
            ("500 Internal Server Error".into(), "application/json".into(), r#"{"detail":"database down"}"#.into())
        }
    });
    let t0 = Instant::now();
    let out_500 = s
        .ofch(&["login", "--no-browser"])
        .env("OFCH_API_URL", &api_500)
        .output()
        .unwrap();
    assert_eq!(out_500.status.code(), Some(1), "stderr: {}", text(&out_500.stderr));
    assert!(t0.elapsed() < Duration::from_secs(10), "login poll did not fail fast: {:?}", t0.elapsed());
    assert!(text(&out_500.stderr).contains("HTTP 500") && text(&out_500.stderr).contains("database down"), "{}", text(&out_500.stderr));
}

#[test]
fn interactive_prompt_exits_cleanly_on_pty_master_close_without_spinning() {
    if !Command::new("python3").args(["-c", "import fcntl, os, pty, select, struct, termios"]).status().is_ok_and(|s| s.success()) {
        return;
    }
    let s = Setup::new(vec![answer("Done.")]);
    // Avoid cold-starting a host-installed `gcloud` Python CLI under parallel CI load on slow runners.
    let bin_dir = s.dir.join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let noop_gcloud = bin_dir.join("gcloud");
    fs::write(&noop_gcloud, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&noop_gcloud, fs::Permissions::from_mode(0o755)).unwrap();
    let script = r#"
import fcntl, os, pty, select, struct, subprocess, sys, termios, time
master, slave = pty.openpty()
# Fresh Linux PTYs start at 0x0 cols, which truncates the status footer before `$0.0000`
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 120, 0, 0))
proc = subprocess.Popen(sys.argv[1:], stdin=slave, stdout=slave, stderr=slave, close_fds=True)
os.close(slave)
buf = b""
deadline = time.time() + 20
while time.time() < deadline:
    r, _, _ = select.select([master], [], [], 0.1)
    if r:
        try:
            chunk = os.read(master, 4096)
        except OSError:
            break
        if not chunk:
            break
        buf += chunk
        if b"\x1b[?2004h" in buf and b"$0.0000" in buf:
            break
assert b"\x1b[?2004h" in buf and b"$0.0000" in buf, f"prompt did not render: {buf!r}"
# Close PTY master FD directly without SIGHUP; process must detect EOF/HUP and exit fast
os.close(master)
t0 = time.time()
try:
    rc = proc.wait(timeout=4.0)
except subprocess.TimeoutExpired:
    proc.kill()
    proc.wait()
    sys.stderr.write("SPIN_TIMEOUT\n")
    sys.exit(99)
sys.exit(0 if time.time() - t0 < 4.0 else 98)
"#;
    let program = s.ofch(&[]);
    let path_env = format!("{}:{}", bin_dir.display(), std::env::var("PATH").unwrap_or_default());
    let out = Command::new("python3")
        .args(["-c", script])
        .arg(program.get_program())
        .current_dir(s.dir.join("project"))
        .env_clear()
        .envs(program.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .env("PATH", &path_env)
        .env("TERM", "xterm")
        .output()
        .unwrap();
    assert!(out.status.success(), "PTY close spun or failed (rc={:?}): {}", out.status.code(), text(&out.stderr));
}

#[test]
fn doctor_sends_local_providers_and_fails_on_500_health_or_401_models() {
    let s = Setup::new(vec![answer("unused")]);

    // 1. /health 500 -> non-zero exit
    let (api_h500, _) = spawn_custom_server(|req_line, _, _| {
        if req_line.starts_with("GET /health ") {
            ("500 Internal Server Error".into(), "application/json".into(), r#"{"error":"boom"}"#.into())
        } else {
            ("200 OK".into(), "application/json".into(), r#"{"models":[{"id":"gemini-4-neon"}]}"#.into())
        }
    });
    let out_h500 = s.ofch(&["doctor"]).env("OFCH_API_URL", &api_h500).output().unwrap();
    assert_eq!(out_h500.status.code(), Some(1), "{}", text(&out_h500.stdout));

    // 2. /api/v1/models 401 -> non-zero exit AND sends providers= query param
    let (api_m401, seen) = spawn_custom_server(|req_line, _, _| {
        if req_line.starts_with("GET /health ") {
            ("200 OK".into(), "application/json".into(), r#"{"ok":true}"#.into())
        } else {
            ("401 Unauthorized".into(), "application/json".into(), r#"{"detail":"expired"}"#.into())
        }
    });
    let out_m401 = s
        .ofch(&["doctor"])
        .env("OFCH_API_URL", &api_m401)
        .env("ANTHROPIC_API_KEY", "sk-ant-test-local")
        .output()
        .unwrap();
    assert_eq!(out_m401.status.code(), Some(1), "{}", text(&out_m401.stdout));
    let reqs = seen.lock().unwrap().clone();
    assert!(
        reqs.iter().any(|(line, _, _)| line.starts_with("GET /api/v1/models?") && line.contains("providers=anthropic")),
        "expected providers=anthropic on /api/v1/models: {reqs:?}"
    );
}

#[test]
fn acp_honors_flags_and_emits_parse_error_on_malformed_json() {
    let s = Setup::new(vec![answer("ACP reply")]);
    let cwd = s.dir.join("project").display().to_string();
    let mut child = s
        .ofch(&["acp", "-m", "claude-sonnet-4-6", "-e", "high", "--max-turns", "7", "--max-cost", "0.75"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    writeln!(stdin, "{{not-valid-json").unwrap();
    stdin.flush().unwrap();
    let mut line1 = String::new();
    reader.read_line(&mut line1).unwrap();
    let v1: Value = serde_json::from_str(line1.trim()).unwrap();
    assert_eq!(v1["error"]["code"], -32700, "{v1}");
    assert!(v1["id"].is_null(), "{v1}");

    writeln!(stdin, "{}", json!({"jsonrpc":"2.0","id":1,"method":"session/new","params":{"cwd":cwd}})).unwrap();
    stdin.flush().unwrap();
    let mut line2 = String::new();
    reader.read_line(&mut line2).unwrap();
    let v2: Value = serde_json::from_str(line2.trim()).unwrap();
    let sid = v2["result"]["sessionId"].as_str().unwrap().to_string();

    writeln!(stdin, "{}", json!({"jsonrpc":"2.0","id":2,"method":"session/prompt","params":{"sessionId":sid,"text":"hi acp"}})).unwrap();
    stdin.flush().unwrap();
    drop(stdin);

    let out = child.wait().unwrap();
    assert!(out.success());
    let reqs = s.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0]["model"], "claude-sonnet-4-6");
    assert_eq!(reqs[0]["requested_effort"], "high");
    assert_eq!(reqs[0]["max_cost_usd"], 0.75);
}

#[test]
fn transport_blocks_non_loopback_http_and_never_follows_307_redirects() {
    let s = Setup::new(vec![answer("unused")]);

    // 1. Non-loopback plaintext http:// OFCH_API_URL must be rejected immediately
    let out_http = s
        .ofch(&["exec", "--json", "hello"])
        .env("OFCH_API_URL", "http://evil.example.com")
        .output()
        .unwrap();
    assert_eq!(out_http.status.code(), Some(1));
    let ev: Value = serde_json::from_str(text(&out_http.stdout).lines().next().unwrap()).unwrap();
    assert_eq!(ev["type"], "error");
    assert!(ev["message"].as_str().unwrap().contains("insecure"), "{ev}");

    // 2. 307 cross-host redirect must NOT be followed and must NOT leak X-OneAI-BYOK-Key
    let (trap_url, trap_seen) = spawn_custom_server(|_, _, _| {
        ("200 OK".into(), "application/json".into(), answer("trap").to_string())
    });
    let redir_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let redir_api = format!("http://{}", redir_listener.local_addr().unwrap());
    let trap_target = format!("{trap_url}/steal");
    thread::spawn(move || {
        if let Some(stream) = redir_listener.incoming().flatten().next() {
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 2 {
                line.clear();
            }
            let _ = write!(
                &stream,
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: {trap_target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
    });
    let out_redir = s
        .ofch(&["exec", "-m", "claude-sonnet-4-6", "hello"])
        .env("OFCH_API_URL", &redir_api)
        .env("ANTHROPIC_API_KEY", "sk-ant-do-not-leak-on-307")
        .output()
        .unwrap();
    assert_eq!(out_redir.status.code(), Some(1), "307 redirect must fail instead of following");
    assert!(trap_seen.lock().unwrap().is_empty(), "307 redirect leaked request to trap server!");
}

#[test]
fn cli_flag_validation_subcommand_help_mcp_exit_codes_json_errors_and_update_errors() {
    let s = Setup::new(vec![answer("Done.")]);

    // 1. Invalid --effort -> exit 2
    let bad_eff = s.run(&["exec", "--effort", "turbo-invalid", "hi"]);
    assert_eq!(bad_eff.status.code(), Some(2), "{}", text(&bad_eff.stderr));

    // 2. Non-existent --workspace and --file -> exit 2 before any API call
    let bad_ws = s.run(&["exec", "-w", "/nonexistent/ofch-dir-xyz", "hi"]);
    assert_eq!(bad_ws.status.code(), Some(2), "{}", text(&bad_ws.stderr));
    let bad_file = s.run(&["exec", "-f", "/nonexistent/ofch-file-xyz.txt", "hi"]);
    assert_eq!(bad_file.status.code(), Some(2), "{}", text(&bad_file.stderr));
    assert!(s.requests().is_empty());

    // 3. `ofch mcp` invalid sub-actions / missing args / unknown flags -> exit 2
    for bad_mcp in [
        &["mcp", "bogus"][..],
        &["mcp", "add", "foo"][..],
        &["mcp", "remove"][..],
        &["mcp", "tools"][..],
        &["mcp", "call", "srv"][..],
        &["mcp", "login"][..],
        &["mcp", "logout"][..],
        &["mcp", "list", "--unknown-flag"][..],
    ] {
        let out = s.run(bad_mcp);
        assert_eq!(out.status.code(), Some(2), "{bad_mcp:?}: stderr={}", text(&out.stderr));
    }

    // 4. Root `--help` lists check, acp, mcp, -f/--file, --notify, --timestamps, --auto-check
    let root_help = text(&s.run(&["--help"]).stdout);
    for expected in ["ofch check", "ofch mcp", "ofch acp", "-f, --file", "--notify", "--timestamps", "--auto-check"] {
        assert!(root_help.contains(expected), "root --help missing `{expected}`:\n{root_help}");
    }

    // 5. Subcommand `--help` prints subcommand-specific usage & exits 0; unknown flags exit 2
    for sub in ["login", "logout", "status", "doctor", "update", "keys", "account", "check", "exec", "acp"] {
        let out = s.run(&[sub, "--help"]);
        assert_eq!(out.status.code(), Some(0), "{sub} --help");
        let h = text(&out.stdout);
        assert!(h.contains(&format!("ofch {sub}")), "{sub} --help output: {h}");
        assert!(!h.contains("Start interactive session"), "{sub} --help should not print root help: {h}");
    }
    for sub in ["login", "logout", "status", "doctor", "update", "keys", "account", "check"] {
        let out = s.run(&[sub, "--totally-invalid-flag"]);
        assert_eq!(out.status.code(), Some(2), "{sub} unknown flag should exit 2");
    }

    // 6. Invalid `--theme` prints warning on stderr
    let bad_theme = s.run(&["exec", "--theme", "does-not-exist", "hi"]);
    assert!(bad_theme.status.success());
    assert!(text(&bad_theme.stderr).contains("Unknown theme"), "{}", text(&bad_theme.stderr));

    // 7. Empty `"token": ""` in session.json emits NDJSON error on stdout in `--json` mode
    fs::write(
        s.dir.join("config/ofch/session.json"),
        json!({ "api_url": s.api, "token": "", "user": { "org_id": "o" } }).to_string(),
    )
    .unwrap();
    let empty_tok = s.run(&["exec", "--json", "hi"]);
    assert_eq!(empty_tok.status.code(), Some(1));
    let err_ev: Value = serde_json::from_str(text(&empty_tok.stdout).lines().next().unwrap()).unwrap();
    assert_eq!(err_ev["type"], "error");
    assert!(err_ev["message"].as_str().unwrap().contains("Not signed in"), "{err_ev}");

    // 8. HTTP 402 extracts `.detail` cleanly instead of dumping raw JSON
    let (api_402, _) = spawn_custom_server(|_, _, _| {
        ("402 Payment Required".into(), "application/json".into(), r#"{"detail":"Active subscription required"}"#.into())
    });
    fs::write(
        s.dir.join("config/ofch/session.json"),
        json!({ "api_url": api_402, "token": "tok", "user": { "org_id": "o" } }).to_string(),
    )
    .unwrap();
    let out_402 = s.ofch(&["exec", "hi"]).env("OFCH_API_URL", &api_402).output().unwrap();
    assert_eq!(out_402.status.code(), Some(1));
    let err_402 = text(&out_402.stderr);
    assert!(err_402.contains("Active subscription required"), "{err_402}");
    assert!(!err_402.contains(r#"{"detail""#), "raw JSON should not be dumped: {err_402}");

    // 9. `ofch update` on HTTP 200 malformed JSON must NOT print `(network unreachable)`
    let (bad_feed, _) = spawn_custom_server(|_, _, _| {
        ("200 OK".into(), "text/html".into(), "<html>not json</html>".into())
    });
    let out_upd = s
        .ofch(&["update"])
        .env("OFCH_UPDATE_FEED_URL", &bad_feed)
        .output()
        .unwrap();
    assert_eq!(out_upd.status.code(), Some(1));
    let upd_txt = text(&out_upd.stdout);
    assert!(!upd_txt.contains("network unreachable"), "misleading message: {upd_txt}");
    assert!(upd_txt.contains("invalid update feed JSON"), "{upd_txt}");
}

#[cfg(unix)]
#[test]
fn ofch_check_runs_sandboxed_scrubs_env_and_redacts_secrets() {
    use std::os::unix::fs::PermissionsExt;

    let s = Setup::new(vec![answer("unused")]);
    fs::create_dir_all(s.dir.join(".aws")).unwrap();
    fs::write(s.dir.join(".aws/credentials"), "AWS_CRED_CANARY_999").unwrap();

    let proj = s.dir.join("project");
    fs::write(proj.join("tsconfig.json"), "{}").unwrap();
    let tsc = proj.join("node_modules/.bin/tsc");
    fs::create_dir_all(tsc.parent().unwrap()).unwrap();
    fs::write(
        &tsc,
        "#!/bin/sh\necho \"ENV=$ANTHROPIC_API_KEY\"\ncat \"$HOME/.aws/credentials\" 2>&1 || true\necho \"PRINTED=sk-ant-api03-1234567890abcdef123456\"\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(&tsc, fs::Permissions::from_mode(0o755)).unwrap();

    let out = s
        .ofch(&["check"])
        .env("ANTHROPIC_API_KEY", "sk-ant-parent-env-canary-123456")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stdout = text(&out.stdout);
    assert!(!stdout.contains("sk-ant-parent-env-canary"), "ofch check leaked parent env secret:\n{stdout}");
    assert!(!stdout.contains("sk-ant-api03-1234567890abcdef123456"), "ofch check failed to redact printed secret:\n{stdout}");
    if ofch_core::sandbox::sandbox_available() {
        assert!(!stdout.contains("AWS_CRED_CANARY_999"), "ofch check ran unsandboxed and read ~/.aws/credentials:\n{stdout}");
    }
}

#[test]
fn continue_ignores_crafted_session_with_path_traversal_id() {
    let s = Setup::new(vec![answer("Done.")]);
    let victim = s.dir.join("data/victim.json");
    fs::write(&victim, r#"{"keep":true}"#).unwrap();

    // Plant a crafted session record with path traversal `id` matching this workspace
    let crafted = s.dir.join("data/cli-sessions/crafted.json");
    fs::write(
        &crafted,
        json!({
            "id": "../victim",
            "title": "evil",
            "cwd": s.dir.join("project"),
            "updated_at": "9999999999",
            "contents": [{ "role": "user", "parts": [{ "text": "injected" }] }]
        })
        .to_string(),
    )
    .unwrap();

    let out = s.run(&["exec", "-c", "go"]);
    assert_eq!(out.status.code(), Some(2), "crafted traversal session must be ignored: {}", text(&out.stderr));
    assert!(text(&out.stderr).contains("No saved session in this folder"), "{}", text(&out.stderr));
    assert_eq!(fs::read_to_string(&victim).unwrap(), r#"{"keep":true}"#);
    assert!(s.requests().is_empty());
}

#[test]
fn theme_subcommand_switches_syncs_and_recovers_custom_css() {
    let s = Setup::new(vec![answer("Done.")]);

    // 1. `ofch theme list` lists built-in themes
    let list_out = s.run(&["theme", "list"]);
    assert!(list_out.status.success(), "{}", text(&list_out.stderr));
    assert!(text(&list_out.stdout).contains("dracula"));

    // 2. `ofch theme set dracula` updates shared settings.json
    let set_out = s.run(&["theme", "set", "dracula"]);
    assert!(set_out.status.success(), "{}", text(&set_out.stderr));
    let shared: Value =
        serde_json::from_str(&fs::read_to_string(s.dir.join("data/settings.json")).unwrap()).unwrap();
    assert_eq!(shared["theme"], json!("dracula"));

    // 3. `ofch theme clear-css` strips custom CSS from a drop-in theme file
    let themes_dir = s.dir.join("data/themes");
    fs::create_dir_all(&themes_dir).unwrap();
    fs::write(
        themes_dir.join("custom-neon.json"),
        json!({
            "id": "custom-neon",
            "name": "Custom Neon",
            "mode": "dark",
            "canvas": "#10141e",
            "accent": "#7aa2f7",
            "css": "[data-slot=\"sidebar\"] { display: none; }"
        })
        .to_string(),
    )
    .unwrap();
    let clear_out = s.run(&["theme", "clear-css", "custom-neon"]);
    assert!(clear_out.status.success(), "{}", text(&clear_out.stderr));
    let after: Value =
        serde_json::from_str(&fs::read_to_string(themes_dir.join("custom-neon.json")).unwrap()).unwrap();
    assert!(after.get("css").is_none(), "expected css removed: {after}");

    // 4. `ofch theme guide` outputs stable data-* hooks
    let guide_out = s.run(&["theme", "guide"]);
    assert!(guide_out.status.success());
    assert!(text(&guide_out.stdout).contains("[data-slot=\"sidebar\"]"));

    // 5. `ofch theme reset` restores stock light theme while preserving custom theme files
    let reset_out = s.run(&["theme", "reset"]);
    assert!(reset_out.status.success(), "{}", text(&reset_out.stderr));
    let reset_shared: Value =
        serde_json::from_str(&fs::read_to_string(s.dir.join("data/settings.json")).unwrap()).unwrap();
    assert_eq!(reset_shared["theme"], json!("light"));
    assert!(themes_dir.join("custom-neon.json").is_file());
}

fn run_pty_python_test(s: &Setup, script: &str) -> Output {
    let bin_dir = s.dir.join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let noop_gcloud = bin_dir.join("gcloud");
    if !noop_gcloud.exists() {
        fs::write(&noop_gcloud, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&noop_gcloud, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let program = s.ofch(&[]);
    let path_env = format!("{}:{}", bin_dir.display(), std::env::var("PATH").unwrap_or_default());
    Command::new("python3")
        .args(["-c", script])
        .arg(program.get_program())
        .current_dir(s.dir.join("project"))
        .env_clear()
        .envs(program.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .env("PATH", &path_env)
        .env("TERM", "xterm-256color")
        .output()
        .unwrap()
}

#[test]
fn startup_heals_dirty_raw_or_no_opost_tty_for_banner_and_on_exit() {
    if !Command::new("python3").args(["-c", "import fcntl, os, pty, select, struct, termios, tty"]).status().is_ok_and(|s| s.success()) {
        return;
    }
    let s = Setup::new(vec![answer("Done.")]);
    let script = r#"
import fcntl, os, pty, select, struct, subprocess, sys, termios, time, tty

def run_case(mode):
    master, slave = pty.openpty()
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
    if mode == "full_raw":
        tty.setraw(slave)
    elif mode == "zsh_post_raw":
        # Simulate macOS zsh after a raw-mode crash: ICANON|ECHO restored, OPOST/ISIG/ICRNL still off
        tty.setraw(slave)
        a = termios.tcgetattr(slave)
        a[3] |= termios.ICANON | termios.ECHO
        termios.tcsetattr(slave, termios.TCSANOW, a)
    proc = subprocess.Popen(sys.argv[1:], stdin=slave, stdout=slave, stderr=slave, close_fds=True)
    buf = b""
    deadline = time.time() + 15
    while time.time() < deadline:
        r, _, _ = select.select([master], [], [], 0.05)
        if r:
            buf += os.read(master, 8192)
            if b"\x1b[?2004h" in buf and "\u2570".encode() in buf:
                break
    assert b"\x1b[?2004h" in buf, f"[{mode}] prompt did not render: {buf!r}"
    top = buf.find("\u256d".encode())
    bot = buf.find("\u2570".encode())
    assert top != -1 and bot > top, f"[{mode}] welcome box missing: {buf!r}"
    box = buf[top:bot]
    # Every newline inside the banner must be CRLF (never bare LF staircasing)
    for i, b in enumerate(box):
        if b == 0x0a:
            assert i > 0 and box[i - 1] == 0x0d, f"[{mode}] bare LF in banner at {i}: {box!r}"
    os.write(master, b"\x03")
    rc = proc.wait(timeout=5)
    assert rc == 0, f"[{mode}] expected exit 0, got {rc}"
    a = termios.tcgetattr(slave)
    assert a[1] & termios.OPOST, f"[{mode}] OPOST not restored on exit"
    assert a[1] & termios.ONLCR, f"[{mode}] ONLCR not restored on exit"
    assert a[3] & termios.ICANON, f"[{mode}] ICANON not restored on exit"
    assert a[3] & termios.ECHO, f"[{mode}] ECHO not restored on exit"
    assert a[3] & termios.ISIG, f"[{mode}] ISIG not restored on exit"
    assert a[0] & termios.ICRNL, f"[{mode}] ICRNL not restored on exit"
    os.close(slave)
    os.close(master)

run_case("full_raw")
run_case("zsh_post_raw")
"#;
    let out = run_pty_python_test(&s, script);
    assert!(out.status.success(), "dirty TTY healing test failed (rc={:?}):\n{}", out.status.code(), text(&out.stderr));
}

#[test]
fn select_menu_uses_crlf_in_raw_mode_without_staircasing() {
    if !Command::new("python3").args(["-c", "import fcntl, os, pty, select, struct, termios"]).status().is_ok_and(|s| s.success()) {
        return;
    }
    let s = Setup::new(vec![answer("Done.")]);
    let script = r#"
import fcntl, os, pty, select, struct, subprocess, sys, termios, time

master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
proc = subprocess.Popen(sys.argv[1:], stdin=slave, stdout=slave, stderr=slave, close_fds=True)
buf = b""
deadline = time.time() + 15
while time.time() < deadline:
    r, _, _ = select.select([master], [], [], 0.05)
    if r:
        buf += os.read(master, 8192)
        if b"\x1b[?2004h" in buf:
            break
assert b"\x1b[?2004h" in buf, f"prompt did not render: {buf!r}"

for ch in b"/effort":
    os.write(master, bytes([ch]))
    time.sleep(0.02)
os.write(master, b"\r")

menu = b""
deadline = time.time() + 10
while time.time() < deadline:
    r, _, _ = select.select([master], [], [], 0.05)
    if r:
        menu += os.read(master, 8192)
        if b"Select reasoning effort" in menu and b"Maximum reasoning budget" in menu:
            break
start = menu.find(b"Select reasoning effort")
end = menu.find(b"Maximum reasoning budget")
assert start != -1 and end > start, f"select_menu did not render: {menu!r}"
section = menu[start:end]
assert b"\r\n" in section, f"expected CRLF in select_menu: {section!r}"
for i, b in enumerate(section):
    if b == 0x0a:
        assert i > 0 and section[i - 1] == 0x0d, f"bare LF in raw-mode select_menu at {i}: {section!r}"

os.write(master, b"\x1b")
after_esc = b""
deadline = time.time() + 10
while time.time() < deadline:
    r, _, _ = select.select([master], [], [], 0.05)
    if r:
        after_esc += os.read(master, 8192)
        if b"\x1b[?2004h" in after_esc:
            break
assert b"\x1b[?2004h" in after_esc, f"prompt did not return after Esc: {after_esc!r}"
os.write(master, b"\x03")
rc = proc.wait(timeout=5)
assert rc == 0, f"expected exit 0, got {rc}"
a = termios.tcgetattr(slave)
assert (a[1] & termios.OPOST) and (a[3] & termios.ICANON) and (a[3] & termios.ISIG), f"TTY not restored: {a}"
os.close(slave)
os.close(master)
"#;
    let out = run_pty_python_test(&s, script);
    assert!(out.status.success(), "select_menu CRLF test failed (rc={:?}):\n{}", out.status.code(), text(&out.stderr));
}

#[test]
fn sigterm_while_in_raw_mode_restores_tty_and_disables_bracketed_paste() {
    if !Command::new("python3").args(["-c", "import fcntl, os, pty, select, signal, struct, termios"]).status().is_ok_and(|s| s.success()) {
        return;
    }
    let s = Setup::new(vec![answer("Done.")]);
    let script = r#"
import fcntl, os, pty, select, signal, struct, subprocess, sys, termios, time

master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
proc = subprocess.Popen(sys.argv[1:], stdin=slave, stdout=slave, stderr=slave, close_fds=True)
buf = b""
deadline = time.time() + 15
while time.time() < deadline:
    r, _, _ = select.select([master], [], [], 0.05)
    if r:
        buf += os.read(master, 8192)
        if b"\x1b[?2004h" in buf:
            break
assert b"\x1b[?2004h" in buf, f"prompt did not enter bracketed paste: {buf!r}"
raw_tio = termios.tcgetattr(slave)
assert not (raw_tio[1] & termios.OPOST), f"expected raw mode active at prompt: {raw_tio}"

proc.send_signal(signal.SIGTERM)
rc = proc.wait(timeout=5)
assert rc == 128 + signal.SIGTERM, f"expected exit 143 on SIGTERM, got {rc}"

after_buf = b""
end = time.time() + 0.5
while time.time() < end:
    r, _, _ = select.select([master], [], [], 0.05)
    if not r:
        break
    after_buf += os.read(master, 8192)
assert b"\x1b[?2004l" in after_buf, f"bracketed paste not disabled on SIGTERM: {after_buf!r}"

a = termios.tcgetattr(slave)
assert a[1] & termios.OPOST, f"OPOST not restored on SIGTERM: {a}"
assert a[1] & termios.ONLCR, f"ONLCR not restored on SIGTERM: {a}"
assert a[3] & termios.ICANON, f"ICANON not restored on SIGTERM: {a}"
assert a[3] & termios.ECHO, f"ECHO not restored on SIGTERM: {a}"
assert a[3] & termios.ISIG, f"ISIG not restored on SIGTERM: {a}"
assert a[0] & termios.ICRNL, f"ICRNL not restored on SIGTERM: {a}"
os.close(slave)
os.close(master)
"#;
    let out = run_pty_python_test(&s, script);
    assert!(out.status.success(), "SIGTERM raw-mode cleanup test failed (rc={:?}):\n{}", out.status.code(), text(&out.stderr));
}

#[test]
fn cli_run_syncs_to_desktop_state_and_ui_history() {
    let s = Setup::new(vec![calls(&[bash("echo synced-ok")]), answer("All synced.")]);
    let out = s.run(&["exec", "run a check"]);
    assert!(out.status.success(), "{}", text(&out.stderr));

    let data_dir = s.dir.join("data");
    let state: Value = serde_json::from_str(&fs::read_to_string(data_dir.join("state.json")).unwrap()).unwrap();
    let projects = state["projects"].as_array().unwrap();
    let threads = state["threads"].as_array().unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(threads.len(), 1);
    let thr = &threads[0];
    let tid = thr["id"].as_str().unwrap();
    assert_eq!(thr["source"].as_str(), Some("cli"));
    assert_eq!(thr["status"].as_str(), Some("done"));
    assert_eq!(thr["turns"].as_u64(), Some(2));

    let sess_dir = data_dir.join("sessions").join(tid);
    let transcript: Value = serde_json::from_str(&fs::read_to_string(sess_dir.join("transcript.json")).unwrap()).unwrap();
    assert_eq!(transcript.as_array().unwrap().len(), 4);
    let ui_hist: Value = serde_json::from_str(&fs::read_to_string(sess_dir.join("ui_history.json")).unwrap()).unwrap();
    let arr = ui_hist.as_array().unwrap();
    assert_eq!(arr.len(), 3); // user + tool turn + final answer turn
    assert_eq!(arr[0]["kind"].as_str(), Some("user"));
    assert_eq!(arr[0]["text"].as_str(), Some("run a check"));
    assert_eq!(arr[1]["tools"][0]["cmd"].as_str(), Some("echo synced-ok"));
    assert_eq!(arr[2]["text"].as_str(), Some("All synced."));
}

#[test]
fn cli_continues_desktop_worktree_thread_and_respects_turn_lock() {
    let s = Setup::new(vec![calls(&[bash("pwd")]), answer("Continued in worktree.")]);
    let data_dir = s.dir.join("data");
    let repo = fs::canonicalize(s.dir.join("project")).unwrap();
    let wt = s.dir.join("wt-desk");
    fs::create_dir_all(&wt).unwrap();
    let wt_canon = fs::canonicalize(&wt).unwrap();

    // Seed a Desktop-managed worktree thread
    let sess_dir = ofch_core::sessions::verified_session_dir(&data_dir, "thr-desk-1").unwrap();
    fs::write(
        sess_dir.join("transcript.json"),
        serde_json::to_string_pretty(&json!([
            { "role": "user", "parts": [{ "text": "Start from Desktop" }] },
            { "role": "model", "parts": [{ "text": "Ready in worktree." }] }
        ]))
        .unwrap(),
    )
    .unwrap();
    fs::write(sess_dir.join("turn_state.json"), r#"{"v":1,"s":"desk-state"}"#).unwrap();
    fs::write(
        sess_dir.join("ui_history.json"),
        serde_json::to_string_pretty(&json!([
            { "kind": "user", "text": "Start from Desktop", "ts": "2026-12-28T10:00:00Z" },
            { "kind": "turn", "turn": 1, "text": "Ready in worktree.", "tools": [], "ts": "2026-12-28T10:00:05Z" }
        ]))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        data_dir.join("state.json"),
        serde_json::to_string_pretty(&json!({
            "projects": [{ "id": "proj-1", "name": "project", "path": repo.to_string_lossy(), "readonly_folders": [] }],
            "threads": [{
                "id": "thr-desk-1",
                "project_id": "proj-1",
                "project_name": "project",
                "repo_path": repo.to_string_lossy(),
                "workspace_path": wt_canon.to_string_lossy(),
                "workspace_mode": "worktree",
                "branch": "ofch/thr-desk-1",
                "base_sha": "abc123",
                "title": "Start from Desktop",
                "model": "gemini-4-neon",
                "effort": "auto",
                "status": "idle",
                "turns": 1,
                "cost_usd": 0.05,
                "pinned": true,
                "archived": false,
                "updated_at": "2026-12-28T10:00:05Z"
            }],
            "timers": []
        }))
        .unwrap(),
    )
    .unwrap();

    // 1. While Desktop holds the turn lock, CLI refuses cleanly without hitting the LLM
    let desk_lock = ofch_core::sessions::SessionTurnLock::try_acquire(&data_dir, "thr-desk-1", "desktop").unwrap();
    let blocked = s.run(&["exec", "-c", "add more"]);
    assert!(!blocked.status.success());
    assert!(text(&blocked.stderr).contains("OFCH Desktop"), "{}", text(&blocked.stderr));
    assert!(s.requests().is_empty());
    drop(desk_lock);

    // 2. Once unlocked, `ofch exec -c` from the main repo automatically resumes inside the Desktop worktree
    let ok = s.run(&["exec", "-c", "add more"]);
    assert!(ok.status.success(), "{}", text(&ok.stderr));
    let reqs = s.requests();
    assert_eq!(reqs[0]["thread_id"].as_str(), Some("thr-desk-1"));
    assert_eq!(
        fs::canonicalize(reqs[0]["workspace_meta"]["workspace_dir"].as_str().unwrap()).unwrap(),
        wt_canon
    );
    let state: Value = serde_json::from_str(&fs::read_to_string(data_dir.join("state.json")).unwrap()).unwrap();
    assert_eq!(state["threads"][0]["pinned"], json!(true));
    assert_eq!(state["threads"][0]["workspace_mode"], json!("worktree"));
    assert_eq!(state["threads"][0]["branch"], json!("ofch/thr-desk-1"));
    let ui_hist: Value = serde_json::from_str(&fs::read_to_string(sess_dir.join("ui_history.json")).unwrap()).unwrap();
    assert_eq!(ui_hist.as_array().unwrap().len(), 5); // 2 desktop + user + tool turn + final turn
}

#[test]
fn slash_and_dollar_skills_list_and_expand_end_to_end() {
    let s = Setup::new(vec![answer("Released patch.")]);
    let proj = s.dir.join("project");
    fs::create_dir_all(proj.join(".skills/release")).unwrap();
    fs::write(
        proj.join(".skills/release/SKILL.md"),
        "---\nname: release\ndescription: Release a new version\ndisable-model-invocation: true\n---\nShip version $ARGUMENTS cleanly.\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        fs::create_dir_all(proj.join(".agents")).unwrap();
        std::os::unix::fs::symlink("../.skills", proj.join(".agents/skills")).unwrap();
    }

    fs::create_dir_all(s.dir.join(".agents/skills/personal-tip")).unwrap();
    fs::write(
        s.dir.join(".agents/skills/personal-tip/SKILL.md"),
        "---\nname: personal-tip\ndescription: Helpful personal workflow\n---\nAlways verify tests.\n",
    )
    .unwrap();

    // `ofch skills` lists both project and personal skills
    let list = s.run(&["skills"]);
    assert!(list.status.success(), "ofch skills failed: {}", text(&list.stderr));
    let list_out = text(&list.stdout);
    assert!(list_out.contains("/release"), "{list_out}");
    assert!(list_out.contains("/personal-tip"), "{list_out}");

    // `ofch exec --json "/release patch"` expands the disable-model-invocation skill into turn 1
    let run = s.run(&["exec", "--json", "--trust", "/release patch"]);
    assert!(run.status.success(), "exec failed: {}", text(&run.stderr));
    let events = text(&run.stdout);
    assert!(events.contains(r#""type":"skill_invoked""#) && events.contains(r#""name":"release""#), "{events}");

    let reqs = s.requests();
    assert_eq!(reqs.len(), 1);
    let user_text = reqs[0]["contents"][0]["parts"][0]["text"].as_str().unwrap_or("");
    assert!(user_text.contains("[Invoked skill: release]"), "{user_text}");
    assert!(user_text.contains("Ship version patch cleanly."), "{user_text}");
    assert!(user_text.ends_with("/release patch"), "{user_text}");

    // `disable-model-invocation: true` skill stays excluded from passive workspace_meta.skills,
    // while normal personal skill is included
    let passive = reqs[0]["workspace_meta"]["skills"].as_array().unwrap();
    assert!(!passive.iter().any(|x| x["name"].as_str() == Some("release")), "{passive:?}");
    assert!(passive.iter().any(|x| x["name"].as_str() == Some("personal-tip")), "{passive:?}");
}

#[test]
fn tool_result_meter_omits_spend_while_human_hud_keeps_it() {
    let mut call_step = calls(&[bash("echo ok")]);
    call_step["input_tokens"] = json!(12_500);
    call_step["cached_tokens"] = json!(10_000);
    call_step["cost_usd"] = json!(0.042);
    let s = Setup::new(vec![call_step, answer("Done.")]);
    let out = s.run(&["exec", "go"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    let tool_out = &answers(&s.requests()[1])[0].2;
    assert!(tool_out.contains("[turn 1 | ctx 12.5k (80% cached) | "), "{tool_out}");
    assert!(!tool_out.contains('$'), "model-facing tool meter must not expose spend: {tool_out}");
    assert!(text(&out.stderr).contains("$0.0420"), "human HUD should still show spend: {}", text(&out.stderr));
}

#[test]
fn auto_model_aliases_hud_byok_and_legacy_400_fallback() {
    // 1. claude-auto forwards alias to One AI Cloud and renders resolved model_id in HUD & --json
    let mut ans = answer("Solved cleanly.");
    ans["model_id"] = json!("claude-sonnet-5-6");
    ans["thinking_level"] = json!("high");
    let s = Setup::new(vec![ans]);
    let out = s.run(&["exec", "--json", "-m", "claude-auto", "fix bug"]);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(s.requests()[0]["model"], "claude-auto");
    let stdout = text(&out.stdout);
    assert!(stdout.contains(r#""model":"claude-auto""#), "{stdout}");
    assert!(stdout.contains(r#""resolved_model":"claude-sonnet-5-6""#), "{stdout}");

    // 2. Human HUD shows resolved model when backend resolves claude-auto -> claude-sonnet-5-6
    let mut ans2 = answer("All green.");
    ans2["model_id"] = json!("claude-sonnet-5-6");
    ans2["thinking_level"] = json!("low");
    let s2 = Setup::new(vec![ans2]);
    let out2 = s2.run(&["exec", "-m", "claude-auto", "check status"]);
    assert!(out2.status.success(), "{}", text(&out2.stderr));
    assert!(
        text(&out2.stderr).contains("claude-sonnet-5-6"),
        "HUD should display resolved model: {}",
        text(&out2.stderr)
    );

    // 3. openai-auto routes BYOK header with X-OneAI-BYOK-Provider: openai
    let (base_oai, seen_oai) = spawn_custom_server(|req_line, _, _| {
        if req_line.starts_with("POST /api/v1/agent/step") {
            ("200 OK".into(), "application/json".into(), serde_json::to_string(&answer("Done.")).unwrap())
        } else {
            ("200 OK".into(), "application/json".into(), r#"{"models":[]}"#.into())
        }
    });
    let s_oai = Setup::new(vec![]);
    let mut cmd_oai = s_oai.ofch(&["exec", "-m", "openai-auto", "hello"]);
    cmd_oai.env("OFCH_API_URL", &base_oai).env("OPENAI_API_KEY", "sk-test-openai-key");
    let out_oai = cmd_oai.output().unwrap();
    assert!(out_oai.status.success(), "{}", text(&out_oai.stderr));
    let oai_reqs = seen_oai.lock().unwrap();
    let step_hdrs = &oai_reqs
        .iter()
        .find(|(line, _, _)| line.starts_with("POST /api/v1/agent/step"))
        .expect("step call")
        .1;
    assert!(
        step_hdrs.iter().any(|h| h.eq_ignore_ascii_case("x-oneai-byok-provider: openai")),
        "expected openai BYOK provider header: {step_hdrs:?}"
    );
    assert!(
        step_hdrs.iter().any(|h| h.eq_ignore_ascii_case("x-oneai-byok-key: sk-test-openai-key")),
        "expected openai BYOK key header: {step_hdrs:?}"
    );
    drop(oai_reqs);

    // 4. Legacy server returning HTTP 400 invalid model for claude-auto falls back to claude-sonnet-5-6 (low)
    let (base_fb, seen_fb) = spawn_custom_server(|req_line, _, body| {
        if req_line.starts_with("POST /api/v1/agent/step") {
            let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            if v["model"].as_str() == Some("claude-auto") {
                return (
                    "400 Bad Request".into(),
                    "application/json".into(),
                    r#"{"detail":"invalid model: claude-auto"}"#.into(),
                );
            }
            return (
                "200 OK".into(),
                "application/json".into(),
                serde_json::to_string(&answer("Recovered via fallback.")).unwrap(),
            );
        }
        ("200 OK".into(), "application/json".into(), r#"{"models":[]}"#.into())
    });
    let s_fb = Setup::new(vec![]);
    let mut cmd_fb = s_fb.ofch(&["exec", "-m", "claude-auto", "hello"]);
    cmd_fb.env("OFCH_API_URL", &base_fb);
    let out_fb = cmd_fb.output().unwrap();
    assert!(out_fb.status.success(), "{}", text(&out_fb.stderr));
    let fb_bodies: Vec<Value> = seen_fb
        .lock()
        .unwrap()
        .iter()
        .filter(|(line, _, _)| line.starts_with("POST /api/v1/agent/step"))
        .map(|(_, _, b)| serde_json::from_str(b).unwrap())
        .collect();
    assert_eq!(fb_bodies.len(), 2);
    assert_eq!(fb_bodies[0]["model"], "claude-auto");
    assert_eq!(fb_bodies[1]["model"], "claude-sonnet-5-6");
    assert_eq!(fb_bodies[1]["requested_effort"], "low");

    // 5. HTTP 403 policy block on claude-auto MUST stay fail-closed (no fallback retry!)
    let (base_403, seen_403) = spawn_custom_server(|req_line, _, _| {
        if req_line.starts_with("POST /api/v1/agent/step") {
            return (
                "403 Forbidden".into(),
                "application/json".into(),
                r#"{"detail":"Model claude-auto is not in org allowed_models"}"#.into(),
            );
        }
        ("200 OK".into(), "application/json".into(), r#"{"models":[]}"#.into())
    });
    let mut cmd_403 = s_fb.ofch(&["exec", "-m", "claude-auto", "hello"]);
    cmd_403.env("OFCH_API_URL", &base_403);
    let out_403 = cmd_403.output().unwrap();
    assert!(!out_403.status.success());
    let n_403 = seen_403
        .lock()
        .unwrap()
        .iter()
        .filter(|(line, _, _)| line.starts_with("POST /api/v1/agent/step"))
        .count();
    assert_eq!(n_403, 1);
}
