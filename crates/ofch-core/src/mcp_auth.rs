//! Browser login for remote MCP servers: OAuth 2.1 with PKCE, as the MCP authorization spec describes it.
//!
//! Tokens belong to the address of a server. A server that moves to another address needs a new login, so a token never
//! reaches a different host.

use crate::images::base64_encode;
use crate::mcp::{config_dir, config_path, LoginUi};
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::Url;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// Renew a token this long before it ends
const RENEW_BEFORE_S: u64 = 60;

pub fn store_path() -> PathBuf {
    config_dir().join("mcp-auth.json")
}

fn load_store() -> Map<String, Value> {
    let raw = fs::read_to_string(store_path()).unwrap_or_default();
    serde_json::from_str::<Value>(&raw).ok().and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

/// Written to a new file first, so that a second `ofch` never reads half a file.
fn save_store(store: &Map<String, Value>) -> Result<(), String> {
    let path = store_path();
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut open = fs::OpenOptions::new();
    open.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let body = serde_json::to_string_pretty(store).map_err(|e| e.to_string())? + "\n";
    let write = open.open(&tmp).and_then(|mut f| f.write_all(body.as_bytes())).and_then(|_| fs::rename(&tmp, &path));
    write.map_err(|e| format!("Could not save the login in {}: {e}", path.display()))
}

/// Many servers accept a refresh token only once, so two `ofch` must not renew at the same time.
fn with_lock<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let dir = config_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let lock = fs::File::create(dir.join("mcp-auth.lock")).map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    work()
}

fn now_s() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

pub fn is_logged_in(url: &str) -> bool {
    load_store().contains_key(url)
}

pub fn logout(url: &str) -> Result<bool, String> {
    if !is_logged_in(url) {
        return Ok(false);
    }
    with_lock(|| {
        let mut store = load_store();
        let had = store.remove(url).is_some();
        save_store(&store)?;
        Ok(had)
    })
}

/// The token for a server, renewed if it is about to end. `None` without a login.
pub fn token(url: &str) -> Option<String> {
    let entry = load_store().remove(url)?;
    let current = entry["access_token"].as_str()?.to_string();
    match entry["expires_at"].as_u64() {
        // If renewing fails, the server decides whether the old token still works
        Some(end) if end <= now_s() + RENEW_BEFORE_S => Some(renew(url, &current).unwrap_or(current)),
        _ => Some(current),
    }
}

/// Replace `old`, which has ended or was refused.
pub fn renew(url: &str, old: &str) -> Result<String, String> {
    with_lock(|| {
        let mut store = load_store();
        let mut entry = store.get(url).cloned().ok_or("not logged in")?;
        if let Some(other) = entry["access_token"].as_str().filter(|t| *t != old) {
            return Ok(other.to_string()); // another `ofch` was faster
        }
        let refresh = entry["refresh_token"].as_str().ok_or("the login has ended")?.to_string();
        let form = vec![("grant_type", "refresh_token".to_string()), ("refresh_token", refresh)];
        let answer = request_token(&entry, form)?;
        store_answer(&mut entry, &answer)?;
        store.insert(url.to_string(), entry.clone());
        save_store(&store)?;
        Ok(entry["access_token"].as_str().unwrap_or_default().to_string())
    })
}

fn store_answer(entry: &mut Value, answer: &Value) -> Result<(), String> {
    let access = answer["access_token"].as_str().filter(|t| !t.is_empty()).ok_or("The login service sent no token.")?;
    entry["access_token"] = json!(access);
    // Without a new refresh token the old one stays valid
    if let Some(refresh) = answer["refresh_token"].as_str() {
        entry["refresh_token"] = json!(refresh);
    }
    let lifetime = &answer["expires_in"];
    let lifetime = lifetime.as_f64().or_else(|| lifetime.as_str()?.parse().ok());
    entry["expires_at"] = lifetime.map_or(Value::Null, |s| json!(now_s() + s.max(0.0) as u64));
    Ok(())
}

/// `entry` holds the client and the address of the token service.
fn request_token(entry: &Value, mut form: Vec<(&str, String)>) -> Result<Value, String> {
    let field = |k: &str| entry[k].as_str().unwrap_or_default().to_string();
    let (id, secret) = (field("client_id"), field("client_secret"));
    let mut req = client(false)?.post(checked_url(&field("token_endpoint"))?).header("Accept", "application/json");
    if !secret.is_empty() && field("auth_method") == "client_secret_basic" {
        let enc = |s: &str| Url::parse_with_params("http://x", [("", s)]).map(|u| u.query().unwrap_or("=")[1..].to_string());
        req = req.basic_auth(enc(&id).map_err(|e| e.to_string())?, Some(enc(&secret).map_err(|e| e.to_string())?));
    } else {
        form.push(("client_id", id));
        if !secret.is_empty() {
            form.push(("client_secret", secret));
        }
    }
    form.push(("resource", field("resource")));
    read_json(req.form(&form), "The login service refused")
}

fn client(follow_redirects: bool) -> Result<Client, String> {
    let redirects = if follow_redirects { reqwest::redirect::Policy::limited(5) } else { reqwest::redirect::Policy::none() };
    Client::builder().timeout(Duration::from_secs(30)).redirect(redirects).build().map_err(|e| e.to_string())
}

fn read_json(req: RequestBuilder, problem: &str) -> Result<Value, String> {
    let resp = req.send().map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().unwrap_or_default();
    let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    // Some services answer an error with status 200
    if status.is_success() && body.is_object() && body.get("error").is_none() {
        return Ok(body);
    }
    let why = body["error_description"].as_str().or(body["error"].as_str()).unwrap_or(&text);
    Err(format!("{problem} (HTTP {}): {}", status.as_u16(), plain(why)))
}

/// Text from a server, safe to print.
fn plain(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(300).collect()
}

/// Codes and tokens only travel encrypted, or stay on this computer. This also keeps other kinds of addresses away from
/// the program that opens the browser.
fn checked_url(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|_| format!("`{}` is not a web address.", plain(raw)))?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if url.scheme() == "https" || (url.scheme() == "http" && local) {
        Ok(url)
    } else {
        Err(format!("A login needs an https address, not {}", plain(raw)))
    }
}

// ── Finding the login service ────────────────────────────────────────────────

/// A value from `WWW-Authenticate: Bearer key="value", other=value`.
fn challenge_value(header: &str, key: &str) -> Option<String> {
    let mut rest = header.trim_start().strip_prefix("Bearer").or_else(|| header.trim_start().strip_prefix("bearer"))?;
    loop {
        let (name, after) = rest.split_once('=')?;
        let name = name.trim_matches([' ', ',', '\t']);
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => quoted.split_once('"')?,
            None => after.split_once(',').unwrap_or((after, "")),
        };
        if name.eq_ignore_ascii_case(key) {
            return Some(value.trim().to_string());
        }
        rest = next;
    }
}

fn get_json(url: &str) -> Option<Value> {
    let resp = client(true).ok()?.get(checked_url(url).ok()?).header("Accept", "application/json").send().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().ok().filter(Value::is_object)
}

fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

fn same_address(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

/// Whether the login description of `resource` is about the server at `url`.
fn covers(resource: &str, url: &Url) -> bool {
    let Ok(res) = Url::parse(resource) else { return false };
    let base = res.path().trim_end_matches('/');
    let rest = url.path().strip_prefix(base);
    res.origin() == url.origin() && rest.is_some_and(|r| r.is_empty() || r.starts_with('/'))
}

#[derive(Debug)]
struct LoginService {
    meta: Value,
    resource: String,
    scope: Option<String>,
}

fn find_login_service(url: &Url, challenge: &str) -> Result<LoginService, String> {
    let path = url.path().trim_end_matches('/');
    let base = origin(url);
    let described = challenge_value(challenge, "resource_metadata")
        .into_iter()
        .chain([format!("{base}/.well-known/oauth-protected-resource{path}"), format!("{base}/.well-known/oauth-protected-resource")])
        .find_map(|u| get_json(&u).filter(|v| v["authorization_servers"][0].is_string()));

    let resource = described.as_ref().and_then(|d| d["resource"].as_str()).unwrap_or(url.as_str()).to_string();
    if !covers(&resource, url) {
        return Err(format!("The server describes the login of another address ({}).", plain(&resource)));
    }
    let issuer = described.as_ref().and_then(|d| d["authorization_servers"][0].as_str()).unwrap_or(&base).to_string();
    let issuer_url = checked_url(&issuer)?;
    let (at, sub) = (origin(&issuer_url), issuer_url.path().trim_end_matches('/'));
    let found = [
        format!("{at}/.well-known/oauth-authorization-server{sub}"),
        format!("{at}/.well-known/openid-configuration{sub}"),
        format!("{at}{sub}/.well-known/openid-configuration"),
    ]
    .iter()
    .find_map(|u| get_json(u).filter(|v| v["authorization_endpoint"].is_string() && v["token_endpoint"].is_string()));

    let meta = match (found, &described) {
        // A false issuer could pass the code of one service on to another
        (Some(m), _) if !same_address(m["issuer"].as_str().unwrap_or(&issuer), &issuer) => {
            return Err(format!("The login service calls itself {}, not {}.", plain(m["issuer"].as_str().unwrap_or("")), plain(&issuer)));
        }
        (Some(m), _) => m,
        // Servers from before June 2025 have no description and use fixed addresses
        (None, None) => json!({
            "issuer": base,
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"),
            "registration_endpoint": format!("{base}/register"),
        }),
        (None, Some(_)) => return Err(format!("Found no login description at {}.", plain(&issuer))),
    };
    if meta["code_challenge_methods_supported"].as_array().is_some_and(|m| !m.contains(&json!("S256"))) {
        return Err("The login service does not support PKCE with S256, which a safe login needs.".into());
    }

    let list = |v: &Value| v.as_array().map(|a| a.iter().filter_map(|s| s.as_str()).collect::<Vec<_>>().join(" "));
    let mut scope = challenge_value(challenge, "scope").or_else(|| list(&described.as_ref()?["scopes_supported"])).filter(|s| !s.is_empty());
    // Some services only send a refresh token when asked for this
    if meta["scopes_supported"].as_array().is_some_and(|s| s.contains(&json!("offline_access"))) {
        scope = scope.map(|s| if s.split(' ').any(|x| x == "offline_access") { s } else { format!("{s} offline_access") });
    }
    Ok(LoginService { meta, resource, scope })
}

/// The client this login uses: from `mcp.json`, or a new one that the service creates for us.
fn get_client(service: &LoginService, own: &Value, redirect: &str) -> Result<Value, String> {
    let supported = service.meta["token_endpoint_auth_methods_supported"].as_array().cloned().unwrap_or_default();
    let supports = |m: &str| supported.iter().any(|s| s == m);
    if let Some(id) = own["clientId"].as_str() {
        let basic = supports("client_secret_basic") && !supports("client_secret_post");
        let method = if basic { "client_secret_basic" } else { "client_secret_post" };
        return Ok(json!({ "client_id": id, "client_secret": own["clientSecret"], "auth_method": method }));
    }
    let Some(register) = service.meta["registration_endpoint"].as_str() else {
        return Err(format!(
            "This service does not register new apps by itself. Create an OAuth app there with the redirect address http://localhost:47823/callback, then add \"oauth\": {{\"clientId\": \"...\", \"clientSecret\": \"...\", \"callbackPort\": 47823}} to the server in {}.",
            config_path().display()
        ));
    };
    let method = if supported.is_empty() || supports("none") {
        "none"
    } else if supports("client_secret_post") {
        "client_secret_post"
    } else {
        "client_secret_basic"
    };
    let mut body = json!({
        "client_name": "ofch",
        "client_uri": "https://oneai.company/harness",
        "redirect_uris": [redirect],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": method,
    });
    if let Some(scope) = &service.scope {
        body["scope"] = json!(scope);
    }
    let made = read_json(client(false)?.post(checked_url(register)?).json(&body), "Could not register with the login service")?;
    let id = made["client_id"].as_str().ok_or("The login service sent no client ID.")?;
    let method = made["token_endpoint_auth_method"].as_str().unwrap_or(method);
    Ok(json!({ "client_id": id, "client_secret": made["client_secret"], "auth_method": method }))
}

// ── The browser part ─────────────────────────────────────────────────────────

fn random_text() -> String {
    url_safe(&rand::random::<[u8; 32]>())
}

fn url_safe(bytes: &[u8]) -> String {
    base64_encode(bytes).replace('+', "-").replace('/', "_").replace('=', "")
}

/// Listens on both addresses that `localhost` can mean.
fn listen(port: u16) -> Result<(Vec<TcpListener>, u16), String> {
    let first = TcpListener::bind(("127.0.0.1", port)).map_err(|e| format!("Could not open port {port} for the browser: {e}"))?;
    let port = first.local_addr().map_err(|e| e.to_string())?.port();
    let mut all = vec![first];
    all.extend(TcpListener::bind(("::1", port)));
    for l in &all {
        l.set_nonblocking(true).map_err(|e| e.to_string())?;
    }
    Ok((all, port))
}

/// The code from the address the browser was sent to. `None` if the address is not the answer to this login.
fn code_from(address: &str, state: &str, issuer: &str, iss_required: bool) -> Option<Result<String, String>> {
    let url = Url::parse(address.trim()).or_else(|_| Url::parse("http://localhost")?.join(address.trim())).ok()?;
    let get = |k: &str| url.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.to_string());
    if url.path() != "/callback" || get("state").as_deref() != Some(state) {
        return None;
    }
    match get("iss") {
        Some(iss) if !same_address(&iss, issuer) => return Some(Err("The answer came from another login service.".into())),
        None if iss_required => return Some(Err("The answer does not say which login service it is from.".into())),
        _ => {}
    }
    if let Some(error) = get("error") {
        let why = get("error_description").unwrap_or(error);
        return Some(Err(format!("The login was refused: {}", plain(&why))));
    }
    Some(get("code").filter(|c| !c.is_empty()).ok_or_else(|| "The login service sent no code.".to_string()))
}

fn serve_browser(mut stream: TcpStream, check: &dyn Fn(&str) -> Option<Result<String, String>>) -> Option<Result<String, String>> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut line = String::new();
    BufReader::new((&stream).take(16 * 1024)).read_line(&mut line).ok()?;
    let answer = line.strip_prefix("GET ").and_then(|l| l.split(' ').next()).filter(|p| p.starts_with('/')).and_then(check);
    let (status, text) = match &answer {
        Some(Ok(_)) => ("200 OK", "ofch has the answer. You can close this window and go back to ofch."),
        Some(Err(_)) => ("400 Bad Request", "The login did not work. ofch shows why."),
        None => ("404 Not Found", "Nothing here."),
    };
    let page = format!("<!doctype html><meta charset=utf-8><title>ofch</title><body style=\"font:18px system-ui;margin:15vh auto;max-width:32em;padding:0 1em\"><p>{text}</p>");
    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}", page.len());
    answer
}

/// Waits for the browser, or for the address pasted into the terminal when the browser is on another computer.
fn wait_for_code(listeners: &[TcpListener], ui: &LoginUi, check: &dyn Fn(&str) -> Option<Result<String, String>>) -> Result<String, String> {
    let (tx, pasted) = mpsc::channel();
    let paste = ui.paste;
    std::thread::spawn(move || {
        if !paste {
            return;
        }
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let deadline = Instant::now() + LOGIN_TIMEOUT;
    while Instant::now() < deadline {
        if ui.cancel.load(Ordering::Relaxed) {
            return Err("The login was cancelled.".into());
        }
        for l in listeners {
            if let Some(answer) = l.accept().ok().and_then(|(s, _)| serve_browser(s, check)) {
                return answer;
            }
        }
        if let Ok(line) = pasted.try_recv() {
            match check(&line) {
                Some(answer) => return answer,
                None if line.trim().is_empty() => {}
                None => eprintln!("That is not the address of this login. It starts with http://localhost and contains a code."),
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err("Nobody finished the login within 5 minutes.".into())
}

/// The `WWW-Authenticate` text if the server wants a login.
pub fn wants_login(resp: &Response) -> Option<String> {
    let header = || resp.headers().get("www-authenticate").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    (resp.status().as_u16() == 401).then(header)
}

/// Log in to the server at `url`. `own` is the `oauth` block from `mcp.json`. `ui` opens the address in the browser.
pub fn login(url: &str, challenge: &str, own: &Value, ui: &LoginUi) -> Result<(), String> {
    let service = find_login_service(&checked_url(url)?, challenge)?;
    let meta = |k: &str| service.meta[k].as_str().unwrap_or_default().to_string();
    let (listeners, port) = listen(own["callbackPort"].as_u64().and_then(|p| p.try_into().ok()).unwrap_or(0))?;
    let redirect = format!("http://localhost:{port}/callback");
    let mut entry = get_client(&service, own, &redirect)?;
    entry["token_endpoint"] = json!(meta("token_endpoint"));
    entry["resource"] = json!(service.resource);

    let (state, verifier) = (random_text(), random_text());
    let mut page = checked_url(&meta("authorization_endpoint"))?;
    page.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("client_id", entry["client_id"].as_str().unwrap_or_default()),
        ("redirect_uri", &redirect),
        ("state", &state),
        ("code_challenge", &url_safe(&Sha256::digest(verifier.as_bytes()))),
        ("code_challenge_method", "S256"),
        ("resource", &service.resource),
    ]);
    if let Some(scope) = &service.scope {
        page.query_pairs_mut().append_pair("scope", scope);
    }
    (ui.open)(page.as_str());

    let issuer = meta("issuer");
    let iss_required = service.meta["authorization_response_iss_parameter_supported"] == json!(true);
    let code = wait_for_code(&listeners, ui, &|address| code_from(address, &state, &issuer, iss_required))?;
    let form = vec![("grant_type", "authorization_code".to_string()), ("code", code), ("redirect_uri", redirect), ("code_verifier", verifier)];
    let answer = request_token(&entry, form)?;
    store_answer(&mut entry, &answer)?;
    with_lock(|| {
        let mut store = load_store();
        store.insert(url.to_string(), entry);
        save_store(&store)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_login_header() {
        let h = r#"Bearer realm="OAuth, x", resource_metadata="https://a.b/.well-known/x?y=1", scope="read write", error=invalid"#;
        assert_eq!(challenge_value(h, "resource_metadata").unwrap(), "https://a.b/.well-known/x?y=1");
        assert_eq!(challenge_value(h, "scope").unwrap(), "read write");
        assert_eq!(challenge_value(h, "error").unwrap(), "invalid");
        assert_eq!(challenge_value(h, "missing"), None);
        assert_eq!(challenge_value("Basic realm=\"x\"", "realm"), None);
        assert_eq!(challenge_value("", "scope"), None);
    }

    #[test]
    fn a_login_only_counts_for_its_own_server() {
        let url = Url::parse("https://a.b/mcp/v1").unwrap();
        for ok in ["https://a.b", "https://a.b/", "https://a.b/mcp", "https://a.b/mcp/v1"] {
            assert!(covers(ok, &url), "{ok}");
        }
        for bad in ["https://evil.b/mcp", "http://a.b/mcp", "https://a.b/mc", "https://a.b/other", "nonsense"] {
            assert!(!covers(bad, &url), "{bad}");
        }
    }

    #[test]
    fn only_safe_addresses() {
        for ok in ["https://a.b/x", "http://localhost:1/x", "http://127.0.0.1/x", "http://[::1]:2/"] {
            assert!(checked_url(ok).is_ok(), "{ok}");
        }
        for bad in ["http://a.b", "http://localhost.evil.com", "file:///etc/passwd", "javascript:alert(1)", "-a Calculator"] {
            assert!(checked_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn accepts_only_the_answer_to_this_login() {
        let check = |a: &str| code_from(a, "S", "https://i", false);
        assert_eq!(check("/callback?code=c%2B1&state=S"), Some(Ok("c+1".into())));
        assert_eq!(check("http://localhost:9/callback?state=S&code=c&iss=https://i/"), Some(Ok("c".into())));
        for other in ["/callback?code=c&state=X", "/callback?code=c", "/favicon.ico", "/other?code=c&state=S", "hello"] {
            assert_eq!(check(other), None, "{other}");
        }
        assert!(check("/callback?code=c&state=S&iss=https://evil").unwrap().is_err());
        assert!(check("/callback?state=S&error=access_denied").unwrap().unwrap_err().contains("access_denied"));
        assert!(code_from("/callback?code=c&state=S", "S", "https://i", true).unwrap().is_err());
    }

    #[test]
    fn pkce_matches_the_example_in_the_standard() {
        let challenge = url_safe(&Sha256::digest(b"dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"));
        assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn a_new_token_keeps_the_old_refresh_token() {
        let mut e = json!({ "refresh_token": "r1" });
        store_answer(&mut e, &json!({ "access_token": "a", "expires_in": "3600" })).unwrap();
        assert_eq!((e["refresh_token"].as_str(), e["access_token"].as_str()), (Some("r1"), Some("a")));
        assert!(e["expires_at"].as_u64().unwrap() > now_s() + 3000);
        store_answer(&mut e, &json!({ "access_token": "b", "refresh_token": "r2" })).unwrap();
        assert_eq!((e["refresh_token"].as_str(), e["expires_at"].is_null()), (Some("r2"), true));
        assert!(store_answer(&mut e, &json!({})).is_err());
    }
}
