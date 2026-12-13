//! Reading one HTTP request from a sandbox, strictly, and writing one reply.
//! Both doors a sandbox can reach use it: the agent door and the model door.
//!
//! A door answers one request for each connection and then closes it.
//! There is no second request on a connection, so there is no way to
//! disagree with the sandbox runtime's proxy about where one request ends
//! and the next begins. See `docs/decisions/0010`.
//!
//! Everything here is refused unless it is plainly well formed:
//!
//! - HTTP/1.1 only, with at most 64 headers in at most 16 KiB.
//! - A body is framed by exactly one `Content-Length` of plain digits, and
//!   is no larger than the door allows: 1 MiB at the agent door, 8 MiB at
//!   the model door. `Transfer-Encoding` is not accepted at all.
//! - Bytes that arrive with a request, beyond its declared length, are an
//!   error and not a second request. Bytes that arrive later are never
//!   read: the reply is written and the connection is closed.
//! - The whole request must arrive within ten seconds.
//!
//! The request line and headers are parsed by the `httparse` library; the
//! rules above are enforced here.

use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::gateway::Gateway;

const MOST_HEADERS: usize = 64;
const LARGEST_HEAD: usize = 16_384;
/// How long a caller has to send its whole request, and to take the reply.
const REQUEST_WAIT: Duration = Duration::from_secs(10);

/// One request, read in full.
pub struct Request {
    pub method: String,
    pub path: String,
    /// Header names in lowercase, with their values, in the order sent.
    headers: Vec<(String, Vec<u8>)>,
    pub body: Vec<u8>,
}

/// A header was sent more than once where one value is expected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SentTwice;

impl Request {
    /// The value of a header that may be sent at most once.
    pub fn header(&self, name: &str) -> Result<Option<&[u8]>, SentTwice> {
        let mut values = self
            .headers
            .iter()
            .filter(|(header, _)| header == name)
            .map(|(_, value)| value.as_slice());
        match (values.next(), values.next()) {
            (value, None) => Ok(value),
            (_, Some(_)) => Err(SentTwice),
        }
    }
}

/// Why no request was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotRead {
    /// The caller sent nothing and went away. No reply is owed.
    NothingSent,
    /// The request was not acceptable. A reply with this status is owed.
    NotAcceptable { status: u16, why: &'static str },
}

/// One reply. The body, if any, is JSON.
pub struct Reply {
    pub status: u16,
    pub extra_header: Option<(&'static str, &'static str)>,
    pub body: Vec<u8>,
}

/// Answers a door's connections until the process ends. Each connection
/// gets its own thread, carries one request, and is then closed. When
/// `most_at_once` are being handled, one more is closed unanswered.
pub fn accept_connections(
    gateway: Arc<Gateway>,
    listener: TcpListener,
    most_at_once: usize,
    handle: fn(&Gateway, &mut TcpStream),
) {
    let open_connections = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            // For example, the process has no file descriptor left. A short
            // pause keeps a fault that lasts from becoming a busy loop.
            std::thread::sleep(Duration::from_millis(10));
            continue;
        };
        if open_connections.fetch_add(1, Ordering::SeqCst) >= most_at_once {
            open_connections.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let counted = OneConnection(Arc::clone(&open_connections));
        let gateway = Arc::clone(&gateway);
        let started = std::thread::Builder::new().spawn(move || {
            let _counted = counted;
            handle(&gateway, &mut stream);
        });
        if started.is_err() {
            eprintln!("gateway: a connection was dropped: no thread could be started for it");
        }
    }
}

/// Counts one connection for as long as it is being handled.
struct OneConnection(Arc<AtomicUsize>);

impl Drop for OneConnection {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Reads one request from the connection. Its body may be `largest_body`
/// bytes long and no longer.
pub fn read_request(stream: &mut TcpStream, largest_body: usize) -> Result<Request, NotRead> {
    let refuse = |status, why| NotRead::NotAcceptable { status, why };
    let give_up_at = Instant::now()
        .checked_add(REQUEST_WAIT)
        .ok_or(refuse(500, "the gateway's clock cannot be used"))?;

    // The head: the request line and the headers.
    let mut received = Vec::new();
    let (head_length, method, path, headers) = loop {
        let mut slots = [httparse::EMPTY_HEADER; MOST_HEADERS];
        let mut head = httparse::Request::new(&mut slots);
        match head.parse(&received) {
            Ok(httparse::Status::Complete(length)) => {
                if length > LARGEST_HEAD {
                    return Err(refuse(431, "the headers are too large"));
                }
                if head.version != Some(1) {
                    return Err(refuse(505, "only HTTP/1.1 is accepted"));
                }
                let (Some(method), Some(path)) = (head.method, head.path) else {
                    return Err(refuse(400, "the request line could not be read"));
                };
                let headers: Vec<(String, Vec<u8>)> = head
                    .headers
                    .iter()
                    .map(|header| (header.name.to_ascii_lowercase(), header.value.to_vec()))
                    .collect();
                break (length, method.to_owned(), path.to_owned(), headers);
            }
            Ok(httparse::Status::Partial) => {}
            Err(httparse::Error::TooManyHeaders) => return Err(refuse(431, "too many headers")),
            Err(_) => return Err(refuse(400, "the request is not well-formed HTTP")),
        }
        if received.len() >= LARGEST_HEAD {
            return Err(refuse(431, "the headers are too large"));
        }
        match read_more(stream, &mut received, give_up_at) {
            Some(0) if received.is_empty() => return Err(NotRead::NothingSent),
            Some(0) | None => return Err(refuse(400, "the request did not arrive in full")),
            Some(_) => {}
        }
    };
    let mut request = Request {
        method,
        path,
        headers,
        body: Vec::new(),
    };

    // The body's length. One plain Content-Length, or no body at all.
    if !matches!(request.header("transfer-encoding"), Ok(None)) {
        return Err(refuse(
            400,
            "Transfer-Encoding is not accepted; send a Content-Length",
        ));
    }
    if !matches!(request.header("host"), Ok(Some(_))) {
        return Err(refuse(400, "exactly one Host header is needed"));
    }
    let body_length = match request.header("content-length") {
        Ok(None) => 0,
        Ok(Some(digits)) => std::str::from_utf8(digits)
            .ok()
            .filter(|digits| {
                (1..=9).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit())
            })
            .and_then(|digits| digits.parse::<usize>().ok())
            .ok_or(refuse(400, "Content-Length must be plain digits"))?,
        Err(SentTwice) => return Err(refuse(400, "Content-Length was sent more than once")),
    };
    if body_length > largest_body {
        return Err(refuse(413, "the body is too large"));
    }
    match request.header("expect") {
        Ok(None) => {}
        Ok(Some(value)) if value.eq_ignore_ascii_case(b"100-continue") => {
            // The caller is waiting to be told it may send the body.
            if stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").is_err() {
                return Err(NotRead::NothingSent);
            }
        }
        Ok(Some(_)) | Err(SentTwice) => return Err(refuse(417, "that expectation cannot be met")),
    }

    // The body.
    let request_length = head_length
        .checked_add(body_length)
        .ok_or(refuse(413, "the body is too large"))?;
    while received.len() < request_length {
        match read_more(stream, &mut received, give_up_at) {
            Some(0) | None => return Err(refuse(400, "the request did not arrive in full")),
            Some(_) => {}
        }
    }
    if received.len() > request_length {
        return Err(refuse(
            400,
            "more was sent than the declared length; one request for each connection",
        ));
    }
    request.body = received
        .get(head_length..request_length)
        .unwrap_or_default()
        .to_vec();
    Ok(request)
}

/// The words that go with a status in a reply's first line. The gateway's
/// own replies use a few of them. The model door passes a provider's status
/// on, whichever it is, and one that has no words here gets a word that
/// says nothing.
pub fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        417 => "Expectation Failed",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        529 => "Overloaded",
        _ => "Status",
    }
}

/// Reads whatever arrives next into `received`. Gives the number of bytes:
/// 0 if the caller closed the connection, `None` on an error or when time is up.
fn read_more(stream: &mut TcpStream, received: &mut Vec<u8>, give_up_at: Instant) -> Option<usize> {
    let mut chunk = [0u8; 8192];
    loop {
        let left = give_up_at
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())?;
        stream.set_read_timeout(Some(left)).ok()?;
        match stream.read(&mut chunk) {
            Ok(count) => {
                received.extend_from_slice(chunk.get(..count)?);
                return Some(count);
            }
            // A read that a signal interrupted has not failed. It is made
            // again, within the same time.
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
    }
}

/// Writes the reply and closes the connection for writing. Errors are
/// ignored: the caller has gone, and what was decided is already recorded.
pub fn write_reply(stream: &mut TcpStream, reply: &Reply) {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\n",
        reply.status,
        status_text(reply.status)
    );
    if let Some((name, value)) = reply.extra_header {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if !reply.body.is_empty() {
        head.push_str("Content-Type: application/json\r\n");
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        reply.body.len()
    ));
    let _ = stream.set_write_timeout(Some(REQUEST_WAIT));
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&reply.body);
    let _ = stream.shutdown(std::net::Shutdown::Write);
}
