//! Serves the page on this machine alone.
//!
//! The server listens on the loopback address and nowhere else. It
//! answers one kind of request: a `GET` for the page, or for its
//! stylesheet, under a path that begins with a token it made itself and
//! printed once when it started. The token is the only thing that lets
//! anyone in: another account on this machine can reach the port, and
//! cannot guess 128 random bits.
//!
//! **It shows and does nothing else.** No request changes anything, and
//! no request is read beyond its headers. The files are read again for
//! every page, so the page is as new as the files.
//!
//! **A web page elsewhere cannot use it.** A request must name this
//! server by its loopback address in `Host`, which a page that was given
//! another name for the same address does not do. The answers say that
//! no other page may frame them or read them, carry no script, and tell
//! the browser to load nothing but the one stylesheet.

use crate::files::{self, Asked};
use crate::page::{self, Style};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The most bytes of a request that are read. A request for the page is
/// a few hundred.
const LARGEST_REQUEST: usize = 8 * 1024;

/// How long a connection has to send its request, in all, and then as
/// long again to take its answer.
const PATIENCE: Duration = Duration::from_secs(5);

/// Held while a page is counted and written, so that one page at a time
/// takes the memory that counting takes (`docs/decisions/0039`). It
/// guards no data: a thread that stopped while holding it left nothing
/// half done.
static ONE_PAGE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// The most connections that are answered at one time. One more is
/// closed unanswered.
const MOST_AT_ONCE: usize = 8;

/// What every answer says beside its content.
const HEADERS_OF_EVERY_ANSWER: &str = "Connection: close\r\n\
Cache-Control: no-store\r\n\
Content-Security-Policy: default-src 'none'; style-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n\
Cross-Origin-Resource-Policy: same-origin\r\n\
Referrer-Policy: no-referrer\r\n\
X-Content-Type-Options: nosniff\r\n\
X-Frame-Options: DENY\r\n";

/// What a request asks for, once it is known to be one this server
/// answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wanted {
    ThePage,
    TheStylesheet,
}

/// Why a request is not answered with content.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Not a whole request, or not one that can be read.
    NotARequest,
    /// Not a `GET`.
    NotAGet,
    /// It does not name this server by its loopback address.
    AnotherHost,
    /// Not the token's path, or nothing this server has under it.
    NotFound,
}

/// Reads a request's headers and says what it wants. `token` is the
/// server's own, and `port` the one it listens on.
pub fn wanted(request: &[u8], token: &str, port: u16) -> Result<Wanted, Refused> {
    let mut headers = [httparse::EMPTY_HEADER; 32];
    let mut parsed = httparse::Request::new(&mut headers);
    match parsed.parse(request) {
        Ok(httparse::Status::Complete(_)) => {}
        Ok(httparse::Status::Partial) | Err(_) => return Err(Refused::NotARequest),
    }
    if parsed.method != Some("GET") {
        return Err(Refused::NotAGet);
    }
    let mut hosts = parsed
        .headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case("host"));
    let host = hosts.next().ok_or(Refused::AnotherHost)?.value;
    let named_once = hosts.next().is_none();
    let is_this_server = [format!("127.0.0.1:{port}"), format!("localhost:{port}")]
        .iter()
        .any(|name| name.as_bytes() == host);
    if !named_once || !is_this_server {
        return Err(Refused::AnotherHost);
    }
    // The path is `/`, the token, `/`, and what is asked for under it.
    let under_the_token = parsed
        .path
        .and_then(|path| path.strip_prefix('/'))
        .and_then(|path| path.split_once('/'))
        .filter(|(given, _)| same(given.as_bytes(), token.as_bytes()))
        .map(|(_, rest)| rest);
    match under_the_token {
        Some("") => Ok(Wanted::ThePage),
        Some("style.css") => Ok(Wanted::TheStylesheet),
        Some(_) | None => Err(Refused::NotFound),
    }
}

/// Whether two texts are the same, in a time that does not depend on
/// where they first differ.
fn same(given: &[u8], own: &[u8]) -> bool {
    if given.len() != own.len() {
        return false;
    }
    given
        .iter()
        .zip(own)
        .fold(0_u8, |differing, (given, own)| differing | (given ^ own))
        == 0
}

/// A whole answer: its first line, its headers and its content.
fn answer(status: &str, kind: &str, content: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{HEADERS_OF_EVERY_ANSWER}\r\n{content}",
        content.len()
    )
    .into_bytes()
}

/// The answer to a request.
pub fn answer_to(request: &[u8], token: &str, port: u16, asked: &Asked) -> Vec<u8> {
    const TEXT: &str = "text/plain; charset=utf-8";
    match wanted(request, token, port) {
        Ok(Wanted::TheStylesheet) => answer("200 OK", "text/css; charset=utf-8", page::STYLE),
        Ok(Wanted::ThePage) => {
            let _one_at_a_time = ONE_PAGE_AT_A_TIME
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match files::numbers(asked) {
                Ok(families) => answer(
                    "200 OK",
                    "text/html; charset=utf-8",
                    &page::page(&families, Style::Beside),
                ),
                // The reason names a file and what is wrong with it. It is
                // sent as plain text, which a browser shows and does not
                // read as a page.
                Err(reason) => answer(
                    "500 Internal Server Error",
                    TEXT,
                    &format!("The numbers could not be counted: {reason}\n"),
                ),
            }
        }
        Err(Refused::NotAGet) => answer("405 Method Not Allowed", TEXT, "Only GET is answered.\n"),
        Err(Refused::NotARequest) => answer(
            "400 Bad Request",
            TEXT,
            "Not a request this server reads.\n",
        ),
        // The same answer whether the token was wrong, the path, or the
        // name the server was called by.
        Err(Refused::AnotherHost | Refused::NotFound) => {
            answer("404 Not Found", TEXT, "Nothing here.\n")
        }
    }
}

/// Reads a request as far as the empty line that ends its headers.
/// Nothing if it does not come in time, is cut short or is too large.
fn request_of(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let began = Instant::now();
    let mut request = Vec::new();
    let mut piece = [0_u8; 1024];
    loop {
        let left = PATIENCE
            .checked_sub(began.elapsed())
            .filter(|left| !left.is_zero())?;
        stream.set_read_timeout(Some(left)).ok()?;
        let read = stream.read(&mut piece).ok()?;
        if read == 0 {
            return None;
        }
        request.extend_from_slice(piece.get(..read)?);
        if request.len() > LARGEST_REQUEST {
            return None;
        }
        if request.windows(4).any(|four| four == b"\r\n\r\n") {
            return Some(request);
        }
    }
}

/// Answers one connection and closes it.
fn serve_one(mut stream: TcpStream, token: &str, port: u16, asked: &Asked) {
    let answer = match request_of(&mut stream) {
        Some(request) => answer_to(&request, token, port, asked),
        None => return,
    };
    if send(&mut stream, &answer).is_none() {
        // Not all of it was taken in time. Nobody is there to be told.
    }
}

/// Sends the answer, all of it within `PATIENCE`, or as much of it as was
/// taken by then.
fn send(stream: &mut TcpStream, answer: &[u8]) -> Option<()> {
    let began = Instant::now();
    let mut rest = answer;
    while !rest.is_empty() {
        let left = PATIENCE
            .checked_sub(began.elapsed())
            .filter(|left| !left.is_zero())?;
        stream.set_write_timeout(Some(left)).ok()?;
        let written = stream.write(rest).ok().filter(|written| *written > 0)?;
        rest = rest.get(written..)?;
    }
    Some(())
}

/// Listens on the loopback address and serves until the program is
/// stopped. `announce` is handed the page's address once, before the
/// first connection is taken.
pub fn serve(
    port: u16,
    asked: Asked,
    announce: impl FnOnce(&str) -> Result<(), String>,
) -> Result<(), String> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map_err(|error| {
        format!("port {port} of this machine's loopback address could not be listened on: {error}")
    })?;
    let port = listener
        .local_addr()
        .map_err(|error| format!("the port that was taken is not known: {error}"))?
        .port();
    let token = token()?;
    announce(&format!("http://127.0.0.1:{port}/{token}/"))?;

    let (token, asked) = (Arc::new(token), Arc::new(asked));
    let at_once = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            continue;
        };
        if at_once.fetch_add(1, Ordering::SeqCst) >= MOST_AT_ONCE {
            at_once.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let (token, asked, place) = (Arc::clone(&token), Arc::clone(&asked), Arc::clone(&at_once));
        let started = std::thread::Builder::new().spawn(move || {
            serve_one(stream, &token, port, &asked);
            place.fetch_sub(1, Ordering::SeqCst);
        });
        if started.is_err() {
            // No thread could be started. The connection was dropped with
            // the closure that held it, and its place is given back here,
            // since nothing ran that could have.
            at_once.fetch_sub(1, Ordering::SeqCst);
        }
    }
    Ok(())
}

/// A token of 128 random bits from the operating system, as 32
/// hexadecimal digits. An error means no token: the server does not
/// start with anything weaker.
fn token() -> Result<String, String> {
    let mut bytes = [0_u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|error| format!("no random bytes could be read for the page's token: {error}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";
    const PORT: u16 = 8123;

    fn get(path: &str, host: &str) -> Vec<u8> {
        format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nAccept: */*\r\n\r\n").into_bytes()
    }

    #[test]
    fn the_page_and_its_stylesheet_are_under_the_token() {
        let page = get(&format!("/{TOKEN}/"), "127.0.0.1:8123");
        assert_eq!(wanted(&page, TOKEN, PORT), Ok(Wanted::ThePage));
        let by_name = get(&format!("/{TOKEN}/"), "localhost:8123");
        assert_eq!(wanted(&by_name, TOKEN, PORT), Ok(Wanted::ThePage));
        let style = get(&format!("/{TOKEN}/style.css"), "127.0.0.1:8123");
        assert_eq!(wanted(&style, TOKEN, PORT), Ok(Wanted::TheStylesheet));
    }

    #[test]
    fn nothing_is_found_without_the_whole_token() {
        let paths = [
            "/".to_owned(),
            "//".to_owned(),
            "/style.css".to_owned(),
            format!("/{TOKEN}"),
            format!("/{}/", &TOKEN[..31]),
            format!("/{TOKEN}0/"),
            format!("/{}/", TOKEN.to_uppercase()),
            format!("/{}/", "0".repeat(32)),
            format!("/{TOKEN}/other"),
            format!("/{TOKEN}/style.css/"),
            format!("/{TOKEN}/../{TOKEN}/"),
            format!("/x/{TOKEN}/"),
            format!("{TOKEN}/"),
            format!("http://127.0.0.1:8123/{TOKEN}/"),
            format!("/{TOKEN}/?a=b"),
        ];
        for path in paths {
            assert_eq!(
                wanted(&get(&path, "127.0.0.1:8123"), TOKEN, PORT),
                Err(Refused::NotFound),
                "{path}"
            );
        }
    }

    #[test]
    fn a_request_that_names_another_host_is_not_answered() {
        let path = format!("/{TOKEN}/");
        for host in [
            "attacker.example:8123",
            "127.0.0.1",
            "127.0.0.1:8124",
            "localhost",
            "127.0.0.1:8123.attacker.example",
            "[::1]:8123",
            "",
        ] {
            assert_eq!(
                wanted(&get(&path, host), TOKEN, PORT),
                Err(Refused::AnotherHost),
                "{host}"
            );
        }
        // No name at all, and two names.
        let none = format!("GET {path} HTTP/1.1\r\n\r\n").into_bytes();
        assert_eq!(wanted(&none, TOKEN, PORT), Err(Refused::AnotherHost));
        let two = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:8123\r\nHost: attacker.example\r\n\r\n"
        )
        .into_bytes();
        assert_eq!(wanted(&two, TOKEN, PORT), Err(Refused::AnotherHost));
    }

    #[test]
    fn only_a_get_is_answered() {
        for method in ["POST", "PUT", "DELETE", "HEAD", "OPTIONS", "get"] {
            let request =
                format!("{method} /{TOKEN}/ HTTP/1.1\r\nHost: 127.0.0.1:8123\r\n\r\n").into_bytes();
            assert_eq!(
                wanted(&request, TOKEN, PORT),
                Err(Refused::NotAGet),
                "{method}"
            );
        }
    }

    #[test]
    fn what_is_no_whole_request_is_refused() {
        for request in [
            &b""[..],
            b"GET",
            b"GET / HTTP/1.1\r\nHost: 127.0.0.1:8123\r\n",
            b"\x00\x01\x02\r\n\r\n",
            b"GET /\r\n\r\n",
        ] {
            assert_eq!(
                wanted(request, TOKEN, PORT),
                Err(Refused::NotARequest),
                "{request:?}"
            );
        }
    }

    #[test]
    fn every_answer_tells_the_browser_to_load_and_run_nothing() {
        let asked = Asked::default();
        let requests = [
            get(&format!("/{TOKEN}/"), "127.0.0.1:8123"),
            get(&format!("/{TOKEN}/style.css"), "127.0.0.1:8123"),
            get("/", "127.0.0.1:8123"),
            get(&format!("/{TOKEN}/"), "attacker.example"),
            b"POST / HTTP/1.1\r\nHost: 127.0.0.1:8123\r\n\r\n".to_vec(),
            b"nothing".to_vec(),
        ];
        for request in requests {
            let answer =
                String::from_utf8(answer_to(&request, TOKEN, PORT, &asked)).unwrap_or_default();
            let (head, content) = answer.split_once("\r\n\r\n").unwrap_or_default();
            assert!(head.starts_with("HTTP/1.1 "), "{head}");
            for header in [
                "Content-Security-Policy: default-src 'none'; style-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
                "X-Content-Type-Options: nosniff",
                "X-Frame-Options: DENY",
                "Referrer-Policy: no-referrer",
                "Cache-Control: no-store",
                "Cross-Origin-Resource-Policy: same-origin",
                "Connection: close",
            ] {
                assert!(head.contains(header), "{header} is missing from: {head}");
            }
            assert!(
                head.contains(&format!("Content-Length: {}", content.len())),
                "{head}"
            );
            assert!(!head.contains("Access-Control-"), "{head}");
            assert!(!head.contains("Set-Cookie"), "{head}");
        }
    }

    #[test]
    fn a_wrong_token_and_a_wrong_host_get_the_same_answer() {
        let asked = Asked::default();
        let wrong_token = answer_to(
            &get(&format!("/{}/", "f".repeat(32)), "127.0.0.1:8123"),
            TOKEN,
            PORT,
            &asked,
        );
        let wrong_host = answer_to(
            &get(&format!("/{TOKEN}/"), "attacker.example:8123"),
            TOKEN,
            PORT,
            &asked,
        );
        let wrong_path = answer_to(
            &get(&format!("/{TOKEN}/other"), "127.0.0.1:8123"),
            TOKEN,
            PORT,
            &asked,
        );
        assert_eq!(wrong_token, wrong_host);
        assert_eq!(wrong_token, wrong_path);
        assert!(wrong_token.starts_with(b"HTTP/1.1 404 "));
    }

    #[test]
    fn two_texts_are_the_same_only_if_every_byte_is() {
        assert!(same(b"abc", b"abc"));
        assert!(!same(b"abc", b"abd"));
        assert!(!same(b"abc", b"ab"));
        assert!(!same(b"", b"a"));
        assert!(same(b"", b""));
    }

    #[test]
    fn a_token_is_32_hexadecimal_digits_and_no_two_are_alike() {
        let (first, second) = (token().unwrap_or_default(), token().unwrap_or_default());
        assert_eq!(first.len(), 32);
        assert!(
            first
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        );
        assert_ne!(first, second);
    }
}
