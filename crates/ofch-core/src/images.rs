//! Reads an image for the agent's `view_image` tool.

use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

pub struct ImageFile {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
    /// What the agent reads next to the image
    pub note: String,
}

pub fn sniff_image_mime(raw: &[u8]) -> Option<&'static str> {
    if raw.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if raw.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if raw.starts_with(b"GIF87a") || raw.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if raw.len() >= 12 && &raw[..4] == b"RIFF" && &raw[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// Read `path` (relative to `workspace`) if it lies in the workspace or in one of `extra_roots`.
/// The error is the exit code and the message for the agent.
pub fn read_image(path: &str, workspace: &Path, extra_roots: &[PathBuf]) -> Result<ImageFile, (i32, String)> {
    let shown = path.trim();
    if shown.is_empty() {
        return Err((2, "[error: empty image path]".into()));
    }
    let canon = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let workspace = canon(workspace);
    let real = fs::canonicalize(workspace.join(shown)).map_err(|e| (2, format!("[error: cannot read image '{shown}': {e}]")))?;
    if !real.starts_with(&workspace) && !extra_roots.iter().any(|r| real.starts_with(canon(r))) {
        return Err((2, format!("[error: path '{shown}' escapes workspace/session sandbox]")));
    }
    let meta = fs::metadata(&real).map_err(|_| (2, format!("[error: cannot stat '{shown}']")))?;
    if !meta.is_file() {
        return Err((2, format!("[error: '{shown}' is not a regular file]")));
    }
    if meta.len() > MAX_IMAGE_BYTES as u64 {
        return Err((3, format!("[error: image exceeds {MAX_IMAGE_BYTES} bytes]")));
    }
    let bytes = fs::read(&real).map_err(|_| (2, format!("[error: failed reading '{shown}']")))?;
    let mime = sniff_image_mime(&bytes).ok_or_else(|| (4, format!("[error: unsupported image format for '{shown}']")))?;
    let note = format!("Image {shown} ({mime}, {} bytes)", bytes.len());
    Ok(ImageFile { mime, bytes, note })
}

pub fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_images_inside_the_workspace_only() {
        let dir = std::env::temp_dir().join(format!("ofch-img-{:x}", rand::random::<u64>()));
        let ws = dir.join("ws");
        fs::create_dir_all(&ws).unwrap();
        fs::write(ws.join("a.png"), b"\x89PNG\r\n\x1a\nrest").unwrap();
        fs::write(ws.join("a.txt"), "text").unwrap();
        fs::write(dir.join("out.png"), b"\x89PNG\r\n\x1a\n").unwrap();

        let img = read_image("a.png", &ws, &[]).ok().unwrap();
        assert_eq!((img.mime, img.bytes.len()), ("image/png", 12));
        assert_eq!(read_image("a.txt", &ws, &[]).err().unwrap().0, 4);
        assert!(read_image("../out.png", &ws, &[]).err().unwrap().1.contains("escapes"));
        assert!(read_image("../out.png", &ws, &[dir.clone()]).is_ok());
        assert_eq!(read_image("missing.png", &ws, &[]).err().unwrap().0, 2);
        let _ = fs::remove_dir_all(&dir);
    }
}
