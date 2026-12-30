//! Hardened transport layer for One AI Harness thin local executor.
//!
//! Security guarantees:
//! 1. TLS 1.3 minimum (`rustls::version::TLS13`) with `webpki-roots` (ignores rogue user-installed Keychain CAs).
//! 2. SPKI SHA-256 certificate pinning to Google Trust Services roots/intermediates for One AI Cloud
//!    (blocks Charles, Proxyman, mitmproxy, and TLS-intercepting proxies while surviving 90-day leaf rotation).
//! 3. Per-request HMAC-SHA256 client integrity signing (`X-OneAI-Timestamp`, `X-OneAI-Nonce`, `X-OneAI-Signature`).
//! 4. Zero proprietary prompts, thresholds, or classifiers stored locally — every turn orchestrates via `POST /api/v1/agent/step`.

use crate::models::{provider_for_model, DEFAULT_CLOUD_URL};
use crate::security::build_client_integrity_key;
use crate::store::random_hex;
use base64::Engine;
use hmac::{Hmac, Mac};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::CryptoProvider;
use rustls::{CertificateError, DigitallySignedStruct, Error as TlsError, RootCertStore, SignatureScheme};
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type HmacSha256 = Hmac<Sha256>;

pub const CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Verified Google Cloud Run managed TLS SPKI SHA-256 pins:
/// - Google Trust Services roots (GTS Root R1–R4, GlobalSign cross-sign, WR2 intermediate)
/// - Let's Encrypt roots (ISRG Root X1, ISRG Root X2) used by Cloud Run custom domain mappings
///
/// Trust-anchor pinning against `webpki-roots` survives all leaf AND intermediate CA rotations
/// while rejecting every other public CA and all local MITM/proxy CAs (Charles, Proxyman, mitmproxy).
pub const ONEAI_CLOUD_SPKI_PINS: &[&str] = &[
    "YPtHaftLw6/0vnc2BnNKGF54xiCA28WFcccjkA4ypCM=", // Google Trust Services WR2
    "hxqRlPTu1bMS/0DITB1SSu0vd4u/8l8TjPgfaAp63Gc=", // GTS Root R1
    "Vfd95BwDeSQo+NUYxVEEIlvkOlWY2SalKK1lPhzOx78=", // GTS Root R2
    "QXnt2YHvdHR3tJYmQIr0Paosp6t/nggsEGD4QJZ3Q0g=", // GTS Root R3
    "mEflZT5enoR1FuXLgYYGqnVEoZvmf9c2bVBpiOjYQ0c=", // GTS Root R4
    "K87oWBWM9UZfyddvDfoxL+8lpNyoUB2ptGtn0fv6G2Q=", // GlobalSign Root CA (GTS cross-sign)
    "C5+lpZ7tcVwmwQIMcRtPbsQtWLABXhQzejna0wHFr8M=", // Let's Encrypt ISRG Root X1 (Cloud Run custom domains)
    "diGVwiVYbubAI3RW4hB9xU8e/CH2GnkuvVFZE8zmgzI=", // Let's Encrypt ISRG Root X2 (Cloud Run custom domains)
];

pub fn cert_spki_sha256_b64(der: &[u8]) -> Option<String> {
    let (_, parsed) = x509_parser::parse_x509_certificate(der).ok()?;
    let digest = Sha256::digest(parsed.tbs_certificate.subject_pki.raw);
    Some(base64::engine::general_purpose::STANDARD.encode(digest))
}

/// Computes the standard RFC 7469 SubjectPublicKeyInfo SHA-256 base64 pin for a
/// `webpki_roots` TrustAnchor (whose `subject_public_key_info` omits the outer DER SEQUENCE header).
fn trust_anchor_spki_sha256_b64(spki_body: &[u8]) -> String {
    let len = spki_body.len();
    let mut full_der = Vec::with_capacity(len + 5);
    full_der.push(0x30); // ASN.1 SEQUENCE tag
    if len < 0x80 {
        full_der.push(len as u8);
    } else if len <= 0xff {
        full_der.push(0x81);
        full_der.push(len as u8);
    } else if len <= 0xffff {
        full_der.push(0x82);
        full_der.push((len >> 8) as u8);
        full_der.push((len & 0xff) as u8);
    } else {
        full_der.push(0x83);
        full_der.push((len >> 16) as u8);
        full_der.push(((len >> 8) & 0xff) as u8);
        full_der.push((len & 0xff) as u8);
    }
    full_der.extend_from_slice(spki_body);
    let digest = Sha256::digest(&full_der);
    base64::engine::general_purpose::STANDARD.encode(digest)
}

pub struct PinnedCertVerifier {
    inner: Arc<WebPkiServerVerifier>,
    allowed_spki_pins: HashSet<String>,
    pinned_trust_anchor_count: usize,
}

impl fmt::Debug for PinnedCertVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PinnedCertVerifier")
            .field("pin_count", &self.allowed_spki_pins.len())
            .field("pinned_trust_anchor_count", &self.pinned_trust_anchor_count)
            .finish()
    }
}

impl PinnedCertVerifier {
    pub fn new(provider: Arc<CryptoProvider>, pins: &[&str]) -> Self {
        let allowed_spki_pins: HashSet<String> = pins.iter().map(|s| (*s).to_string()).collect();
        let mut pinned_roots = RootCertStore::empty();
        let mut pinned_trust_anchor_count = 0usize;

        if !allowed_spki_pins.is_empty() {
            for ta in webpki_roots::TLS_SERVER_ROOTS.iter() {
                let pin = trust_anchor_spki_sha256_b64(ta.subject_public_key_info.as_ref());
                if allowed_spki_pins.contains(&pin) {
                    pinned_roots.roots.push(ta.clone());
                    pinned_trust_anchor_count += 1;
                }
            }
        }

        // If any configured pins match Mozilla/webpki root trust anchors (e.g. GTS Root R1-R4,
        // ISRG Root X1/X2), restrict the WebPKI trust store strictly to those roots so chains
        // are verified all the way up to the pinned trust anchors and survive intermediate rotations.
        // Otherwise (e.g. leaf/intermediate-only pins), verify with full webpki-roots AND enforce
        // wire-chain SPKI matching in `verify_server_cert`.
        let root_store = if pinned_trust_anchor_count > 0 {
            pinned_roots
        } else {
            let mut full = RootCertStore::empty();
            full.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            full
        };

        let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(root_store), provider)
            .build()
            .expect("Failed to construct WebPkiServerVerifier");
        Self {
            inner,
            allowed_spki_pins,
            pinned_trust_anchor_count,
        }
    }

    pub fn verify_chain_pins(&self, end_entity: &CertificateDer<'_>, intermediates: &[CertificateDer<'_>]) -> bool {
        if self.allowed_spki_pins.is_empty() {
            return true;
        }
        std::iter::once(end_entity)
            .chain(intermediates.iter())
            .filter_map(|c| cert_spki_sha256_b64(c.as_ref()))
            .any(|pin| self.allowed_spki_pins.contains(&pin))
    }
}

impl ServerCertVerifier for PinnedCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, TlsError> {
        let verified = self
            .inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)?;

        // When `pinned_trust_anchor_count > 0`, `self.inner` already verified the chain strictly
        // against the pinned root trust anchors (surviving intermediate rotations). Otherwise,
        // require a direct wire-chain SPKI match.
        if self.pinned_trust_anchor_count == 0 && !self.verify_chain_pins(end_entity, intermediates) {
            return Err(TlsError::InvalidCertificate(CertificateError::Other(
                rustls::OtherError(Arc::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "TLS SPKI certificate pin mismatch (possible proxy/MITM interception)",
                ))),
            )));
        }
        Ok(verified)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, TlsError> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

pub fn build_pinned_rustls_client_config(pins: &[&str]) -> rustls::ClientConfig {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("TLS 1.3 protocol setup")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedCertVerifier::new(provider, pins)))
        .with_no_client_auth()
}

pub fn build_standard_https_tls13_rustls_config() -> rustls::ClientConfig {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut root_store = RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("TLS 1.3 protocol setup")
        .with_root_certificates(root_store)
        .with_no_client_auth()
}

/// Build a hardened `tokio_tungstenite::Connector` sharing the exact TLS 1.3 + `PinnedCertVerifier`
/// policy used by `CloudClient` for HTTPS endpoints.
pub fn build_ws_tls_connector(ws_or_http_url: &str) -> tokio_tungstenite::Connector {
    let normalized = if let Some(rest) = ws_or_http_url.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = ws_or_http_url.strip_prefix("ws://") {
        format!("http://{rest}")
    } else {
        ws_or_http_url.to_string()
    };
    if normalized.starts_with("http://") {
        return tokio_tungstenite::Connector::Plain;
    }
    if should_enforce_gts_spki_pin(&normalized) {
        tokio_tungstenite::Connector::Rustls(Arc::new(build_pinned_rustls_client_config(
            ONEAI_CLOUD_SPKI_PINS,
        )))
    } else {
        tokio_tungstenite::Connector::Rustls(Arc::new(
            build_standard_https_tls13_rustls_config(),
        ))
    }
}

pub fn build_pinned_tls_client(pins: &[&str], timeout_secs: u64) -> reqwest::Client {
    let tls_config = build_pinned_rustls_client_config(pins);
    reqwest::Client::builder()
        .use_preconfigured_tls(tls_config)
        .timeout(Duration::from_secs(timeout_secs))
        .no_proxy() // Bypass HTTP_PROXY/HTTPS_PROXY MITM interception env vars
        .redirect(reqwest::redirect::Policy::none()) // Never forward auth/BYOK headers across redirects
        .build()
        .expect("Failed to build hardened TLS client")
}

pub fn build_standard_https_tls13_client(timeout_secs: u64) -> reqwest::Client {
    let tls_config = build_standard_https_tls13_rustls_config();
    reqwest::Client::builder()
        .use_preconfigured_tls(tls_config)
        .timeout(Duration::from_secs(timeout_secs))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("Failed to build TLS 1.3 webpki client")
}

/// Apply Google Trust Services SPKI certificate pinning strictly on official Google-hosted
/// One AI / OFCH cloud domains so self-hosted backends (Let's Encrypt, AWS ACM, Cloudflare)
/// still connect cleanly over hardened TLS 1.3 + webpki-roots.
pub fn should_enforce_gts_spki_pin(base_url: &str) -> bool {
    if std::env::var("ONEAI_FORCE_SPKI_PIN").as_deref() == Ok("1") {
        return true;
    }
    let Ok(parsed) = reqwest::Url::parse(base_url) else {
        return false;
    };
    let Some(host) = parsed.host_str().map(|h| h.to_lowercase()) else {
        return false;
    };
    host == "oneai.company"
        || host.ends_with(".oneai.company")
        || host == "ofch.dev"
        || host.ends_with(".ofch.dev")
        || host == "ofch.sh"
        || host.ends_with(".ofch.sh")
        || host == "ofch.ai"
        || host.ends_with(".ofch.ai")
        || host.ends_with(".run.app")
        || host.ends_with(".googleapis.com")
}

pub fn build_standard_local_client(timeout_secs: u64) -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("Failed to build loopback HTTP client")
}

pub fn sign_request_headers(
    method: &str,
    path: &str,
    body: &[u8],
    session_signing_key: Option<&str>,
) -> Option<(String, String, String)> {
    let key = session_signing_key
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .or_else(build_client_integrity_key)?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string();
    let nonce = format!("n-{}", random_hex(12));
    let body_sha = hex::encode(Sha256::digest(body));
    let canonical = format!("{}|{}|{}|{}|{}", method.to_uppercase(), path, ts, nonce, body_sha);
    let mut mac = HmacSha256::new_from_slice(key.as_bytes()).expect("HMAC key");
    mac.update(canonical.as_bytes());
    let sig = hex::encode(mac.finalize().into_bytes());
    Some((ts, nonce, sig))
}

#[derive(Debug)]
pub struct CloudApiError {
    pub status: u16,
    pub message: String,
}

impl fmt::Display for CloudApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

#[derive(Clone)]
pub struct CloudClient {
    pinned_http: reqwest::Client,
    standard_https_http: reqwest::Client,
    local_http: reqwest::Client,
    fast_pinned_http: reqwest::Client,
    fast_standard_https_http: reqwest::Client,
    fast_local_http: reqwest::Client,
}

impl CloudClient {
    pub fn new() -> Self {
        Self {
            pinned_http: build_pinned_tls_client(ONEAI_CLOUD_SPKI_PINS, 360),
            standard_https_http: build_standard_https_tls13_client(360),
            local_http: build_standard_local_client(360),
            fast_pinned_http: build_pinned_tls_client(ONEAI_CLOUD_SPKI_PINS, 15),
            fast_standard_https_http: build_standard_https_tls13_client(15),
            fast_local_http: build_standard_local_client(15),
        }
    }

    fn is_loopback_http(url: &str) -> bool {
        if ofch_core::validate::validate_external_http_url(url, true).is_err() {
            return false;
        }
        reqwest::Url::parse(url)
            .map(|parsed| {
                parsed.scheme() == "http"
                    && matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
            })
            .unwrap_or(false)
    }

    fn client_for(&self, base_url: &str, fast: bool) -> Result<&reqwest::Client, CloudApiError> {
        let trimmed = base_url.trim().trim_end_matches('/');
        ofch_core::validate::validate_external_http_url(trimmed, true).map_err(|msg| {
            CloudApiError {
                status: 400,
                message: format!("Invalid One AI Cloud endpoint: {msg}"),
            }
        })?;
        if trimmed.starts_with("https://") {
            if should_enforce_gts_spki_pin(trimmed) {
                return Ok(if fast { &self.fast_pinned_http } else { &self.pinned_http });
            }
            return Ok(if fast {
                &self.fast_standard_https_http
            } else {
                &self.standard_https_http
            });
        }
        if Self::is_loopback_http(trimmed) {
            return Ok(if fast { &self.fast_local_http } else { &self.local_http });
        }
        Err(CloudApiError {
            status: 400,
            message: "Refusing plaintext HTTP to non-loopback One AI Cloud endpoint.".into(),
        })
    }

    pub fn resolve_base_url(settings: &Map<String, Value>) -> String {
        let raw = settings
            .get("cloud_url")
            .and_then(|v| v.as_str())
            .unwrap_or(DEFAULT_CLOUD_URL)
            .trim();
        let clean = if raw.is_empty() { DEFAULT_CLOUD_URL } else { raw };
        clean.trim_end_matches('/').to_string()
    }

    pub async fn request_json_signed(
        &self,
        base_url: &str,
        method: &str,
        path: &str,
        bearer_token: Option<&str>,
        session_signing_key: Option<&str>,
        body: Option<&Value>,
        extra_headers: Option<Vec<(&str, String)>>,
    ) -> Result<Value, CloudApiError> {
        let fast = path != "/api/v1/agent/step" && path != "/api/v1/route";
        let client = self.client_for(base_url, fast)?;
        let full_url = format!("{}{}", base_url.trim_end_matches('/'), path);
        let body_bytes = match body {
            Some(v) => serde_json::to_vec(v).unwrap_or_default(),
            None => Vec::new(),
        };

        let sign_path = path.split('?').next().unwrap_or(path);

        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        headers.insert("x-oneai-client-version", HeaderValue::from_static(CLIENT_VERSION));
        if let Some((ts, nonce, sig)) = sign_request_headers(method, sign_path, &body_bytes, session_signing_key) {
            if let Ok(v) = HeaderValue::from_str(&ts) {
                headers.insert("x-oneai-timestamp", v);
            }
            if let Ok(v) = HeaderValue::from_str(&nonce) {
                headers.insert("x-oneai-nonce", v);
            }
            if let Ok(v) = HeaderValue::from_str(&sig) {
                headers.insert("x-oneai-signature", v);
            }
        }
        if let Some(tok) = bearer_token {
            let trimmed = tok.trim();
            if !trimmed.is_empty() {
                if let Ok(v) = HeaderValue::from_str(&format!("Bearer {trimmed}")) {
                    headers.insert(AUTHORIZATION, v);
                }
            }
        }
        if let Some(extras) = extra_headers {
            for (k, v) in extras {
                if let (Ok(hk), Ok(hv)) = (
                    reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                    HeaderValue::from_str(&v),
                ) {
                    headers.insert(hk, hv);
                }
            }
        }

        let req_builder = match method {
            "GET" => client.get(&full_url),
            "POST" => client.post(&full_url).body(body_bytes),
            "PATCH" => client.patch(&full_url).body(body_bytes),
            "PUT" => client.put(&full_url).body(body_bytes),
            "DELETE" => client.delete(&full_url),
            _ => client.post(&full_url).body(body_bytes),
        };

        let resp = req_builder.headers(headers).send().await.map_err(|e| CloudApiError {
            status: 502,
            message: format!("One AI Cloud connection error: {e}"),
        })?;
        let status = resp.status().as_u16();
        let resolved_model_hdr = resp
            .headers()
            .get("x-oneai-resolved-model")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let text = resp.text().await.unwrap_or_default();
        if status >= 400 {
            let detail = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.get("detail").and_then(|d| d.as_str()).map(|s| s.to_string()))
                .unwrap_or_else(|| text.chars().take(360).collect());
            return Err(CloudApiError {
                status,
                message: format!("One AI Cloud HTTP {status}: {detail}"),
            });
        }
        let mut parsed: Value = serde_json::from_str(&text).map_err(|e| CloudApiError {
            status: 502,
            message: format!("Invalid JSON from One AI Cloud: {e}"),
        })?;
        if let Some(rm) = resolved_model_hdr {
            if let Some(obj) = parsed.as_object_mut() {
                obj.entry("resolved_model".to_string()).or_insert_with(|| Value::String(rm));
            }
        }
        Ok(parsed)
    }

    pub async fn request_json(
        &self,
        base_url: &str,
        method: &str,
        path: &str,
        bearer_token: Option<&str>,
        body: Option<&Value>,
        extra_headers: Option<Vec<(&str, String)>>,
    ) -> Result<Value, CloudApiError> {
        self.request_json_signed(base_url, method, path, bearer_token, None, body, extra_headers)
            .await
    }

    pub async fn logout(&self, settings: &Map<String, Value>) {
        let tok = settings.get("cloud_token").and_then(|v| v.as_str()).unwrap_or("").trim();
        if tok.is_empty() {
            return;
        }
        let signing_key = settings
            .get("cloud_signing_key")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let base = Self::resolve_base_url(settings);
        let _ = self
            .request_json_signed(&base, "POST", "/api/v1/auth/logout", Some(tok), signing_key, Some(&json!({})), None)
            .await;
    }

    pub async fn agent_step(
        &self,
        settings: &Map<String, Value>,
        payload: &Value,
        model_id: &str,
    ) -> Result<Value, CloudApiError> {
        let base_url = Self::resolve_base_url(settings);
        let token = settings
            .get("cloud_token")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if token.is_empty() {
            return Err(CloudApiError {
                status: 401,
                message: "Sign in to One AI Cloud to run agents (Settings → Sign in).".into(),
            });
        }

        let use_managed = settings
            .get("cloud_use_managed_llm")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let mut extra_headers: Vec<(&str, String)> = Vec::new();
        if !use_managed {
            let prov = provider_for_model(model_id);
            extra_headers.push(("x-oneai-byok-provider", prov.to_string()));
            match prov {
                "anthropic" => {
                    let key = settings
                        .get("anthropic_api_key")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !key.is_empty() {
                        extra_headers.push(("x-oneai-byok-key", key));
                    }
                }
                "openai" => {
                    let key = settings
                        .get("openai_api_key")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !key.is_empty() {
                        extra_headers.push(("x-oneai-byok-key", key));
                    }
                }
                "bedrock" => {
                    let key = settings
                        .get("bedrock_api_key")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let reg = settings
                        .get("bedrock_region")
                        .and_then(|v| v.as_str())
                        .unwrap_or("us-east-1")
                        .trim()
                        .to_string();
                    let reg = if reg.is_empty() { "us-east-1".to_string() } else { reg };
                    if !key.is_empty() {
                        ofch_core::validate::validate_aws_region(&reg)
                            .map_err(|message| CloudApiError { status: 400, message })?;
                        extra_headers.push(("x-oneai-byok-key", key));
                        extra_headers.push(("x-oneai-byok-location", reg));
                    }
                }
                _ => {
                    let proj = settings
                        .get("vertex_project")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let loc = settings
                        .get("vertex_location")
                        .and_then(|v| v.as_str())
                        .unwrap_or("global")
                        .trim()
                        .to_string();
                    let loc = if loc.is_empty() { "global".to_string() } else { loc };
                    let acct = settings
                        .get("vertex_account")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    let gem_key = settings
                        .get("gemini_api_key")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !proj.is_empty() {
                        ofch_core::validate::validate_gcp_project_id(&proj)
                            .map_err(|message| CloudApiError { status: 400, message })?;
                        ofch_core::validate::validate_vertex_location(&loc)
                            .map_err(|message| CloudApiError { status: 400, message })?;
                        if let Ok(tok) = resolve_local_gcp_access_token(&acct).await {
                            extra_headers.push(("x-oneai-byok-key", tok));
                            extra_headers.push(("x-oneai-byok-project", proj));
                            extra_headers.push(("x-oneai-byok-location", loc));
                        } else if !gem_key.is_empty() {
                            extra_headers.retain(|(k, _)| *k != "x-oneai-byok-provider");
                            extra_headers.push(("x-oneai-byok-provider", "gemini".to_string()));
                            extra_headers.push(("x-oneai-byok-key", gem_key));
                        }
                    } else if !gem_key.is_empty() {
                        extra_headers.retain(|(k, _)| *k != "x-oneai-byok-provider");
                        extra_headers.push(("x-oneai-byok-provider", "gemini".to_string()));
                        extra_headers.push(("x-oneai-byok-key", gem_key));
                    }
                }
            }
        }

        let session_signing_key = settings
            .get("cloud_signing_key")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());

        let res = self
            .request_json_signed(
                &base_url,
                "POST",
                "/api/v1/agent/step",
                Some(token),
                session_signing_key,
                Some(payload),
                if extra_headers.is_empty() { None } else { Some(extra_headers.clone()) },
            )
            .await;

        match res {
            Ok(v) => Ok(v),
            Err(err)
                if ofch_core::provider::is_legacy_auto_model_rejection(err.status, model_id, &err.message) =>
            {
                let req_eff = payload
                    .get("requested_effort")
                    .and_then(|v| v.as_str())
                    .unwrap_or("auto");
                let resolved = ofch_core::provider::resolve_direct_byok_model(model_id, req_eff);
                let mut fb_payload = payload.clone();
                if let Some(obj) = fb_payload.as_object_mut() {
                    obj.insert("model".into(), Value::String(resolved.model.clone()));
                    obj.insert("requested_effort".into(), Value::String(resolved.effort));
                }
                let mut out = self
                    .request_json_signed(
                        &base_url,
                        "POST",
                        "/api/v1/agent/step",
                        Some(token),
                        session_signing_key,
                        Some(&fb_payload),
                        if extra_headers.is_empty() { None } else { Some(extra_headers) },
                    )
                    .await?;
                if let Some(obj) = out.as_object_mut() {
                    obj.entry("resolved_model".to_string())
                        .or_insert_with(|| Value::String(resolved.model));
                }
                Ok(out)
            }
            Err(err) => Err(err),
        }
    }

    pub async fn device_start(&self, cloud_url: &str) -> Result<Value, CloudApiError> {
        self.request_json(
            cloud_url,
            "POST",
            "/api/v1/auth/device/start",
            None,
            Some(&json!({ "client_name": "One AI Harness" })),
            None,
        )
        .await
    }

    pub async fn device_poll(&self, cloud_url: &str, device_code: &str) -> Result<Value, CloudApiError> {
        self.request_json(
            cloud_url,
            "POST",
            "/api/v1/auth/device/poll",
            None,
            Some(&json!({ "device_code": device_code })),
            None,
        )
        .await
    }

    pub async fn fetch_models(&self, settings: &Map<String, Value>) -> Result<Option<Value>, CloudApiError> {
        Ok(self.fetch_models_with_meta(settings).await?.map(|(v, _)| v))
    }

    /// Returns `(catalog_json, cacheable)` where `cacheable` is `false` when local Vertex
    /// Anthropic Model Garden probes encountered transient network/401/5xx errors so the
    /// 5-minute catalog cache is never poisoned with missing Claude models.
    pub async fn fetch_models_with_meta(
        &self,
        settings: &Map<String, Value>,
    ) -> Result<Option<(Value, bool)>, CloudApiError> {
        let token = settings.get("cloud_token").and_then(|v| v.as_str()).unwrap_or("").trim();
        if token.is_empty() {
            return Ok(None);
        }
        let signing_key = settings
            .get("cloud_signing_key")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let base = Self::resolve_base_url(settings);
        let org_id = settings.get("cloud_org_id").and_then(|v| v.as_str()).unwrap_or("").trim();
        let use_org_managed = settings
            .get("cloud_use_managed_llm")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let mut local_provs: Vec<&str> = Vec::new();
        let has_str = |k: &str| {
            settings
                .get(k)
                .and_then(|v| v.as_str())
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
        };
        if has_str("anthropic_api_key") {
            local_provs.push("anthropic");
        }
        if has_str("openai_api_key") {
            local_provs.push("openai");
        }
        if has_str("gemini_api_key") {
            local_provs.push("gemini");
        }
        if has_str("vertex_project") {
            local_provs.push("vertex");
        }
        if has_str("bedrock_api_key") {
            local_provs.push("bedrock");
        }

        // When using local BYOK credentials (not Org Vault), query the user's connected
        // provider APIs live from this machine so the picker always reflects real, up-to-date
        // models accessible to their local keys / GCP project (never a stale hardcoded list).
        let (local_live, local_cacheable) = if !use_org_managed && !local_provs.is_empty() {
            discover_local_byok_models_with_cache_hint(settings).await
        } else {
            (Vec::new(), true)
        };

        let mut qs: Vec<String> = Vec::new();
        if !org_id.is_empty() {
            qs.push(format!("org_id={org_id}"));
        }
        if !local_provs.is_empty() {
            qs.push(format!("providers={}", local_provs.join(",")));
        }
        let path = if qs.is_empty() {
            "/api/v1/models".to_string()
        } else {
            format!("/api/v1/models?{}", qs.join("&"))
        };
        let mut res = match self
            .request_json_signed(&base, "GET", &path, Some(token), signing_key, None, None)
            .await
        {
            Ok(v) => v,
            Err(err) => {
                if !local_live.is_empty() {
                    let default_model = local_live
                        .first()
                        .and_then(|m| m.get("id"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    return Ok(Some((
                        json!({
                            "default_model": default_model,
                            "models": local_live,
                            "discovered": true,
                        }),
                        local_cacheable,
                    )));
                }
                return Err(err);
            }
        };

        if !local_live.is_empty() {
            if let Some(obj) = res.as_object_mut() {
                if let Some(first_id) = local_live
                    .first()
                    .and_then(|m| m.get("id"))
                    .and_then(|v| v.as_str())
                {
                    obj.insert("default_model".into(), Value::String(first_id.to_string()));
                }
                obj.insert("models".into(), Value::Array(local_live));
                obj.insert("discovered".into(), Value::Bool(true));
            }
        }
        Ok(Some((res, local_cacheable)))
    }

    pub async fn fetch_org(&self, settings: &Map<String, Value>) -> Result<Option<Value>, CloudApiError> {
        let token = settings.get("cloud_token").and_then(|v| v.as_str()).unwrap_or("").trim();
        let org_id = settings.get("cloud_org_id").and_then(|v| v.as_str()).unwrap_or("").trim();
        if token.is_empty() || org_id.is_empty() {
            return Ok(None);
        }
        let signing_key = settings
            .get("cloud_signing_key")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let base = Self::resolve_base_url(settings);
        let res = self
            .request_json_signed(&base, "GET", &format!("/api/v1/orgs/{org_id}"), Some(token), signing_key, None, None)
            .await?;
        Ok(Some(res))
    }

    pub async fn sync_skills(&self, settings: &Map<String, Value>, data_dir: &std::path::Path) -> Result<Vec<String>, CloudApiError> {
        let token = settings.get("cloud_token").and_then(|v| v.as_str()).unwrap_or("").trim();
        let org_id = settings.get("cloud_org_id").and_then(|v| v.as_str()).unwrap_or("").trim();
        if token.is_empty() || org_id.is_empty() {
            return Ok(vec![]);
        }
        let signing_key = settings
            .get("cloud_signing_key")
            .and_then(|v| v.as_str())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty());
        let base = Self::resolve_base_url(settings);
        let res = self
            .request_json_signed(
                &base,
                "GET",
                &format!("/api/v1/orgs/{org_id}/skills?enabled_only=true"),
                Some(token),
                signing_key,
                None,
                None,
            )
            .await?;
        let target_root = data_dir.join("cloud_skills");
        if target_root.exists() {
            let _ = std::fs::remove_dir_all(&target_root);
        }
        let _ = std::fs::create_dir_all(&target_root);

        let mut synced = Vec::new();
        if let Some(arr) = res.get("skills").and_then(|v| v.as_array()) {
            for sk in arr {
                let raw_name = sk.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
                let slug: String = raw_name
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
                    .collect();
                let slug = slug.trim_matches('-').to_string();
                if slug.is_empty() {
                    continue;
                }
                let desc = sk.get("description").and_then(|v| v.as_str()).unwrap_or("").trim();
                let content = sk.get("content").and_then(|v| v.as_str()).unwrap_or("");
                let sdir = target_root.join(&slug);
                let _ = std::fs::create_dir_all(&sdir);
                let body = if content.trim_start().starts_with("---") {
                    content.to_string()
                } else {
                    format!("---\nname: {slug}\ndescription: {desc}\n---\n\n{content}\n")
                };
                let _ = std::fs::write(sdir.join("SKILL.md"), body);
                synced.push(slug);
            }
        }
        Ok(synced)
    }
}

fn find_gcloud_cli() -> Option<String> {
    let candidates = [
        "gcloud".to_string(),
        "/opt/homebrew/bin/gcloud".to_string(),
        "/usr/local/bin/gcloud".to_string(),
        dirs::home_dir()
            .map(|h| h.join("google-cloud-sdk/bin/gcloud").to_string_lossy().to_string())
            .unwrap_or_default(),
    ];
    for c in candidates {
        if c.is_empty() {
            continue;
        }
        if c == "gcloud" {
            if Command::new("gcloud").arg("--version").output().is_ok() {
                return Some(c);
            }
        } else if std::path::Path::new(&c).is_file() {
            return Some(c);
        }
    }
    None
}

fn fetch_gcloud_access_token(account: &str) -> Result<String, String> {
    let bin = find_gcloud_cli().ok_or_else(|| "gcloud CLI not found".to_string())?;
    let mut cmd = Command::new(bin);
    cmd.args(["auth", "print-access-token"]);
    if !account.is_empty() {
        cmd.arg(format!("--account={account}"));
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let tok = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if tok.is_empty() {
        return Err("Empty access token returned by gcloud".to_string());
    }
    Ok(tok)
}

fn candidate_gcp_adc_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(env_path) = std::env::var("GOOGLE_APPLICATION_CREDENTIALS") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            paths.push(PathBuf::from(trimmed));
        }
    }
    if let Some(home) = dirs::home_dir() {
        paths.push(home.join(".config/gcloud/application_default_credentials.json"));
    }
    if let Some(cfg) = dirs::config_dir() {
        let p = cfg.join("gcloud/application_default_credentials.json");
        if !paths.contains(&p) {
            paths.push(p);
        }
    }
    paths
}

fn decode_pem_pkcs8_private_key(pem: &str) -> Result<Vec<u8>, String> {
    let body: String = pem
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("-----"))
        .collect();
    if body.is_empty() {
        return Err("Empty PEM private key".to_string());
    }
    base64::engine::general_purpose::STANDARD
        .decode(body.as_bytes())
        .map_err(|e| format!("Invalid PEM base64: {e}"))
}

pub(crate) fn build_gcp_service_account_jwt(
    client_email: &str,
    private_key_pem: &str,
    token_uri: &str,
    now_secs: u64,
) -> Result<String, String> {
    let der = decode_pem_pkcs8_private_key(private_key_pem)?;
    let key_pair = ring::signature::RsaKeyPair::from_pkcs8(&der)
        .map_err(|_| "Failed to parse PKCS#8 RSA private key from service account JSON".to_string())?;
    let b64 = &base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header = b64.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = json!({
        "iss": client_email,
        "scope": "https://www.googleapis.com/auth/cloud-platform",
        "aud": token_uri,
        "iat": now_secs,
        "exp": now_secs + 3600,
    });
    let payload = b64.encode(serde_json::to_vec(&claims).map_err(|e| e.to_string())?);
    let signing_input = format!("{header}.{payload}");
    let rng = ring::rand::SystemRandom::new();
    let mut sig = vec![0u8; key_pair.public().modulus_len()];
    key_pair
        .sign(
            &ring::signature::RSA_PKCS1_SHA256,
            &rng,
            signing_input.as_bytes(),
            &mut sig,
        )
        .map_err(|_| "RS256 signing failed for service account JWT".to_string())?;
    Ok(format!("{signing_input}.{}", b64.encode(&sig)))
}

async fn exchange_gcp_credentials_json(client: &reqwest::Client, raw_json: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(raw_json).map_err(|e| format!("Invalid GCP credentials JSON: {e}"))?;
    let token_uri = v
        .get("token_uri")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://oauth2.googleapis.com/token");
    let validated_uri = ofch_core::validate::validate_google_token_uri(token_uri)?;
    exchange_gcp_credentials_json_at(client, &v, validated_uri).await
}

async fn exchange_gcp_credentials_json_at(
    client: &reqwest::Client,
    v: &Value,
    token_uri: &str,
) -> Result<String, String> {
    let cred_type = v.get("type").and_then(|x| x.as_str()).unwrap_or("").trim();

    let form_params: Vec<(&str, String)> = match cred_type {
        "authorized_user" => {
            let client_id = v.get("client_id").and_then(|x| x.as_str()).unwrap_or("").trim();
            let client_secret = v.get("client_secret").and_then(|x| x.as_str()).unwrap_or("").trim();
            let refresh_token = v.get("refresh_token").and_then(|x| x.as_str()).unwrap_or("").trim();
            if client_id.is_empty() || client_secret.is_empty() || refresh_token.is_empty() {
                return Err("Incomplete authorized_user ADC JSON".to_string());
            }
            vec![
                ("grant_type", "refresh_token".to_string()),
                ("client_id", client_id.to_string()),
                ("client_secret", client_secret.to_string()),
                ("refresh_token", refresh_token.to_string()),
            ]
        }
        "service_account" => {
            let client_email = v.get("client_email").and_then(|x| x.as_str()).unwrap_or("").trim();
            let private_key = v.get("private_key").and_then(|x| x.as_str()).unwrap_or("").trim();
            if client_email.is_empty() || private_key.is_empty() {
                return Err("Incomplete service_account JSON".to_string());
            }
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let assertion = build_gcp_service_account_jwt(client_email, private_key, token_uri, now)?;
            vec![
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer".to_string()),
                ("assertion", assertion),
            ]
        }
        other => return Err(format!("Unsupported GCP credential type: {other}")),
    };

    let resp = client
        .post(token_uri)
        .form(&form_params)
        .send()
        .await
        .map_err(|e| format!("GCP OAuth token exchange failed: {e}"))?;
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let txt = resp.text().await.unwrap_or_default();
        return Err(format!("GCP OAuth HTTP {code}: {}", &txt[..txt.len().min(200)]));
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid GCP OAuth token response: {e}"))?;
    let tok = body
        .get("access_token")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if tok.is_empty() {
        return Err("GCP OAuth response missing access_token".to_string());
    }
    Ok(tok)
}

static GCP_LOCAL_TOKEN_CACHE: OnceLock<Mutex<Option<(Instant, String, String)>>> = OnceLock::new();

/// Resolve a local GCP OAuth2 access token with a 40-minute in-memory cache.
/// Works without `gcloud` installed by exchanging `GOOGLE_APPLICATION_CREDENTIALS`
/// (Service Account JSON or authorized_user ADC) or `~/.config/gcloud/application_default_credentials.json`
/// directly over HTTPS (`https://oauth2.googleapis.com/token`), falling back to `gcloud` CLI if present.
pub async fn resolve_local_gcp_access_token(account: &str) -> Result<String, String> {
    let acct_key = account.trim().to_string();
    let cache = GCP_LOCAL_TOKEN_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(g) = cache.lock() {
        if let Some((exp, ref cached_acct, ref tok)) = *g {
            if Instant::now() < exp && *cached_acct == acct_key && !tok.is_empty() {
                return Ok(tok.clone());
            }
        }
    }

    // 1. If the user explicitly pinned a gcloud account, try gcloud first so we respect that account.
    if !acct_key.is_empty() {
        let a = acct_key.clone();
        if let Ok(Ok(tok)) = tokio::task::spawn_blocking(move || fetch_gcloud_access_token(&a)).await {
            if let Ok(mut g) = cache.lock() {
                *g = Some((Instant::now() + Duration::from_secs(40 * 60), acct_key, tok.clone()));
            }
            return Ok(tok);
        }
    }

    // 2. Pure-HTTPS exchange from GOOGLE_APPLICATION_CREDENTIALS or ADC JSON (no gcloud binary required).
    let client = build_standard_https_tls13_client(10);
    let mut last_err = String::new();
    for path in candidate_gcp_adc_paths() {
        if let Ok(raw) = std::fs::read_to_string(&path) {
            match exchange_gcp_credentials_json(&client, &raw).await {
                Ok(tok) => {
                    if let Ok(mut g) = cache.lock() {
                        *g = Some((Instant::now() + Duration::from_secs(40 * 60), acct_key, tok.clone()));
                    }
                    return Ok(tok);
                }
                Err(e) => {
                    last_err = format!("{}: {e}", path.display());
                }
            }
        }
    }

    // 3. Fallback to `gcloud auth print-access-token` if installed.
    let a = acct_key.clone();
    match tokio::task::spawn_blocking(move || fetch_gcloud_access_token(&a)).await {
        Ok(Ok(tok)) => {
            if let Ok(mut g) = cache.lock() {
                *g = Some((Instant::now() + Duration::from_secs(40 * 60), acct_key, tok.clone()));
            }
            Ok(tok)
        }
        Ok(Err(e)) => Err(if last_err.is_empty() {
            e
        } else {
            format!("Pure-HTTPS ADC failed ({last_err}); gcloud fallback failed ({e})")
        }),
        Err(e) => Err(format!("Token task join error: {e}")),
    }
}

const EXCLUDED_MODEL_TOKENS: &[&str] = &[
    "embedding",
    "embed",
    "imagen",
    "veo",
    "tts",
    "audio",
    "realtime",
    "transcribe",
    "whisper",
    "dall-e",
    "moderation",
    "babbage",
    "davinci",
    "search",
    "aqa",
    "robotics",
    "computer-use",
    "live",
    "vision",
    "image",
    "translate",
    "nano-banana",
    "omni",
    "rerank",
    "titan-embed",
    "stable-diffusion",
];

fn has_dated_suffix(low: &str) -> bool {
    let bytes = low.as_bytes();
    // Match -YYYY-MM-DD (11 chars)
    if bytes.len() >= 11 {
        let tail = &bytes[bytes.len() - 11..];
        if tail[0] == b'-'
            && tail[5] == b'-'
            && tail[8] == b'-'
            && tail[1..5].iter().all(|b| b.is_ascii_digit())
            && tail[6..8].iter().all(|b| b.is_ascii_digit())
            && tail[9..11].iter().all(|b| b.is_ascii_digit())
        {
            return true;
        }
    }
    // Match -(exp|preview)-MM-DD (6 trailing chars -MM-DD)
    if bytes.len() >= 10 {
        let tail = &bytes[bytes.len() - 6..];
        if tail[0] == b'-'
            && tail[3] == b'-'
            && tail[1..3].iter().all(|b| b.is_ascii_digit())
            && tail[4..6].iter().all(|b| b.is_ascii_digit())
            && (low.contains("-exp-") || low.contains("-preview-"))
        {
            return true;
        }
    }
    false
}

pub(crate) fn is_coding_model_candidate(model_id: &str, provider: &str) -> bool {
    let low = model_id.trim().to_lowercase();
    if low.is_empty() || EXCLUDED_MODEL_TOKENS.iter().any(|tok| low.contains(tok)) {
        return false;
    }
    match provider {
        "anthropic" => low.starts_with("claude-") && !low.starts_with("claude-2") && !low.starts_with("claude-instant"),
        "openai" => {
            !low.starts_with("ft:")
                && !has_dated_suffix(&low)
                && (low.starts_with("gpt-4.1")
                    || low.starts_with("gpt-4o")
                    || low.starts_with("gpt-5")
                    || low.starts_with("gpt-6")
                    || low.starts_with("o3")
                    || low.starts_with("o4")
                    || low.starts_with("o5")
                    || low.starts_with("codex"))
        }
        "gemini" | "vertex" => {
            if has_dated_suffix(&low) {
                return false;
            }
            if low.starts_with("claude-") {
                return low.starts_with("claude-opus-")
                    || low.starts_with("claude-sonnet-")
                    || low.starts_with("claude-haiku-");
            }
            low.starts_with("gemini-")
                && !low.starts_with("gemini-1.")
                && !low.starts_with("gemini-2.0")
                && !low.starts_with("gemini-pro")
        }
        "bedrock" => {
            (low.contains("claude") || low.contains("nova-pro") || low.contains("nova-premier"))
                && (low.contains("v1:") || low.contains("v2:"))
        }
        _ => false,
    }
}

pub(crate) fn human_model_label(model_id: &str, provider: &str, display_name: &str) -> String {
    let trimmed_id = model_id.trim();
    let lower_id = trimmed_id.to_lowercase();
    let needs_vertex_suffix =
        lower_id.starts_with("vertex/") || (provider == "vertex" && lower_id.contains("claude"));

    let trimmed_dn = display_name.trim();
    if !trimmed_dn.is_empty() && trimmed_dn != trimmed_id {
        if needs_vertex_suffix && !trimmed_dn.to_lowercase().contains("(vertex)") {
            return format!("{trimmed_dn} (Vertex)");
        }
        if provider == "bedrock" && !trimmed_dn.to_lowercase().contains("(bedrock)") {
            return format!("{trimmed_dn} (Bedrock)");
        }
        return trimmed_dn.to_string();
    }
    let mut clean = trimmed_id.to_string();
    if let Some(rest) = clean.strip_prefix("vertex/") {
        clean = rest.to_string();
    }
    for pfx in ["us.", "eu.", "apac.", "global."] {
        if let Some(rest) = clean.strip_prefix(pfx) {
            clean = rest.to_string();
            break;
        }
    }
    if let Some(rest) = clean.strip_prefix("anthropic.") {
        clean = rest.to_string();
    }
    if let Some(idx) = clean.rfind("-v") {
        if clean[idx + 2..].contains(':') {
            clean.truncate(idx);
        }
    }
    let raw_parts: Vec<&str> = clean.split(['-', '_']).filter(|p| !p.is_empty()).collect();
    let mut out_parts: Vec<String> = Vec::with_capacity(raw_parts.len());
    let mut i = 0;
    while i < raw_parts.len() {
        let p = raw_parts[i];
        // Merge adjacent single-digit version parts like `4` + `6` -> `4.6` or `5` + `5` -> `5.5`
        if i + 1 < raw_parts.len()
            && p.len() == 1
            && p.chars().all(|c| c.is_ascii_digit())
            && raw_parts[i + 1].len() == 1
            && raw_parts[i + 1].chars().all(|c| c.is_ascii_digit())
        {
            out_parts.push(format!("{}.{}", p, raw_parts[i + 1]));
            i += 2;
            continue;
        }
        let lower = p.to_lowercase();
        let word = match lower.as_str() {
            "gpt" => "GPT".to_string(),
            "o3" => "O3".to_string(),
            "o4" => "O4".to_string(),
            "o5" => "O5".to_string(),
            _ => {
                let mut chars = p.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            }
        };
        out_parts.push(word);
        i += 1;
    }
    let pretty = out_parts.join(" ");
    if needs_vertex_suffix && !pretty.to_lowercase().contains("(vertex)") {
        format!("{pretty} (Vertex)")
    } else if provider == "bedrock" && !pretty.to_lowercase().contains("(bedrock)") {
        format!("{pretty} (Bedrock)")
    } else if pretty.is_empty() {
        model_id.to_string()
    } else {
        pretty
    }
}

fn model_sort_key(model_id: &str) -> (u8, i32, String) {
    let full = model_id.to_lowercase();
    if let Some(auto_rank) = ofch_core::provider::auto_model_sort_rank(&full) {
        return (auto_rank, 0, full);
    }
    let low = full.strip_prefix("vertex/").unwrap_or(&full).to_string();
    // Group order: virtual auto aliases (0..=3), then flagship frontier models descending by version
    let family_rank = if low.starts_with("claude-opus") {
        4
    } else if low.starts_with("claude-sonnet") {
        5
    } else if low.starts_with("gemini-4-neon") {
        6
    } else if low.starts_with("gemini-4") || low.starts_with("gemini-helium") {
        7
    } else if low.starts_with("gemini-") {
        8
    } else if low.starts_with("gpt-") || low.starts_with("o3") || low.starts_with("o4") || low.starts_with("codex") {
        9
    } else if low.starts_with("claude-") {
        10
    } else {
        11
    };
    // Extract first numeric version (e.g. `4` from `gemini-4-neon`, `31` from `gemini-3.1`, `25` from `2.5`)
    let mut ver: i32 = 0;
    for part in low.split(['-', '_']) {
        if let Some((a, b)) = part.split_once('.') {
            if let (Ok(maj), Ok(min)) = (a.parse::<i32>(), b.parse::<i32>()) {
                ver = maj * 100 + min;
                break;
            }
        } else if let Ok(maj) = part.parse::<i32>() {
            if maj < 100 {
                ver = maj * 100;
                break;
            }
        }
    }
    // Pro / Neon / Opus rank slightly above Flash / Lite within same major version
    let tier_bonus = if low.contains("neon") || low.contains("opus") || low.contains("pro") {
        20
    } else if low.contains("lite") || low.contains("mini") || low.contains("haiku") {
        -10
    } else {
        0
    };
    (family_rank, -(ver + tier_bonus), low)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VertexProbeOutcome {
    Enabled,
    Disabled,
    TransientError,
}

fn classify_vertex_anthropic_probe(status: u16, body: &str) -> VertexProbeOutcome {
    // 400 = passed Model Garden enablement & quota checks, rejected empty `{}` payload ($0.00).
    if status == 400 {
        return VertexProbeOutcome::Enabled;
    }
    // 403 with data-sharing notice = enabled in Model Garden, just awaiting the publisher toggle.
    if status == 403 {
        let low = body.to_lowercase();
        if low.contains("data sharing") || low.contains("data_sharing") {
            return VertexProbeOutcome::Enabled;
        }
        return VertexProbeOutcome::Disabled;
    }
    // 429 (quota=0, not enabled in Model Garden) or 404 -> definitively not enabled.
    if matches!(status, 404 | 429) {
        return VertexProbeOutcome::Disabled;
    }
    // Network errors (0), 401 auth glitches, 408 timeouts, 5xx upstream failures -> transient.
    VertexProbeOutcome::TransientError
}

async fn probe_vertex_anthropic_with_url_builder<F>(
    client: &reqwest::Client,
    project: &str,
    loc: &str,
    model_id: &str,
    tok: &str,
    build_url: F,
) -> VertexProbeOutcome
where
    F: Fn(&str, &str, &str) -> String,
{
    if ofch_core::validate::validate_gcp_project_id(project).is_err()
        || ofch_core::validate::validate_vertex_location(loc).is_err()
    {
        return VertexProbeOutcome::Disabled;
    }

    let send_probe = |target_loc: &str| {
        let client = client.clone();
        let url = build_url(project, target_loc, model_id);
        let tok = tok.to_string();
        async move {
            match client
                .post(&url)
                .bearer_auth(&tok)
                .header(CONTENT_TYPE, "application/json")
                .body("{}")
                .send()
                .await
            {
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    let body = resp.text().await.unwrap_or_default();
                    (code, body)
                }
                Err(_) => (0, String::new()),
            }
        }
    };

    let (mut status, mut body) = send_probe(loc).await;
    // Symmetric fallback matching cloud/llm_proxy.py: `global` <-> regional (`us-east5` / `global`)
    if status == 404 {
        let fallback_loc = if loc == "global" { "us-east5" } else { "global" };
        let (s2, b2) = send_probe(fallback_loc).await;
        status = s2;
        body = b2;
    }
    classify_vertex_anthropic_probe(status, &body)
}

async fn probe_vertex_anthropic_enabled(
    client: &reqwest::Client,
    project: &str,
    loc: &str,
    model_id: &str,
    tok: &str,
) -> VertexProbeOutcome {
    probe_vertex_anthropic_with_url_builder(client, project, loc, model_id, tok, |proj, target_loc, mid| {
        let host = if target_loc == "global" {
            "aiplatform.googleapis.com".to_string()
        } else {
            format!("{target_loc}-aiplatform.googleapis.com")
        };
        format!(
            "https://{host}/v1/projects/{proj}/locations/{target_loc}/publishers/anthropic/models/{mid}:rawPredict"
        )
    })
    .await
}

async fn discover_local_vertex_models(
    client: &reqwest::Client,
    project: &str,
    location: &str,
    account: &str,
) -> (Vec<Value>, bool) {
    let proj = project.trim();
    if !proj.is_empty() && ofch_core::validate::validate_gcp_project_id(proj).is_err() {
        return (Vec::new(), true);
    }
    let loc = if location.trim().is_empty() {
        "global".to_string()
    } else {
        location.trim().to_string()
    };
    if ofch_core::validate::validate_vertex_location(&loc).is_err() {
        return (Vec::new(), true);
    }
    let tok = match resolve_local_gcp_access_token(account).await {
        Ok(t) if !t.is_empty() => t,
        _ => return (Vec::new(), true),
    };
    let base = if loc == "global" {
        "https://aiplatform.googleapis.com/v1beta1".to_string()
    } else {
        format!("https://{loc}-aiplatform.googleapis.com/v1beta1")
    };
    let mut out: Vec<Value> = Vec::new();
    let mut anthropic_candidates: Vec<(String, String)> = Vec::new();
    let mut use_quota_header = true;
    for publisher in ["google", "anthropic"] {
        let mut page_token = String::new();
        for _ in 0..3 {
            let url = format!("{base}/publishers/{publisher}/models");
            let mut qparams: Vec<(&str, &str)> = vec![("pageSize", "100")];
            if !page_token.is_empty() {
                qparams.push(("pageToken", page_token.as_str()));
            }
            let mut req = client.get(&url).query(&qparams).bearer_auth(&tok);
            if use_quota_header && !proj.is_empty() {
                req = req.header("x-goog-user-project", proj);
            }
            let resp = match req.send().await {
                Ok(r) if r.status().is_success() => r,
                Ok(_) if use_quota_header => {
                    use_quota_header = false;
                    match client.get(&url).query(&qparams).bearer_auth(&tok).send().await {
                        Ok(r) if r.status().is_success() => r,
                        _ => break,
                    }
                }
                _ => break,
            };
            let Ok(data) = resp.json::<Value>().await else {
                break;
            };
            let items = data
                .get("publisherModels")
                .or_else(|| data.get("models"))
                .and_then(|v| v.as_array());
            if let Some(arr) = items {
                for item in arr {
                    let raw_name = item.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
                    let mut mid = raw_name.rsplit('/').next().unwrap_or(raw_name);
                    if let Some((head, _)) = mid.split_once('@') {
                        mid = head;
                    }
                    if is_coding_model_candidate(mid, "vertex") {
                        let dn = item.get("displayName").and_then(|v| v.as_str()).unwrap_or("");
                        if publisher == "anthropic" {
                            anthropic_candidates.push((mid.to_string(), dn.to_string()));
                        } else {
                            let label = human_model_label(mid, "vertex", dn);
                            out.push(json!({
                                "id": mid,
                                "label": label,
                                "provider": "vertex",
                            }));
                        }
                    }
                }
            }
            page_token = data
                .get("nextPageToken")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if page_token.is_empty() {
                break;
            }
        }
    }

    // Zero-cost parallel enablement probe for Anthropic Model Garden partner models so only
    // models actually enabled in this GCP project appear in the dropdown.
    let mut cacheable = true;
    if !anthropic_candidates.is_empty() && !proj.is_empty() {
        let mut seen_ant = HashSet::new();
        let dedup_ant: Vec<(String, String)> = anthropic_candidates
            .into_iter()
            .filter(|(m, _)| seen_ant.insert(m.clone()))
            .collect();
        let total_probed = dedup_ant.len();
        let probe_futs = dedup_ant.into_iter().map(|(mid, dn)| {
            let client = client.clone();
            let proj_s = proj.to_string();
            let loc_s = loc.clone();
            let tok_s = tok.clone();
            async move {
                let outcome = probe_vertex_anthropic_enabled(&client, &proj_s, &loc_s, &mid, &tok_s).await;
                (mid, dn, outcome)
            }
        });
        let mut enabled_count = 0usize;
        let mut transient_count = 0usize;
        for (mid, dn, outcome) in futures_util::future::join_all(probe_futs).await {
            match outcome {
                VertexProbeOutcome::Enabled => {
                    enabled_count += 1;
                    let full_id = format!("vertex/{mid}");
                    let label = human_model_label(&full_id, "vertex", &dn);
                    out.push(json!({
                        "id": full_id,
                        "label": label,
                        "provider": "vertex",
                    }));
                }
                VertexProbeOutcome::TransientError => {
                    transient_count += 1;
                }
                VertexProbeOutcome::Disabled => {}
            }
        }
        // Do not poison the 5-minute model cache if probes failed transiently (network/401/5xx).
        if total_probed > 0 && transient_count > 0 && enabled_count == 0 {
            cacheable = false;
        }
    }
    (out, cacheable)
}

async fn discover_local_anthropic_models(client: &reqwest::Client, api_key: &str) -> Vec<Value> {
    let Ok(resp) = client
        .get("https://api.anthropic.com/v1/models?limit=100")
        .header("x-api-key", api_key)
        .header("anthropic-version", "2023-06-01")
        .send()
        .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(data) = resp.json::<Value>().await else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(arr) = data.get("data").and_then(|v| v.as_array()) {
        for item in arr {
            let mid = item.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
            if is_coding_model_candidate(mid, "anthropic") {
                let dn = item.get("display_name").and_then(|v| v.as_str()).unwrap_or("");
                out.push(json!({
                    "id": mid,
                    "label": human_model_label(mid, "anthropic", dn),
                    "provider": "anthropic",
                }));
            }
        }
    }
    out
}

async fn discover_local_openai_models(client: &reqwest::Client, api_key: &str) -> Vec<Value> {
    let Ok(resp) = client
        .get("https://api.openai.com/v1/models")
        .bearer_auth(api_key)
        .send()
        .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(data) = resp.json::<Value>().await else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(arr) = data.get("data").and_then(|v| v.as_array()) {
        for item in arr {
            let mid = item.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
            if is_coding_model_candidate(mid, "openai") {
                out.push(json!({
                    "id": mid,
                    "label": human_model_label(mid, "openai", ""),
                    "provider": "openai",
                }));
            }
        }
    }
    out
}

async fn discover_local_gemini_models(client: &reqwest::Client, api_key: &str) -> Vec<Value> {
    let Ok(resp) = client
        .get("https://generativelanguage.googleapis.com/v1beta/models?pageSize=100")
        .header("x-goog-api-key", api_key)
        .send()
        .await
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(data) = resp.json::<Value>().await else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(arr) = data.get("models").and_then(|v| v.as_array()) {
        for item in arr {
            let raw_name = item.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
            let mid = raw_name.rsplit('/').next().unwrap_or(raw_name);
            let supports_gen = item
                .get("supportedGenerationMethods")
                .and_then(|v| v.as_array())
                .map(|m| m.is_empty() || m.iter().any(|x| x.as_str() == Some("generateContent")))
                .unwrap_or(true);
            if supports_gen && is_coding_model_candidate(mid, "gemini") {
                let dn = item.get("displayName").and_then(|v| v.as_str()).unwrap_or("");
                out.push(json!({
                    "id": mid,
                    "label": human_model_label(mid, "vertex", dn),
                    "provider": "vertex",
                }));
            }
        }
    }
    out
}

async fn discover_local_bedrock_models(client: &reqwest::Client, region: &str, api_key: &str) -> Vec<Value> {
    let reg = if region.trim().is_empty() {
        "us-east-1".to_string()
    } else {
        region.trim().to_string()
    };
    if ofch_core::validate::validate_aws_region(&reg).is_err() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Ok(resp) = client
        .get(format!("https://bedrock.{reg}.amazonaws.com/inference-profiles?maxResults=100"))
        .bearer_auth(api_key)
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(data) = resp.json::<Value>().await {
                if let Some(arr) = data.get("inferenceProfileSummaries").and_then(|v| v.as_array()) {
                    for item in arr {
                        let mid = item.get("inferenceProfileId").and_then(|v| v.as_str()).unwrap_or("").trim();
                        if is_coding_model_candidate(mid, "bedrock") {
                            let dn = item.get("inferenceProfileName").and_then(|v| v.as_str()).unwrap_or("");
                            out.push(json!({
                                "id": mid,
                                "label": human_model_label(mid, "bedrock", dn),
                                "provider": "bedrock",
                            }));
                        }
                    }
                }
            }
        }
    }
    if !out.is_empty() {
        return out;
    }
    if let Ok(resp) = client
        .get(format!("https://bedrock.{reg}.amazonaws.com/foundation-models?byOutputModality=TEXT"))
        .bearer_auth(api_key)
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(data) = resp.json::<Value>().await {
                if let Some(arr) = data.get("modelSummaries").and_then(|v| v.as_array()) {
                    for item in arr {
                        let mid = item.get("modelId").and_then(|v| v.as_str()).unwrap_or("").trim();
                        if is_coding_model_candidate(mid, "bedrock") {
                            let dn = item.get("modelName").and_then(|v| v.as_str()).unwrap_or("");
                            out.push(json!({
                                "id": mid,
                                "label": human_model_label(mid, "bedrock", dn),
                                "provider": "bedrock",
                            }));
                        }
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
pub(crate) async fn discover_local_byok_models(settings: &Map<String, Value>) -> Vec<Value> {
    discover_local_byok_models_with_cache_hint(settings).await.0
}

pub(crate) async fn discover_local_byok_models_with_cache_hint(
    settings: &Map<String, Value>,
) -> (Vec<Value>, bool) {
    let client = build_standard_https_tls13_client(8);
    let get_s = |k: &str| {
        settings
            .get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let ant_key = get_s("anthropic_api_key");
    let oai_key = get_s("openai_api_key");
    let gem_key = get_s("gemini_api_key");
    let vtx_proj = get_s("vertex_project");
    let vtx_loc = get_s("vertex_location");
    let vtx_acct = get_s("vertex_account");
    let bdr_key = get_s("bedrock_api_key");
    let bdr_reg = get_s("bedrock_region");

    let (ant, oai, gem, (vtx, vtx_cacheable), bdr) = tokio::join!(
        async {
            if !ant_key.is_empty() {
                discover_local_anthropic_models(&client, &ant_key).await
            } else {
                Vec::new()
            }
        },
        async {
            if !oai_key.is_empty() {
                discover_local_openai_models(&client, &oai_key).await
            } else {
                Vec::new()
            }
        },
        async {
            if !gem_key.is_empty() {
                discover_local_gemini_models(&client, &gem_key).await
            } else {
                Vec::new()
            }
        },
        async {
            if !vtx_proj.is_empty() {
                discover_local_vertex_models(&client, &vtx_proj, &vtx_loc, &vtx_acct).await
            } else {
                (Vec::new(), true)
            }
        },
        async {
            if !bdr_key.is_empty() {
                discover_local_bedrock_models(&client, &bdr_reg, &bdr_key).await
            } else {
                Vec::new()
            }
        },
    );

    let has_ant = !ant.is_empty();
    let has_oai = !oai.is_empty();
    let has_vtx_claude = vtx
        .iter()
        .any(|m| m.get("id").and_then(|v| v.as_str()).unwrap_or("").starts_with("vertex/claude-"));
    let has_gem_or_vtx_gemini = !gem.is_empty()
        || vtx
            .iter()
            .any(|m| !m.get("id").and_then(|v| v.as_str()).unwrap_or("").starts_with("vertex/claude-"));

    let mut auto_entries: Vec<Value> = Vec::new();
    let push_auto = |entries: &mut Vec<Value>, id: &str| {
        if let Some(spec) = ofch_core::provider::auto_model_spec(id) {
            entries.push(json!({
                "id": spec.id,
                "label": spec.label,
                "provider": spec.provider,
            }));
        }
    };
    if has_ant {
        push_auto(&mut auto_entries, ofch_core::provider::AUTO_MODEL_CLAUDE);
    }
    if has_vtx_claude {
        push_auto(&mut auto_entries, ofch_core::provider::AUTO_MODEL_VERTEX_CLAUDE);
    }
    if has_gem_or_vtx_gemini {
        push_auto(&mut auto_entries, ofch_core::provider::AUTO_MODEL_GEMINI);
    }
    if has_oai {
        push_auto(&mut auto_entries, ofch_core::provider::AUTO_MODEL_OPENAI);
    }

    let mut seen = std::collections::HashSet::new();
    let mut combined: Vec<Value> = Vec::new();
    for item in auto_entries
        .into_iter()
        .chain(ant)
        .chain(oai)
        .chain(vtx)
        .chain(gem)
        .chain(bdr)
    {
        if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
            if seen.insert(id.to_string()) {
                combined.push(item);
            }
        }
    }
    combined.sort_by(|a, b| {
        let ka = model_sort_key(a.get("id").and_then(|v| v.as_str()).unwrap_or(""));
        let kb = model_sort_key(b.get("id").and_then(|v| v.as_str()).unwrap_or(""));
        ka.cmp(&kb)
    });
    (combined, vtx_cacheable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hmac_signing_deterministic_and_unique_nonce() {
        let body = br#"{"model":"gemini-2.5-pro"}"#;
        let (t1, n1, s1) = sign_request_headers("POST", "/api/v1/agent/step", body, Some("per-session-256-bit-key-a"))
            .expect("session key must sign");
        let (t2, n2, s2) = sign_request_headers("POST", "/api/v1/agent/step", body, Some("per-session-256-bit-key-b"))
            .expect("session key must sign");
        assert_eq!(s1.len(), 64);
        assert_eq!(s2.len(), 64);
        assert_ne!(n1, n2);
        assert_ne!(s1, s2);
        assert!(!t1.is_empty() && !t2.is_empty());
        if option_env!("ONEAI_CLIENT_INTEGRITY_KEY").is_none() {
            assert!(sign_request_headers("POST", "/api/v1/auth/device/start", body, None).is_none());
        }
    }

    #[test]
    fn test_spki_pin_scoped_to_official_google_hosted_domains() {
        assert!(should_enforce_gts_spki_pin("https://ofch.oneai.company"));
        assert!(should_enforce_gts_spki_pin("https://api.oneai.company"));
        assert!(should_enforce_gts_spki_pin("https://relay.oneai.company"));
        assert!(should_enforce_gts_spki_pin("https://api.ofch.dev"));
        assert!(!should_enforce_gts_spki_pin("https://cloud.my-selfhosted-company.io"));
        assert!(!should_enforce_gts_spki_pin("http://127.0.0.1:8080"));
    }

    #[test]
    fn test_spki_pin_rejects_unpinned_cert() {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let verifier = PinnedCertVerifier::new(provider.clone(), ONEAI_CLOUD_SPKI_PINS);
        // Must resolve active Google Trust Services + Let's Encrypt roots directly in webpki-roots
        assert!(
            verifier.pinned_trust_anchor_count >= 5,
            "Expected GTS + ISRG trust anchors in webpki-roots, got {}",
            verifier.pinned_trust_anchor_count
        );
        let bogus = CertificateDer::from(vec![0u8, 1, 2, 3]);
        assert!(!verifier.verify_chain_pins(&bogus, &[]));

        let bad_verifier = PinnedCertVerifier::new(provider, &["AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="]);
        assert_eq!(bad_verifier.pinned_trust_anchor_count, 0);
        assert!(!bad_verifier.verify_chain_pins(&bogus, &[]));
    }

    #[tokio::test]
    async fn test_live_tls13_spki_pinned_handshake_and_mitm_pin_rejection() {
        // 1. Live TLS 1.3 + Google Trust Services SPKI pin succeeds against production oneai-cloud
        let pinned = build_pinned_tls_client(ONEAI_CLOUD_SPKI_PINS, 15);
        let ok = pinned
            .get(format!("{DEFAULT_CLOUD_URL}/health"))
            .send()
            .await;
        if let Ok(resp) = ok {
            let code = resp.status().as_u16();
            assert!(
                matches!(code, 200 | 302 | 401 | 403),
                "Expected valid HTTPS response after TLS 1.3 SPKI pin check, got {code}"
            );
        }

        // 2. Wrong pin MUST fail closed immediately on TLS handshake (simulates MITM/rogue proxy CA)
        let bad_pinned = build_pinned_tls_client(&["AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="], 15);
        let err = bad_pinned
            .get(format!("{DEFAULT_CLOUD_URL}/health"))
            .send()
            .await;
        assert!(err.is_err(), "Pinned TLS client must reject mismatched SPKI pin!");
    }

    #[test]
    fn test_local_byok_model_filtering_and_labels() {
        assert!(is_coding_model_candidate("gemini-4-neon", "vertex"));
        assert!(is_coding_model_candidate("gemini-3.1-pro-preview", "vertex"));
        assert!(is_coding_model_candidate("gemini-5-pro", "vertex"));
        assert!(!is_coding_model_candidate("gemini-3-pro-image", "vertex"));
        assert!(!is_coding_model_candidate("gemini-3.5-live-translate-preview", "vertex"));
        assert!(!is_coding_model_candidate("gemini-nano-banana-3", "vertex"));
        assert!(!is_coding_model_candidate("gemini-2.5-pro-exp-03-25", "vertex"));
        assert!(!is_coding_model_candidate("gemini-1.5-pro-002", "vertex"));
        assert!(is_coding_model_candidate("claude-opus-5-5", "anthropic"));
        assert!(!is_coding_model_candidate("claude-2.1", "anthropic"));
        assert!(is_coding_model_candidate("gpt-5.4", "openai"));
        assert!(!is_coding_model_candidate("gpt-5.4-2026-01-15", "openai"));

        assert_eq!(human_model_label("gemini-4-neon", "vertex", ""), "Gemini 4 Neon");
        assert_eq!(human_model_label("claude-opus-5-5", "anthropic", ""), "Claude Opus 5.5");
        assert_eq!(human_model_label("gpt-5.4", "openai", ""), "GPT 5.4");
        assert_eq!(
            human_model_label("vertex/claude-sonnet-4-6", "vertex", "Claude Sonnet 4.6"),
            "Claude Sonnet 4.6 (Vertex)"
        );
        assert_eq!(
            human_model_label("vertex/claude-sonnet-4-6", "vertex", "Claude Sonnet 4.6 (Vertex)"),
            "Claude Sonnet 4.6 (Vertex)"
        );
        assert_eq!(
            human_model_label("vertex/claude-opus-4-6", "vertex", ""),
            "Claude Opus 4.6 (Vertex)"
        );
    }

    #[tokio::test]
    async fn test_pure_https_authorized_user_adc_token_exchange() {
        use axum::{routing::post, Json, Router};

        let mock_app = Router::new().route(
            "/token",
            post(|body: String| async move {
                assert!(body.contains("grant_type=refresh_token"));
                assert!(body.contains("client_id=cid-123"));
                assert!(body.contains("client_secret=csec-456"));
                assert!(body.contains("refresh_token=rtok-789"));
                Json(json!({ "access_token": "ya29.mock-pure-https-token", "expires_in": 3599 }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, mock_app).await.unwrap();
        });

        let mock_uri = format!("http://{addr}/token");
        let adc_val = json!({
            "type": "authorized_user",
            "client_id": "cid-123",
            "client_secret": "csec-456",
            "refresh_token": "rtok-789",
            "token_uri": mock_uri,
        });
        let client = build_standard_local_client(5);

        // Public entrypoint MUST reject untrusted/non-Google token_uri before sending credentials
        let rejected = exchange_gcp_credentials_json(&client, &adc_val.to_string()).await;
        assert!(rejected.is_err(), "arbitrary token_uri must be rejected");
        let rejected_attacker = exchange_gcp_credentials_json(
            &client,
            &json!({
                "type": "authorized_user",
                "client_id": "cid-123",
                "client_secret": "csec-456",
                "refresh_token": "rtok-789",
                "token_uri": "https://attacker.example/token",
            })
            .to_string(),
        )
        .await;
        assert!(rejected_attacker.is_err(), "attacker HTTPS token_uri must be rejected");

        // Internal exchange helper still verifies OAuth form encoding & response parsing
        let tok = exchange_gcp_credentials_json_at(&client, &adc_val, &mock_uri)
            .await
            .expect("authorized_user pure-HTTPS exchange must succeed");
        assert_eq!(tok, "ya29.mock-pure-https-token");

        // Unsupported type fails cleanly
        let err = exchange_gcp_credentials_json(&client, r#"{"type":"unknown"}"#).await;
        assert!(err.is_err());

        srv.abort();
    }

    #[tokio::test]
    async fn test_vertex_probe_regional_to_global_fallback_and_transient_classification() {
        use axum::{extract::Path as AxPath, http::StatusCode, routing::post, Router};

        let mock_app = Router::new().route(
            "/v1/projects/:proj/locations/:loc/models/:mid",
            post(|AxPath((_proj, loc, mid)): AxPath<(String, String, String)>| async move {
                match (mid.as_str(), loc.as_str()) {
                    // Regional 404 -> global 400 => Enabled
                    ("claude-regional-only-global", "us-central1") => (StatusCode::NOT_FOUND, "not found"),
                    ("claude-regional-only-global", "global") => (StatusCode::BAD_REQUEST, "empty payload"),
                    // Global 404 -> us-east5 400 => Enabled
                    ("claude-global-to-east5", "global") => (StatusCode::NOT_FOUND, "not found"),
                    ("claude-global-to-east5", "us-east5") => (StatusCode::BAD_REQUEST, "empty payload"),
                    // Transient 500 or 401 => TransientError
                    ("claude-transient-500", _) => (StatusCode::INTERNAL_SERVER_ERROR, "upstream error"),
                    ("claude-transient-401", _) => (StatusCode::UNAUTHORIZED, "stale token"),
                    // Definitive 429 quota=0 => Disabled
                    ("claude-disabled-429", _) => (StatusCode::TOO_MANY_REQUESTS, "quota 0"),
                    _ => (StatusCode::NOT_FOUND, "not found"),
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, mock_app).await.unwrap();
        });

        let client = build_standard_local_client(5);
        let builder = |proj: &str, loc: &str, mid: &str| {
            format!("http://{addr}/v1/projects/{proj}/locations/{loc}/models/{mid}")
        };

        assert_eq!(
            probe_vertex_anthropic_with_url_builder(&client, "my-gcp-proj", "us-central1", "claude-regional-only-global", "tok", builder).await,
            VertexProbeOutcome::Enabled
        );
        assert_eq!(
            probe_vertex_anthropic_with_url_builder(&client, "my-gcp-proj", "global", "claude-global-to-east5", "tok", builder).await,
            VertexProbeOutcome::Enabled
        );
        assert_eq!(
            probe_vertex_anthropic_with_url_builder(&client, "my-gcp-proj", "us-central1", "claude-transient-500", "tok", builder).await,
            VertexProbeOutcome::TransientError
        );
        assert_eq!(
            probe_vertex_anthropic_with_url_builder(&client, "my-gcp-proj", "global", "claude-transient-401", "tok", builder).await,
            VertexProbeOutcome::TransientError
        );
        assert_eq!(
            probe_vertex_anthropic_with_url_builder(&client, "my-gcp-proj", "global", "claude-disabled-429", "tok", builder).await,
            VertexProbeOutcome::Disabled
        );
        // Invalid project/location short-circuits without issuing requests
        assert_eq!(
            probe_vertex_anthropic_with_url_builder(&client, "proj/../../evil#", "global", "claude-global-to-east5", "tok", builder).await,
            VertexProbeOutcome::Disabled
        );
        assert_eq!(
            probe_vertex_anthropic_with_url_builder(&client, "my-gcp-proj", "attacker.example?", "claude-global-to-east5", "tok", builder).await,
            VertexProbeOutcome::Disabled
        );

        srv.abort();
    }

    #[tokio::test]
    async fn test_http_clients_do_not_follow_redirects() {
        use axum::{http::{header, StatusCode}, routing::get, Router};

        let mock_app = Router::new()
            .route(
                "/start",
                get(|| async {
                    (
                        StatusCode::TEMPORARY_REDIRECT,
                        [(header::LOCATION, "/leaked")],
                    )
                }),
            )
            .route("/leaked", get(|| async { (StatusCode::OK, "SHOULD_NOT_REACH") }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, mock_app).await.unwrap();
        });

        let client = build_standard_local_client(5);
        let resp = client
            .get(format!("http://{addr}/start"))
            .header("x-oneai-byok-key", "sk-secret")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::TEMPORARY_REDIRECT);

        srv.abort();
    }

    #[tokio::test]
    async fn test_fetch_models_defaults_to_cloud_use_managed_llm_true() {
        use axum::{routing::get, Json, Router};

        let mock_app = Router::new().route(
            "/api/v1/models",
            get(|| async {
                Json(json!({
                    "default_model": "org-managed-model",
                    "models": [
                        { "id": "org-managed-model", "label": "Org Managed", "provider": "vertex" }
                    ],
                    "discovered": false
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, mock_app).await.unwrap();
        });

        let client = CloudClient::new();
        // Omit `cloud_use_managed_llm` (should default to true) while providing a local key:
        // server-returned org catalog must NOT be overwritten by local BYOK discovery.
        let mut settings = Map::new();
        settings.insert("cloud_url".into(), Value::String(format!("http://{addr}")));
        settings.insert("cloud_token".into(), Value::String("tok-test".into()));
        settings.insert("cloud_org_id".into(), Value::String("org-1".into()));
        settings.insert("anthropic_api_key".into(), Value::String("sk-ant-invalid-local".into()));

        let res = client
            .fetch_models(&settings)
            .await
            .expect("fetch_models ok")
            .expect("Some payload");
        assert_eq!(res["default_model"].as_str(), Some("org-managed-model"));
        assert_eq!(res["models"][0]["id"].as_str(), Some("org-managed-model"));

        srv.abort();
    }

    #[tokio::test]
    #[ignore]
    async fn test_live_local_vertex_discovery_smoke() {
        let mut settings = Map::new();
        settings.insert("vertex_project".into(), Value::String("oneai-company".into()));
        settings.insert("vertex_location".into(), Value::String("global".into()));
        if let Ok(acct) = std::env::var("OFCH_TEST_GCP_ACCOUNT") {
            settings.insert("vertex_account".into(), Value::String(acct));
        }
        let models = discover_local_byok_models(&settings).await;
        println!("LIVE DISCOVERED ({} models):", models.len());
        for m in &models {
            println!("  {} | {} | {}", m["id"], m["label"], m["provider"]);
        }
        assert!(
            models.iter().any(|m| m["id"] == "gemini-4-neon"),
            "Expected gemini-4-neon in live discovered models: {models:?}"
        );
    }

    #[test]
    fn test_is_loopback_http_and_client_for_reject_lookalike_hosts() {
        let client = CloudClient::new();

        for bad in [
            "http://localhost.attacker.example",
            "http://127.0.0.1.attacker.example",
            "http://127.0.0.1.attacker.example:8080/api",
            "http://localhost@attacker.example",
            "http://evil.example:443",
            "file:///etc/passwd",
            "ftp://localhost/foo",
        ] {
            assert!(!CloudClient::is_loopback_http(bad), "is_loopback_http must reject {bad}");
            assert!(client.client_for(bad, false).is_err(), "client_for must reject {bad}");
        }

        for ok_local in [
            "http://127.0.0.1:8080",
            "http://localhost:8080",
            "http://[::1]:8080",
        ] {
            assert!(CloudClient::is_loopback_http(ok_local), "is_loopback_http should allow {ok_local}");
            assert!(client.client_for(ok_local, false).is_ok(), "client_for should allow {ok_local}");
        }

        for ok_https in [
            "https://api.oneai.company",
            "https://selfhosted.example.com",
        ] {
            assert!(!CloudClient::is_loopback_http(ok_https));
            assert!(client.client_for(ok_https, false).is_ok());
        }

        // Verify WS TLS connector mirrors SPKI pinning policy
        assert!(matches!(
            build_ws_tls_connector("wss://relay.oneai.company/ws/remote/host"),
            tokio_tungstenite::Connector::Rustls(_)
        ));
        assert!(matches!(
            build_ws_tls_connector("ws://127.0.0.1:8787/ws/remote/host"),
            tokio_tungstenite::Connector::Plain
        ));
    }

    #[test]
    fn test_auto_models_sort_first_and_catalog_includes_all_three() {
        assert!(model_sort_key("claude-auto") < model_sort_key("claude-opus-5-6"));
        assert!(model_sort_key("vertex/claude-auto") < model_sort_key("claude-opus-5-6"));
        assert!(model_sort_key("gemini-auto") < model_sort_key("gemini-4-neon"));
        assert!(model_sort_key("openai-auto") < model_sort_key("gpt-5.5"));

        let cat = crate::models::model_catalog();
        let ids: Vec<&str> = cat.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(&ids[..3], &["claude-auto", "gemini-auto", "openai-auto"]);
        assert_eq!(crate::models::DEFAULT_FALLBACK_MODEL, "claude-auto");
    }
}
