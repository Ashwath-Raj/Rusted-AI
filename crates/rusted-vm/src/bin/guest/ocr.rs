//! Optional, offline text aid for inspected project previews only. The fixed
//! legacy engine has no profile, project directory, network or action channel.
use super::{drain, sandbox};
use rusted_types::{
    privacy::{evidence_text, sensitive},
    project::Preview,
};
use rusted_vm::sha256_hex;
use std::{
    fs,
    io::Write,
    os::unix::fs::MetadataExt,
    path::Path,
    process::Stdio,
    thread,
    time::{Duration, Instant},
};

#[path = "ocr/contrast.rs"]
mod contrast;

const MAX_PIXELS: usize = 1_200_000;
const FILE: &str = "/usr/local/share/rusted-ai/ocr/eng.traineddata";
const DICTIONARY: &str = "c0515c9f1e0c79e1069fcc05c2b2f6a6841fb5e1082d695db160333c1154f06d";

fn installed() -> bool {
    let Ok(meta) = fs::symlink_metadata(FILE) else {
        return false;
    };
    meta.is_file()
        && meta.uid() == 0
        && meta.mode() & 0o022 == 0
        && meta.len() == 21_876_550
        && Path::new("/usr/bin/tesseract").is_file()
        && fs::read(FILE).is_ok_and(|b| sha256_hex(&b) == DICTIONARY)
}

fn pixels(dir: &Path, preview: &Preview) -> Option<Vec<u8>> {
    let path = dir.join("preview.png");
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.len() > 2 * 1024 * 1024 {
        return None;
    }
    prepare(&fs::read(path).ok()?, preview)
}

fn prepare(bytes: &[u8], preview: &Preview) -> Option<Vec<u8>> {
    let (w, h) = (u32::from(preview.width), u32::from(preview.height));
    // Check IHDR before allocating a decoder for the claimed dimensions.
    if w == 0
        || h == 0
        || (w * h) as usize > MAX_PIXELS
        || bytes.get(16..20) != Some(w.to_be_bytes().as_slice())
        || bytes.get(20..24) != Some(h.to_be_bytes().as_slice())
        || sha256_hex(bytes) != preview.screenshot
    {
        return None;
    }
    // Only encode verified in-memory pixels. Never pass user paths to OCR.
    let mut gray = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .ok()?
        .into_luma8();
    if gray.dimensions() != (w, h) {
        return None;
    }
    contrast::normalize(gray.as_mut(), w as usize);
    let scaled =
        image::imageops::resize(&gray, w * 2, h * 2, image::imageops::FilterType::Triangle);
    let mut pgm = format!("P5\n{} {}\n255\n", w * 2, h * 2).into_bytes();
    pgm.extend_from_slice(scaled.as_raw());
    Some(pgm)
}

pub(super) fn transcribe(
    dir: &Path,
    preview: &Preview,
    cancelled: &Path,
    deadline: Instant,
    limit: usize,
) -> Option<String> {
    let start = Instant::now();
    if deadline.saturating_duration_since(start) < Duration::from_secs(5)
        || cancelled.exists()
        || !installed()
    {
        return None;
    }
    let input = pixels(dir, preview)?;
    let end = start + Duration::from_secs(4);
    if Instant::now() >= end || cancelled.exists() {
        return None;
    }
    let mut child = sandbox(3)
        .args([
            "--setenv",
            "OMP_THREAD_LIMIT",
            "1",
            "--setenv",
            "LANG",
            "C.UTF-8",
            "--",
            "/usr/bin/tesseract",
            "stdin",
            "stdout",
            "--tessdata-dir",
            "/usr/local/share/rusted-ai/ocr",
            "-l",
            "eng",
            "--oem",
            "0",
            "--psm",
            "11",
            "--dpi",
            "150",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;
    thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(&input));
        let output = scope.spawn(move || drain(stdout, limit.min(4096)));
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => break,
                Ok(Some(_)) => return None,
                Ok(None) if Instant::now() < end && !cancelled.exists() => {
                    thread::sleep(Duration::from_millis(35))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        }
        writer.join().ok()?.ok()?;
        let (bytes, truncated) = output.join().ok()?.ok()?;
        let text = std::str::from_utf8(&bytes).ok()?.trim();
        if truncated || text.is_empty() || sensitive(text) {
            return None;
        }
        Some(evidence_text(text, limit.min(4096)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_uses_only_the_bound_capture_and_preserves_its_digest() -> Result<(), image::ImageError> {
        let image = image::RgbImage::from_fn(96, 48, |_, _| image::Rgb([20, 34, 37]));
        let mut encoded = std::io::Cursor::new(Vec::new());
        image.write_to(&mut encoded, image::ImageFormat::Png)?;
        let bytes = encoded.into_inner();
        let mut receipt = Preview {
            port: 8000,
            entry: "index.html".into(),
            visible: "Independent text".into(),
            ocr: None,
            screenshot: sha256_hex(&bytes),
            width: 96,
            height: 48,
        };
        let pgm = prepare(&bytes, &receipt);
        assert!(pgm.is_some_and(|data| data.starts_with(b"P5\n192 96\n255\n")));
        assert_eq!(sha256_hex(&bytes), receipt.screenshot);
        receipt.width += 1;
        assert!(prepare(&bytes, &receipt).is_none());
        receipt.width -= 1;
        receipt.screenshot = sha256_hex(b"another screenshot");
        assert!(prepare(&bytes, &receipt).is_none());
        assert!(prepare(&[], &receipt).is_none());
        Ok(())
    }
}
