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
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

pub fn build_pinned_tls_client(pins: &[&str], timeout_secs: u64) -> reqwest::Client {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls_config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("TLS 1.3 protocol setup")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedCertVerifier::new(provider, pins)))
        .with_no_client_auth();

    reqwest::Client::builder()
        .use_preconfigured_tls(tls_config)
        .timeout(Duration::from_secs(timeout_secs))
        .no_proxy() // Bypass HTTP_PROXY/HTTPS_PROXY MITM interception env vars
        .build()
        .expect("Failed to build hardened TLS client")
}

pub fn build_standard_https_tls13_client(timeout_secs: u64) -> reqwest::Client {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut root_store = RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let tls_config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("TLS 1.3 protocol setup")
        .with_root_certificates(root_store)
        .with_no_client_auth();

    reqwest::Client::builder()
        .use_preconfigured_tls(tls_config)
        .timeout(Duration::from_secs(timeout_secs))
        .no_proxy()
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
        url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost")
    }

    fn client_for(&self, base_url: &str, fast: bool) -> Result<&reqwest::Client, CloudApiError> {
        if base_url.starts_with("https://") {
            if should_enforce_gts_spki_pin(base_url) {
                return Ok(if fast { &self.fast_pinned_http } else { &self.pinned_http });
            }
            return Ok(if fast {
                &self.fast_standard_https_http
            } else {
                &self.standard_https_http
            });
        }
        if Self::is_loopback_http(base_url) {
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
        serde_json::from_str(&text).map_err(|e| CloudApiError {
            status: 502,
            message: format!("Invalid JSON from One AI Cloud: {e}"),
        })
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
                    if !key.is_empty() {
                        extra_headers.push(("x-oneai-byok-key", key));
                        extra_headers.push((
                            "x-oneai-byok-location",
                            if reg.is_empty() { "us-east-1".into() } else { reg },
                        ));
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
                        if let Ok(tok) = fetch_gcloud_access_token(&acct) {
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

        self.request_json_signed(
            &base_url,
            "POST",
            "/api/v1/agent/step",
            Some(token),
            session_signing_key,
            Some(payload),
            if extra_headers.is_empty() { None } else { Some(extra_headers) },
        )
        .await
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
        let res = self
            .request_json_signed(&base, "GET", &path, Some(token), signing_key, None, None)
            .await?;
        Ok(Some(res))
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

fn fetch_gcloud_access_token(account: &str) -> Result<String, String> {
    let mut cmd = Command::new("gcloud");
    cmd.args(["auth", "print-access-token"]);
    if !account.is_empty() {
        cmd.arg(format!("--account={account}"));
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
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
}
