//! The OAuth loopback listener that desktop browser sign-in returns to (#348).

use crate::error::Error;
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

/// The fixed loopback port registered with save-relay's OAuth clients.
pub const PORT: u16 = 53710;

/// How long a desktop browser sign-in waits for the redirect before timing out.
pub const DEFAULT_WAIT: Duration = Duration::from_secs(300);

const POLL_INTERVAL: Duration = Duration::from_millis(50);
#[cfg(not(test))]
const READ_TIMEOUT: Duration = Duration::from_secs(5);
#[cfg(test)]
const READ_TIMEOUT: Duration = Duration::from_millis(300);
const MAX_REQUEST_HEAD: u64 = 8192;

/// What one face needs from [`Loopback::wait`], so each keeps its old behaviour.
#[derive(Clone, Copy)]
pub struct Reply<'a> {
    /// The page the browser is shown once the redirect arrives (an HTML document).
    pub page: &'a str,
    /// Keep waiting after an accept error other than "no connection yet" (the app did; the
    /// CLI ended the sign-in with an I/O error).
    pub retry_accept_errors: bool,
}

/// Why waiting for the OAuth loopback redirect did not succeed.
#[derive(Debug)]
pub enum LoopbackError {
    /// Another program is already listening on the loopback port.
    PortInUse(u16),
    /// The caller's cancel check returned true.
    Cancelled,
    /// No valid redirect arrived before the deadline.
    TimedOut,
    /// An underlying socket or I/O failure.
    Io(io::Error),
}

impl fmt::Display for LoopbackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PortInUse(port) => {
                write!(
                    f,
                    "port {port} is in use: close what holds it and try again"
                )
            }
            Self::Cancelled => f.write_str(super::CANCELLED),
            Self::TimedOut => f.write_str("the sign-in did not finish in time"),
            Self::Io(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for LoopbackError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<LoopbackError> for Error {
    fn from(err: LoopbackError) -> Self {
        match err {
            LoopbackError::PortInUse(_) | LoopbackError::TimedOut => Error::Saves(err.to_string()),
            LoopbackError::Cancelled => Error::Saves(format!("sign-in failed: {err}")),
            LoopbackError::Io(io_err) => Error::Io(io_err.to_string()),
        }
    }
}

/// A bound loopback listener waiting for the browser's OAuth redirect on `127.0.0.1`.
pub struct Loopback {
    listener: TcpListener,
    port: u16,
}

impl Loopback {
    /// Bind the fixed OAuth loopback port (`53710`) on `127.0.0.1`.
    pub fn bind() -> Result<Self, LoopbackError> {
        Self::bind_port(PORT)
    }

    pub(crate) fn bind_port(port: u16) -> Result<Self, LoopbackError> {
        // Any bind failure is reported as a busy port, as both faces did before: Windows answers
        // a port held exclusively by another program with "access denied", not "in use".
        let listener =
            TcpListener::bind(("127.0.0.1", port)).map_err(|_| LoopbackError::PortInUse(port))?;
        listener.set_nonblocking(true).map_err(LoopbackError::Io)?;
        let bound_port = listener.local_addr().map_err(LoopbackError::Io)?.port();
        Ok(Self {
            listener,
            port: bound_port,
        })
    }

    /// The port this listener is bound to.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Wait up to `timeout` for a redirect to `/` carrying `code=` or `error=`, polling
    /// `cancelled` between accepts. Any other request receives `404 Not Found` and the listener
    /// keeps waiting. Returns the request target (e.g. `/?code=...&state=...`).
    pub fn wait(
        &self,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
        reply: Reply<'_>,
    ) -> Result<String, LoopbackError> {
        let started = Instant::now();
        loop {
            if cancelled() {
                return Err(LoopbackError::Cancelled);
            }
            if started.elapsed() >= timeout {
                return Err(LoopbackError::TimedOut);
            }
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    match read_request_head(&mut stream) {
                        RequestHead::Line(line) => {
                            let target = parse_request_target(&line).unwrap_or("");
                            let answered = is_redirect_target(target);
                            if answered {
                                let _ = write!(
                                    stream,
                                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                    reply.page.len(),
                                    reply.page
                                );
                            } else {
                                let _ = stream.write_all(
                                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                                );
                            }
                            let _ = stream.flush();
                            if answered {
                                return Ok(target.to_owned());
                            }
                        }
                        RequestHead::TooLarge => reject_oversized_head(&mut stream),
                        RequestHead::Incomplete => {}
                    }
                }
                Err(err)
                    if err.kind() == io::ErrorKind::WouldBlock
                        || reply.retry_accept_errors
                        || matches!(
                            err.kind(),
                            io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                        ) =>
                {
                    thread::sleep(POLL_INTERVAL);
                }
                Err(err) => return Err(LoopbackError::Io(err)),
            }
        }
    }
}

/// What one read of a client's request head found.
enum RequestHead {
    /// A complete head arrived; here is its request line.
    Line(String),
    /// The head filled [`MAX_REQUEST_HEAD`] before its end arrived.
    TooLarge,
    /// The client closed or timed out before a complete head arrived.
    Incomplete,
}

/// Read the request head under one `READ_TIMEOUT` in all, so a client that sends nothing or
/// trickles bytes cannot hold the listener. The headers are read too (up to the cap): replying
/// and closing with them unread makes Windows reset the connection and the browser shows
/// "connection reset" instead of the page. A head that fills the cap is reported as
/// [`RequestHead::TooLarge`]; one with no end is [`RequestHead::Incomplete`].
fn read_request_head(stream: &mut TcpStream) -> RequestHead {
    let deadline = Instant::now() + READ_TIMEOUT;
    let mut data = Vec::new();
    let mut chunk = [0_u8; 1024];
    while (data.len() as u64) < MAX_REQUEST_HEAD && !head_complete(&data) {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if stream
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .is_err()
        {
            break;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&chunk[..n]),
        }
    }
    classify_head(&data)
}

/// Judge what was read by where the head ends, not by how many bytes arrived: a complete head
/// within the cap is a `Line` whatever trailed it; a complete head past the cap, or no end once
/// the cap is full, is `TooLarge`; anything else is `Incomplete`.
fn classify_head(data: &[u8]) -> RequestHead {
    match head_end(data) {
        Some(end) if (end as u64) <= MAX_REQUEST_HEAD => {
            let Some(line_end) = data.iter().position(|&b| b == b'\n') else {
                return RequestHead::Incomplete;
            };
            // Lossy, as the app always read it: a redirect's target is ASCII, so a stray byte
            // cannot make a wrong request look like one.
            RequestHead::Line(String::from_utf8_lossy(&data[..line_end]).into_owned())
        }
        Some(_) => RequestHead::TooLarge,
        None if (data.len() as u64) >= MAX_REQUEST_HEAD => RequestHead::TooLarge,
        None => RequestHead::Incomplete,
    }
}

/// Answer an over-cap head with `431`, then close so the client sees a clean end rather than a
/// reset: shut the write side and read (and discard) what the client is still sending, for at
/// most one `READ_TIMEOUT`, before the stream is dropped.
fn reject_oversized_head(stream: &mut TcpStream) {
    let response =
        b"HTTP/1.1 431 Request Header Fields Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    let _ = stream.write_all(response);
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Write);
    let deadline = Instant::now() + READ_TIMEOUT;
    let mut chunk = [0_u8; 1024];
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        if stream
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .is_err()
        {
            break;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}

/// The offset just past the head's first blank line (`\r\n\r\n` or `\n\n`), if one has arrived.
fn head_end(data: &[u8]) -> Option<usize> {
    let crlf = data
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 4);
    let lf = data.windows(2).position(|w| w == b"\n\n").map(|i| i + 2);
    match (crlf, lf) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn head_complete(data: &[u8]) -> bool {
    head_end(data).is_some()
}

/// Build the full loopback redirect URL for a request target returned by [`Loopback::wait`].
pub fn redirect_url(target: &str) -> String {
    format!("http://127.0.0.1:{PORT}{target}")
}

fn parse_request_target(line: &str) -> Option<&str> {
    line.split_whitespace().nth(1)
}

fn is_redirect_target(target: &str) -> bool {
    target.split(['?', '#']).next() == Some("/")
        && (target.contains("code=") || target.contains("error="))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    const TEST_REPLY: Reply<'static> = Reply {
        page: "You can close this page and go back to ACNH Universal.",
        retry_accept_errors: false,
    };

    #[test]
    fn port_constant_is_53710() {
        assert_eq!(PORT, 53710);
    }

    #[test]
    fn parse_request_line_and_redirect_target() {
        assert_eq!(
            parse_request_target("GET /?code=abc&state=xyz HTTP/1.1\r\n"),
            Some("/?code=abc&state=xyz")
        );
        assert!(is_redirect_target("/?code=abc&state=xyz"));
        assert!(is_redirect_target("/?error=access_denied&state=xyz"));
        assert!(!is_redirect_target("/favicon.ico"));
        assert!(!is_redirect_target("/other?code=abc"));
        assert!(!is_redirect_target("/?state=xyz"));
        assert_eq!(parse_request_target(""), None);
    }

    #[test]
    fn busy_port_reports_port_number() {
        let first = Loopback::bind_port(0).unwrap();
        let err = Loopback::bind_port(first.port()).err().unwrap();
        assert!(matches!(err, LoopbackError::PortInUse(p) if p == first.port()));
        assert!(err.to_string().contains(&first.port().to_string()));
    }

    fn send_request(port: u16, target: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(stream, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
        stream.flush().unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    #[test]
    fn round_trip_returns_404_on_wrong_path_and_accepts_code() {
        let listener = Loopback::bind_port(0).unwrap();
        let port = listener.port();
        let client = thread::spawn(move || {
            let favicon = send_request(port, "/favicon.ico");
            assert!(favicon.starts_with("HTTP/1.1 404 Not Found"), "{favicon}");

            let wrong_path = send_request(port, "/other?code=nope");
            assert!(
                wrong_path.starts_with("HTTP/1.1 404 Not Found"),
                "{wrong_path}"
            );

            let ok = send_request(port, "/?code=hello&state=123");
            assert!(ok.starts_with("HTTP/1.1 200 OK"), "{ok}");
            assert!(ok.contains("You can close this page"), "{ok}");
        });

        let target = listener
            .wait(Duration::from_secs(5), &|| false, TEST_REPLY)
            .unwrap();
        client.join().unwrap();
        assert_eq!(target, "/?code=hello&state=123");
    }

    #[test]
    fn round_trip_accepts_error_redirect() {
        let listener = Loopback::bind_port(0).unwrap();
        let port = listener.port();
        let client = thread::spawn(move || {
            let ok = send_request(port, "/?error=access_denied&state=123");
            assert!(ok.starts_with("HTTP/1.1 200 OK"), "{ok}");
        });

        let target = listener
            .wait(Duration::from_secs(5), &|| false, TEST_REPLY)
            .unwrap();
        client.join().unwrap();
        assert_eq!(target, "/?error=access_denied&state=123");
    }

    #[test]
    fn wait_times_out_at_deadline() {
        let listener = Loopback::bind_port(0).unwrap();
        let err = listener
            .wait(Duration::from_millis(20), &|| false, TEST_REPLY)
            .unwrap_err();
        assert!(matches!(err, LoopbackError::TimedOut), "{err:?}");
    }

    #[test]
    fn wait_stops_when_cancelled() {
        let listener = Loopback::bind_port(0).unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let trigger = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            flag.store(true, Ordering::SeqCst);
        });

        let err = listener
            .wait(
                Duration::from_secs(5),
                &|| cancelled.load(Ordering::SeqCst),
                TEST_REPLY,
            )
            .unwrap_err();
        trigger.join().unwrap();
        assert!(matches!(err, LoopbackError::Cancelled), "{err:?}");
    }

    #[test]
    fn silent_client_does_not_block_a_later_redirect() {
        let listener = Loopback::bind_port(0).unwrap();
        let port = listener.port();
        let _idle = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let client = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            send_request(port, "/?code=late");
        });
        let target = listener
            .wait(Duration::from_secs(10), &|| false, TEST_REPLY)
            .unwrap();
        client.join().unwrap();
        assert_eq!(target, "/?code=late");
    }

    #[test]
    fn browser_sized_headers_get_the_whole_success_page() {
        let listener = Loopback::bind_port(0).unwrap();
        let port = listener.port();
        let client = thread::spawn(move || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let headers = format!(
                "User-Agent: {}\r\nCookie: {}\r\n",
                "u".repeat(700),
                "c".repeat(800)
            );
            write!(
                stream,
                "GET /?code=big HTTP/1.1\r\nHost: 127.0.0.1\r\n{headers}\r\n"
            )
            .unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
            assert!(response.ends_with("ACNH Universal."), "{response}");
        });
        let target = listener
            .wait(Duration::from_secs(5), &|| false, TEST_REPLY)
            .unwrap();
        client.join().unwrap();
        assert_eq!(target, "/?code=big");
    }

    #[test]
    fn seven_kb_head_gets_the_whole_success_page() {
        let listener = Loopback::bind_port(0).unwrap();
        let port = listener.port();
        let client = thread::spawn(move || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(
                stream,
                "GET /?code=big7 HTTP/1.1\r\nHost: 127.0.0.1\r\nCookie: {}\r\n\r\n",
                "c".repeat(6500)
            )
            .unwrap();
            stream.flush().unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
            assert!(response.ends_with("ACNH Universal."), "{response}");
        });
        let target = listener
            .wait(Duration::from_secs(5), &|| false, TEST_REPLY)
            .unwrap();
        client.join().unwrap();
        assert_eq!(target, "/?code=big7");
    }

    #[test]
    fn over_cap_head_is_rejected_cleanly_and_wait_keeps_waiting() {
        let listener = Loopback::bind_port(0).unwrap();
        let port = listener.port();
        let client = thread::spawn(move || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(
                stream,
                "GET /?code=too-big HTTP/1.1\r\nHost: 127.0.0.1\r\nCookie: {}\r\n\r\n",
                "c".repeat(9000)
            )
            .unwrap();
            stream.flush().unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).unwrap();
            assert!(
                response.starts_with("HTTP/1.1 431 Request Header Fields Too Large"),
                "{response}"
            );
            drop(stream);

            let ok = send_request(port, "/?code=after");
            assert!(ok.starts_with("HTTP/1.1 200 OK"), "{ok}");
        });
        let target = listener
            .wait(Duration::from_secs(5), &|| false, TEST_REPLY)
            .unwrap();
        client.join().unwrap();
        assert_eq!(target, "/?code=after");
    }

    /// A complete GET head of exactly `len` bytes (blank line included).
    fn padded_head(len: usize) -> Vec<u8> {
        let mut head = b"GET /?code=x HTTP/1.1\r\nCookie: ".to_vec();
        head.resize(len - 4, b'c');
        head.extend_from_slice(b"\r\n\r\n");
        head
    }

    #[test]
    fn classify_head_judges_by_where_the_head_ends() {
        let mut trailed = padded_head(8000);
        trailed.extend_from_slice(&[b'x'; 500]);
        assert!(matches!(classify_head(&trailed), RequestHead::Line(_)));

        assert!(matches!(
            classify_head(&vec![b'c'; 8500]),
            RequestHead::TooLarge
        ));
        assert!(matches!(
            classify_head(&padded_head(8500)),
            RequestHead::TooLarge
        ));
        assert!(matches!(
            classify_head(b"GET /?code=ab"),
            RequestHead::Incomplete
        ));
    }

    #[test]
    fn a_request_line_cut_off_is_not_a_redirect() {
        let listener = Loopback::bind_port(0).unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", listener.port())).unwrap();
        stream.write_all(b"GET /?code=ab").unwrap();
        let err = listener
            .wait(Duration::from_millis(900), &|| false, TEST_REPLY)
            .unwrap_err();
        assert!(matches!(err, LoopbackError::TimedOut), "{err:?}");
    }
}
