//! Per-session 256-bit HMAC-SHA256 request signing shared by OFCH CLI and Desktop.

use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

type HmacSha256 = Hmac<Sha256>;

pub fn sign_request(method: &str, req_path: &str, body: &[u8], signing_key: &str) -> (String, String, String) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string();
    let mut rnd = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut rnd);
    let nonce = hex::encode(rnd);
    let body_sha = hex::encode(Sha256::digest(body));
    let canonical = format!("{}|{}|{}|{}|{}", method.to_uppercase(), req_path, ts, nonce, body_sha);
    let mut mac = HmacSha256::new_from_slice(signing_key.as_bytes()).expect("HMAC key");
    mac.update(canonical.as_bytes());
    let sig = hex::encode(mac.finalize().into_bytes());
    (ts, nonce, sig)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sign_request_lengths() {
        let (ts, nonce, sig) = sign_request("POST", "/api/v1/agent/step", b"{}", "secret");
        assert!(!ts.is_empty());
        assert_eq!(nonce.len(), 32);
        assert_eq!(sig.len(), 64);
    }
}
