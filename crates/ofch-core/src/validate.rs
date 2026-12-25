//! Shared security validators, SSRF IP classifiers, and atomic private file I/O
//! used across `ofch-core`, `ofch` CLI, and `ofch` Desktop.

use regex_lite::Regex;
use reqwest::Url;
use std::fs;
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;
use std::sync::OnceLock;

/// Official Google OAuth 2.0 token endpoints accepted for GCP ADC / Service Account exchanges.
pub const ALLOWED_GOOGLE_TOKEN_URIS: &[&str] = &[
    "https://oauth2.googleapis.com/token",
    "https://accounts.google.com/o/oauth2/token",
];

/// Validate a Google Cloud project ID before URL or path interpolation.
///
/// Accepts:
/// - Standard GCP project IDs: 6–30 chars `^[a-z][a-z0-9-]{4,28}[a-z0-9]$`
/// - Legacy domain-scoped project IDs (`example.com:proj`): valid lowercase DNS domain
///   followed by `:` and `[a-z][a-z0-9-]{0,28}[a-z0-9]` (total length ≤ 128).
///
/// Rejects whitespace, `/`, `?`, `#`, `@`, `\`, `..`, uppercase, and control characters.
pub fn validate_gcp_project_id(project: &str) -> Result<&str, String> {
    static STANDARD_RE: OnceLock<Regex> = OnceLock::new();
    static DOMAIN_RE: OnceLock<Regex> = OnceLock::new();
    static SUFFIX_RE: OnceLock<Regex> = OnceLock::new();

    if project.is_empty() || project.len() > 128 {
        return Err("Invalid GCP project ID: must be 6–30 chars (or domain-scoped `domain:id`).".to_string());
    }
    if project.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '?' | '#' | '@' | '\\'))
        || project.contains("..")
    {
        return Err(format!("Invalid GCP project ID `{project}`: contains forbidden characters."));
    }

    if let Some((domain, id)) = project.split_once(':') {
        let domain_re = DOMAIN_RE.get_or_init(|| {
            Regex::new(r"^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?)+$").unwrap()
        });
        let suffix_re = SUFFIX_RE.get_or_init(|| {
            Regex::new(r"^[a-z][a-z0-9-]{0,28}[a-z0-9]$").unwrap()
        });
        if domain_re.is_match(domain) && suffix_re.is_match(id) {
            return Ok(project);
        }
        return Err(format!("Invalid domain-scoped GCP project ID `{project}`."));
    }

    let std_re = STANDARD_RE.get_or_init(|| Regex::new(r"^[a-z][a-z0-9-]{4,28}[a-z0-9]$").unwrap());
    if std_re.is_match(project) {
        Ok(project)
    } else {
        Err(format!(
            "Invalid GCP project ID `{project}`: expected 6–30 lowercase letters, digits, or hyphens."
        ))
    }
}

/// Validate a Vertex AI location before interpolating it into `https://{location}-aiplatform.googleapis.com`.
///
/// Accepts `"global"` or regional locations matching `^[a-z]+-[a-z]+[0-9]+$` (e.g. `us-central1`, `europe-west4`).
pub fn validate_vertex_location(location: &str) -> Result<&str, String> {
    static LOC_RE: OnceLock<Regex> = OnceLock::new();

    if location == "global" {
        return Ok(location);
    }
    let re = LOC_RE.get_or_init(|| Regex::new(r"^[a-z]+-[a-z]+[0-9]+$").unwrap());
    if location.len() <= 32 && re.is_match(location) {
        Ok(location)
    } else {
        Err(format!(
            "Invalid Vertex AI location `{location}`: expected `global` or a region like `us-central1`."
        ))
    }
}

/// Validate an AWS region before interpolating it into `https://bedrock.{region}.amazonaws.com`.
///
/// Accepts standard and partition AWS regions matching `^[a-z]{2}(-[a-z]+)+-[0-9]+$`
/// (e.g. `us-east-1`, `eu-central-1`, `us-gov-west-1`).
pub fn validate_aws_region(region: &str) -> Result<&str, String> {
    static REGION_RE: OnceLock<Regex> = OnceLock::new();

    let re = REGION_RE.get_or_init(|| Regex::new(r"^[a-z]{2}(?:-[a-z]+)+-[0-9]+$").unwrap());
    if region.len() <= 32 && re.is_match(region) {
        Ok(region)
    } else {
        Err(format!(
            "Invalid AWS region `{region}`: expected format like `us-east-1`."
        ))
    }
}

/// Validate a Google OAuth 2.0 `token_uri` from ADC or Service Account JSON.
///
/// Strictly permits ONLY official Google token endpoints so untrusted credential JSON
/// can never redirect OAuth secrets or signed JWT assertions to an attacker host.
pub fn validate_google_token_uri(uri: &str) -> Result<&str, String> {
    if ALLOWED_GOOGLE_TOKEN_URIS.contains(&uri) {
        Ok(uri)
    } else {
        Err(format!(
            "Untrusted Google token_uri `{uri}`: only official Google OAuth token endpoints are allowed."
        ))
    }
}

/// Validate a CLI/Desktop session identifier before using it in filenames or paths.
///
/// Strictly accepts 1–64 ASCII alphanumeric, underscore, or hyphen characters
/// (`^[A-Za-z0-9_-]{1,64}$`), blocking path traversal (`..`, `/`, `\`), null bytes,
/// leading dots, and whitespace.
pub fn validate_session_id(id: &str) -> Result<&str, String> {
    if (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        Ok(id)
    } else {
        Err(format!(
            "Invalid session ID `{id}`: expected 1–64 ASCII letters, digits, `_`, or `-`."
        ))
    }
}

/// Validate an external HTTP(S) URL suitable for opening in a browser or calling a remote endpoint.
///
/// - Permits `https://` URLs.
/// - Permits `http://` ONLY when `allow_loopback_http` is `true` AND the host is strictly
///   `localhost`, `127.0.0.1`, or `[::1]`.
/// - Rejects `file://`, `javascript:`, `data:`, non-HTTP schemes, control chars, whitespace,
///   backslashes (`\`), userinfo (`user@host`), and shell-dangerous metacharacters (`"`, `'`,
///   `` ` ``, `<`, `>`, `|`, `^`, `;`, `&&`).
pub fn validate_external_http_url(url: &str, allow_loopback_http: bool) -> Result<&str, String> {
    if url.is_empty() {
        return Err("URL must not be empty.".to_string());
    }
    if url.chars().any(|c| {
        c.is_control()
            || c.is_whitespace()
            || matches!(c, '\\' | '"' | '\'' | '`' | '<' | '>' | '|' | '^' | ';')
    }) {
        return Err("URL contains forbidden whitespace, control, or shell characters.".to_string());
    }
    if url.contains("&&") {
        return Err("URL contains forbidden `&&` sequence.".to_string());
    }

    let parsed = Url::parse(url).map_err(|_| "Invalid URL format.".to_string())?;
    let scheme = parsed.scheme();
    let host = parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "URL is missing a host.".to_string())?;

    // Reject userinfo (`user:pass@host` or bare `@host`) using both parsed fields and raw authority.
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("URL must not contain userinfo credentials.".to_string());
    }
    if let Some(after_scheme) = url.split_once("://").map(|(_, rest)| rest) {
        let authority = after_scheme
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("");
        if authority.contains('@') {
            return Err("URL authority must not contain `@`.".to_string());
        }
    }

    // Host must contain only valid DNS / IPv4 / bracketed-IPv6 characters (never `&` or shell syntax).
    if !host
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
    {
        return Err("URL host contains invalid characters.".to_string());
    }

    let is_strict_loopback = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    match scheme {
        "https" => Ok(url),
        "http" if allow_loopback_http && is_strict_loopback => Ok(url),
        "http" => Err("Only https:// URLs are allowed (non-loopback http:// is blocked).".to_string()),
        other => Err(format!("Unsupported URL scheme `{other}`: only https:// is allowed.")),
    }
}

/// Normalize IPv4-mapped (`::ffff:a.b.c.d`) and deprecated IPv4-compatible (`::a.b.c.d`)
/// IPv6 addresses to their underlying IPv4 address when applicable.
pub fn unwrap_mapped_ipv4(ip: IpAddr) -> Option<Ipv4Addr> {
    match ip {
        IpAddr::V4(v4) => Some(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return Some(mapped);
            }
            let segs = v6.segments();
            // Deprecated IPv4-compatible `::a.b.c.d` (excluding `::` and `::1`)
            if segs[0..6] == [0, 0, 0, 0, 0, 0] && !(segs[6] == 0 && segs[7] <= 1) {
                return Some(Ipv4Addr::new(
                    (segs[6] >> 8) as u8,
                    (segs[6] & 0xff) as u8,
                    (segs[7] >> 8) as u8,
                    (segs[7] & 0xff) as u8,
                ));
            }
            // NAT64 well-known prefix `64:ff9b::/96`
            if segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2..6] == [0, 0, 0, 0] {
                return Some(Ipv4Addr::new(
                    (segs[6] >> 8) as u8,
                    (segs[6] & 0xff) as u8,
                    (segs[7] >> 8) as u8,
                    (segs[7] & 0xff) as u8,
                ));
            }
            None
        }
    }
}

/// Returns `true` if `ip` is a loopback address (including IPv4-mapped IPv6 `::ffff:127.x.x.x`).
pub fn is_loopback_ip(ip: IpAddr) -> bool {
    if ip.is_loopback() {
        return true;
    }
    unwrap_mapped_ipv4(ip).is_some_and(|v4| v4.is_loopback())
}

fn is_non_public_v4(v4: Ipv4Addr) -> bool {
    let [a, b, c, _] = v4.octets();
    v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_unspecified()
        || v4.is_multicast()
        // 0.0.0.0/8 ("this network")
        || a == 0
        // 100.64.0.0/10 (Carrier-Grade NAT / RFC 6598 / Tailscale / Alibaba metadata)
        || (a == 100 && (64..=127).contains(&b))
        // 192.0.0.0/24 (IETF protocol assignments)
        || (a == 192 && b == 0 && c == 0)
        // 198.18.0.0/15 (benchmarking)
        || (a == 198 && (b == 18 || b == 19))
        // 240.0.0.0/4 (reserved / future use)
        || a >= 240
}

fn is_non_public_v6(v6: Ipv6Addr) -> bool {
    let segs = v6.segments();
    if let Some(v4) = unwrap_mapped_ipv4(IpAddr::V6(v6)) {
        return is_non_public_v4(v4);
    }
    v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_multicast()
        // Unique Local Addresses fc00::/7 (includes AWS IPv6 IMDS fd00:ec2::254)
        || (segs[0] & 0xfe00) == 0xfc00
        // Link-local unicast fe80::/10
        || (segs[0] & 0xffc0) == 0xfe80
        // Deprecated site-local fec0::/10
        || (segs[0] & 0xffc0) == 0xfec0
        // Documentation 2001:db8::/32
        || (segs[0] == 0x2001 && segs[1] == 0x0db8)
        // Local-use NAT64 64:ff9b:1::/48
        || (segs[0] == 0x0064 && segs[1] == 0xff9b && segs[2] == 0x0001)
        // Discard-only 100::/64
        || (segs[0] == 0x0100 && segs[1] == 0 && segs[2] == 0 && segs[3] == 0)
}

/// Returns `true` if `ip` is loopback, RFC 1918 private, link-local / cloud metadata,
/// ULA, CGNAT, unspecified, multicast, documentation, reserved, or an IPv4-mapped IPv6
/// representation of any non-public IPv4 address.
pub fn is_non_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_non_public_v4(v4),
        IpAddr::V6(v6) => is_non_public_v6(v6),
    }
}

/// Returns `true` if a hostname is a known loopback, local-domain, or cloud metadata host.
pub fn is_metadata_or_internal_hostname(host: &str) -> bool {
    let normalized = host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if normalized.is_empty() {
        return true;
    }
    if let Ok(ip) = normalized.parse::<IpAddr>() {
        return is_non_public_ip(ip);
    }
    matches!(
        normalized.as_str(),
        "localhost"
            | "localhost.localdomain"
            | "ip6-localhost"
            | "ip6-loopback"
            | "metadata"
            | "metadata.google.internal"
            | "metadata.goog"
            | "instance-data"
    ) || normalized.ends_with(".localhost")
        || normalized.ends_with(".local")
        || normalized.ends_with(".internal")
}

/// Atomically write a private file with `0600` permissions on Unix, rejecting symlinks.
///
/// Guarantees:
/// - Rejects writing if `path` already exists as a symlink (including dangling symlinks).
/// - Creates any missing parent directories (`0700` on Unix for newly created dirs only).
/// - Creates a unique sibling temp file via `OpenOptions::create_new(true)` (`O_CREAT | O_EXCL`)
///   with mode `0o600` on Unix (eliminating pre-chmod exposure windows and temp symlink attacks).
/// - Calls `write_all` + `sync_all` before atomically renaming into `path`.
/// - Cleans up the temp file on any failure.
pub fn write_private_file_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("refusing to write private file through symlink: {}", path.display()),
            ));
        }
        if meta.file_type().is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("refusing to overwrite directory: {}", path.display()),
            ));
        }
    }

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    if !parent.exists() {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(parent)?;
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("private");

    let mut tmp_path = None;
    let mut file = None;
    for _ in 0..8 {
        let candidate = parent.join(format!(
            ".{file_name}.tmp-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let mut open = fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.mode(0o600);
        }
        match open.open(&candidate) {
            Ok(f) => {
                tmp_path = Some(candidate);
                file = Some(f);
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }

    let (tmp_path, mut f) = match (tmp_path, file) {
        (Some(p), Some(f)) => (p, f),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "could not allocate unique temp file",
            ))
        }
    };

    let write_res = (|| -> io::Result<()> {
        f.write_all(bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        f.sync_all()?;
        Ok(())
    })();
    drop(f);

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }

    // Re-check leaf symlink right before rename to close any race where a symlink was swapped in.
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            let _ = fs::remove_file(&tmp_path);
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("refusing to write private file through symlink: {}", path.display()),
            ));
        }
    }

    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gcp_project_id_validation() {
        for ok in [
            "my-gcp-proj",
            "a12345",
            "oneai-prod-1234567890123456789",
            "example.com:proj",
            "sub.example.com:my-app-1",
        ] {
            assert_eq!(validate_gcp_project_id(ok), Ok(ok), "should accept {ok}");
        }
        for bad in [
            "",
            "short",
            "1starts-with-digit",
            "ends-with-hyphen-",
            "Uppercase-Proj",
            "proj/../../evil#",
            "proj?foo=bar",
            "proj#frag",
            "proj@evil.com",
            "proj\\evil",
            "proj name",
            "my-gcp-proj ",
            "my-gcp-proj\n",
            "a123456789012345678901234567890", // 31 chars
            "example.com:../evil",
            "example.com:8080",
            "bad..domain.com:proj",
            "nodomain:proj",
            "example.com:a:b",
        ] {
            assert!(validate_gcp_project_id(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn vertex_location_validation() {
        for ok in [
            "global",
            "us-central1",
            "us-east4",
            "europe-west1",
            "europe-west4",
            "asia-northeast1",
            "northamerica-northeast1",
            "australia-southeast1",
        ] {
            assert_eq!(validate_vertex_location(ok), Ok(ok), "should accept {ok}");
        }
        for bad in [
            "",
            "Global",
            "us-central",
            "us-central-1",
            "attacker.example?",
            "us-central1.evil.com#",
            "us-central1/foo",
            "us-central1 ",
            "us-central1@evil",
        ] {
            assert!(validate_vertex_location(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn aws_region_validation() {
        for ok in [
            "us-east-1",
            "us-west-2",
            "eu-central-1",
            "ap-southeast-1",
            "us-gov-west-1",
            "us-iso-east-1",
            "cn-northwest-1",
        ] {
            assert_eq!(validate_aws_region(ok), Ok(ok), "should accept {ok}");
        }
        for bad in [
            "",
            "us-east",
            "us-east1",
            "US-EAST-1",
            "attacker.example#",
            "us-east-1.evil.com",
            "us-east-1/foo",
            "us-east-1 ",
            "global",
        ] {
            assert!(validate_aws_region(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn google_token_uri_validation() {
        assert_eq!(
            validate_google_token_uri("https://oauth2.googleapis.com/token"),
            Ok("https://oauth2.googleapis.com/token")
        );
        assert_eq!(
            validate_google_token_uri("https://accounts.google.com/o/oauth2/token"),
            Ok("https://accounts.google.com/o/oauth2/token")
        );
        for bad in [
            "",
            "http://oauth2.googleapis.com/token",
            "http://127.0.0.1:8080/steal-creds",
            "https://oauth2.googleapis.com/token?foo=bar",
            "https://oauth2.googleapis.com/token/",
            "https://oauth2.googleapis.com.evil.com/token",
            "https://attacker.example/token",
        ] {
            assert!(validate_google_token_uri(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn session_id_validation() {
        let max_len = "a".repeat(64);
        for ok in ["a", "sess-1", "ofch_acp-0194f1a2_XYZ", max_len.as_str()] {
            assert_eq!(validate_session_id(ok), Ok(ok), "should accept {ok:?}");
        }
        let too_long = "a".repeat(65);
        for bad in [
            "",
            too_long.as_str(),
            "..",
            "../config",
            "../../.config/ofch/config",
            "a/b",
            "a\\b",
            ".hidden",
            "sess.json",
            "sess id",
            "sess\nid",
            "sess\0id",
            "café",
        ] {
            assert!(validate_session_id(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn external_http_url_validation() {
        for ok in [
            "https://oneai.company/auth/device?code=ABCD&state=123",
            "https://accounts.google.com/o/oauth2/v2/auth?client_id=abc&redirect_uri=http%3A%2F%2Flocalhost%3A1234%2Fcallback",
            "https://example.com:8443/path/to/page#section",
        ] {
            assert_eq!(validate_external_http_url(ok, false), Ok(ok), "should accept {ok}");
            assert_eq!(validate_external_http_url(ok, true), Ok(ok), "should accept {ok}");
        }

        for loopback in [
            "http://localhost:47823/callback?code=1&state=2",
            "http://127.0.0.1:8080/health",
            "http://[::1]:3000/api",
        ] {
            assert!(validate_external_http_url(loopback, false).is_err(), "must reject loopback when disabled: {loopback}");
            assert_eq!(validate_external_http_url(loopback, true), Ok(loopback), "must allow loopback when enabled: {loopback}");
        }

        for bad in [
            "",
            "http://example.com/login",
            "http://localhost.evil.com/",
            "http://127.0.0.1.evil.com/",
            "http://169.254.169.254/latest/meta-data/",
            "http://0.0.0.0:8080/",
            "http://[::ffff:127.0.0.1]/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<script>alert(1)</script>",
            "-a Calculator",
            "https://evil.com\\@oneai.company/x",
            "https://oneai.company@evil.com/x",
            "https://user:pass@example.com/",
            "https://example.com/with space",
            "https://example.com/foo\r\nbar",
            "https://example.com/foo\tbar",
            "https://example.com/?a=1&&calc",
            "https://example.com/?a=1|whoami",
            "https://example.com/?a=1;id",
            "https://example.com/?a=`id`",
            "https://example.com/?a=\"x\"",
        ] {
            assert!(validate_external_http_url(bad, true).is_err(), "should reject {bad:?}");
            assert!(validate_external_http_url(bad, false).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn non_public_ip_and_ipv4_mapped_detection() {
        for blocked in [
            "127.0.0.1",
            "127.0.0.2",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "::",
            "fe80::1",
            "fc00::1",
            "fd00:ec2::254",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:10.0.0.5",
            "64:ff9b::169.254.169.254",
        ] {
            let ip: IpAddr = blocked.parse().unwrap();
            assert!(is_non_public_ip(ip), "must classify {blocked} as non-public");
        }
        for public in ["8.8.8.8", "1.1.1.1", "93.184.216.34", "2606:4700:4700::1111"] {
            let ip: IpAddr = public.parse().unwrap();
            assert!(!is_non_public_ip(ip), "must classify {public} as public");
        }
        assert!(is_loopback_ip("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!is_loopback_ip("::ffff:8.8.8.8".parse().unwrap()));
    }

    #[test]
    fn write_private_file_atomic_enforces_mode_and_rejects_symlinks() {
        let dir = std::env::temp_dir().join(format!(
            "ofch-validate-atomic-{}-{:x}",
            std::process::id(),
            rand::random::<u32>()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let target = dir.join("nested").join("secret.json");
        write_private_file_atomic(&target, b"{\"ok\":true}\n").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "{\"ok\":true}\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&target).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            let dir_mode = fs::metadata(target.parent().unwrap()).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
        }

        // Overwrite existing regular file atomically
        write_private_file_atomic(&target, b"{\"v\":2}\n").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "{\"v\":2}\n");

        // Reject live and dangling symlinks without touching victim target
        #[cfg(unix)]
        {
            let victim = dir.join("victim.txt");
            fs::write(&victim, "ORIGINAL").unwrap();
            let live_link = dir.join("live-link.json");
            std::os::unix::fs::symlink(&victim, &live_link).unwrap();
            assert!(write_private_file_atomic(&live_link, b"OVERWRITTEN").is_err());
            assert_eq!(fs::read_to_string(&victim).unwrap(), "ORIGINAL");

            let dangling_link = dir.join("dangling-link.json");
            let missing_victim = dir.join("missing-victim.txt");
            std::os::unix::fs::symlink(&missing_victim, &dangling_link).unwrap();
            assert!(write_private_file_atomic(&dangling_link, b"CREATED").is_err());
            assert!(!missing_victim.exists());
        }

        // Verify no leftover temp files remain
        let leftover: Vec<_> = fs::read_dir(target.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftover.is_empty(), "leftover temp files: {leftover:?}");

        let _ = fs::remove_dir_all(&dir);
    }
}
