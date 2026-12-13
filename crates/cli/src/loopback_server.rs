//! A small HTTP server on this machine's loopback address, through which
//! the declared fakes and the scripted model answer while a run lasts.
//!
//! It is for the gateway alone: the gateway's agent door sends a tool's
//! requests to a fake, and its model door sends model calls to the scripted
//! model. Each request has a connection of its own and gets one answer with
//! its length, and the connection is closed. A request that is not well
//! formed, or is larger than its bound, is answered 400 and nothing else is
//! done with it. Nothing waits long: a connection has five seconds in all
//! to send its whole request. One request is answered at a time, so a
//! program that holds connections open can keep the gateway's requests
//! waiting; a run whose sends do not reach their fakes is not judged.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The most bytes of headers that are read.
const LONGEST_HEAD: usize = 16 * 1024;

/// How long a connection may take to send its whole request.
const WAIT_FOR_A_REQUEST: Duration = Duration::from_secs(5);

/// How often a listener looks whether it is to stop.
const LOOK_AGAIN: Duration = Duration::from_millis(20);

/// A request, as read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    /// With its query, if it has one.
    pub path: String,
    /// Each header's name in lower case, and its value.
    pub headers: Vec<(String, Vec<u8>)>,
    pub body: Vec<u8>,
}

impl Request {
    /// The values a header has, by its name in lower case.
    pub fn header(&self, name: &str) -> Vec<&[u8]> {
        self.headers
            .iter()
            .filter(|(found, _)| found == name)
            .map(|(_, value)| value.as_slice())
            .collect()
    }
}

/// An answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Answer {
    pub fn json(status: u16, body: String) -> Answer {
        Answer {
            status,
            content_type: "application/json",
            body: body.into_bytes(),
        }
    }
}

/// What answers each request.
pub type Handler = Arc<dyn Fn(Request) -> Answer + Send + Sync>;

/// A listener that answers until it is stopped.
pub struct Server {
    address: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    /// Listens on the loopback address at `port`, or at any free port if it
    /// is 0, and answers each request with `handler`, one at a time.
    pub fn start(port: u16, largest_body: usize, handler: Handler) -> Result<Server, String> {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .map_err(|error| format!("could not listen on 127.0.0.1:{port}: {error}"))?;
        let address = listener
            .local_addr()
            .map_err(|error| format!("could not tell where 127.0.0.1:{port} listens: {error}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("could not listen on 127.0.0.1:{port}: {error}"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            while !stopped.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => answer_one(stream, largest_body, &handler),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(LOOK_AGAIN);
                    }
                    Err(_) => std::thread::sleep(LOOK_AGAIN),
                }
            }
        });
        Ok(Server {
            address,
            stop,
            thread: Some(thread),
        })
    }

    pub fn port(&self) -> u16 {
        self.address.port()
    }

    /// Stops listening, once the request being answered is answered.
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

fn answer_one(mut stream: TcpStream, largest_body: usize, handler: &Handler) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_write_timeout(Some(WAIT_FOR_A_REQUEST));
    let deadline = Instant::now().checked_add(WAIT_FOR_A_REQUEST);
    let answer = match deadline
        .ok_or(())
        .and_then(|deadline| read_request(&mut stream, largest_body, deadline))
    {
        Ok(request) => handler(request),
        Err(()) => Answer::json(400, r#"{"refused":"not a request"}"#.to_owned()),
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        answer.status,
        reason(answer.status),
        answer.content_type,
        answer.body.len()
    );
    let _ = stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(&answer.body))
        .and_then(|()| stream.flush());
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        _ => "Refused",
    }
}

/// Reads some bytes, if they come before the deadline.
fn read_some(stream: &mut TcpStream, piece: &mut [u8], deadline: Instant) -> Result<usize, ()> {
    let left = deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
        .ok_or(())?;
    stream.set_read_timeout(Some(left)).map_err(|_| ())?;
    stream.read(piece).map_err(|_| ())
}

/// Reads one request, whole before the deadline: its head, then a body of
/// the length its one `Content-Length` says. Anything else is no request.
fn read_request(
    stream: &mut TcpStream,
    largest_body: usize,
    deadline: Instant,
) -> Result<Request, ()> {
    let mut bytes: Vec<u8> = Vec::new();
    let mut piece = [0u8; 4096];
    loop {
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut parsed = httparse::Request::new(&mut headers);
        match parsed.parse(&bytes) {
            Ok(httparse::Status::Complete(head_length)) => {
                let method = parsed.method.ok_or(())?.to_owned();
                let path = parsed.path.ok_or(())?.to_owned();
                let headers: Vec<(String, Vec<u8>)> = parsed
                    .headers
                    .iter()
                    .map(|header| (header.name.to_ascii_lowercase(), header.value.to_vec()))
                    .collect();
                let lengths: Vec<&Vec<u8>> = headers
                    .iter()
                    .filter(|(name, _)| name == "content-length")
                    .map(|(_, value)| value)
                    .collect();
                if headers.iter().any(|(name, _)| name == "transfer-encoding") {
                    return Err(());
                }
                let length = match lengths.as_slice() {
                    [] => 0,
                    [one] => std::str::from_utf8(one)
                        .ok()
                        .filter(|text| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
                        .and_then(|text| text.parse::<usize>().ok())
                        .ok_or(())?,
                    [_, _, ..] => return Err(()),
                };
                if length > largest_body {
                    return Err(());
                }
                let mut body: Vec<u8> = bytes.get(head_length..).ok_or(())?.to_vec();
                while body.len() < length {
                    let read = read_some(stream, &mut piece, deadline)?;
                    if read == 0 {
                        return Err(());
                    }
                    body.extend_from_slice(piece.get(..read).ok_or(())?);
                }
                if body.len() != length {
                    return Err(());
                }
                return Ok(Request {
                    method,
                    path,
                    headers,
                    body,
                });
            }
            Ok(httparse::Status::Partial) => {
                if bytes.len() >= LONGEST_HEAD {
                    return Err(());
                }
                let read = read_some(stream, &mut piece, deadline)?;
                if read == 0 {
                    return Err(());
                }
                bytes.extend_from_slice(piece.get(..read).ok_or(())?);
            }
            Err(_) => return Err(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(port: u16, raw: &[u8]) -> String {
        let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
            return String::new();
        };
        let _ = stream.write_all(raw);
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let mut answer = String::new();
        let _ = stream.read_to_string(&mut answer);
        answer
    }

    fn echo() -> Handler {
        Arc::new(|request: Request| {
            Answer::json(
                200,
                format!(
                    r#"{{"method":"{}","path":"{}","body":{}}}"#,
                    request.method,
                    request.path,
                    String::from_utf8_lossy(&request.body)
                ),
            )
        })
    }

    #[test]
    fn a_request_is_read_with_its_body_and_answered_with_a_length() -> Result<(), String> {
        let server = Server::start(0, 1024, echo())?;
        let answer = ask(
            server.port(),
            b"POST /read/look_up_order HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 18\r\n\r\n{\"order_id\":\"A-1\"}",
        );
        assert!(answer.starts_with("HTTP/1.1 200 OK\r\n"), "{answer}");
        assert!(answer.contains("Content-Length: "), "{answer}");
        assert!(
            answer.ends_with(
                r#"{"method":"POST","path":"/read/look_up_order","body":{"order_id":"A-1"}}"#
            ),
            "{answer}"
        );
        server.stop();
        Ok(())
    }

    #[test]
    fn a_request_that_is_not_well_formed_or_too_large_is_refused() -> Result<(), String> {
        let server = Server::start(0, 8, echo())?;
        for raw in [
            &b"POST /x HTTP/1.1\r\nContent-Length: 9\r\n\r\n123456789"[..],
            b"POST /x HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}",
            b"POST /x HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n",
            b"POST /x HTTP/1.1\r\nContent-Length: 4\r\n\r\n{}",
            b"not a request at all\r\n\r\n",
        ] {
            let answer = ask(server.port(), raw);
            assert!(answer.starts_with("HTTP/1.1 400 "), "{answer}");
        }
        server.stop();
        Ok(())
    }

    #[test]
    fn a_connection_that_sends_slowly_holds_the_server_five_seconds_at_most() -> Result<(), String>
    {
        let server = Server::start(0, 1024, echo())?;
        let port = server.port();
        let slow = std::thread::spawn(move || {
            if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) {
                // A byte each half second, and the head never ends.
                for byte in b"POST /x HTTP/1.1\r\nHost: 127.0.0.1\r\nX: " {
                    if stream.write_all(&[*byte]).is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            }
        });
        std::thread::sleep(Duration::from_millis(200));
        let started = Instant::now();
        let answer = ask(port, b"POST /x HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}");
        let took = started.elapsed();
        assert!(answer.starts_with("HTTP/1.1 200 "), "{answer}");
        assert!(took < Duration::from_secs(7), "{took:?}");
        let _ = slow.join();
        server.stop();
        Ok(())
    }

    #[test]
    fn a_port_that_is_taken_is_not_shared() -> Result<(), String> {
        let first = Server::start(0, 8, echo())?;
        assert!(Server::start(first.port(), 8, echo()).is_err());
        first.stop();
        Ok(())
    }
}
