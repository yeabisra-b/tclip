use std::fs::OpenOptions;
use std::io::{self, IsTerminal, Write};

const BASE64_TABLE: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Maximum raw byte length generally accepted by stricter terminals/tmux for OSC 52.
pub const OSC52_SAFE_RAW_LIMIT: usize = 74_994;

/// Maximum chunk size for GNU screen DCS passthrough framing.
const SCREEN_DCS_CHUNK_SIZE: usize = 240;

/// Encodes `input` using standard Base64 without line wrapping.
pub fn base64_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);

        let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(BASE64_TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(BASE64_TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            BASE64_TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            BASE64_TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Formats an OSC 52 clipboard write sequence for `text`.
///
/// When `in_screen` is true (GNU screen), wraps the sequence in chunked DCS passthrough
/// blocks so screen forwards long payloads to the outer terminal without truncation.
pub fn format_sequence(text: &str, in_screen: bool) -> String {
    let encoded = base64_encode(text.as_bytes());
    let raw = format!("\x1b]52;c;{encoded}\x07");

    if !in_screen {
        return raw;
    }

    // Wrap each slice in \x1bP...\x1b\\ so GNU screen stays below its DCS buffer cap.
    let mut out = String::with_capacity(raw.len() + (raw.len() / SCREEN_DCS_CHUNK_SIZE + 1) * 4);
    for chunk in raw.as_bytes().chunks(SCREEN_DCS_CHUNK_SIZE) {
        out.push_str("\x1bP");
        // `raw` only contains ASCII escape/BEL/base64 bytes, so every chunk boundary is valid UTF-8.
        out.push_str(std::str::from_utf8(chunk).expect("OSC 52 sequence is pure ASCII"));
        out.push_str("\x1b\\");
    }
    out
}

/// Writes `text` to the terminal clipboard using OSC 52.
///
/// When `allow_piped_stdout` is false (auto-detected mode), refuses to emit escape sequences
/// unless a controlling TTY or interactive terminal stdout is available.
pub fn copy(text: &str, in_screen: bool, allow_piped_stdout: bool) -> Result<(), String> {
    if text.len() > OSC52_SAFE_RAW_LIMIT {
        eprintln!(
            "Warning: payload ({} bytes) exceeds ~74 KB OSC 52 limit in some terminals; use --tunnel if truncated.",
            text.len()
        );
    }

    let sequence = format_sequence(text, in_screen);
    write_to_terminal(sequence.as_bytes(), allow_piped_stdout)
}

fn write_to_terminal(bytes: &[u8], allow_piped_stdout: bool) -> Result<(), String> {
    if let Some(mut tty) = open_controlling_tty() {
        tty.write_all(bytes)
            .and_then(|()| tty.flush())
            .map_err(|e| format!("Failed to write OSC 52 sequence to terminal: {e}"))?;
        return Ok(());
    }

    let stdout = io::stdout();
    if allow_piped_stdout || stdout.is_terminal() {
        let mut handle = stdout.lock();
        handle
            .write_all(bytes)
            .and_then(|()| handle.flush())
            .map_err(|e| format!("Failed to write OSC 52 sequence to stdout: {e}"))?;
        return Ok(());
    }

    Err("No controlling terminal (TTY) available for OSC 52 (use --tunnel or ssh -t)".to_string())
}

#[cfg(unix)]
fn open_controlling_tty() -> Option<std::fs::File> {
    OpenOptions::new().write(true).open("/dev/tty").ok()
}

#[cfg(windows)]
fn open_controlling_tty() -> Option<std::fs::File> {
    OpenOptions::new().write(true).open("CONOUT$").ok()
}

#[cfg(not(any(unix, windows)))]
fn open_controlling_tty() -> Option<std::fs::File> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64_encode("🦀\n".as_bytes()), "8J+mgAo=");
    }

    #[test]
    fn standard_osc52_sequence() {
        assert_eq!(format_sequence("hello", false), "\x1b]52;c;aGVsbG8=\x07");
        assert_eq!(format_sequence("", false), "\x1b]52;c;\x07");
    }

    #[test]
    fn screen_dcs_passthrough_and_chunking() {
        let short = format_sequence("hi", true);
        assert_eq!(short, "\x1bP\x1b]52;c;aGk=\x07\x1b\\");

        let long_text = "a".repeat(400);
        let framed = format_sequence(&long_text, true);
        assert!(framed.starts_with("\x1bP\x1b]52;c;"));
        assert!(framed.ends_with("\x07\x1b\\"));

        // Stripping DCS wrappers should yield the exact unframed OSC 52 sequence.
        let unwrapped = framed.replace("\x1bP", "").replace("\x1b\\", "");
        assert_eq!(unwrapped, format_sequence(&long_text, false));
    }
}
