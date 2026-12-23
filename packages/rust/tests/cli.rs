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
                let Some(body) = read_request(&stream) else {
                    let _ = write!(&stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    continue;
                };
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
        });
        Self { dir, api, requests }
    }

    fn ofch(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ofch"));
        // Where Linux does not allow the sandbox, `ofch exec` only runs with this flag
        let trust = cfg!(target_os = "linux") && args.first() == Some(&"exec") && !ofch_core::sandbox::sandbox_available();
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
        let files = fs::read_dir(self.dir.join("data/cli-sessions")).unwrap().flatten();
        files.map(|f| serde_json::from_str(&fs::read_to_string(f.path()).unwrap()).unwrap()).collect()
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

/// The body of a request for the next step. `None` for every other request.
fn read_request(stream: &TcpStream) -> Option<Value> {
    let mut reader = BufReader::new(stream);
    let mut length = 0;
    let mut line = String::new();
    reader.read_line(&mut line).ok().filter(|_| line.starts_with("POST /api/v1/agent/step "))?;
    line.clear();
    while reader.read_line(&mut line).unwrap_or(0) > 2 {
        if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
            length = n.trim().parse().unwrap();
        }
        line.clear();
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).ok()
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
