//! Native Rust Chrome DevTools Protocol (CDP) browser controller & `--browser-cli` mode.
//! Zero Electron bloat and zero Python runtime required.

use crate::store::{
    atomic_write_bytes_inside, ensure_private_dir_no_symlink, ensure_session_subdir,
};
use base64::Engine;
use chrono::Utc;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{broadcast, mpsc, oneshot, Mutex as AsyncMutex};

const VIEWPORT_W: i64 = 1280;
const VIEWPORT_H: i64 = 840;
/// One answer of Chrome. The largest ones are screenshots.
const MAX_CDP_MESSAGE: u64 = 64 << 20;

const SNAPSHOT_JS: &str = r#"
(() => {
  const MAX_REFS = 45;
  const visible = (el) => {
    const r = el.getBoundingClientRect();
    if (r.width < 2 || r.height < 2) return false;
    const st = window.getComputedStyle(el);
    return st.visibility !== 'hidden' && st.display !== 'none' && parseFloat(st.opacity || '1') > 0.05;
  };
  document.querySelectorAll('[data-oneai-ref]').forEach((n) => n.removeAttribute('data-oneai-ref'));
  const sel = 'a[href],button,input,textarea,select,[role="button"],[role="link"],[role="tab"],[contenteditable="true"],summary';
  const nodes = Array.from(document.querySelectorAll(sel));
  const refs = [];
  let idx = 0;
  for (const el of nodes) {
    if (idx >= MAX_REFS) break;
    if (!visible(el)) continue;
    idx += 1;
    const ref = 'e' + idx;
    el.setAttribute('data-oneai-ref', ref);
    const tag = el.tagName.toLowerCase();
    const role = el.getAttribute('role') || '';
    const type = el.getAttribute('type') || '';
    const label = (
      el.getAttribute('aria-label') ||
      el.innerText ||
      el.getAttribute('placeholder') ||
      el.getAttribute('title') ||
      el.getAttribute('name') ||
      el.getAttribute('value') ||
      ''
    ).replace(/\s+/g, ' ').trim().slice(0, 72);
    const href = tag === 'a' ? (el.getAttribute('href') || '').slice(0, 64) : '';
    const kind = role || (type ? `${tag}[${type}]` : tag);
    refs.push(`[${ref}] ${kind}${label ? ` "${label}"` : ''}${href ? ` -> ${href}` : ''}`);
  }
  const headings = Array.from(document.querySelectorAll('h1,h2,h3'))
    .filter(visible)
    .map((h) => h.innerText.replace(/\s+/g, ' ').trim())
    .filter(Boolean)
    .slice(0, 8);
  const bodyText = (document.body ? document.body.innerText : '')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, 1200);
  return {
    url: window.location.href,
    title: document.title || '',
    headings,
    refs,
    text_excerpt: bodyText,
  };
})()
"#;

pub fn find_chrome_binary() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(env_bin) = std::env::var("ONEAI_CHROME_BIN") {
        if !env_bin.trim().is_empty() {
            candidates.push(PathBuf::from(env_bin.trim()));
        }
    }
    for p in [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
        "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    ] {
        candidates.push(PathBuf::from(p));
    }
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    if let Some(home) = dirs::home_dir() {
        let pw = home.join("Library/Caches/ms-playwright");
        if let Ok(entries) = fs::read_dir(&pw) {
            let mut dirs_list: Vec<_> = entries.flatten().map(|e| e.path()).collect();
            dirs_list.sort();
            dirs_list.reverse();
            for d in dirs_list {
                let name = d.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !name.starts_with("chromium-") {
                    continue;
                }
                for sub in [
                    "chrome-mac/Chromium.app/Contents/MacOS/Chromium",
                    "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
                    "chrome-mac-x64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing",
                ] {
                    let cand = d.join(sub);
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
    }
    None
}

/// Start Chrome in a process group of its own, with a private connection to it.
///
/// With `--remote-debugging-pipe`, Chrome reads commands from file 3 and writes answers to file 4. Nobody else can use
/// that connection, and Chrome quits when we do.
fn spawn_with_pipe(cmd: &mut Command) -> std::io::Result<(Child, UnixStream)> {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    let (ours, chromes) = std::os::unix::net::UnixStream::pair()?;
    let fd = chromes.as_raw_fd();
    unsafe {
        cmd.pre_exec(move || {
            libc::setsid();
            // `fd` can be 3 or 4 itself, so it moves out of the way first. The copies stay open in Chrome.
            let copy = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 5);
            if copy < 0 || libc::dup2(copy, 3) < 0 || libc::dup2(copy, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    ours.set_nonblocking(true)?;
    let ours = UnixStream::from_std(ours)?;
    Ok((cmd.spawn()?, ours))
}

/// Strictly validate and normalize browser navigation targets so the unsandboxed Chrome
/// process can NEVER be used as a Seatbelt escape (blocks `file://`, `chrome://`, `data:`,
/// `javascript:`, cloud metadata endpoints, and the Harness's own local daemon port).
pub fn validate_navigation_url(raw: &str, blocked_daemon_port: Option<u16>) -> Result<String, String> {
    let u = raw.trim();
    if u.is_empty() || u.eq_ignore_ascii_case("about:blank") {
        return Ok("about:blank".into());
    }

    let lower = u.to_lowercase();
    for forbidden in [
        "file:",
        "chrome:",
        "chrome-extension:",
        "chrome-untrusted:",
        "devtools:",
        "javascript:",
        "data:",
        "blob:",
        "view-source:",
        "ftp:",
        "filesystem:",
    ] {
        if lower.starts_with(forbidden) {
            return Err(format!(
                "Blocked unsafe browser URL scheme `{forbidden}` — only http:// and https:// URLs are permitted."
            ));
        }
    }

    let candidate = if u.contains("://") {
        u.to_string()
    } else if lower.starts_with("localhost")
        || lower.starts_with("127.0.0.1")
        || lower.starts_with("[::")
    {
        format!("http://{u}")
    } else {
        format!("https://{u}")
    };

    let parsed = reqwest::Url::parse(&candidate)
        .map_err(|e| format!("Invalid browser URL `{raw}`: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!(
            "Blocked unsupported browser URL scheme `{}` — only http:// and https:// are permitted.",
            parsed.scheme()
        ));
    }

    let host = parsed
        .host_str()
        .ok_or_else(|| format!("Browser URL missing host: `{raw}`"))?
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_lowercase();

    if matches!(
        host.as_str(),
        "169.254.169.254"
            | "169.254.170.2"
            | "metadata.google.internal"
            | "metadata.goog"
            | "metadata"
            | "instance-data"
            | "fd00:ec2::254"
    ) || host.starts_with("169.254.")
    {
        return Err("Blocked navigation to cloud metadata / link-local address.".into());
    }

    let mut is_loopback =
        matches!(host.as_str(), "127.0.0.1" | "localhost" | "::1" | "0.0.0.0" | "::")
            || host.starts_with("127.")
            || host.ends_with(".localhost");

    // Normalize IP literals including IPv4-mapped IPv6 (`[::ffff:127.0.0.1]`, `[::ffff:169.254.169.254]`),
    // IPv4-compatible IPv6, and NAT64 (`64:ff9b::...`).
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        if let Some(v4) = ofch_core::validate::unwrap_mapped_ipv4(ip) {
            if v4.is_link_local() {
                return Err("Blocked navigation to cloud metadata / link-local address.".into());
            }
            if v4.is_loopback() || v4.is_unspecified() {
                is_loopback = true;
            }
        } else if let std::net::IpAddr::V6(v6) = ip {
            let segs = v6.segments();
            // Block IPv6 link-local (fe80::/10) and AWS IPv6 IMDS (fd00:ec2::254)
            let is_aws_imds_v6 = segs == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254];
            if (segs[0] & 0xffc0) == 0xfe80 || is_aws_imds_v6 {
                return Err("Blocked navigation to cloud metadata / link-local address.".into());
            }
            if v6.is_loopback() || v6.is_unspecified() {
                is_loopback = true;
            }
        }
    }

    if is_loopback {
        if let Some(daemon_port) = blocked_daemon_port {
            if parsed.port_or_known_default() == Some(daemon_port) {
                return Err(
                    "Blocked navigation to the internal Harness daemon loopback port.".into(),
                );
            }
        }
    }

    Ok(parsed.to_string())
}

/// Validate every intercepted CDP `Fetch.requestPaused` request (navigations, redirects, iframes,
/// XHR/fetch, WebSockets, and subresources) so localhost 302 redirects or JS `eval` can NEVER
/// bypass `validate_navigation_url` to reach cloud metadata IPs, link-local hosts, `file://`,
/// `chrome://`, or the Harness's own internal daemon port.
pub fn validate_cdp_fetch_request(
    raw_url: &str,
    resource_type: &str,
    blocked_daemon_port: Option<u16>,
) -> Result<(), String> {
    let u = raw_url.trim();
    if u.is_empty() || u.eq_ignore_ascii_case("about:blank") {
        return Ok(());
    }
    let lower = u.to_lowercase();
    let is_document = matches!(resource_type, "" | "Document" | "SubDocument");

    if !is_document {
        // Inline `data:` subresources (e.g. CSS SVG icons, base64 images/fonts) are safe when
        // not navigating a document/iframe.
        if lower.starts_with("data:") {
            return Ok(());
        }
        // For `blob:<origin>/...` subresources, validate the inner origin URL.
        if let Some(rest) = lower.strip_prefix("blob:") {
            let inner = &u[u.len() - rest.len()..];
            return validate_navigation_url(inner, blocked_daemon_port).map(|_| ());
        }
    }

    // Validate WebSocket URLs (`ws://` / `wss://`) using the same host/IP/port rules.
    if let Some(rest) = lower.strip_prefix("ws://") {
        let orig_rest = &u[u.len() - rest.len()..];
        return validate_navigation_url(&format!("http://{orig_rest}"), blocked_daemon_port).map(|_| ());
    }
    if let Some(rest) = lower.strip_prefix("wss://") {
        let orig_rest = &u[u.len() - rest.len()..];
        return validate_navigation_url(&format!("https://{orig_rest}"), blocked_daemon_port).map(|_| ());
    }

    validate_navigation_url(u, blocked_daemon_port).map(|_| ())
}

fn key_params(key: &str) -> serde_json::Map<String, Value> {
    let mut m = serde_json::Map::new();
    let special: Option<(&str, i64, &str)> = match key {
        "Enter" | "Return" => Some(("Enter", 13, "\r")),
        "Tab" => Some(("Tab", 9, "")),
        "Backspace" => Some(("Backspace", 8, "")),
        "Delete" => Some(("Delete", 46, "")),
        "Escape" => Some(("Escape", 27, "")),
        "ArrowUp" => Some(("ArrowUp", 38, "")),
        "ArrowDown" => Some(("ArrowDown", 40, "")),
        "ArrowLeft" => Some(("ArrowLeft", 37, "")),
        "ArrowRight" => Some(("ArrowRight", 39, "")),
        "Home" => Some(("Home", 36, "")),
        "End" => Some(("End", 35, "")),
        "PageUp" => Some(("PageUp", 33, "")),
        "PageDown" => Some(("PageDown", 34, "")),
        "Space" | " " => Some(("Space", 32, " ")),
        _ => None,
    };
    if let Some((code, vk, txt)) = special {
        m.insert("key".into(), Value::String(if key == "Space" { " ".into() } else { key.into() }));
        m.insert("code".into(), Value::String(code.into()));
        m.insert("windowsVirtualKeyCode".into(), json!(vk));
        m.insert("nativeVirtualKeyCode".into(), json!(vk));
        if !txt.is_empty() {
            m.insert("text".into(), Value::String(txt.into()));
        }
    } else {
        m.insert("key".into(), Value::String(key.into()));
        if key.chars().count() == 1 {
            m.insert("text".into(), Value::String(key.into()));
        }
    }
    m
}

fn is_auth_host_url(raw: &str) -> bool {
    let u = raw.trim().to_lowercase();
    if u.is_empty() || u == "about:blank" {
        return false;
    }
    [
        "accounts.google.com",
        "login.microsoftonline.com",
        "login.live.com",
        "appleid.apple.com",
        "idmsa.apple.com",
        ".okta.com",
        ".auth0.com",
        "/v3/signin/rejected",
    ]
    .iter()
    .any(|needle| u.contains(needle))
}

fn find_macos_app_bundle(bin: &Path) -> Option<PathBuf> {
    for anc in bin.ancestors() {
        if anc.extension().and_then(|e| e.to_str()) == Some("app") {
            return Some(anc.to_path_buf());
        }
    }
    None
}

fn chrome_profile_flag(profile_dir: &Path) -> String {
    format!("--user-data-dir={}", profile_dir.display())
}

fn stop_external_chrome_for_profile(profile_dir: &Path) {
    let flag = chrome_profile_flag(profile_dir);
    #[cfg(unix)]
    {
        // Ask ONLY the Chrome instance using our dedicated isolated profile dir to quit gracefully
        // so SQLite Cookies & Local Storage flush cleanly to disk. Never touches user's personal Chrome.
        let _ = Command::new("pkill").args(["-TERM", "-f", &flag]).status();
        let lock_file = profile_dir.join("SingletonLock");
        let deadline = Instant::now() + Duration::from_millis(3500);
        while Instant::now() < deadline {
            if !lock_file.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(120));
        }
        // If lock still lingers after graceful SIGTERM, check whether process is still alive
        let alive = Command::new("pgrep")
            .args(["-f", &flag])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if alive {
            let _ = Command::new("pkill").args(["-KILL", "-f", &flag]).status();
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

struct SessionInner {
    url: String,
    title: String,
    headed: bool,
    manual_auth: bool,
    pre_auth_url: String,
    latest_frame: String,
    console_logs: VecDeque<Value>,
    network_errors: VecDeque<Value>,
}

pub struct BrowserSession {
    thread_id: String,
    session_dir: PathBuf,
    profile_dir: PathBuf,
    blocked_daemon_port: Option<u16>,
    state: Arc<Mutex<SessionInner>>,
    alive: Arc<AtomicBool>,
    child: Mutex<Option<Child>>,
    cmd_tx: AsyncMutex<Option<mpsc::UnboundedSender<String>>>,
    /// Chrome's name for our connection to the page
    page: Mutex<String>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>,
    cmd_id: AtomicU64,
    ws_tx: broadcast::Sender<Value>,
    sse_tx: broadcast::Sender<Value>,
    start_lock: AsyncMutex<()>,
}

impl BrowserSession {
    pub fn new(
        thread_id: String,
        session_dir: PathBuf,
        profile_dir: PathBuf,
        blocked_daemon_port: Option<u16>,
        sse_tx: broadcast::Sender<Value>,
    ) -> Self {
        let (ws_tx, _) = broadcast::channel(32);
        Self {
            thread_id,
            session_dir,
            profile_dir,
            blocked_daemon_port,
            state: Arc::new(Mutex::new(SessionInner {
                url: "about:blank".into(),
                title: String::new(),
                headed: false,
                manual_auth: false,
                pre_auth_url: String::new(),
                latest_frame: String::new(),
                console_logs: VecDeque::with_capacity(80),
                network_errors: VecDeque::with_capacity(50),
            })),
            alive: Arc::new(AtomicBool::new(false)),
            child: Mutex::new(None),
            cmd_tx: AsyncMutex::new(None),
            page: Mutex::new(String::new()),
            pending: Arc::new(Mutex::new(HashMap::new())),
            cmd_id: AtomicU64::new(1),
            ws_tx,
            sse_tx,
            start_lock: AsyncMutex::new(()),
        }
    }

    pub fn subscribe_ws(&self) -> broadcast::Receiver<Value> {
        self.ws_tx.subscribe()
    }

    pub fn is_manual_auth(&self) -> bool {
        self.state.lock().unwrap().manual_auth
    }

    #[cfg(test)]
    pub fn set_manual_auth_for_test(&self, active: bool) {
        self.state.lock().unwrap().manual_auth = active;
    }

    pub fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }

    pub fn is_running(&self) -> bool {
        if !self.alive.load(Ordering::Relaxed) {
            return false;
        }
        let mut guard = self.child.lock().unwrap();
        if let Some(ref mut ch) = *guard {
            return matches!(ch.try_wait(), Ok(None));
        }
        false
    }

    pub fn status_payload(&self) -> Value {
        let running = self.is_running();
        let st = self.state.lock().unwrap();
        let err_count = st
            .console_logs
            .iter()
            .filter(|c| matches!(c.get("level").and_then(|v| v.as_str()), Some("error" | "assert")))
            .count()
            + st.network_errors.len();
        let console: Vec<Value> = st.console_logs.iter().rev().take(40).cloned().collect::<Vec<_>>().into_iter().rev().collect();
        let net: Vec<Value> = st.network_errors.iter().rev().take(30).cloned().collect::<Vec<_>>().into_iter().rev().collect();
        json!({
            "type": "status",
            "running": running,
            "headed": st.headed,
            "manual_auth": st.manual_auth,
            "pre_auth_url": st.pre_auth_url,
            "url": st.url,
            "title": st.title,
            "viewport": { "width": VIEWPORT_W, "height": VIEWPORT_H },
            "frame": st.latest_frame,
            "console": console,
            "network_errors": net,
            "error_count": err_count,
        })
    }

    pub async fn ensure_started(&self, headed: Option<bool>) -> Result<(), String> {
        let _guard = self.start_lock.lock().await;
        let cur_headed = self.state.lock().unwrap().headed;
        if let Some(h) = headed {
            if self.is_running() && h != cur_headed {
                let prev_url = self.state.lock().unwrap().url.clone();
                self.stop_unlocked().await;
                self.state.lock().unwrap().headed = h;
                self.start_unlocked().await?;
                if !prev_url.is_empty() && prev_url != "about:blank" {
                    let _ = self.navigate(&prev_url).await;
                }
                return Ok(());
            }
            if !self.is_running() {
                self.state.lock().unwrap().headed = h;
            }
        }
        if self.is_running() {
            return Ok(());
        }
        self.start_unlocked().await
    }

    async fn start_unlocked(&self) -> Result<(), String> {
        // After its page was closed, an old Chrome can still be there and use the profile
        self.stop_unlocked().await;
        let chrome_bin = find_chrome_binary().ok_or_else(|| {
            "No Chrome or Chromium binary found. Install Google Chrome or set ONEAI_CHROME_BIN.".to_string()
        })?;
        if let Some(p) = self.profile_dir.parent() {
            let _ = fs::create_dir_all(p);
        }
        let canon_profile = ensure_private_dir_no_symlink(&self.profile_dir)
            .map_err(|e| format!("Blocked unsafe browser profile directory: {e}"))?;
        if let Some(p) = self.session_dir.parent() {
            let _ = fs::create_dir_all(p);
        }
        let _ = ensure_private_dir_no_symlink(&self.session_dir)
            .map_err(|e| format!("Blocked unsafe session directory: {e}"))?;
        let _ = ensure_session_subdir(&self.session_dir, "logs")
            .map_err(|e| format!("Blocked unsafe session logs directory: {e}"))?;
        let headed = self.state.lock().unwrap().headed;

        let mut args: Vec<String> = vec![
            "--remote-debugging-pipe".into(),
            format!("--user-data-dir={}", canon_profile.display()),
            format!("--window-size={VIEWPORT_W},{VIEWPORT_H}"),
            "--host-resolver-rules=MAP metadata.google.internal ~NOTFOUND,MAP metadata.goog ~NOTFOUND,MAP metadata ~NOTFOUND,MAP instance-data ~NOTFOUND".into(),
            "--no-first-run".into(),
            "--no-default-browser-check".into(),
            "--disable-background-networking".into(),
            "--disable-component-update".into(),
            "--simulate-outdated-no-au=Tue, 31 Dec 2099 23:59:59 GMT".into(),
            "--no-service-autorun".into(),
            "--disable-default-apps".into(),
            "--disable-extensions".into(),
            "--metrics-recording-only".into(),
            "--disable-client-side-phishing-detection".into(),
            "--disable-features=MediaRouter,OptimizationHints,Translate".into(),
            "--disable-sync".into(),
            "--disable-popup-blocking".into(),
            "--mute-audio".into(),
            "about:blank".into(),
        ];
        if !headed {
            args.insert(0, "--headless=new".into());
        }

        let mut cmd = Command::new(&chrome_bin);
        cmd.args(&args)
            .env("GOOGLE_UPDATE_DISABLE", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let (child, pipe) = spawn_with_pipe(&mut cmd).map_err(|e| format!("Failed to spawn Chrome: {e}"))?;
        *self.child.lock().unwrap() = Some(child);

        let (from_chrome, mut to_chrome) = pipe.into_split();
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        *self.cmd_tx.lock().await = Some(tx.clone());
        self.page.lock().unwrap().clear();
        self.alive.store(true, Ordering::Relaxed);

        let alive_w = self.alive.clone();
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                // A zero byte ends each message. JSON never contains one.
                if to_chrome.write_all(&[msg.as_bytes(), &[0]].concat()).await.is_err() {
                    break;
                }
            }
            alive_w.store(false, Ordering::Relaxed);
        });

        let pending_r = self.pending.clone();
        let state_r = self.state.clone();
        let ws_tx_r = self.ws_tx.clone();
        let alive_r = self.alive.clone();
        let ack_tx = tx.clone();
        let blocked_port_r = self.blocked_daemon_port;
        let fetch_cmd_id = AtomicU64::new(800_000_000);

        tokio::spawn(async move {
            let mut from_chrome = BufReader::new(from_chrome);
            let mut msg = Vec::new();
            loop {
                msg.clear();
                let read = (&mut from_chrome).take(MAX_CDP_MESSAGE).read_until(0, &mut msg).await;
                if read.is_err() || msg.pop() != Some(0) {
                    break; // Chrome has quit, or the message is far too long
                }
                let Ok(data) = serde_json::from_slice::<Value>(&msg) else { continue };
                if let Some(id) = data.get("id").and_then(|v| v.as_u64()) {
                    if let Some(waiter) = pending_r.lock().unwrap().remove(&id) {
                        if let Some(err) = data.get("error") {
                            let _ = waiter.send(Err(err.to_string()));
                        } else {
                            let _ = waiter.send(Ok(data.get("result").cloned().unwrap_or_else(|| json!({}))));
                        }
                    }
                    continue;
                }
                let method = data.get("method").and_then(|v| v.as_str()).unwrap_or("");
                let params = data.get("params").cloned().unwrap_or_else(|| json!({}));
                match method {
                    // The page was closed
                    "Target.detachedFromTarget" => break,
                    "Fetch.requestPaused" => {
                        let req_id = params.get("requestId").and_then(|v| v.as_str()).unwrap_or("");
                        let req_url = params
                            .get("request")
                            .and_then(|r| r.get("url"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let res_type = params
                            .get("resourceType")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if !req_id.is_empty() {
                            let cid = fetch_cmd_id.fetch_add(1, Ordering::Relaxed);
                            let mut reply = match validate_cdp_fetch_request(req_url, res_type, blocked_port_r) {
                                Ok(()) => json!({
                                    "id": cid,
                                    "method": "Fetch.continueRequest",
                                    "params": { "requestId": req_id },
                                }),
                                Err(reason) => {
                                    let entry = json!({
                                        "kind": "blocked",
                                        "error": reason,
                                        "url": req_url.chars().take(200).collect::<String>(),
                                        "type": res_type,
                                        "ts": Utc::now().format("%H:%M:%S").to_string(),
                                    });
                                    {
                                        let mut st = state_r.lock().unwrap();
                                        if st.network_errors.len() >= 50 {
                                            st.network_errors.pop_front();
                                        }
                                        st.network_errors.push_back(entry.clone());
                                    }
                                    let _ = ws_tx_r.send(json!({ "type": "network_error", "entry": entry }));
                                    json!({
                                        "id": cid,
                                        "method": "Fetch.failRequest",
                                        "params": { "requestId": req_id, "errorReason": "BlockedByClient" },
                                    })
                                }
                            };
                            if let Some(sess_id) = data.get("sessionId").filter(|v| !v.is_null()) {
                                reply["sessionId"] = sess_id.clone();
                            }
                            let _ = ack_tx.send(reply.to_string());
                        }
                    }
                    "Page.screencastFrame" => {
                        let sid = params.get("sessionId").and_then(|v| v.as_i64());
                        let b64 = params.get("data").and_then(|v| v.as_str()).unwrap_or("").to_string();
                        if !b64.is_empty() {
                            let (u, t) = {
                                let mut st = state_r.lock().unwrap();
                                st.latest_frame = b64.clone();
                                (st.url.clone(), st.title.clone())
                            };
                            let _ = ws_tx_r.send(json!({ "type": "frame", "data": b64, "url": u, "title": t }));
                        }
                        if let Some(s) = sid {
                            let ack = json!({
                                "id": 900_000_000 + (s.unsigned_abs() % 100_000),
                                "sessionId": data["sessionId"],
                                "method": "Page.screencastFrameAck",
                                "params": { "sessionId": s },
                            });
                            let _ = ack_tx.send(ack.to_string());
                        }
                    }
                    "Page.frameNavigated" => {
                        let frame = params.get("frame").cloned().unwrap_or_else(|| json!({}));
                        if frame.get("parentId").is_none() {
                            if let Some(u) = frame.get("url").and_then(|v| v.as_str()) {
                                let title = {
                                    let mut st = state_r.lock().unwrap();
                                    st.url = u.to_string();
                                    st.title.clone()
                                };
                                let _ = ws_tx_r.send(json!({ "type": "meta", "url": u, "title": title }));
                            }
                        }
                    }
                    "Page.navigatedWithinDocument" => {
                        if let Some(u) = params.get("url").and_then(|v| v.as_str()) {
                            let title = {
                                let mut st = state_r.lock().unwrap();
                                st.url = u.to_string();
                                st.title.clone()
                            };
                            let _ = ws_tx_r.send(json!({ "type": "meta", "url": u, "title": title }));
                        }
                    }
                    "Runtime.consoleAPICalled" => {
                        let ctype = params.get("type").and_then(|v| v.as_str()).unwrap_or("log");
                        let parts: Vec<String> = params
                            .get("args")
                            .and_then(|v| v.as_array())
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|a| {
                                        a.get("value")
                                            .map(|v| v.to_string().trim_matches('"').to_string())
                                            .or_else(|| a.get("description").and_then(|v| v.as_str()).map(|s| s.to_string()))
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        let txt: String = parts.join(" ").trim().chars().take(500).collect();
                        if !txt.is_empty() {
                            let entry = json!({
                                "level": ctype,
                                "text": txt,
                                "ts": Utc::now().format("%H:%M:%S").to_string(),
                            });
                            {
                                let mut st = state_r.lock().unwrap();
                                if st.console_logs.len() >= 80 {
                                    st.console_logs.pop_front();
                                }
                                st.console_logs.push_back(entry.clone());
                            }
                            let _ = ws_tx_r.send(json!({ "type": "console", "entry": entry }));
                        }
                    }
                    "Runtime.exceptionThrown" => {
                        let det = params.get("exceptionDetails").cloned().unwrap_or_else(|| json!({}));
                        let txt: String = det
                            .get("exception")
                            .and_then(|e| e.get("description"))
                            .and_then(|v| v.as_str())
                            .or_else(|| det.get("text").and_then(|v| v.as_str()))
                            .unwrap_or("Uncaught exception")
                            .chars()
                            .take(500)
                            .collect();
                        let entry = json!({
                            "level": "error",
                            "text": txt,
                            "ts": Utc::now().format("%H:%M:%S").to_string(),
                        });
                        {
                            let mut st = state_r.lock().unwrap();
                            if st.console_logs.len() >= 80 {
                                st.console_logs.pop_front();
                            }
                            st.console_logs.push_back(entry.clone());
                        }
                        let _ = ws_tx_r.send(json!({ "type": "console", "entry": entry }));
                    }
                    "Network.loadingFailed" => {
                        let err_text = params.get("errorText").and_then(|v| v.as_str()).unwrap_or("Network failed");
                        if err_text != "net::ERR_ABORTED" {
                            let entry = json!({
                                "kind": "failed",
                                "error": err_text,
                                "type": params.get("type").and_then(|v| v.as_str()).unwrap_or(""),
                                "ts": Utc::now().format("%H:%M:%S").to_string(),
                            });
                            {
                                let mut st = state_r.lock().unwrap();
                                if st.network_errors.len() >= 50 {
                                    st.network_errors.pop_front();
                                }
                                st.network_errors.push_back(entry.clone());
                            }
                            let _ = ws_tx_r.send(json!({ "type": "network_error", "entry": entry }));
                        }
                    }
                    "Network.responseReceived" => {
                        let resp = params.get("response").cloned().unwrap_or_else(|| json!({}));
                        let status = resp.get("status").and_then(|v| v.as_i64()).unwrap_or(0);
                        if status >= 400 {
                            let u: String = resp.get("url").and_then(|v| v.as_str()).unwrap_or("").chars().take(200).collect();
                            let entry = json!({
                                "kind": "http",
                                "status": status,
                                "url": u,
                                "ts": Utc::now().format("%H:%M:%S").to_string(),
                            });
                            {
                                let mut st = state_r.lock().unwrap();
                                if st.network_errors.len() >= 50 {
                                    st.network_errors.pop_front();
                                }
                                st.network_errors.push_back(entry.clone());
                            }
                            let _ = ws_tx_r.send(json!({ "type": "network_error", "entry": entry }));
                        }
                    }
                    _ => {}
                }
            }
            alive_r.store(false, Ordering::Relaxed);
            for (_, waiter) in pending_r.lock().unwrap().drain() {
                let _ = waiter.send(Err("Browser CDP connection closed".into()));
            }
        });

        if let Err(e) = self.attach_to_page().await {
            let has_quit = !self.is_running();
            self.stop_unlocked().await;
            return Err(if has_quit { "Chrome exited unexpectedly during startup.".into() } else { e });
        }
        self.send_cdp("Page.enable", None, 10).await?;
        self.send_cdp("Runtime.enable", None, 10).await?;
        self.send_cdp("Network.enable", None, 10).await?;
        self.send_cdp(
            "Fetch.enable",
            Some(json!({ "patterns": [{ "urlPattern": "*", "requestStage": "Request" }] })),
            10,
        )
        .await?;
        self.send_cdp("DOM.enable", None, 10).await?;
        self.send_cdp(
            "Emulation.setDeviceMetricsOverride",
            Some(json!({ "width": VIEWPORT_W, "height": VIEWPORT_H, "deviceScaleFactor": 1, "mobile": false })),
            10,
        )
        .await?;
        self.send_cdp(
            "Page.startScreencast",
            Some(json!({ "format": "jpeg", "quality": 76, "maxWidth": VIEWPORT_W, "maxHeight": VIEWPORT_H, "everyNthFrame": 1 })),
            10,
        )
        .await?;

        let _ = self.ws_tx.send(self.status_payload());
        let _ = self.sse_tx.send(json!({
            "type": "browser_updated",
            "thread_id": self.thread_id,
            "url": self.state.lock().unwrap().url,
        }));
        Ok(())
    }

    /// Chrome answers as soon as it is ready, and opens its first page a moment later.
    async fn attach_to_page(&self) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let found = self.send_cdp("Target.getTargets", None, 15).await?;
            let targets = found["targetInfos"].as_array().cloned().unwrap_or_default();
            let mut pages = targets.iter().filter(|t| t["type"] == "page");
            let first = pages.clone().next();
            if let Some(page) = pages.find(|t| t["url"] == "about:blank").or(first) {
                let to = json!({ "targetId": page["targetId"], "flatten": true });
                let attached = self.send_cdp("Target.attachToTarget", Some(to), 10).await?;
                *self.page.lock().unwrap() = attached["sessionId"].as_str().unwrap_or_default().to_string();
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err("Timed out waiting for the first page of Chrome.".into())
    }

    /// To the page, or to Chrome itself as long as there is no page.
    async fn send_cdp(&self, method: &str, params: Option<Value>, timeout_secs: u64) -> Result<Value, String> {
        let tx = self
            .cmd_tx
            .lock()
            .await
            .clone()
            .ok_or_else(|| "Chrome is not connected.".to_string())?;
        let cid = self.cmd_id.fetch_add(1, Ordering::Relaxed);
        let (res_tx, res_rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(cid, res_tx);
        let mut msg = json!({ "id": cid, "method": method });
        if let Some(p) = params {
            msg["params"] = p;
        }
        let page = self.page.lock().unwrap().clone();
        if !page.is_empty() {
            msg["sessionId"] = page.into();
        }
        tx.send(msg.to_string()).map_err(|_| "CDP send channel closed".to_string())?;
        match tokio::time::timeout(Duration::from_secs(timeout_secs), res_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("CDP command cancelled".into()),
            Err(_) => {
                self.pending.lock().unwrap().remove(&cid);
                Err(format!("CDP command `{method}` timed out"))
            }
        }
    }

    async fn refresh_meta(&self) {
        if let Ok(res) = self
            .send_cdp(
                "Runtime.evaluate",
                Some(json!({ "expression": "({url: location.href, title: document.title})", "returnByValue": true })),
                5,
            )
            .await
        {
            if let Some(val) = res.get("result").and_then(|r| r.get("value")) {
                let mut st = self.state.lock().unwrap();
                if let Some(u) = val.get("url").and_then(|v| v.as_str()) {
                    if !u.is_empty() {
                        st.url = u.to_string();
                        if u != "about:blank" && !is_auth_host_url(u) {
                            st.pre_auth_url = u.to_string();
                        }
                    }
                }
                if let Some(t) = val.get("title").and_then(|v| v.as_str()) {
                    st.title = t.to_string();
                }
            }
        }
    }

    async fn capture_frame_fallback(&self) {
        if let Ok(shot) = self
            .send_cdp("Page.captureScreenshot", Some(json!({ "format": "jpeg", "quality": 78 })), 10)
            .await
        {
            if let Some(b64) = shot.get("data").and_then(|v| v.as_str()) {
                if !b64.is_empty() {
                    let (u, t) = {
                        let mut st = self.state.lock().unwrap();
                        st.latest_frame = b64.to_string();
                        (st.url.clone(), st.title.clone())
                    };
                    let _ = self.ws_tx.send(json!({ "type": "frame", "data": b64, "url": u, "title": t }));
                }
            }
        }
    }

    async fn snapshot(&self) -> Result<Value, String> {
        let res = self
            .send_cdp("Runtime.evaluate", Some(json!({ "expression": SNAPSHOT_JS, "returnByValue": true })), 10)
            .await?;
        let val = res.get("result").and_then(|r| r.get("value")).cloned().unwrap_or_else(|| json!({}));
        if val.is_object() {
            let mut st = self.state.lock().unwrap();
            if let Some(u) = val.get("url").and_then(|v| v.as_str()) {
                st.url = u.to_string();
            }
            if let Some(t) = val.get("title").and_then(|v| v.as_str()) {
                st.title = t.to_string();
            }
            return Ok(val);
        }
        let st = self.state.lock().unwrap();
        Ok(json!({ "url": st.url, "title": st.title, "headings": [], "refs": [], "text_excerpt": "" }))
    }

    async fn navigate(&self, raw_url: &str) -> Result<Value, String> {
        let target = validate_navigation_url(raw_url, self.blocked_daemon_port)?;
        {
            let mut st = self.state.lock().unwrap();
            if target != "about:blank" && !is_auth_host_url(&target) {
                st.pre_auth_url = target.clone();
            }
            st.console_logs.clear();
            st.network_errors.clear();
        }
        let nav = self.send_cdp("Page.navigate", Some(json!({ "url": target })), 25).await?;
        if let Some(err) = nav.get("errorText").and_then(|v| v.as_str()) {
            return Err(format!("Navigation failed: {err}"));
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let Ok(res) = self
                .send_cdp("Runtime.evaluate", Some(json!({ "expression": "document.readyState", "returnByValue": true })), 3)
                .await
            {
                let rs = res.get("result").and_then(|r| r.get("value")).and_then(|v| v.as_str()).unwrap_or("");
                if rs == "interactive" || rs == "complete" {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        tokio::time::sleep(Duration::from_millis(350)).await;
        self.refresh_meta().await;
        self.capture_frame_fallback().await;
        self.snapshot().await
    }

    async fn resolve_target_center(&self, target: &str) -> Result<(f64, f64), String> {
        let t = target.trim();
        let selector = if t.starts_with('e') && t.len() > 1 && t[1..].chars().all(|c| c.is_ascii_digit()) {
            format!("[data-oneai-ref=\"{t}\"]")
        } else {
            t.to_string()
        };
        let sel_json = serde_json::to_string(&selector).unwrap_or_else(|_| "\"\"".into());
        let js = format!(
            "(() => {{ const el = document.querySelector({sel_json}); if (!el) return null; el.scrollIntoView({{block: 'center', inline: 'center'}}); const r = el.getBoundingClientRect(); return {{x: r.left + r.width / 2, y: r.top + r.height / 2}}; }})()"
        );
        let res = self
            .send_cdp("Runtime.evaluate", Some(json!({ "expression": js, "returnByValue": true })), 8)
            .await?;
        let val = res.get("result").and_then(|r| r.get("value"));
        if let Some(obj) = val.and_then(|v| v.as_object()) {
            let x = obj.get("x").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let y = obj.get("y").and_then(|v| v.as_f64()).unwrap_or(0.0);
            return Ok((x, y));
        }
        Err(format!("Element not found: {target} (run `oneai-browser snapshot` first)"))
    }

    async fn click_xy(&self, x: f64, y: f64, button: &str) -> Result<(), String> {
        self.send_cdp("Input.dispatchMouseEvent", Some(json!({ "type": "mouseMoved", "x": x, "y": y })), 5).await?;
        self.send_cdp("Input.dispatchMouseEvent", Some(json!({ "type": "mousePressed", "x": x, "y": y, "button": button, "clickCount": 1 })), 5).await?;
        self.send_cdp("Input.dispatchMouseEvent", Some(json!({ "type": "mouseReleased", "x": x, "y": y, "button": button, "clickCount": 1 })), 5).await?;
        tokio::time::sleep(Duration::from_millis(250)).await;
        self.refresh_meta().await;
        self.capture_frame_fallback().await;
        Ok(())
    }

    async fn press_key(&self, key: &str) -> Result<(), String> {
        let mut down = key_params(key);
        let has_txt = down.contains_key("text");
        down.insert("type".into(), Value::String("rawKeyDown".into()));
        self.send_cdp("Input.dispatchKeyEvent", Some(Value::Object(down)), 5).await?;
        if has_txt {
            let mut ch = key_params(key);
            ch.insert("type".into(), Value::String("char".into()));
            self.send_cdp("Input.dispatchKeyEvent", Some(Value::Object(ch)), 5).await?;
        }
        let mut up = key_params(key);
        up.insert("type".into(), Value::String("keyUp".into()));
        self.send_cdp("Input.dispatchKeyEvent", Some(Value::Object(up)), 5).await?;
        tokio::time::sleep(Duration::from_millis(120)).await;
        self.capture_frame_fallback().await;
        Ok(())
    }

    async fn screenshot(&self, filename: &str) -> Result<String, String> {
        let canon_logs = ensure_session_subdir(&self.session_dir, "logs")
            .map_err(|e| format!("Blocked unsafe session logs directory: {e}"))?;
        let mut fname = if filename.trim().is_empty() {
            format!("browser-{}.png", Utc::now().timestamp_millis())
        } else {
            Path::new(filename)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("browser.png")
                .to_string()
        };
        if !fname.to_lowercase().ends_with(".png") {
            fname.push_str(".png");
        }
        let out_path = canon_logs.join(&fname);
        let res = self.send_cdp("Page.captureScreenshot", Some(json!({ "format": "png" })), 15).await?;
        let b64 = res.get("data").and_then(|v| v.as_str()).unwrap_or("");
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| e.to_string())?;
        atomic_write_bytes_inside(&canon_logs, &out_path, &raw)
            .map_err(|e| format!("Blocked unsafe screenshot write: {e}"))?;
        Ok(out_path.to_string_lossy().to_string())
    }

    pub async fn execute(&self, action: &str, params: &Value) -> Result<Value, String> {
        self.execute_with_scope(action, params, true).await
    }

    pub async fn execute_with_scope(
        &self,
        action: &str,
        params: &Value,
        full_ipc: bool,
    ) -> Result<Value, String> {
        let act = action.trim().to_lowercase();
        if !full_ipc {
            if matches!(act.as_str(), "manual_auth" | "resume_auth" | "set_mode") {
                return Err(format!(
                    "Blocked: {act} is UI-only and requires full X-OneAI-IPC-Token authentication."
                ));
            }
            if self.is_manual_auth() {
                return Err(
                    "Blocked: browser automation is paused while interactive manual_auth sign-in is active."
                        .into(),
                );
            }
        }
        if act == "status" {
            return Ok(self.status_payload());
        }
        if act == "close" {
            self.stop().await;
            self.state.lock().unwrap().manual_auth = false;
            return Ok(json!({ "ok": true, "running": false }));
        }
        if act == "manual_auth" {
            return self.launch_manual_auth(params.get("url").and_then(|v| v.as_str())).await;
        }
        if act == "resume_auth" {
            return self.resume_from_manual_auth(params.get("url").and_then(|v| v.as_str())).await;
        }
        if act == "set_mode" {
            let headed = params.get("headed").and_then(|v| v.as_bool()).unwrap_or(false);
            if self.state.lock().unwrap().manual_auth {
                let profile = self.profile_dir.clone();
                let _ = tokio::task::spawn_blocking(move || stop_external_chrome_for_profile(&profile)).await;
                self.state.lock().unwrap().manual_auth = false;
            }
            self.ensure_started(Some(headed)).await?;
            return Ok(self.status_payload());
        }

        if self.state.lock().unwrap().manual_auth {
            let profile = self.profile_dir.clone();
            let _ = tokio::task::spawn_blocking(move || stop_external_chrome_for_profile(&profile)).await;
            self.state.lock().unwrap().manual_auth = false;
        }
        self.ensure_started(None).await?;

        match act.as_str() {
            "open" => {
                let url = params.get("url").and_then(|v| v.as_str()).unwrap_or("about:blank");
                let mut snap = self.navigate(url).await?;
                let shot = self.screenshot("browser-latest.png").await?;
                let (errs, nets, cur_url) = {
                    let st = self.state.lock().unwrap();
                    let errs: Vec<Value> = st
                        .console_logs
                        .iter()
                        .filter(|c| matches!(c.get("level").and_then(|v| v.as_str()), Some("error" | "assert")))
                        .rev()
                        .take(10)
                        .cloned()
                        .collect();
                    let nets: Vec<Value> = st.network_errors.iter().rev().take(10).cloned().collect();
                    (errs, nets, st.url.clone())
                };
                let _ = self.sse_tx.send(json!({ "type": "browser_updated", "thread_id": self.thread_id, "url": cur_url }));
                if let Some(obj) = snap.as_object_mut() {
                    obj.insert("screenshot_path".into(), Value::String(shot));
                    obj.insert("console_errors".into(), Value::Array(errs));
                    obj.insert("network_errors".into(), Value::Array(nets));
                }
                Ok(snap)
            }
            "snapshot" => self.snapshot().await,
            "click" => {
                if let (Some(x), Some(y)) = (
                    params.get("x").and_then(|v| v.as_f64()),
                    params.get("y").and_then(|v| v.as_f64()),
                ) {
                    let btn = params.get("button").and_then(|v| v.as_str()).unwrap_or("left");
                    self.click_xy(x, y, btn).await?;
                    let st = self.state.lock().unwrap();
                    return Ok(json!({ "ok": true, "url": st.url, "title": st.title }));
                }
                let target = params.get("target").and_then(|v| v.as_str()).unwrap_or("");
                let (x, y) = self.resolve_target_center(target).await?;
                self.click_xy(x, y, "left").await?;
                self.snapshot().await
            }
            "fill" => {
                let target = params.get("target").and_then(|v| v.as_str()).unwrap_or("");
                let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let submit = params.get("submit").and_then(|v| v.as_bool()).unwrap_or(false);
                let (x, y) = self.resolve_target_center(target).await?;
                self.click_xy(x, y, "left").await?;
                let sel = if target.starts_with('e') && target.len() > 1 && target[1..].chars().all(|c| c.is_ascii_digit()) {
                    format!("[data-oneai-ref=\"{target}\"]")
                } else {
                    target.to_string()
                };
                let sel_json = serde_json::to_string(&sel).unwrap_or_else(|_| "\"\"".into());
                let clear_js = format!(
                    "(() => {{ const el = document.querySelector({sel_json}); if (!el) return false; el.focus(); if ('value' in el) {{ el.value = ''; el.dispatchEvent(new Event('input', {{bubbles:true}})); }} else if (el.isContentEditable) {{ el.textContent = ''; }} return true; }})()"
                );
                let _ = self.send_cdp("Runtime.evaluate", Some(json!({ "expression": clear_js, "returnByValue": true })), 5).await;
                if !text.is_empty() {
                    self.send_cdp("Input.insertText", Some(json!({ "text": text })), 5).await?;
                }
                if submit {
                    self.press_key("Enter").await?;
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
                self.refresh_meta().await;
                self.capture_frame_fallback().await;
                self.snapshot().await
            }
            "type" => {
                let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("");
                self.send_cdp("Input.insertText", Some(json!({ "text": text })), 5).await?;
                tokio::time::sleep(Duration::from_millis(100)).await;
                self.capture_frame_fallback().await;
                Ok(json!({ "ok": true }))
            }
            "key" | "press" => {
                let key = params.get("key").and_then(|v| v.as_str()).unwrap_or("Enter");
                self.press_key(key).await?;
                let u = self.state.lock().unwrap().url.clone();
                Ok(json!({ "ok": true, "url": u }))
            }
            "scroll" => {
                let dx = params.get("dx").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let dy = params.get("dy").and_then(|v| v.as_f64()).unwrap_or(500.0);
                let x = params.get("x").and_then(|v| v.as_f64()).unwrap_or(VIEWPORT_W as f64 / 2.0);
                let y = params.get("y").and_then(|v| v.as_f64()).unwrap_or(VIEWPORT_H as f64 / 2.0);
                self.send_cdp("Input.dispatchMouseEvent", Some(json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": dx, "deltaY": dy })), 5).await?;
                tokio::time::sleep(Duration::from_millis(150)).await;
                self.capture_frame_fallback().await;
                Ok(json!({ "ok": true }))
            }
            "back" | "forward" | "reload" => {
                if act == "reload" {
                    let _ = self.send_cdp("Page.reload", None, 15).await;
                } else {
                    let expr = if act == "back" { "history.back()" } else { "history.forward()" };
                    let _ = self.send_cdp("Runtime.evaluate", Some(json!({ "expression": expr })), 5).await;
                }
                tokio::time::sleep(Duration::from_millis(350)).await;
                self.refresh_meta().await;
                self.capture_frame_fallback().await;
                let st = self.state.lock().unwrap();
                Ok(json!({ "ok": true, "url": st.url, "title": st.title }))
            }
            "eval" => {
                let expr = params.get("expression").and_then(|v| v.as_str()).unwrap_or("");
                let res = self
                    .send_cdp("Runtime.evaluate", Some(json!({ "expression": expr, "awaitPromise": true, "returnByValue": true })), 20)
                    .await?;
                if let Some(exc) = res.get("exceptionDetails") {
                    return Err(exc.to_string());
                }
                Ok(json!({ "value": res.get("result").and_then(|r| r.get("value")).cloned().unwrap_or(Value::Null) }))
            }
            "screenshot" => {
                let fname = params.get("filename").and_then(|v| v.as_str()).unwrap_or("");
                let p = self.screenshot(fname).await?;
                let st = self.state.lock().unwrap();
                Ok(json!({ "screenshot_path": p, "url": st.url, "title": st.title }))
            }
            "console" => {
                let st = self.state.lock().unwrap();
                Ok(json!({
                    "url": st.url,
                    "console": st.console_logs.iter().cloned().collect::<Vec<_>>(),
                    "network_errors": st.network_errors.iter().cloned().collect::<Vec<_>>(),
                }))
            }
            _ => Err(format!("Unknown browser action: {action}")),
        }
    }

    async fn launch_manual_auth(&self, requested_url: Option<&str>) -> Result<Value, String> {
        let _g = self.start_lock.lock().await;
        let chrome_bin = find_chrome_binary().ok_or_else(|| {
            "No Chrome or Chromium binary found. Install Google Chrome or set ONEAI_CHROME_BIN.".to_string()
        })?;
        if let Some(p) = self.profile_dir.parent() {
            let _ = fs::create_dir_all(p);
        }
        let _ = ensure_private_dir_no_symlink(&self.profile_dir)
            .map_err(|e| format!("Blocked unsafe browser profile directory: {e}"))?;
        self.stop_unlocked().await;

        let target_url = {
            let st = self.state.lock().unwrap();
            let req = requested_url.unwrap_or("").trim();
            if !req.is_empty() && !req.to_lowercase().contains("/signin/rejected") {
                validate_navigation_url(req, self.blocked_daemon_port)?
            } else if !st.pre_auth_url.is_empty() && st.pre_auth_url != "about:blank" {
                st.pre_auth_url.clone()
            } else if !st.url.is_empty() && st.url != "about:blank" && !st.url.to_lowercase().contains("/signin/rejected") {
                st.url.clone()
            } else {
                "https://accounts.google.com".to_string()
            }
        };

        // Release any lingering external Chrome on this isolated profile before launching fresh
        let prof_for_stop = self.profile_dir.clone();
        let _ = tokio::task::spawn_blocking(move || stop_external_chrome_for_profile(&prof_for_stop)).await;

        let profile_arg = chrome_profile_flag(&self.profile_dir);

        // Launch genuine stock Chrome via macOS LaunchServices (`open -na`) with ZERO CDP/headless flags.
        // Because there is no remote debugging or automation, Google/Okta/Entra/Passkeys trust it natively,
        // and macOS attributes the process to Google Chrome rather than One AI Harness.app.
        #[cfg(target_os = "macos")]
        {
            if let Some(app_bundle) = find_macos_app_bundle(&chrome_bin) {
                Command::new("open")
                    .args([
                        "-na",
                        &app_bundle.to_string_lossy(),
                        "--args",
                        &profile_arg,
                        "--no-first-run",
                        "--no-default-browser-check",
                        "--disable-component-update",
                        &target_url,
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|e| format!("Failed to launch real Chrome for sign-in: {e}"))?;
            } else {
                Command::new(&chrome_bin)
                    .args([&profile_arg, "--no-first-run", "--no-default-browser-check", "--disable-component-update", &target_url])
                    .env("GOOGLE_UPDATE_DISABLE", "1")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|e| format!("Failed to launch Chrome for sign-in: {e}"))?;
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Command::new(&chrome_bin)
                .args([&profile_arg, "--no-first-run", "--no-default-browser-check", "--disable-component-update", &target_url])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("Failed to launch Chrome for sign-in: {e}"))?;
        }

        {
            let mut st = self.state.lock().unwrap();
            st.manual_auth = true;
            st.latest_frame.clear();
            if !is_auth_host_url(&target_url) {
                st.pre_auth_url = target_url.clone();
            }
        }
        let payload = self.status_payload();
        let _ = self.ws_tx.send(payload.clone());
        Ok(payload)
    }

    async fn resume_from_manual_auth(&self, requested_url: Option<&str>) -> Result<Value, String> {
        let prof = self.profile_dir.clone();
        let _ = tokio::task::spawn_blocking(move || stop_external_chrome_for_profile(&prof)).await;
        let target_url = {
            let mut st = self.state.lock().unwrap();
            st.manual_auth = false;
            let req = requested_url.unwrap_or("").trim();
            if !req.is_empty() && !req.to_lowercase().contains("/signin/rejected") {
                validate_navigation_url(req, self.blocked_daemon_port)?
            } else if !st.pre_auth_url.is_empty() && st.pre_auth_url != "about:blank" {
                st.pre_auth_url.clone()
            } else if !st.url.is_empty() && st.url != "about:blank" && !st.url.to_lowercase().contains("/signin/rejected") {
                st.url.clone()
            } else {
                "https://oneai.company".to_string()
            }
        };
        self.ensure_started(Some(false)).await?;
        let _ = self.navigate(&target_url).await;
        let payload = self.status_payload();
        let _ = self.ws_tx.send(payload.clone());
        Ok(payload)
    }

    async fn stop_unlocked(&self) {
        self.alive.store(false, Ordering::Relaxed);
        *self.cmd_tx.lock().await = None;
        let child_opt = self.child.lock().unwrap().take();
        if let Some(mut ch) = child_opt {
            #[cfg(unix)]
            unsafe {
                let pid = ch.id() as libc::pid_t;
                libc::killpg(pid, libc::SIGTERM);
                std::thread::sleep(Duration::from_millis(120));
                libc::killpg(pid, libc::SIGKILL);
            }
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }

    pub async fn stop(&self) {
        let _g = self.start_lock.lock().await;
        self.stop_unlocked().await;
        let _ = self.ws_tx.send(self.status_payload());
    }

    pub fn kill_sync(&self) {
        self.alive.store(false, Ordering::Relaxed);
        if let Some(mut ch) = self.child.lock().unwrap().take() {
            #[cfg(unix)]
            unsafe {
                libc::killpg(ch.id() as libc::pid_t, libc::SIGKILL);
            }
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }
}

fn short_profile_hash(input: &str) -> String {
    let hex_full = hex::encode(Sha256::digest(input.as_bytes()));
    hex_full[..16].to_string()
}

pub struct BrowserManager {
    data_dir: PathBuf,
    sessions: Mutex<HashMap<String, Arc<BrowserSession>>>,
    sse_tx: broadcast::Sender<Value>,
    blocked_daemon_port: Option<u16>,
}

impl BrowserManager {
    pub fn new(
        data_dir: PathBuf,
        sse_tx: broadcast::Sender<Value>,
        blocked_daemon_port: Option<u16>,
    ) -> Self {
        Self {
            data_dir,
            sessions: Mutex::new(HashMap::new()),
            sse_tx,
            blocked_daemon_port,
        }
    }

    pub fn get(&self, thread_id: &str) -> Option<Arc<BrowserSession>> {
        self.sessions.lock().unwrap().get(thread_id).cloned()
    }

    pub fn get_or_create(
        &self,
        thread_id: &str,
        project_id: Option<&str>,
        session_dir: PathBuf,
    ) -> Arc<BrowserSession> {
        let mut map = self.sessions.lock().unwrap();
        if let Some(existing) = map.get(thread_id) {
            return existing.clone();
        }
        // Isolate browser profiles per project (or per thread when project_id is absent) strictly
        // under Seatbelt-denied `<data_dir>/browser_profiles/` so untrusted repo threads never
        // share SSO/cookies with unrelated projects, and never derive `data_dir` from `session_dir`.
        let profiles_root = self.data_dir.join("browser_profiles");
        let _ = ensure_private_dir_no_symlink(&profiles_root);
        let primary_key = project_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|pid| format!("proj-{}", short_profile_hash(&format!("project:{pid}"))))
            .unwrap_or_else(|| format!("thr-{}", short_profile_hash(&format!("thread:{thread_id}"))));
        let primary_profile = profiles_root.join(primary_key);
        let primary_busy = map.values().any(|s| {
            s.profile_dir == primary_profile
                && (s.is_running() || s.state.lock().unwrap().manual_auth)
        });
        let profile_dir = if primary_busy {
            profiles_root.join(format!("thr-{}", short_profile_hash(&format!("thread:{thread_id}"))))
        } else {
            primary_profile
        };
        let _ = ensure_private_dir_no_symlink(&profile_dir);
        let sess = Arc::new(BrowserSession::new(
            thread_id.to_string(),
            session_dir,
            profile_dir,
            self.blocked_daemon_port,
            self.sse_tx.clone(),
        ));
        map.insert(thread_id.to_string(), sess.clone());
        sess
    }

    pub fn close_sync(&self, thread_id: &str) {
        if let Some(s) = self.sessions.lock().unwrap().remove(thread_id) {
            s.kill_sync();
        }
    }

    pub fn close_all_sync(&self) {
        let list: Vec<Arc<BrowserSession>> = self.sessions.lock().unwrap().drain().map(|(_, v)| v).collect();
        for s in list {
            s.kill_sync();
        }
    }
}

/// Zero-Python compiled `oneai-browser` CLI mode invoked via `oneai-harness --browser-cli <cmd> ...`.
pub fn run_browser_cli(args: &[String]) -> i32 {
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        println!(
            "Usage: oneai-browser <command> [args]\n\
             \x20 open <url>                   Navigate & return refs + errors + screenshot\n\
             \x20 snapshot                     List numbered interactive elements [e1..e45]\n\
             \x20 click <ref|selector>         Click element (e.g. e3 or '#submit')\n\
             \x20 fill <ref|selector> <text> [--submit]\n\
             \x20 press <key>                  Press key (Enter, Escape, Tab, ArrowDown...)\n\
             \x20 scroll <down|up> [px]        Scroll page vertically (default 600px)\n\
             \x20 eval <js>                    Evaluate JavaScript expression\n\
             \x20 console                      Show console logs & failed network requests\n\
             \x20 screenshot [name.png]        Save PNG into $SESSION_LOGS for view_image\n\
             \x20 back | forward | reload | close"
        );
        return 0;
    }

    let base = std::env::var("ONEAI_DAEMON_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:4110".into())
        .trim_end_matches('/')
        .to_string();
    let tid = std::env::var("ONEAI_THREAD_ID").unwrap_or_default().trim().to_string();
    let btok = std::env::var("ONEAI_BROWSER_TOKEN").unwrap_or_default().trim().to_string();
    if tid.is_empty() {
        eprintln!("Error: ONEAI_THREAD_ID is not set in this shell.");
        return 2;
    }

    let cmd = args[0].to_lowercase();
    let (action, params): (&str, Value) = match cmd.as_str() {
        "open" if args.len() >= 2 => ("open", json!({ "url": args[1] })),
        "snapshot" => ("snapshot", json!({})),
        "click" if args.len() >= 2 => ("click", json!({ "target": args[1] })),
        "fill" if args.len() >= 3 => {
            let submit = args[3..].iter().any(|a| a == "--submit");
            let text = args[2..].iter().filter(|a| *a != "--submit").cloned().collect::<Vec<_>>().join(" ");
            ("fill", json!({ "target": args[1], "text": text, "submit": submit }))
        }
        "press" if args.len() >= 2 => ("press", json!({ "key": args[1] })),
        "scroll" => {
            let dir = args.get(1).map(|s| s.to_lowercase()).unwrap_or_else(|| "down".into());
            let px: i64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(600);
            let dy = if dir == "up" { -px.abs() } else { px.abs() };
            ("scroll", json!({ "dx": 0, "dy": dy }))
        }
        "eval" if args.len() >= 2 => ("eval", json!({ "expression": args[1..].join(" ") })),
        "console" => ("console", json!({})),
        "screenshot" => ("screenshot", json!({ "filename": args.get(1).cloned().unwrap_or_default() })),
        "back" | "forward" | "reload" | "close" | "status" => (cmd.as_str(), json!({})),
        _ => {
            eprintln!("Unknown or incomplete command: {}", args.join(" "));
            return 2;
        }
    };

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let url = format!("{base}/api/threads/{tid}/browser/action");
    let res = rt.block_on(async {
        let client = crate::transport::build_standard_local_client(60);
        let mut req = client.post(&url).json(&json!({ "action": action, "params": params }));
        if !btok.is_empty() {
            req = req.header("x-oneai-browser-token", btok);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let txt = resp.text().await.unwrap_or_default();
        if status >= 400 {
            return Err(format!("Browser error (HTTP {status}): {txt}"));
        }
        serde_json::from_str::<Value>(&txt).map_err(|e| e.to_string())
    });

    match res {
        Ok(val) => {
            if matches!(action, "open" | "snapshot" | "click" | "fill") {
                print_snapshot(&val);
            } else if action == "eval" {
                let v = val.get("value").cloned().unwrap_or(Value::Null);
                if v.is_object() || v.is_array() {
                    println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
                } else {
                    println!("{}", v.as_str().map(|s| s.to_string()).unwrap_or_else(|| v.to_string()));
                }
            } else if action == "screenshot" {
                println!("Screenshot saved: {}", val.get("screenshot_path").and_then(|v| v.as_str()).unwrap_or(""));
            } else {
                println!("{}", serde_json::to_string_pretty(&val).unwrap_or_default());
            }
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn print_snapshot(res: &Value) {
    println!("URL: {}", res.get("url").and_then(|v| v.as_str()).unwrap_or(""));
    if let Some(t) = res.get("title").and_then(|v| v.as_str()) {
        if !t.is_empty() {
            println!("Title: {t}");
        }
    }
    if let Some(hs) = res.get("headings").and_then(|v| v.as_array()) {
        let joined: Vec<&str> = hs.iter().filter_map(|x| x.as_str()).collect();
        if !joined.is_empty() {
            println!("Headings: {}", joined.join(" | "));
        }
    }
    if let Some(refs) = res.get("refs").and_then(|v| v.as_array()) {
        if !refs.is_empty() {
            println!("\nInteractive elements:");
            for r in refs {
                if let Some(s) = r.as_str() {
                    println!("  {s}");
                }
            }
        }
    }
    if let Some(ex) = res.get("text_excerpt").and_then(|v| v.as_str()) {
        if !ex.is_empty() {
            let short: String = ex.chars().take(800).collect();
            println!("\nVisible text excerpt:\n{short}");
        }
    }
    if let Some(errs) = res.get("console_errors").and_then(|v| v.as_array()) {
        if !errs.is_empty() {
            println!("\nConsole errors ({}):", errs.len());
            for e in errs {
                println!(
                    "  [{}] {}",
                    e.get("level").and_then(|v| v.as_str()).unwrap_or("error"),
                    e.get("text").and_then(|v| v.as_str()).unwrap_or("")
                );
            }
        }
    }
    if let Some(sp) = res.get("screenshot_path").and_then(|v| v.as_str()) {
        if !sp.is_empty() {
            println!("\nScreenshot saved: {sp} (call view_image on this path to inspect visually)");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validate_navigation_url_blocks_sandbox_escapes_and_allows_dev_servers() {
        // Dangerous schemes blocked (prevents reading ~/.ssh, ~/.aws, etc. via unsandboxed Chrome)
        assert!(validate_navigation_url("file:///Users/alice/.ssh/id_rsa", Some(4110)).is_err());
        assert!(validate_navigation_url("FILE:///etc/passwd", Some(4110)).is_err());
        assert!(validate_navigation_url("chrome://settings", Some(4110)).is_err());
        assert!(validate_navigation_url("javascript:alert(1)", Some(4110)).is_err());
        assert!(validate_navigation_url("data:text/html,<script>alert(1)</script>", Some(4110)).is_err());
        assert!(validate_navigation_url("view-source:file:///etc/hosts", Some(4110)).is_err());

        // Cloud metadata & link-local blocked (including IPv4-mapped IPv6 & IPv6 link-local/IMDS)
        assert!(validate_navigation_url("http://169.254.169.254/latest/meta-data/", Some(4110)).is_err());
        assert!(validate_navigation_url("http://[::ffff:169.254.169.254]/latest/meta-data/", Some(4110)).is_err());
        assert!(validate_navigation_url("http://[::ffff:a9fe:a9fe]/latest/meta-data/", Some(4110)).is_err());
        assert!(validate_navigation_url("http://[fe80::1]/", Some(4110)).is_err());
        assert!(validate_navigation_url("http://[fd00:ec2::254]/latest/meta-data/", Some(4110)).is_err());
        assert!(validate_navigation_url("http://metadata.google.internal/computeMetadata/v1/", Some(4110)).is_err());

        // Harness's own internal IPC daemon port blocked (including IPv4-mapped IPv6 & IPv6 loopback)
        assert!(validate_navigation_url("http://127.0.0.1:4110/api/settings", Some(4110)).is_err());
        assert!(validate_navigation_url("http://localhost:4110/api/threads", Some(4110)).is_err());
        assert!(validate_navigation_url("http://[::ffff:127.0.0.1]:4110/api/settings", Some(4110)).is_err());
        assert!(validate_navigation_url("http://[::ffff:7f00:1]:4110/api/settings", Some(4110)).is_err());
        assert!(validate_navigation_url("http://[::1]:4110/api/settings", Some(4110)).is_err());
        assert!(validate_navigation_url("http://[::]:4110/api/settings", Some(4110)).is_err());

        // Normal web & local dev server URLs allowed
        assert_eq!(
            validate_navigation_url("http://localhost:3000/dashboard", Some(4110)).unwrap(),
            "http://localhost:3000/dashboard"
        );
        assert_eq!(
            validate_navigation_url("localhost:5173", Some(4110)).unwrap(),
            "http://localhost:5173/"
        );
        assert_eq!(
            validate_navigation_url("example.com", Some(4110)).unwrap(),
            "https://example.com/"
        );
        assert_eq!(validate_navigation_url("about:blank", Some(4110)).unwrap(), "about:blank");
    }

    async fn wait_until(done: &dyn Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(10));
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The real Chrome, if there is one. What the agent does in it works, and no other program can connect to it.
    #[tokio::test(flavor = "multi_thread")]
    async fn test_chrome_works_for_us_and_opens_no_port() {
        if find_chrome_binary().is_none() || !cfg!(target_os = "macos") {
            return;
        }
        let page = r#"<title>Shop</title><h1>Welcome</h1><input placeholder="Name">
            <button onclick="document.title = 'Hi ' + document.querySelector('input').value">Say hi</button>
            <script>console.error('it broke')</script>"#;
        let app = axum::Router::new().route("/", axum::routing::get(move || async move { axum::response::Html(page) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let open_ports = |who: &str, id: u32| {
            let args = ["-nP", "-a", who, &id.to_string(), "-iTCP", "-sTCP:LISTEN"].map(String::from);
            String::from_utf8(Command::new("/usr/sbin/lsof").args(args).output().unwrap().stdout).unwrap()
        };

        let tmp = std::env::temp_dir().join(format!("oneai-chrome-{}", crate::store::random_hex(4)));
        let browser = BrowserSession::new("t".into(), tmp.join("session"), tmp.join("profile"), None, broadcast::channel(8).0);
        let pid = || browser.child.lock().unwrap().as_ref().unwrap().id();
        for _ in 0..2 {
            let opened = browser.execute("open", &json!({ "url": url })).await.unwrap();
            assert_eq!((&opened["title"], &opened["headings"]), (&json!("Shop"), &json!(["Welcome"])));
            assert_eq!(opened["console_errors"][0]["text"], "it broke");
            assert!(fs::read(opened["screenshot_path"].as_str().unwrap()).unwrap().starts_with(b"\x89PNG"));
            browser.execute("fill", &json!({ "target": "e1", "text": "Ann" })).await.unwrap();
            assert_eq!(browser.execute("click", &json!({ "target": "e2" })).await.unwrap()["title"], "Hi Ann");
            let long = browser.execute("eval", &json!({ "expression": "'x'.repeat(5000000)" })).await.unwrap();
            assert_eq!(long["value"].as_str().unwrap().len(), 5_000_000);

            assert!(open_ports("-p", std::process::id()).contains("LISTEN"), "our own web server shows that the check works");
            assert_eq!(open_ports("-g", pid()), "", "Chrome and its helpers");

            // Somebody closes the page. The next action starts Chrome again with the same profile.
            let _ = browser.send_cdp("Page.close", None, 5).await;
            wait_until(&|| !browser.is_running()).await;
        }
        browser.ensure_started(None).await.unwrap();
        let group = pid() as libc::pid_t;
        browser.stop().await;
        assert!(!browser.is_running());
        wait_until(&|| unsafe { libc::killpg(group, 0) } != 0).await; // no process is left
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_browser_manager_isolates_profiles_per_project_and_thread() {
        let tmp = std::env::temp_dir().join(format!("oneai-v08-prof-{}", crate::store::random_hex(4)));
        let data = tmp.join("data");
        fs::create_dir_all(&data).unwrap();
        let mgr = BrowserManager::new(data.clone(), broadcast::channel(8).0, Some(4110));

        let s_a = mgr.get_or_create("thr-1", Some("proj-alpha"), data.join("sessions/thr-1"));
        let s_b = mgr.get_or_create("thr-2", Some("proj-beta"), data.join("sessions/thr-2"));
        let s_none = mgr.get_or_create("thr-3", None, data.join("sessions/thr-3"));

        let profiles_root = data.join("browser_profiles");
        let global_legacy = data.join("browser_profile");
        assert!(s_a.profile_dir().starts_with(&profiles_root));
        assert!(s_b.profile_dir().starts_with(&profiles_root));
        assert!(s_none.profile_dir().starts_with(&profiles_root));
        assert_ne!(s_a.profile_dir(), global_legacy.as_path());
        assert_ne!(s_a.profile_dir(), s_b.profile_dir(), "distinct projects must have isolated profiles");
        assert_ne!(s_a.profile_dir(), s_none.profile_dir());
        assert_ne!(s_b.profile_dir(), s_none.profile_dir());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_validate_cdp_fetch_request_blocks_imds_redirects_daemon_and_ws() {
        // Blocked document & subresource targets (IMDS, decimal IPv4, IPv4-mapped IPv6, AWS v6 IMDS, daemon port, file://, chrome://)
        for (url, rtype) in [
            ("http://169.254.169.254/latest/meta-data/", "Document"),
            ("http://169.254.169.254/latest/meta-data/", "Fetch"),
            ("http://2852039166/latest/meta-data/", "XHR"),
            ("http://[::ffff:169.254.169.254]/latest/meta-data/", "Fetch"),
            ("http://[fd00:ec2::254]/latest/meta-data/", "Document"),
            ("http://metadata.google.internal/computeMetadata/v1/", "Fetch"),
            ("http://127.0.0.1:4110/api/settings", "Fetch"),
            ("ws://127.0.0.1:4110/api/threads/t1/browser/ws", "WebSocket"),
            ("file:///etc/passwd", "Document"),
            ("chrome://settings", "Document"),
            ("data:text/html,<script>alert(1)</script>", "Document"),
            ("blob:http://127.0.0.1:4110/0000-0000", "Fetch"),
        ] {
            assert!(
                validate_cdp_fetch_request(url, rtype, Some(4110)).is_err(),
                "expected CDP fetch guard to block {url} ({rtype})"
            );
        }

        // Allowed normal web, dev servers, and safe non-document inline data/blob subresources
        for (url, rtype) in [
            ("https://example.com/", "Document"),
            ("http://localhost:3000/app", "Document"),
            ("http://localhost:3000/api/items", "Fetch"),
            ("data:image/png;base64,iVBORw0KGgo=", "Image"),
            ("blob:http://localhost:3000/worker-1", "Script"),
        ] {
            assert!(
                validate_cdp_fetch_request(url, rtype, Some(4110)).is_ok(),
                "expected CDP fetch guard to allow {url} ({rtype})"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_browser_screenshot_rejects_symlink_logs_and_blocks_token_during_manual_auth() {
        let tmp = std::env::temp_dir().join(format!("oneai-v07-br-{}", crate::store::random_hex(4)));
        let sess_dir = tmp.join("sess");
        let outside = tmp.join("outside");
        fs::create_dir_all(&sess_dir).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, sess_dir.join("logs")).unwrap();

        let browser = BrowserSession::new(
            "t1".into(),
            sess_dir.clone(),
            tmp.join("profile"),
            Some(4110),
            broadcast::channel(8).0,
        );
        let err = browser.screenshot("leak.png").await.expect_err("symlinked logs dir must fail");
        assert!(err.contains("Blocked unsafe session logs directory"), "{err}");
        assert!(!outside.join("leak.png").exists(), "must never write through symlinked logs dir");

        // During manual_auth, all non-full-IPC (`ONEAI_BROWSER_TOKEN`) actions are blocked
        browser.state.lock().unwrap().manual_auth = true;
        for act in ["status", "open", "eval", "snapshot", "close", "resume_auth", "set_mode"] {
            let res = browser.execute_with_scope(act, &json!({}), false).await;
            assert!(res.is_err(), "browser token action `{act}` must be blocked during manual_auth");
        }
        // Full IPC can still query status
        assert!(browser.execute_with_scope("status", &json!({}), true).await.is_ok());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn test_chrome_cdp_fetch_blocks_localhost_302_redirect_to_daemon_port() {
        if find_chrome_binary().is_none() || !cfg!(target_os = "macos") {
            return;
        }
        // Dummy "daemon" server representing the blocked internal Harness IPC port
        let hit_daemon = Arc::new(AtomicBool::new(false));
        let hit_c = hit_daemon.clone();
        let daemon_app = axum::Router::new().route(
            "/secret",
            axum::routing::get(move || {
                let hit_c = hit_c.clone();
                async move {
                    hit_c.store(true, Ordering::SeqCst);
                    "DAEMON_SECRET_LEAKED"
                }
            }),
        );
        let daemon_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let daemon_port = daemon_l.local_addr().unwrap().port();
        let daemon_srv = tokio::spawn(async move { axum::serve(daemon_l, daemon_app).await.unwrap() });

        // Allowed localhost page that tries BOTH a 302 redirect AND JS fetch() to the blocked daemon port
        let redir_target = format!("http://127.0.0.1:{daemon_port}/secret");
        let rt1 = redir_target.clone();
        let rt2 = redir_target.clone();
        let app = axum::Router::new()
            .route(
                "/redir",
                axum::routing::get(move || {
                    let rt1 = rt1.clone();
                    async move { axum::response::Redirect::temporary(&rt1) }
                }),
            )
            .route(
                "/js",
                axum::routing::get(move || {
                    let html = format!(
                        "<title>JS</title><script>fetch('{}').catch(() => {{ document.title = 'BLOCKED'; }});</script>",
                        rt2
                    );
                    async move { axum::response::Html(html) }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app_srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let tmp = std::env::temp_dir().join(format!("oneai-v08-cdp-{}", crate::store::random_hex(4)));
        let browser = BrowserSession::new(
            "t-cdp".into(),
            tmp.join("session"),
            tmp.join("profile"),
            Some(daemon_port),
            broadcast::channel(8).0,
        );

        // 1. 302 redirect to blocked daemon port must be stopped by CDP Fetch.requestPaused
        let _ = browser.execute("open", &json!({ "url": format!("{base}/redir") })).await;
        assert!(!hit_daemon.load(Ordering::SeqCst), "302 redirect bypassed CDP Fetch guard to reach daemon port!");

        // 2. JS fetch() to blocked daemon port must also be stopped by CDP Fetch.requestPaused
        let _ = browser.execute("open", &json!({ "url": format!("{base}/js") })).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!hit_daemon.load(Ordering::SeqCst), "JS fetch() bypassed CDP Fetch guard to reach daemon port!");

        browser.stop().await;
        daemon_srv.abort();
        app_srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }
}
