use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};

pub const DEFAULT_ADDR: &str = "127.0.0.1:8377";

const MAGIC: &[u8; 4] = b"TCLP";
const VERSION: u8 = 1;
const STATUS_OK: u8 = 0;
const STATUS_ERR: u8 = 1;

const MAX_TOKEN_BYTES: usize = 1024;
const MAX_PAYLOAD_BYTES: u64 = 64 * 1024 * 1024;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    Tcp(String),
    #[cfg(unix)]
    Unix(PathBuf),
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Endpoint::Tcp(addr) => write!(f, "{addr}"),
            #[cfg(unix)]
            Endpoint::Unix(path) => write!(f, "{}", path.display()),
        }
    }
}

/// Sends `text` to a running `tclip serve` instance over the configured tunnel endpoint.
pub fn send(endpoint: &Endpoint, token: Option<&str>, text: &str) -> Result<(), String> {
    match endpoint {
        Endpoint::Tcp(addr) => {
            let mut stream = connect_tcp(addr)?;
            let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
            let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
            send_over_stream(&mut stream, token, text)
        }
        #[cfg(unix)]
        Endpoint::Unix(path) => {
            let mut stream = UnixStream::connect(path).map_err(|e| {
                format!("Failed to connect to tunnel socket {}: {e}", path.display())
            })?;
            let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
            let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
            send_over_stream(&mut stream, token, text)
        }
    }
}

fn connect_tcp(addr: &str) -> Result<TcpStream, String> {
    let addrs: Vec<_> = addr
        .to_socket_addrs()
        .map_err(|e| format!("Invalid tunnel address '{addr}': {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("Could not resolve tunnel address '{addr}'"));
    }

    let mut last_err = None;
    for sock_addr in addrs {
        match TcpStream::connect_timeout(&sock_addr, CONNECT_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(e) => last_err = Some(e),
        }
    }

    let err = last_err.expect("addrs is non-empty");
    Err(format!(
        "Failed to connect to tunnel at {addr} ({err}). Ensure 'tclip serve' is running locally and SSH forwarding (-R) is active."
    ))
}

/// Runs the local clipboard server, listening on `endpoint` and invoking `set_clipboard` per copy.
pub fn serve<F>(endpoint: &Endpoint, token: Option<&str>, mut set_clipboard: F) -> Result<(), String>
where
    F: FnMut(String) -> Result<(), String>,
{
    match endpoint {
        Endpoint::Tcp(addr) => {
            let listener = TcpListener::bind(addr)
                .map_err(|e| format!("Failed to listen on {addr}: {e}"))?;
            eprintln!("tclip server listening on {addr}");
            accept_loop(listener.incoming(), token, &mut set_clipboard);
            Ok(())
        }
        #[cfg(unix)]
        Endpoint::Unix(path) => {
            let listener = bind_unix_socket(path)?;
            eprintln!("tclip server listening on {}", path.display());
            accept_loop(listener.incoming(), token, &mut set_clipboard);
            Ok(())
        }
    }
}

trait TimeoutStream: Read + Write {
    fn set_timeouts(&self, read: Duration, write: Duration);
}

impl TimeoutStream for TcpStream {
    fn set_timeouts(&self, read: Duration, write: Duration) {
        let _ = self.set_read_timeout(Some(read));
        let _ = self.set_write_timeout(Some(write));
    }
}

#[cfg(unix)]
impl TimeoutStream for UnixStream {
    fn set_timeouts(&self, read: Duration, write: Duration) {
        let _ = self.set_read_timeout(Some(read));
        let _ = self.set_write_timeout(Some(write));
    }
}

fn accept_loop<I, S, F>(incoming: I, token: Option<&str>, set_clipboard: &mut F)
where
    I: Iterator<Item = io::Result<S>>,
    S: TimeoutStream,
    F: FnMut(String) -> Result<(), String>,
{
    for conn in incoming {
        match conn {
            Ok(mut stream) => {
                stream.set_timeouts(READ_TIMEOUT, WRITE_TIMEOUT);
                if let Err(e) = handle_connection(&mut stream, token, set_clipboard) {
                    eprintln!("Connection error: {e}");
                }
            }
            Err(e) => eprintln!("Accept error: {e}"),
        }
    }
}

#[cfg(unix)]
fn bind_unix_socket(path: &std::path::Path) -> Result<UnixListener, String> {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_socket() {
            if UnixStream::connect(path).is_ok() {
                return Err(format!(
                    "Another server is already listening on {}",
                    path.display()
                ));
            }
            std::fs::remove_file(path).map_err(|e| {
                format!("Failed to remove stale socket {}: {e}", path.display())
            })?;
        } else {
            return Err(format!(
                "Refusing to overwrite non-socket path {}",
                path.display()
            ));
        }
    }

    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|e| {
            format!(
                "Failed to create socket parent directory {}: {e}",
                parent.display()
            )
        })?;
    }

    let listener = UnixListener::bind(path)
        .map_err(|e| format!("Failed to bind socket {}: {e}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|e| {
        format!(
            "Failed to set permissions on socket {}: {e}",
            path.display()
        )
    })?;
    Ok(listener)
}

fn send_over_stream<S: Read + Write>(
    stream: &mut S,
    token: Option<&str>,
    text: &str,
) -> Result<(), String> {
    let token_bytes = token.unwrap_or("").as_bytes();
    if token_bytes.len() > MAX_TOKEN_BYTES {
        return Err(format!(
            "Token exceeds maximum length ({MAX_TOKEN_BYTES} bytes)"
        ));
    }

    let payload = text.as_bytes();
    if (payload.len() as u64) > MAX_PAYLOAD_BYTES {
        return Err(format!(
            "Payload exceeds maximum length ({MAX_PAYLOAD_BYTES} bytes)"
        ));
    }

    let mut header = Vec::with_capacity(4 + 1 + 2 + token_bytes.len() + 8);
    header.extend_from_slice(MAGIC);
    header.push(VERSION);
    header.extend_from_slice(&(token_bytes.len() as u16).to_be_bytes());
    header.extend_from_slice(token_bytes);
    header.extend_from_slice(&(payload.len() as u64).to_be_bytes());

    stream
        .write_all(&header)
        .and_then(|()| stream.write_all(payload))
        .and_then(|()| stream.flush())
        .map_err(|e| format!("Failed to send clipboard data over tunnel: {e}"))?;

    read_response(stream)
}

fn read_response<R: Read>(stream: &mut R) -> Result<(), String> {
    let mut head = [0u8; 3];
    stream
        .read_exact(&mut head)
        .map_err(|e| format!("Failed to read tunnel server response: {e}"))?;

    let status = head[0];
    let msg_len = u16::from_be_bytes([head[1], head[2]]) as usize;
    let mut msg_buf = vec![0u8; msg_len];
    if msg_len > 0 {
        stream
            .read_exact(&mut msg_buf)
            .map_err(|e| format!("Failed to read tunnel server message: {e}"))?;
    }

    if status == STATUS_OK {
        Ok(())
    } else {
        let msg = String::from_utf8_lossy(&msg_buf);
        if msg.is_empty() {
            Err("Tunnel server returned an error".to_string())
        } else {
            Err(msg.into_owned())
        }
    }
}

fn handle_connection<S, F>(
    stream: &mut S,
    expected_token: Option<&str>,
    set_clipboard: &mut F,
) -> Result<(), String>
where
    S: Read + Write,
    F: FnMut(String) -> Result<(), String>,
{
    match read_request(stream, expected_token) {
        Ok(text) => match set_clipboard(text) {
            Ok(()) => write_response(stream, STATUS_OK, ""),
            Err(err) => {
                let _ = write_response(stream, STATUS_ERR, &err);
                Err(err)
            }
        },
        Err(err) => {
            let _ = write_response(stream, STATUS_ERR, &err);
            Err(err)
        }
    }
}

fn read_request<R: Read>(stream: &mut R, expected_token: Option<&str>) -> Result<String, String> {
    let mut prefix = [0u8; 7];
    stream
        .read_exact(&mut prefix)
        .map_err(|e| format!("Failed to read request header: {e}"))?;

    if &prefix[0..4] != MAGIC {
        return Err("Invalid protocol header".to_string());
    }
    if prefix[4] != VERSION {
        return Err(format!("Unsupported protocol version: {}", prefix[4]));
    }

    let token_len = u16::from_be_bytes([prefix[5], prefix[6]]) as usize;
    if token_len > MAX_TOKEN_BYTES {
        return Err("Token exceeds maximum allowed length".to_string());
    }

    let mut token_buf = vec![0u8; token_len];
    if token_len > 0 {
        stream
            .read_exact(&mut token_buf)
            .map_err(|e| format!("Failed to read auth token: {e}"))?;
    }

    let expected = expected_token.unwrap_or("").as_bytes();
    if !constant_time_eq(expected, &token_buf) {
        return Err("Unauthorized: invalid tunnel token".to_string());
    }

    let mut len_buf = [0u8; 8];
    stream
        .read_exact(&mut len_buf)
        .map_err(|e| format!("Failed to read payload length: {e}"))?;
    let payload_len = u64::from_be_bytes(len_buf);
    if payload_len > MAX_PAYLOAD_BYTES {
        return Err(format!(
            "Payload too large ({payload_len} bytes; max {MAX_PAYLOAD_BYTES})"
        ));
    }

    let mut payload = vec![0u8; payload_len as usize];
    if payload_len > 0 {
        stream
            .read_exact(&mut payload)
            .map_err(|e| format!("Incomplete clipboard payload: {e}"))?;
    }

    String::from_utf8(payload).map_err(|e| format!("Payload is not valid UTF-8: {e}"))
}

fn write_response<W: Write>(stream: &mut W, status: u8, msg: &str) -> Result<(), String> {
    let bytes = msg.as_bytes();
    let len = bytes.len().min(u16::MAX as usize);
    let mut out = Vec::with_capacity(3 + len);
    out.push(status);
    out.extend_from_slice(&(len as u16).to_be_bytes());
    out.extend_from_slice(&bytes[..len]);
    stream
        .write_all(&out)
        .and_then(|()| stream.flush())
        .map_err(|e| format!("Failed to write response: {e}"))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = a.len() ^ b.len();
    for i in 0..max_len {
        let lhs = *a.get(i).unwrap_or(&0);
        let rhs = *b.get(i).unwrap_or(&0);
        diff |= (lhs ^ rhs) as usize;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::thread;

    #[test]
    fn constant_time_eq_checks() {
        assert!(constant_time_eq(b"", b""));
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secreT"));
        assert!(!constant_time_eq(b"secret", b"secret2"));
        assert!(!constant_time_eq(b"", b"a"));
    }

    #[test]
    fn tcp_roundtrip_and_auth() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let copied = Arc::new(Mutex::new(Vec::<String>::new()));
        let copied_srv = Arc::clone(&copied);

        let handle = thread::spawn(move || {
            for _ in 0..3 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut sink = |s: String| {
                    copied_srv.lock().unwrap().push(s);
                    Ok(())
                };
                let _ = handle_connection(&mut stream, Some("s3cr3t"), &mut sink);
            }
        });

        let endpoint = Endpoint::Tcp(addr);
        // Valid UTF-8 payload
        send(&endpoint, Some("s3cr3t"), "hello 🦀").unwrap();
        // Empty payload
        send(&endpoint, Some("s3cr3t"), "").unwrap();
        // Wrong token rejected
        let err = send(&endpoint, Some("wrong"), "nope").unwrap_err();
        assert!(err.contains("Unauthorized"), "unexpected err: {err}");

        handle.join().unwrap();
        let guard = copied.lock().unwrap();
        assert_eq!(&*guard, &["hello 🦀", ""]);
    }

    #[test]
    fn rejects_invalid_magic_and_truncation() {
        let mut bad_magic = io::Cursor::new(b"HTTP/1.1".to_vec());
        let err = read_request(&mut bad_magic, None).unwrap_err();
        assert!(err.contains("Invalid protocol header"));

        // Claim 10 bytes, provide only 3.
        let mut truncated = Vec::new();
        truncated.extend_from_slice(MAGIC);
        truncated.push(VERSION);
        truncated.extend_from_slice(&0u16.to_be_bytes());
        truncated.extend_from_slice(&10u64.to_be_bytes());
        truncated.extend_from_slice(b"abc");
        let mut cursor = io::Cursor::new(truncated);
        let err = read_request(&mut cursor, None).unwrap_err();
        assert!(err.contains("Incomplete clipboard payload"));
    }

    #[test]
    fn rejects_oversized_header_without_allocating() {
        let mut oversized = Vec::new();
        oversized.extend_from_slice(MAGIC);
        oversized.push(VERSION);
        oversized.extend_from_slice(&0u16.to_be_bytes());
        oversized.extend_from_slice(&(MAX_PAYLOAD_BYTES + 1).to_be_bytes());
        let mut cursor = io::Cursor::new(oversized);
        let err = read_request(&mut cursor, None).unwrap_err();
        assert!(err.contains("Payload too large"));
    }

    #[cfg(unix)]
    #[test]
    fn unix_socket_roundtrip_and_permissions() {
        let dir = std::env::temp_dir().join(format!(
            "tclip-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let sock = dir.join("tclip.sock");

        // Create a stale socket file to verify stale socket replacement.
        std::fs::create_dir_all(&dir).unwrap();
        drop(UnixListener::bind(&sock).unwrap());

        let listener = bind_unix_socket(&sock).unwrap();
        let mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let copied = Arc::new(Mutex::new(String::new()));
        let copied_srv = Arc::clone(&copied);
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut sink = |s: String| {
                *copied_srv.lock().unwrap() = s;
                Ok(())
            };
            handle_connection(&mut stream, None, &mut sink).unwrap();
        });

        let endpoint = Endpoint::Unix(sock.clone());
        send(&endpoint, None, "unix socket ok").unwrap();
        handle.join().unwrap();
        assert_eq!(&*copied.lock().unwrap(), "unix socket ok");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
