//! Helpers for attachments and generated media: file kinds, data URLs, multipart bodies.
use std::path::{Path, PathBuf};

use base64::{engine::general_purpose::STANDARD as B64, Engine};

use crate::store;

pub fn media_dir() -> PathBuf {
    let d = store::dir().join("media");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// A fresh path in the media folder with the given extension.
pub fn new_path(ext: &str) -> PathBuf {
    media_dir().join(format!("gen_{}.{ext}", store::new_id()))
}

pub fn ext(path: &str) -> String {
    Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase()
}

pub fn mime_for(path: &str) -> &'static str {
    match ext(path).as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "pdf" => "application/pdf",
        "txt" | "md" | "csv" | "log" => "text/plain",
        "json" => "application/json",
        "html" | "htm" => "text/html",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        _ => "application/octet-stream",
    }
}

/// "image", "video" or "doc".
pub fn kind_of(name: &str, mime: &str) -> &'static str {
    let m = if mime.is_empty() || mime == "application/octet-stream" { mime_for(name) } else { mime };
    if m.starts_with("image/") {
        "image"
    } else if m.starts_with("video/") {
        "video"
    } else {
        "doc"
    }
}

pub fn is_text_like(name: &str, mime: &str) -> bool {
    if mime.starts_with("text/") || mime == "application/json" || mime == "application/xml" {
        return true;
    }
    matches!(
        ext(name).as_str(),
        "txt" | "md" | "csv" | "tsv" | "json" | "xml" | "yaml" | "yml" | "toml" | "ini" | "log" | "rs" | "py" | "js"
            | "ts" | "java" | "kt" | "c" | "h" | "cpp" | "go" | "rb" | "php" | "sh" | "sql" | "css" | "html" | "lua"
            | "luau" | "swift" | "cs" | "gradle"
    )
}

#[allow(dead_code)]
pub fn data_url(path: &str) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    Some(format!("data:{};base64,{}", mime_for(path), B64.encode(bytes)))
}

pub fn b64_bytes(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

#[allow(dead_code)]
pub fn b64(path: &str) -> Option<String> {
    std::fs::read(path).ok().map(|b| B64.encode(b))
}

/// Build a multipart/form-data body. Each part: (field name, file name, mime, bytes).
pub fn multipart(parts: &[(&str, &str, &str, &[u8])]) -> (String, Vec<u8>) {
    let boundary = format!("----mysion{}", store::new_id());
    let mut body = Vec::new();
    for (field, file, mime, data) in parts {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{field}\"; filename=\"{}\"\r\n", file.replace('"', "_")).as_bytes(),
        );
        body.extend_from_slice(format!("Content-Type: {mime}\r\n\r\n").as_bytes());
        body.extend_from_slice(data);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

/// Load an image, shrink it so its longest side is at most `max` pixels, and re-encode as JPEG.
pub fn prepare_image(path: &str, max: u32) -> Result<Vec<u8>, String> {
    let img = image::open(path).map_err(|e| format!("Could not open the image: {e}"))?;
    let img = if img.width().max(img.height()) > max { img.thumbnail(max, max) } else { img };
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img.to_rgb8())
        .write_to(&mut out, image::ImageFormat::Jpeg)
        .map_err(|e| format!("Could not encode the image: {e}"))?;
    Ok(out.into_inner())
}

pub fn jpeg_data_url(bytes: &[u8]) -> String {
    format!("data:image/jpeg;base64,{}", B64.encode(bytes))
}

/// Guess a file extension from the first bytes.
pub fn sniff_ext(bytes: &[u8], default: &str) -> String {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png".into()
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        "jpg".into()
    } else if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp".into()
    } else if bytes.len() > 8 && &bytes[4..8] == b"ftyp" {
        "mp4".into()
    } else {
        default.into()
    }
}

pub fn decode_b64(s: &str) -> Option<Vec<u8>> {
    let s = s.split_once("base64,").map(|x| x.1).unwrap_or(s);
    B64.decode(s.trim()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        assert_eq!(kind_of("a.jpg", ""), "image");
        assert_eq!(kind_of("clip.MP4", "application/octet-stream"), "video");
        assert_eq!(kind_of("report.pdf", "application/pdf"), "doc");
        assert_eq!(kind_of("x", "image/webp"), "image");
    }

    #[test]
    fn text_detection() {
        assert!(is_text_like("main.rs", "application/octet-stream"));
        assert!(is_text_like("notes", "text/plain"));
        assert!(!is_text_like("report.pdf", "application/pdf"));
    }

    #[test]
    fn multipart_shape() {
        let (ct, body) = multipart(&[("files", "a.pdf", "application/pdf", b"PDFDATA")]);
        let boundary = ct.split("boundary=").nth(1).unwrap();
        let s = String::from_utf8_lossy(&body);
        assert!(s.starts_with(&format!("--{boundary}\r\n")));
        assert!(s.contains("name=\"files\"; filename=\"a.pdf\""));
        assert!(s.contains("PDFDATA"));
        assert!(s.trim_end().ends_with(&format!("--{boundary}--")));
    }

    #[test]
    fn data_url_roundtrip() {
        let p = std::env::temp_dir().join("mysion_test.png");
        std::fs::write(&p, b"abc").unwrap();
        let u = data_url(p.to_str().unwrap()).unwrap();
        assert_eq!(u, "data:image/png;base64,YWJj");
    }
}
