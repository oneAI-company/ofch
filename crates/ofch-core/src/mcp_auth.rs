//! Browser login for remote MCP servers: OAuth 2.1 with PKCE, as the MCP authorization spec describes it.
//!
//! Tokens belong to the address of a server. A server that moves to another address needs a new login, so a token never
//! reaches a different host.

use crate::images::base64_encode;
use crate::mcp::{config_dir, config_path, LoginUi};
use crate::validate::{
    is_loopback_ip, is_metadata_or_internal_hostname, is_non_public_ip, validate_external_http_url,
    write_private_file_atomic,
};
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::{Url};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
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

/// Written to a new private file first, so that a second `ofch` never reads half a file
/// and a planted symlink can never redirect token writes.
fn save_store(store: &Map<String, Value>) -> Result<(), String> {
    let path = store_path();
    let body = serde_json::to_string_pretty(store).map_err(|e| e.to_string())? + "\n";
    write_private_file_atomic(&path, body.as_bytes())
        .map_err(|e| format!("Could not save the login in {}: {e}", path.display()))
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
    let allow_loopback = allow_loopback_from_config(entry);
    let (token_url, pinned_client) = pinned_client_for_url(&field("token_endpoint"), allow_loopback)?;
    let mut req = pinned_client.post(token_url).header("Accept", "application/json");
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

fn allow_loopback_from_config(cfg: &Value) -> bool {
    cfg["allowLoopback"].as_bool().unwrap_or(false)
        || cfg["allow_loopback"].as_bool().unwrap_or(false)
        || std::env::var("OFCH_ALLOW_LOOPBACK_OAUTH")
            .ok()
            .as_deref()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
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

/// Validate an OAuth/MCP endpoint URL against scheme, syntax, and SSRF rules.
///
/// - Always blocks private RFC 1918, link-local / cloud metadata (`169.254.169.254`,
///   `fd00:ec2::254`, `metadata.google.internal`), CGNAT, ULA, IPv4-mapped IPv6, and
///   non-HTTPS remote endpoints.
/// - Blocks loopback (`localhost`, `127.0.0.1`, `[::1]`) unless `allow_loopback` is
///   explicitly opted in (e.g. `"oauth": {"allowLoopback": true}` or `OFCH_ALLOW_LOOPBACK_OAUTH=1`).
fn checked_url(raw: &str, allow_loopback: bool) -> Result<Url, String> {
    validate_external_http_url(raw, allow_loopback)
        .map_err(|_| format!("A login needs a safe https address, not {}", plain(raw)))?;
    let url = Url::parse(raw).map_err(|_| format!("`{}` is not a web address.", plain(raw)))?;
    let host = url.host_str().ok_or_else(|| format!("`{}` has no host.", plain(raw)))?;
    let bare_host = host.trim_matches(|c| c == '[' || c == ']');

    if let Ok(ip) = bare_host.parse::<IpAddr>() {
        let strict_loopback_literal = matches!(host, "127.0.0.1" | "[::1]");
        if allow_loopback && strict_loopback_literal && is_loopback_ip(ip) {
            return Ok(url);
        }
        if is_non_public_ip(ip) {
            return Err(format!(
                "Refusing OAuth request to private, loopback, or metadata IP {}",
                plain(raw)
            ));
        }
        return Ok(url);
    }

    if bare_host.eq_ignore_ascii_case("localhost") {
        if allow_loopback {
            return Ok(url);
        }
        return Err(format!(
            "Refusing OAuth request to loopback host {} (set `oauth.allowLoopback: true` to opt in).",
            plain(raw)
        ));
    }

    if is_metadata_or_internal_hostname(bare_host) {
        return Err(format!(
            "Refusing OAuth request to internal or metadata host {}",
            plain(raw)
        ));
    }
    Ok(url)
}

/// Validate `raw` syntactically, resolve DNS, reject any private/link-local/metadata/loopback
/// address, and build a no-redirect `Client` pinned to the validated socket addresses (preventing
/// redirect SSRF and DNS rebinding TOCTOU).
fn pinned_client_for_url(raw: &str, allow_loopback: bool) -> Result<(Url, Client), String> {
    let url = checked_url(raw, allow_loopback)?;
    let host = url.host_str().ok_or_else(|| "URL missing host.".to_string())?;
    let bare_host = host.trim_matches(|c| c == '[' || c == ']');
    let port = url.port_or_known_default().ok_or_else(|| "URL missing port.".to_string())?;

    let mut builder = Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none());

    if bare_host.parse::<IpAddr>().is_err() {
        let resolved: Vec<SocketAddr> = (bare_host, port)
            .to_socket_addrs()
            .map_err(|e| format!("Could not resolve {}: {e}", plain(bare_host)))?
            .collect();
        if resolved.is_empty() {
            return Err(format!("Could not resolve {}", plain(bare_host)));
        }
        let is_localhost = bare_host.eq_ignore_ascii_case("localhost");
        for addr in &resolved {
            let ip = addr.ip();
            if allow_loopback && is_localhost && is_loopback_ip(ip) {
                continue;
            }
            if is_non_public_ip(ip) {
                return Err(format!(
                    "Refusing OAuth request to {} (resolved to non-public address {ip}).",
                    plain(raw)
                ));
            }
        }
        builder = builder.resolve_to_addrs(bare_host, &resolved);
    }

    let client = builder.build().map_err(|e| e.to_string())?;
    Ok((url, client))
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

fn get_json(url: &str, allow_loopback: bool) -> Option<Value> {
    let (checked, client) = pinned_client_for_url(url, allow_loopback).ok()?;
    let resp = client.get(checked).header("Accept", "application/json").send().ok()?;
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

fn find_login_service(url: &Url, challenge: &str, allow_loopback: bool) -> Result<LoginService, String> {
    let path = url.path().trim_end_matches('/');
    let base = origin(url);
    let described = challenge_value(challenge, "resource_metadata")
        .into_iter()
        .chain([format!("{base}/.well-known/oauth-protected-resource{path}"), format!("{base}/.well-known/oauth-protected-resource")])
        .find_map(|u| get_json(&u, allow_loopback).filter(|v| v["authorization_servers"][0].is_string()));

    let resource = described.as_ref().and_then(|d| d["resource"].as_str()).unwrap_or(url.as_str()).to_string();
    if !covers(&resource, url) {
        return Err(format!("The server describes the login of another address ({}).", plain(&resource)));
    }
    let issuer = described.as_ref().and_then(|d| d["authorization_servers"][0].as_str()).unwrap_or(&base).to_string();
    let issuer_url = checked_url(&issuer, allow_loopback)?;
    let (at, sub) = (origin(&issuer_url), issuer_url.path().trim_end_matches('/'));
    let found = [
        format!("{at}/.well-known/oauth-authorization-server{sub}"),
        format!("{at}/.well-known/openid-configuration{sub}"),
        format!("{at}{sub}/.well-known/openid-configuration"),
    ]
    .iter()
    .find_map(|u| get_json(u, allow_loopback).filter(|v| v["authorization_endpoint"].is_string() && v["token_endpoint"].is_string()));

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
fn get_client(service: &LoginService, own: &Value, redirect: &str, allow_loopback: bool) -> Result<Value, String> {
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
    let (register_url, pinned_client) = pinned_client_for_url(register, allow_loopback)?;
    let made = read_json(pinned_client.post(register_url).json(&body), "Could not register with the login service")?;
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
    let allow_loopback = allow_loopback_from_config(own);
    let service = find_login_service(&checked_url(url, allow_loopback)?, challenge, allow_loopback)?;
    let meta = |k: &str| service.meta[k].as_str().unwrap_or_default().to_string();
    let (listeners, port) = listen(own["callbackPort"].as_u64().and_then(|p| p.try_into().ok()).unwrap_or(0))?;
    let redirect = format!("http://localhost:{port}/callback");
    let mut entry = get_client(&service, own, &redirect, allow_loopback)?;
    entry["token_endpoint"] = json!(meta("token_endpoint"));
    entry["resource"] = json!(service.resource);
    if allow_loopback {
        entry["allow_loopback"] = json!(true);
    }

    let (state, verifier) = (random_text(), random_text());
    let mut page = checked_url(&meta("authorization_endpoint"), allow_loopback)?;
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
        // Default policy blocks loopback, RFC 1918, metadata, IPv4-mapped IPv6, and unsafe schemes.
        assert!(checked_url("https://a.b/x", false).is_ok());
        for blocked_by_default in [
            "http://localhost:1/x",
            "http://127.0.0.1/x",
            "http://[::1]:2/",
            "https://127.0.0.1/x",
            "https://localhost/x",
            "https://10.0.0.1/x",
            "https://172.16.0.1/x",
            "https://192.168.1.1/x",
            "https://169.254.169.254/latest/meta-data/",
            "https://2852039166/latest/meta-data/",
            "https://0x7f000001/x",
            "https://2130706433/x",
            "https://[::ffff:169.254.169.254]/",
            "https://[::ffff:127.0.0.1]/",
            "https://[fd00:ec2::254]/",
            "https://metadata.google.internal/",
            "http://a.b",
            "http://localhost.evil.com",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "-a Calculator",
        ] {
            assert!(checked_url(blocked_by_default, false).is_err(), "default must reject {blocked_by_default}");
        }

        // Explicit loopback opt-in allows strict loopback only, still blocking private & metadata targets.
        for loopback_ok in ["https://a.b/x", "http://localhost:1/x", "http://127.0.0.1/x", "http://[::1]:2/"] {
            assert!(checked_url(loopback_ok, true).is_ok(), "opt-in loopback must allow {loopback_ok}");
        }
        for always_blocked in [
            "https://169.254.169.254/latest/meta-data/",
            "https://10.0.0.1/internal",
            "https://192.168.1.1/admin",
            "https://[::ffff:169.254.169.254]/",
            "https://[fd00:ec2::254]/",
            "https://metadata.google.internal/",
            "http://a.b",
            "http://localhost.evil.com",
            "file:///etc/passwd",
        ] {
            assert!(checked_url(always_blocked, true).is_err(), "must still reject {always_blocked}");
        }
    }

    #[test]
    fn oauth_discovery_blocks_redirects_and_loopback_without_opt_in() {
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        use std::sync::Arc;

        // Internal target that must NEVER be reached via 302 redirect
        let internal = TcpListener::bind("127.0.0.1:0").unwrap();
        let internal_addr = internal.local_addr().unwrap();
        internal.set_nonblocking(true).unwrap();
        let internal_hits = Arc::new(AtomicUsize::new(0));
        let ih = internal_hits.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let internal_thread = std::thread::spawn(move || {
            while !st.load(Ordering::Relaxed) {
                if let Ok((mut s, _)) = internal.accept() {
                    let _ = s.set_nonblocking(false);
                    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                    ih.fetch_add(1, Ordering::SeqCst);
                    let mut buf = [0u8; 512];
                    let _ = s.read(&mut buf);
                    let body = r#"{"secret":"metadata"}"#;
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len());
                    let _ = s.flush();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });

        // Discovery server returning 302 -> internal target, and a 200 endpoint for opt-in verification
        let discovery = TcpListener::bind("127.0.0.1:0").unwrap();
        let disc_addr = discovery.local_addr().unwrap();
        discovery.set_nonblocking(true).unwrap();
        let disc_hits = Arc::new(AtomicUsize::new(0));
        let dh = disc_hits.clone();
        let st2 = stop.clone();
        let disc_thread = std::thread::spawn(move || {
            while !st2.load(Ordering::Relaxed) {
                if let Ok((mut s, _)) = discovery.accept() {
                    let _ = s.set_nonblocking(false);
                    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                    dh.fetch_add(1, Ordering::SeqCst);
                    let mut buf = [0u8; 2048];
                    let n = s.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("GET /redirect") {
                        let _ = write!(
                            s,
                            "HTTP/1.1 302 Found\r\nLocation: http://{internal_addr}/latest/meta-data/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        );
                    } else if req.starts_with("POST /register") {
                        let body = r#"{"client_id":"local-client-1","token_endpoint_auth_method":"none"}"#;
                        let _ = write!(
                            s,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                    } else {
                        let body = r#"{"issuer":"http://127.0.0.1"}"#;
                        let _ = write!(
                            s,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                    }
                    let _ = s.flush();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });

        // 1. Without loopback opt-in, loopback discovery and DCR POST are blocked before connecting
        assert!(get_json(&format!("http://{disc_addr}/ok"), false).is_none());
        let svc_local = LoginService {
            meta: json!({ "registration_endpoint": format!("http://{disc_addr}/register") }),
            resource: format!("http://{disc_addr}/mcp"),
            scope: None,
        };
        assert!(get_client(&svc_local, &Value::Null, "http://localhost:1234/callback", false).is_err());
        assert_eq!(disc_hits.load(Ordering::SeqCst), 0, "loopback must not be contacted without opt-in");

        // 2. With explicit loopback opt-in, direct 200 discovery & DCR work, while 302 redirect is NOT followed
        assert!(get_json(&format!("http://{disc_addr}/ok"), true).is_some());
        let reg = get_client(&svc_local, &Value::Null, "http://localhost:1234/callback", true).unwrap();
        assert_eq!(reg["client_id"], "local-client-1");
        assert!(get_json(&format!("http://{disc_addr}/redirect"), true).is_none());

        // 3. Even with loopback opt-in, DCR POST to cloud metadata / RFC1918 is still blocked
        for evil in ["https://169.254.169.254/register", "https://10.0.0.1/register", "https://metadata.google.internal/register"] {
            let svc_evil = LoginService {
                meta: json!({ "registration_endpoint": evil }),
                resource: "https://example.com/mcp".to_string(),
                scope: None,
            };
            assert!(get_client(&svc_evil, &Value::Null, "http://localhost:1234/callback", true).is_err(), "DCR must block {evil}");
        }

        std::thread::sleep(Duration::from_millis(50));
        stop.store(true, Ordering::Relaxed);
        let _ = disc_thread.join();
        let _ = internal_thread.join();
        assert_eq!(internal_hits.load(Ordering::SeqCst), 0, "302 redirect target must never be contacted");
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
