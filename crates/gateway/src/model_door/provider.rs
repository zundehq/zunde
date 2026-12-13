//! Sending a model call on to the model's provider, and passing the reply
//! back as it arrives.
//!
//! This is the only code that puts the model's key on a request, and it
//! takes a [`ModelPermit`]: no call is sent on that did not reserve its
//! room first.
//!
//! **What goes to the provider** is the request's body as it was read and
//! checked, byte for byte, under headers of the gateway's own making: the
//! key, the content type, the API version, and the beta features the call
//! named that are on the provider's list. Nothing else a sandbox sent goes
//! on, and `Accept-Encoding: identity` keeps the reply readable.
//!
//! **What comes back** is passed to the sandbox as it arrives, again under
//! headers of the gateway's own making. On its way each piece is shown to
//! the [`UsageReader`], which reads what the call used, and to the
//! [`KeyWatch`], which ends the reply if the model's key is in it
//! (invariant 10). The reply ends early as well when the session's time is
//! up, when the session was ended, when the provider falls silent, and when
//! the sandbox has gone. Whenever it ends early the connection to the
//! provider is closed, so that the model stops; a stream that did not reach
//! its end then counts as the most it could have used of the tokens out
//! (`core/src/model_call.rs`).
//!
//! **The end of a reply is held back until the call is counted.** The last
//! bytes and the mark of the end are handed to the caller of [`send_on`],
//! who sends them after the count is written ([`LastWords`]).
//!
//! The provider is the host that the operator's file names, reached over
//! TLS (`tls.rs`), or a port of this machine, reached over plain HTTP: the
//! fake provider of the tests. See `contracts/model-provider.md`.

use std::collections::BTreeMap;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use platform_core::json::Json;
use platform_core::model_call::{CutOff, Ended, Heard, ModelPermit, SentOn, UsageReader};
use platform_core::secret::Secret;
use platform_core::session::{self, Session};
use platform_core::tool_contract::CredentialName;

use super::tls::{self, Secured, Tls};
use super::{STOP, refusal};
use crate::clock;
use crate::gateway::Gateway;
use crate::http;
use crate::private_path::only_this_account_can_change;

/// How long the provider has to take the connection.
const CONNECT_WAIT: Duration = Duration::from_secs(10);
/// How long one write may take, to the provider or to the sandbox.
const WRITE_WAIT: Duration = Duration::from_secs(10);
/// How long the provider may send nothing before the reply is given up. A
/// reply that is not streamed says nothing until it is whole, so this is
/// long.
const LONGEST_SILENCE: Duration = Duration::from_secs(600);
/// How long a call under way lets pass before it asks again whether its
/// session still runs. It asks between two waits on the provider, and a
/// wait is no longer than this, so two looks are one to two seconds apart.
const LOOKS_AT_THE_SESSION_EVERY: Duration = Duration::from_secs(1);
const LARGEST_HEAD: usize = 16_384;
const MOST_HEADERS: usize = 64;
/// The most beta features a provider's file may list.
const MOST_BETA_FEATURES: usize = 32;

/// Where model calls are sent on, and under what. Read once, when the
/// gateway starts, from the file the operator names
/// (`contracts/model-provider.md`).
pub struct ModelProvider {
    /// Where model calls are sent on to.
    pub at: At,
    /// The file of trusted roots a provider's certificate must lead back
    /// to, if the operator's file names one. `None`: the machine's own.
    pub roots: Option<PathBuf>,
    /// The name of the model's key in the vault.
    pub credential: CredentialName,
    /// The one `anthropic-version` a call may name, and the one sent on.
    pub api_version: String,
    /// The beta features a call may name. A call that names another is
    /// refused.
    pub beta_features: Vec<String>,
}

/// Where a provider's file says model calls are sent on to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum At {
    /// The provider's own name. Calls go over TLS to port 443 of the
    /// address that name has.
    Host(String),
    /// A provider of this name that answers over TLS at a port of this
    /// machine: something that stands in for the provider, as the tests'
    /// fake does. The name is not looked up, and the certificate must be
    /// made out to it all the same.
    HostOnThisMachine { host: String, port: u16 },
    /// A port of this machine, over plain HTTP: where a test's fake
    /// provider listens when the test is not about TLS.
    LoopbackPort(u16),
}

/// How the provider is reached. Made once, when the gateway starts.
pub enum Reach {
    /// TLS to a provider of this name: at the address the name has, or at
    /// this port of this machine.
    Tls {
        host: String,
        on_this_machine: Option<u16>,
        tls: Tls,
    },
    /// Plain HTTP to a port of this machine.
    ThisMachine(u16),
}

impl Reach {
    /// What it takes to reach this provider. For one that has a name that
    /// is the trusted roots, which are read here: a gateway that could not
    /// check a provider's certificate does not start. The file of roots
    /// says whom the gateway takes for the provider, so it must be one
    /// that only this account can change.
    pub fn of(provider: &ModelProvider) -> Result<Reach, String> {
        let (host, on_this_machine) = match &provider.at {
            At::Host(host) => (host, None),
            At::HostOnThisMachine { host, port } => (host, Some(*port)),
            At::LoopbackPort(port) => return Ok(Reach::ThisMachine(*port)),
        };
        let roots = provider
            .roots
            .as_deref()
            .unwrap_or(Path::new(tls::THE_MACHINES_ROOTS));
        only_this_account_can_change(roots)?;
        Ok(Reach::Tls {
            host: host.clone(),
            on_this_machine,
            tls: Tls::with_roots_from(roots)?,
        })
    }
}

/// The member that may be left out: the file of trusted roots.
const ROOTS: &str = "roots";

/// The members a model provider's file must have. Beside them it may have
/// `roots`. Any other refuses the file.
const NEEDED: [&str; 5] = [
    "format_version",
    "at",
    "credential",
    "api_version",
    "beta_features",
];

impl ModelProvider {
    /// Reads the operator's file. The version and the features go into
    /// headers as they are written here, so each is held to letters,
    /// digits, `-`, `.` and `_`.
    pub fn from_json(declared: &Json) -> Result<ModelProvider, String> {
        let members = declared
            .as_object()
            .ok_or("the file must be a JSON object")?;
        if let Some(unknown) = members
            .keys()
            .find(|name| !NEEDED.contains(&name.as_str()) && name.as_str() != ROOTS)
        {
            return Err(format!("`{unknown}` is not a member of the format"));
        }
        if members
            .get("format_version")
            .and_then(Json::as_whole_number)
            != Some(1)
        {
            return Err("it must say \"format_version\": 1".to_owned());
        }
        let at = members
            .get("at")
            .and_then(Json::as_object)
            .and_then(where_it_says)
            .ok_or(
                "it must say where model calls go, in \"at\": {\"host\": NAME}, the provider's own name; \
                 {\"loopback_port\": N}, a port of this machine; or both, for a provider of that name \
                 at that port of this machine",
            )?;
        let roots = match members.get(ROOTS) {
            None => None,
            Some(file) => Some(
                file.as_str()
                    .map(Path::new)
                    .filter(|file| file.is_absolute())
                    .map(Path::to_path_buf)
                    .ok_or("\"roots\" must be the whole path of a file of trusted roots")?,
            ),
        };
        if roots.is_some() && matches!(at, At::LoopbackPort(_)) {
            return Err(
                "\"roots\" is for a provider that has a name: a port of this machine alone is \
                 reached without TLS, and no certificate is looked at"
                    .to_owned(),
            );
        }
        let credential = members
            .get("credential")
            .and_then(Json::as_str)
            .and_then(CredentialName::new)
            .ok_or("it must name the model's key in the vault, in \"credential\"")?;
        let api_version = members
            .get("api_version")
            .and_then(Json::as_str)
            .filter(|version| is_plain(version))
            .ok_or(
                "it must give \"api_version\" in letters, digits, - . and _, at most 64 of them",
            )?
            .to_owned();
        let Some(Json::Array(listed)) = members.get("beta_features") else {
            return Err("it must list \"beta_features\"; the list may be empty".to_owned());
        };
        if listed.len() > MOST_BETA_FEATURES {
            return Err(format!(
                "it lists more than {MOST_BETA_FEATURES} beta features"
            ));
        }
        let mut beta_features: Vec<String> = Vec::new();
        for feature in listed {
            let feature = feature.as_str().filter(|feature| is_plain(feature)).ok_or(
                "each beta feature must be given in letters, digits, - . and _, at most 64 of them",
            )?;
            if beta_features.iter().any(|known| known == feature) {
                return Err(format!("it names the beta feature {feature} twice"));
            }
            beta_features.push(feature.to_owned());
        }
        Ok(ModelProvider {
            at,
            roots,
            credential,
            api_version,
            beta_features,
        })
    }
}

/// Reads the `at` of a provider's file: a host, a port of this machine, or
/// both. `None` if it says anything else, or either is not right.
fn where_it_says(at: &BTreeMap<String, Json>) -> Option<At> {
    if at
        .keys()
        .any(|name| name != "host" && name != "loopback_port")
    {
        return None;
    }
    let host = match at.get("host") {
        None => None,
        Some(name) => Some(
            name.as_str()
                .filter(|name| is_a_hosts_name(name))?
                .to_owned(),
        ),
    };
    let port = match at.get("loopback_port") {
        None => None,
        Some(port) => Some(
            port.as_whole_number()
                .and_then(|port| u16::try_from(port).ok())
                .filter(|port| *port != 0)?,
        ),
    };
    match (host, port) {
        (Some(host), None) => Some(At::Host(host)),
        (Some(host), Some(port)) => Some(At::HostOnThisMachine { host, port }),
        (None, Some(port)) => Some(At::LoopbackPort(port)),
        (None, None) => None,
    }
}

/// A provider's name as it is written in the file: two or more labels
/// joined by `.`, each of 1 to 63 lower-case letters, digits and `-` with
/// no `-` at either end, 253 bytes at most, and one that the TLS library
/// takes for the name of a host: its last label is no number, written in
/// tens or in sixteens. So it is a name and never an address in numbers:
/// the provider's certificate is checked against it.
fn is_a_hosts_name(name: &str) -> bool {
    let labels: Vec<&str> = name.split('.').collect();
    name.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
        && tls::takes_the_name(name)
}

/// Text that can stand in a header as it is: 1 to 64 letters, digits,
/// `-`, `.` and `_`.
fn is_plain(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_'))
}

/// A model call that passed every check of the door's.
pub struct Checked<'call> {
    pub session: &'call Session,
    /// The form of the path it goes to: one of the door's own two.
    pub path: &'static str,
    /// The body, as it was read and checked.
    pub body: &'call [u8],
    /// The beta features it names, in the provider's list's own words.
    pub beta_features: &'call str,
    pub streamed: bool,
}

/// Sends one model call on and passes its reply back to `to_sandbox`, all
/// but its end. The end is in the [`LastWords`], which the caller sends
/// once the call is counted.
pub fn send_on<'door>(
    gateway: &Gateway,
    provider: &ModelProvider,
    reach: &Reach,
    permit: ModelPermit,
    call: &Checked,
    to_sandbox: &'door mut TcpStream,
) -> (SentOn, Ended, LastWords<'door>) {
    // The permit is used up before the first byte leaves.
    let sent_on = permit.spend();
    let mut reader = UsageReader::new(call.streamed);
    let mut to_sandbox = ToSandbox {
        stream: to_sandbox,
        begun: false,
    };
    let (heard, passed) = exchange(gateway, provider, reach, call, &mut to_sandbox, &mut reader);
    let (cut_off, end_of_the_reply) = match passed {
        Ok(end_of_the_reply) => (None, Some(end_of_the_reply)),
        Err(cut_off) => (Some(cut_off), None),
    };
    // If nothing of the provider's reply went to the sandbox, the gateway
    // says why, in its own words.
    let own_reply = (!to_sandbox.begun).then(|| match cut_off {
        Some(CutOff::SessionOver) => refusal(
            403,
            "permission_error",
            "the session is over, or this gateway could not tell that it still runs; no reply to the model call is passed on",
            STOP,
        ),
        Some(
            CutOff::ProviderNotReached
            | CutOff::ProviderBroke
            | CutOff::KeyInReply
            | CutOff::CallerGone,
        )
        | None => refusal(
            502,
            "api_error",
            "the model's provider gave no reply that this gateway could pass on",
            None,
        ),
    });
    (
        sent_on,
        Ended {
            heard,
            usage: reader.finish(),
            cut_off,
        },
        LastWords {
            to_sandbox,
            end_of_the_reply,
            own_reply,
        },
    )
}

/// What the sandbox is still owed when a call has ended. It is sent once
/// the call is counted, so that a caller that was told its call has ended,
/// and asks again at once, finds that call counted.
pub struct LastWords<'door> {
    to_sandbox: ToSandbox<'door>,
    /// The last bytes of a reply that was passed on to its end. `None` if
    /// the reply was cut off: it then gets no end, and the connection is
    /// closed as it stands.
    end_of_the_reply: Option<Vec<u8>>,
    /// The gateway's own reply, if nothing of the provider's went to the
    /// sandbox.
    own_reply: Option<http::Reply>,
}

impl LastWords<'_> {
    /// Sends them. An error means the sandbox has gone, and changes
    /// nothing: the call is counted already.
    pub fn send(mut self) {
        if let Some(own_reply) = &self.own_reply {
            http::write_reply(self.to_sandbox.stream, own_reply);
        } else if let Some(end_of_the_reply) = &self.end_of_the_reply {
            let _ = self
                .to_sandbox
                .chunk(end_of_the_reply)
                .and_then(|()| self.to_sandbox.end());
        }
    }
}

fn exchange(
    gateway: &Gateway,
    provider: &ModelProvider,
    reach: &Reach,
    call: &Checked,
    to_sandbox: &mut ToSandbox,
    reader: &mut UsageReader,
) -> (Heard, Result<Vec<u8>, CutOff>) {
    let Some(key) = gateway.vault.credential(&provider.credential) else {
        return (Heard::NeverSent, Err(CutOff::ProviderNotReached));
    };
    // The session's time is the call's time.
    let Some(time_up_at) = clock::now()
        .and_then(|now| call.session.time_left(now))
        .and_then(|left| Instant::now().checked_add(Duration::from_millis(left)))
    else {
        return (Heard::NeverSent, Err(CutOff::SessionOver));
    };

    // To a host, the handshake has ended before anything of the call is
    // written: the provider has shown a certificate for its name that
    // checks, or there is no connection and nothing was sent.
    let (opened, named) = match reach {
        Reach::Tls {
            host,
            on_this_machine,
            tls,
        } => (
            tls.connect(host, *on_this_machine, CONNECT_WAIT)
                .map(|secured| ToProvider::Tls(Box::new(secured))),
            host.clone(),
        ),
        Reach::ThisMachine(port) => (
            TcpStream::connect_timeout(
                &SocketAddr::from((Ipv4Addr::LOCALHOST, *port)),
                CONNECT_WAIT,
            )
            .ok()
            .map(ToProvider::Plain),
            format!("127.0.0.1:{port}"),
        ),
    };
    let Some(mut to_provider) = opened else {
        return (Heard::NeverSent, Err(CutOff::ProviderNotReached));
    };
    if to_provider
        .socket()
        .set_write_timeout(Some(WRITE_WAIT))
        .is_err()
    {
        return (Heard::NeverSent, Err(CutOff::ProviderNotReached));
    }
    // Reaching the provider took time. If the session ran out or was
    // ended meanwhile, nothing of the call is written, and no key.
    let runs_on = clock::now().and_then(|now| {
        gateway.with_store(|store| session::still_running(store, &call.session.id, now))
    });
    if runs_on != Some(true) || tls::time_left(time_up_at).is_none() {
        return (Heard::NeverSent, Err(CutOff::SessionOver));
    }

    // The key goes into the request and nowhere else.
    let beta_features = if call.beta_features.is_empty() {
        String::new()
    } else {
        format!("Anthropic-Beta: {}\r\n", call.beta_features)
    };
    let mut head = format!(
        "POST {} HTTP/1.1\r\nHost: {named}\r\nContent-Type: application/json\r\n\
         Anthropic-Version: {}\r\n{beta_features}Accept-Encoding: identity\r\n\
         Content-Length: {}\r\nConnection: close\r\nX-Api-Key: ",
        call.path,
        provider.api_version,
        call.body.len()
    )
    .into_bytes();
    head.extend_from_slice(key.expose().as_bytes());
    head.extend_from_slice(b"\r\n\r\n");
    // From the first byte written, the call may have reached the provider.
    // While it is written the session is looked at every second or two, as
    // while the reply is read: one that the operator ended gets no more of
    // its call written.
    let mut looked_at_the_session = Instant::now();
    let mut session_over = false;
    let mut goes_on = || {
        if looked_at_the_session.elapsed() < LOOKS_AT_THE_SESSION_EVERY {
            return true;
        }
        looked_at_the_session = Instant::now();
        let running = clock::now().and_then(|now| {
            gateway.with_store(|store| session::still_running(store, &call.session.id, now))
        });
        session_over = running != Some(true);
        !session_over
    };
    let mut waits = tls::WriteWaits::new(
        time_up_at,
        WRITE_WAIT,
        LOOKS_AT_THE_SESSION_EVERY,
        &mut goes_on,
    );
    let written = to_provider
        .send(&head, &mut waits)
        .and_then(|()| to_provider.send(call.body, &mut waits));
    if written.is_err() {
        let cut_off = if session_over || tls::time_left(time_up_at).is_none() {
            CutOff::SessionOver
        } else {
            CutOff::ProviderBroke
        };
        return (Heard::Nothing, Err(cut_off));
    }

    let mut from_provider = FromProvider {
        stream: to_provider,
        gateway,
        session: call.session,
        time_up_at,
        looked_at_the_session: Instant::now(),
        last_heard: Instant::now(),
    };
    let mut more = |received: &mut Vec<u8>| from_provider.read_more(received);
    let mut received = Vec::new();
    let head = match read_head(&mut received, &mut more) {
        Ok(head) => head,
        Err(cut_off) => return (Heard::Nothing, Err(cut_off)),
    };
    let heard = Heard::Status(head.status);
    // A reply that is not one of a model's two kinds, or whose framing is
    // not plain, is not passed on. Its status was heard all the same, and
    // what the call counts as goes by it.
    let Some(shape) = head.shape else {
        return (heard, Err(CutOff::ProviderBroke));
    };
    let mut watch = KeyWatch::new(key);
    if shape
        .passed_on
        .iter()
        .any(|(_, value)| watch.is_in(value.as_bytes()))
    {
        eprintln!(
            "gateway: a model's reply held the model's key in a header and was not passed on"
        );
        return (heard, Err(CutOff::KeyInReply));
    }
    if to_sandbox.begin(head.status, &shape).is_err() {
        return (heard, Err(CutOff::CallerGone));
    }

    let mut body = Body::new(shape.framing);
    loop {
        let piece = match body.next_piece(&mut received, &mut more) {
            Ok(Some(piece)) => piece,
            Ok(None) => break,
            Err(cut_off) => return (heard, Err(cut_off)),
        };
        // The usage is read from everything that arrived, passed on or not.
        reader.pass(&piece);
        let Some(may_go_on) = watch.pass(&piece) else {
            eprintln!("gateway: a model's reply held the model's key and was cut off");
            return (heard, Err(CutOff::KeyInReply));
        };
        if to_sandbox.chunk(&may_go_on).is_err() {
            return (heard, Err(CutOff::CallerGone));
        }
    }
    // The reply reached its end. Its last bytes, which the watch held
    // back, and the mark of the end go to the sandbox once the call is
    // counted ([`LastWords`]).
    (heard, Ok(watch.finish()))
}

/// The connection to the provider: TLS to its own name, or plain to a port
/// of this machine.
enum ToProvider {
    Tls(Box<Secured>),
    Plain(TcpStream),
}

impl ToProvider {
    /// The socket underneath, whose waits are set from here.
    fn socket(&self) -> &TcpStream {
        match self {
            ToProvider::Tls(secured) => &secured.sock,
            ToProvider::Plain(socket) => socket,
        }
    }

    /// Writes all of `bytes` to the provider, a step at a time, within
    /// `waits`, however little the provider takes at a time.
    fn send(&mut self, bytes: &[u8], waits: &mut tls::WriteWaits<'_>) -> io::Result<()> {
        match self {
            ToProvider::Tls(secured) => tls::send_within(secured, bytes, waits),
            ToProvider::Plain(socket) => {
                let mut rest = bytes;
                while !rest.is_empty() {
                    socket.set_write_timeout(Some(waits.next()?))?;
                    match socket.write(rest) {
                        Ok(0) => return Err(ErrorKind::WriteZero.into()),
                        Ok(taken) => {
                            rest = rest.get(taken..).unwrap_or_default();
                            waits.took();
                        }
                        Err(error) if tls::only_waited(&error) => {}
                        Err(error) => return Err(error),
                    }
                }
                Ok(())
            }
        }
    }
}

impl Read for ToProvider {
    /// Over TLS this comes back after one read of the socket, with an
    /// error of the kind `WouldBlock` if nothing of the reply is whole
    /// yet: whoever waits for the reply looks at its session in between.
    /// And a provider that closes the connection without saying so first
    /// gives an error here, not an end: a reply that ends that way is one
    /// that broke.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            ToProvider::Tls(secured) => tls::read_some(secured, buffer),
            ToProvider::Plain(socket) => socket.read(buffer),
        }
    }
}

/// The connection back to the sandbox, and whether a reply was begun on it.
struct ToSandbox<'door> {
    stream: &'door mut TcpStream,
    begun: bool,
}

impl ToSandbox<'_> {
    /// Begins the reply: the provider's status, under headers of this
    /// gateway's own making. The body follows in chunks: its length is not
    /// known ahead, and a reply that was cut off must not look like one
    /// that ended.
    fn begin(&mut self, status: u16, shape: &Shape) -> std::io::Result<()> {
        let mut head = format!(
            "HTTP/1.1 {status} {}\r\nContent-Type: {}\r\n",
            http::status_text(status),
            shape.kind
        );
        for (name, value) in &shape.passed_on {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str(
            "Cache-Control: no-store\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        );
        self.stream.set_write_timeout(Some(WRITE_WAIT))?;
        // From here on some of the reply may have gone, so the gateway
        // writes no reply of its own after it.
        self.begun = true;
        self.stream.write_all(head.as_bytes())
    }

    /// One chunk of the body. An empty one is not written: it would be the
    /// mark of the end.
    fn chunk(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        self.stream
            .write_all(format!("{:x}\r\n", bytes.len()).as_bytes())?;
        self.stream.write_all(bytes)?;
        self.stream.write_all(b"\r\n")
    }

    /// The mark of the end.
    fn end(&mut self) -> std::io::Result<()> {
        self.stream.write_all(b"0\r\n\r\n")?;
        self.stream.shutdown(std::net::Shutdown::Write)
    }
}

/// The connection to the provider. Every wait for the provider is made
/// here, so here is where a call under way notices that its session is
/// over or that the provider has fallen silent.
struct FromProvider<'call> {
    stream: ToProvider,
    gateway: &'call Gateway,
    session: &'call Session,
    /// When the session's time is up.
    time_up_at: Instant,
    looked_at_the_session: Instant,
    last_heard: Instant,
}

impl FromProvider<'_> {
    /// Waits for more of the reply and adds it to `received`. `Ok(0)` when
    /// the provider closed the connection.
    fn read_more(&mut self, received: &mut Vec<u8>) -> Result<usize, CutOff> {
        let mut chunk = [0u8; 8192];
        loop {
            let left = self
                .time_up_at
                .checked_duration_since(Instant::now())
                .filter(|left| !left.is_zero())
                .ok_or(CutOff::SessionOver)?;
            // A session that the operator ended gets nothing more.
            if self.looked_at_the_session.elapsed() >= LOOKS_AT_THE_SESSION_EVERY {
                self.looked_at_the_session = Instant::now();
                let running = clock::now().and_then(|now| {
                    self.gateway
                        .with_store(|store| session::still_running(store, &self.session.id, now))
                });
                if running != Some(true) {
                    return Err(CutOff::SessionOver);
                }
            }
            if self.last_heard.elapsed() >= LONGEST_SILENCE {
                return Err(CutOff::ProviderBroke);
            }
            // Wakes at least as often as the session is looked at.
            self.stream
                .socket()
                .set_read_timeout(Some(left.min(LOOKS_AT_THE_SESSION_EVERY)))
                .map_err(|_| CutOff::ProviderBroke)?;
            match self.stream.read(&mut chunk) {
                Ok(count) => {
                    self.last_heard = Instant::now();
                    received.extend_from_slice(chunk.get(..count).unwrap_or_default());
                    return Ok(count);
                }
                // Interrupted by a signal, or nothing arrived within the
                // second: the wait goes on, after another look.
                Err(error)
                    if matches!(
                        error.kind(),
                        ErrorKind::Interrupted | ErrorKind::WouldBlock | ErrorKind::TimedOut
                    ) => {}
                Err(_) => return Err(CutOff::ProviderBroke),
            }
        }
    }
}

/// What waits for more of a reply and adds it to what has arrived. It
/// gives the number of bytes added: 0 when the provider closed the
/// connection.
type More<'reply> = dyn FnMut(&mut Vec<u8>) -> Result<usize, CutOff> + 'reply;

/// What the gateway acts on of a reply's head.
#[derive(Debug, PartialEq, Eq)]
struct Head {
    status: u16,
    /// `None` if the reply is not one this gateway passes on.
    shape: Option<Shape>,
}

/// How a reply that can be passed on is framed, and what the sandbox is
/// told of it.
#[derive(Debug, PartialEq, Eq)]
struct Shape {
    framing: Framing,
    /// The content type said to the sandbox: one of two fixed texts.
    kind: &'static str,
    /// The few headers that are passed on, each of a narrow shape.
    passed_on: Vec<(&'static str, String)>,
}

/// How a reply's body is framed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    /// This many bytes.
    Length(u64),
    Chunked,
    /// Whatever arrives until the provider closes the connection.
    UntilClosed,
}

/// The statuses of a reply that has no body.
const STATUSES_WITHOUT_A_BODY: [u16; 3] = [204, 205, 304];

/// Reads a reply's first line and headers from what arrives, and takes
/// them off the front of `received`. What is left there is the start of
/// the body.
fn read_head(received: &mut Vec<u8>, more: &mut More) -> Result<Head, CutOff> {
    loop {
        let mut slots = [httparse::EMPTY_HEADER; MOST_HEADERS];
        let mut head = httparse::Response::new(&mut slots);
        match head.parse(received) {
            Ok(httparse::Status::Complete(length)) => {
                if length > LARGEST_HEAD || head.version != Some(1) {
                    return Err(CutOff::ProviderBroke);
                }
                // A status that has no body is none that a model call is
                // answered with, and a reply is passed on as one with a
                // body.
                let status = head
                    .code
                    .filter(|code| (200..=599).contains(code))
                    .filter(|code| !STATUSES_WITHOUT_A_BODY.contains(code))
                    .ok_or(CutOff::ProviderBroke)?;
                let shape = shape_of(head.headers);
                take_front(received, length);
                return Ok(Head { status, shape });
            }
            Ok(httparse::Status::Partial) => {}
            Err(_) => return Err(CutOff::ProviderBroke),
        }
        if received.len() >= LARGEST_HEAD || more(received)? == 0 {
            return Err(CutOff::ProviderBroke);
        }
    }
}

/// Says whether a header's value has the shape it must have.
type HasTheShape = fn(&str) -> bool;

/// The headers of a reply that are passed back to the sandbox, each only
/// if its value has the narrow shape given here. Every other header of the
/// provider's stays in the gateway.
const PASSED_ON: [(&str, HasTheShape); 3] = [
    ("request-id", is_a_request_id),
    ("retry-after", is_a_count_of_seconds),
    ("x-should-retry", is_true_or_false),
];

fn is_a_request_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn is_a_count_of_seconds(value: &str) -> bool {
    (1..=4).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_true_or_false(value: &str) -> bool {
    value == "true" || value == "false"
}

/// Works out from a reply's headers whether it can be passed on, and how.
/// `None` if its framing is not plain or its content is of no kind a
/// model's reply has.
fn shape_of(headers: &[httparse::Header]) -> Option<Shape> {
    // The one value of a header. `None` if the header was sent twice.
    let value_of = |name: &str| {
        let mut values = headers
            .iter()
            .filter(|header| header.name.eq_ignore_ascii_case(name))
            .map(|header| header.value);
        match (values.next(), values.next()) {
            (value, None) => Some(value),
            (_, Some(_)) => None,
        }
    };
    let framing = match (value_of("transfer-encoding")?, value_of("content-length")?) {
        (Some(encoding), None) if encoding.eq_ignore_ascii_case(b"chunked") => Framing::Chunked,
        (None, Some(digits)) => std::str::from_utf8(digits)
            .ok()
            .filter(|digits| {
                (1..=18).contains(&digits.len()) && digits.bytes().all(|byte| byte.is_ascii_digit())
            })
            .and_then(|digits| digits.parse::<u64>().ok())
            .map(Framing::Length)?,
        (None, None) => Framing::UntilClosed,
        (Some(_), _) => return None,
    };
    // The provider was asked for a reply that is not compressed. One that
    // says it is compressed all the same is not passed on: neither the
    // usage nor the model's key could be found in it.
    match value_of("content-encoding")? {
        None => {}
        Some(encoding) if encoding.eq_ignore_ascii_case(b"identity") => {}
        Some(_) => return None,
    }
    // One of the two kinds a model's reply has. Anything else is not
    // passed on as if it were one.
    let begins_with = |value: &[u8], kind: &str| {
        value
            .get(..kind.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(kind.as_bytes()))
    };
    let kind = match value_of("content-type")? {
        Some(kind) if begins_with(kind, "text/event-stream") => "text/event-stream",
        Some(kind) if begins_with(kind, "application/json") => "application/json",
        Some(_) | None => return None,
    };
    let mut passed_on = Vec::new();
    for (name, fits) in PASSED_ON {
        // One that is sent twice, or whose value is not of its shape, is
        // left out. The reply is passed on without it.
        if let Some(Some(value)) = value_of(name)
            && let Ok(value) = std::str::from_utf8(value)
            && fits(value)
        {
            passed_on.push((name, value.to_owned()));
        }
    }
    Some(Shape {
        framing,
        kind,
        passed_on,
    })
}

/// Takes `count` bytes off the front of what has arrived, or all of it if
/// it is shorter.
fn take_front(received: &mut Vec<u8>, count: usize) -> Vec<u8> {
    let rest = received.split_off(count.min(received.len()));
    std::mem::replace(received, rest)
}

/// Takes exactly the two bytes of a line end off the front, or fails.
fn take_line_end(received: &mut Vec<u8>, more: &mut More) -> Result<(), CutOff> {
    while received.len() < 2 {
        if more(received)? == 0 {
            return Err(CutOff::ProviderBroke);
        }
    }
    if take_front(received, 2) != b"\r\n" {
        return Err(CutOff::ProviderBroke);
    }
    Ok(())
}

/// A reply's body, taken out of its framing piece by piece.
struct Body {
    state: BodyState,
}

/// Where in a body the reading stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyState {
    /// A body of a declared length, or one chunk of a chunked body: this
    /// many bytes are still owed.
    Owed {
        bytes: u64,
        of_a_chunk: bool,
    },
    /// A chunked body, at the line that says how long the next chunk is.
    ChunkSize,
    /// Whatever arrives until the provider closes the connection.
    UntilClosed,
    Ended,
}

/// The longest line that says a chunk's size: eight hexadecimal digits.
const LONGEST_SIZE_LINE: usize = 8;

impl Body {
    fn new(framing: Framing) -> Body {
        Body {
            state: match framing {
                Framing::Length(bytes) => BodyState::Owed {
                    bytes,
                    of_a_chunk: false,
                },
                Framing::Chunked => BodyState::ChunkSize,
                Framing::UntilClosed => BodyState::UntilClosed,
            },
        }
    }

    /// The next bytes of the body. `Ok(None)` at its end. A body that stops
    /// short of what its framing said is a reply that broke, and so is one
    /// with more after its end.
    fn next_piece(
        &mut self,
        received: &mut Vec<u8>,
        more: &mut More,
    ) -> Result<Option<Vec<u8>>, CutOff> {
        loop {
            match self.state {
                BodyState::Ended => {
                    return if received.is_empty() {
                        Ok(None)
                    } else {
                        Err(CutOff::ProviderBroke)
                    };
                }
                BodyState::UntilClosed => {
                    if received.is_empty() && more(received)? == 0 {
                        self.state = BodyState::Ended;
                        return Ok(None);
                    }
                    return Ok(Some(std::mem::take(received)));
                }
                BodyState::Owed {
                    bytes: 0,
                    of_a_chunk,
                } => {
                    if of_a_chunk {
                        take_line_end(received, more)?;
                        self.state = BodyState::ChunkSize;
                    } else {
                        self.state = BodyState::Ended;
                    }
                }
                BodyState::Owed { bytes, of_a_chunk } => {
                    // A close while bytes are still owed is a reply that
                    // broke.
                    if received.is_empty() && more(received)? == 0 {
                        return Err(CutOff::ProviderBroke);
                    }
                    let piece = take_front(received, usize::try_from(bytes).unwrap_or(usize::MAX));
                    let taken = u64::try_from(piece.len()).unwrap_or(u64::MAX);
                    self.state = BodyState::Owed {
                        bytes: bytes.saturating_sub(taken),
                        of_a_chunk,
                    };
                    return Ok(Some(piece));
                }
                BodyState::ChunkSize => {
                    let Some(line_ends_at) = received.windows(2).position(|pair| pair == b"\r\n")
                    else {
                        // The longest line that has not ended yet is its
                        // digits and the first byte of its end.
                        if received.len() > LONGEST_SIZE_LINE.saturating_add(1)
                            || more(received)? == 0
                        {
                            return Err(CutOff::ProviderBroke);
                        }
                        continue;
                    };
                    // Hexadecimal digits and nothing else: no extension.
                    let line = take_front(received, line_ends_at);
                    take_front(received, 2);
                    let size = Some(line.as_slice())
                        .filter(|digits| (1..=LONGEST_SIZE_LINE).contains(&digits.len()))
                        .filter(|digits| digits.iter().all(u8::is_ascii_hexdigit))
                        .and_then(|digits| std::str::from_utf8(digits).ok())
                        .and_then(|digits| u64::from_str_radix(digits, 16).ok())
                        .ok_or(CutOff::ProviderBroke)?;
                    if size == 0 {
                        // The last chunk. No trailers are accepted: the
                        // blank line follows at once.
                        take_line_end(received, more)?;
                        self.state = BodyState::Ended;
                    } else {
                        self.state = BodyState::Owed {
                            bytes: size,
                            of_a_chunk: true,
                        };
                    }
                }
            }
        }
    }
}

/// Watches a reply for the model's key as it passes. It holds back the
/// last bytes it was shown, one fewer than the key is long, so that a key
/// which arrives in two pieces is found before any of it has gone on.
///
/// Only the key written as it is in the vault is found. One that a reply
/// wrote another way is not.
struct KeyWatch<'key> {
    key: &'key [u8],
    held_back: Vec<u8>,
}

impl<'key> KeyWatch<'key> {
    fn new(key: &'key Secret) -> KeyWatch<'key> {
        KeyWatch {
            key: key.expose().as_bytes(),
            held_back: Vec::new(),
        }
    }

    /// Whether the key is in these bytes. A watch without a key finds one
    /// everywhere: nothing passes it.
    fn is_in(&self, bytes: &[u8]) -> bool {
        self.key.is_empty()
            || bytes
                .windows(self.key.len())
                .any(|window| window == self.key)
    }

    /// Takes the next bytes of the reply and gives those that may go on.
    /// `None` if the key is in the reply: nothing more goes on.
    fn pass(&mut self, bytes: &[u8]) -> Option<Vec<u8>> {
        self.held_back.extend_from_slice(bytes);
        if self.is_in(&self.held_back) {
            return None;
        }
        let keep = self.key.len().saturating_sub(1).min(self.held_back.len());
        let goes_on = self.held_back.len().saturating_sub(keep);
        let kept = self.held_back.split_off(goes_on);
        Some(std::mem::replace(&mut self.held_back, kept))
    }

    /// The reply has ended: what was held back may go on.
    fn finish(self) -> Vec<u8> {
        self.held_back
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A reply that arrives in these pieces, after which the provider
    /// closes the connection.
    fn arriving(pieces: &[&[u8]]) -> impl FnMut(&mut Vec<u8>) -> Result<usize, CutOff> {
        let mut left: VecDeque<Vec<u8>> = pieces.iter().map(|piece| piece.to_vec()).collect();
        move |received| match left.pop_front() {
            Some(piece) => {
                received.extend_from_slice(&piece);
                Ok(piece.len())
            }
            None => Ok(0),
        }
    }

    /// The whole body of a reply that arrives in these pieces, as it is
    /// taken out of its framing.
    fn body_of(framing: Framing, pieces: &[&[u8]]) -> Result<Vec<u8>, CutOff> {
        let mut more = arriving(pieces);
        let mut received = Vec::new();
        let mut body = Body::new(framing);
        let mut whole = Vec::new();
        while let Some(piece) = body.next_piece(&mut received, &mut more)? {
            // A piece that is handed on is never empty: an empty chunk
            // would be the mark of the end.
            assert!(!piece.is_empty());
            whole.extend_from_slice(&piece);
        }
        Ok(whole)
    }

    /// The same, for a reply that arrives in two pieces, split at every
    /// place in turn.
    fn body_of_each_split(framing: Framing, wire: &[u8]) -> Vec<Result<Vec<u8>, CutOff>> {
        (1..wire.len())
            .map(|at| {
                let (first, second) = wire.split_at(at);
                body_of(framing, &[first, second])
            })
            .collect()
    }

    #[test]
    fn a_body_of_a_declared_length_is_taken_to_the_byte() {
        let whole = b"0123456789".as_slice();
        assert_eq!(body_of(Framing::Length(10), &[whole]), Ok(whole.to_vec()));
        for taken in body_of_each_split(Framing::Length(10), whole) {
            assert_eq!(taken, Ok(whole.to_vec()));
        }
        assert_eq!(body_of(Framing::Length(0), &[]), Ok(Vec::new()));
        // A byte short, and the provider closes: the reply broke.
        assert_eq!(
            body_of(Framing::Length(10), &[b"012345678"]),
            Err(CutOff::ProviderBroke)
        );
        assert_eq!(
            body_of(Framing::Length(10), &[]),
            Err(CutOff::ProviderBroke)
        );
        // A byte more than was declared, arriving with the last of the
        // body: the reply broke.
        assert_eq!(
            body_of(Framing::Length(10), &[b"0123456789X"]),
            Err(CutOff::ProviderBroke)
        );
        // The same for a reply with no body at all, where the byte arrived
        // with the reply's head and is what is left of what was received.
        // A byte that arrives later is not waited for.
        let mut received = b"X".to_vec();
        assert_eq!(
            Body::new(Framing::Length(0)).next_piece(&mut received, &mut arriving(&[])),
            Err(CutOff::ProviderBroke)
        );
        assert_eq!(body_of(Framing::Length(0), &[b"X"]), Ok(Vec::new()));
    }

    #[test]
    fn a_chunked_body_is_taken_out_of_its_chunks() {
        let wire = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n".as_slice();
        assert_eq!(
            body_of(Framing::Chunked, &[wire]),
            Ok(b"hello world".to_vec())
        );
        for taken in body_of_each_split(Framing::Chunked, wire) {
            assert_eq!(taken, Ok(b"hello world".to_vec()));
        }
        // A byte at a time.
        let bytes: Vec<&[u8]> = wire.chunks(1).collect();
        assert_eq!(
            body_of(Framing::Chunked, &bytes),
            Ok(b"hello world".to_vec())
        );
        // A size is hexadecimal, in either case, and may have noughts
        // before it, up to eight digits in all.
        for ten in ["a", "A", "0a", "0000000A"] {
            let wire = format!("{ten}\r\n0123456789\r\n0\r\n\r\n");
            assert_eq!(
                body_of(Framing::Chunked, &[wire.as_bytes()]),
                Ok(b"0123456789".to_vec()),
                "{ten}"
            );
            for taken in body_of_each_split(Framing::Chunked, wire.as_bytes()) {
                assert_eq!(taken, Ok(b"0123456789".to_vec()), "{ten}");
            }
        }
        assert_eq!(body_of(Framing::Chunked, &[b"0\r\n\r\n"]), Ok(Vec::new()));
    }

    #[test]
    fn a_chunked_body_that_is_not_plainly_framed_is_a_reply_that_broke() {
        for (why, wire) in [
            ("a size that is no number", "z\r\nhello\r\n0\r\n\r\n"),
            ("a size with a sign", "+5\r\nhello\r\n0\r\n\r\n"),
            ("a size with a blank", "5 \r\nhello\r\n0\r\n\r\n"),
            ("no size", "\r\nhello\r\n0\r\n\r\n"),
            ("a size of nine digits", "000000005\r\nhello\r\n0\r\n\r\n"),
            ("a size line that does not end", "55555555555555555555"),
            ("an extension", "5;x=1\r\nhello\r\n0\r\n\r\n"),
            ("a chunk without its line end", "5\r\nhello0\r\n\r\n"),
            ("a chunk longer than its size", "5\r\nhello!\r\n0\r\n\r\n"),
            ("a chunk shorter than its size", "5\r\nhell"),
            ("no last chunk", "5\r\nhello\r\n"),
            ("a last chunk without its blank line", "5\r\nhello\r\n0\r\n"),
            ("a trailer", "5\r\nhello\r\n0\r\nx: y\r\n\r\n"),
            ("nothing at all", ""),
        ] {
            let pieces: Vec<&[u8]> = if wire.is_empty() {
                Vec::new()
            } else {
                vec![wire.as_bytes()]
            };
            assert_eq!(
                body_of(Framing::Chunked, &pieces),
                Err(CutOff::ProviderBroke),
                "{why}"
            );
            // And however it is split in two.
            for taken in body_of_each_split(Framing::Chunked, wire.as_bytes()) {
                assert_eq!(taken, Err(CutOff::ProviderBroke), "{why}");
            }
        }
        // A byte after the end is found if it arrived with the end. What
        // comes later is never read: the connection is closed.
        assert_eq!(
            body_of(Framing::Chunked, &[b"5\r\nhello\r\n0\r\n\r\nX"]),
            Err(CutOff::ProviderBroke)
        );
        assert_eq!(
            body_of(Framing::Chunked, &[b"5\r\nhello\r\n0\r\n\r\n", b"X"]),
            Ok(b"hello".to_vec())
        );
    }

    #[test]
    fn a_body_without_a_length_ends_when_the_provider_closes() {
        assert_eq!(
            body_of(Framing::UntilClosed, &[b"one ", b"two ", b"three"]),
            Ok(b"one two three".to_vec())
        );
        assert_eq!(body_of(Framing::UntilClosed, &[]), Ok(Vec::new()));
    }

    #[test]
    fn a_wait_that_is_cut_off_ends_the_body_with_its_reason() {
        // The session's end, as the wait for the provider reports it.
        let mut over = |_: &mut Vec<u8>| -> Result<usize, CutOff> { Err(CutOff::SessionOver) };
        for framing in [Framing::Length(4), Framing::Chunked, Framing::UntilClosed] {
            let mut received = Vec::new();
            assert_eq!(
                Body::new(framing).next_piece(&mut received, &mut over),
                Err(CutOff::SessionOver)
            );
        }
    }

    /// What the watch lets go on of a reply that arrives in these pieces,
    /// and whether it found the key.
    fn watched(key: &Secret, pieces: &[&[u8]]) -> (Vec<u8>, bool) {
        let mut watch = KeyWatch::new(key);
        let mut went_on = Vec::new();
        for piece in pieces {
            match watch.pass(piece) {
                Some(may_go_on) => went_on.extend_from_slice(&may_go_on),
                None => return (went_on, true),
            }
        }
        went_on.extend_from_slice(&watch.finish());
        (went_on, false)
    }

    #[test]
    fn a_reply_without_the_key_goes_on_to_the_byte() {
        let key = Secret::new("fake_cred_model_0123456789".to_owned());
        // It holds most of the key, twice, and never the whole of it.
        let reply = b"data: fake_cred_model_012345678 and fake_cred_model_0123456789".to_vec();
        let reply = reply
            .get(..reply.len().saturating_sub(1))
            .unwrap_or_default();
        assert_eq!(watched(&key, &[reply]), (reply.to_vec(), false));
        for at in 1..reply.len() {
            let (first, second) = reply.split_at(at);
            assert_eq!(watched(&key, &[first, second]), (reply.to_vec(), false));
        }
        let bytes: Vec<&[u8]> = reply.chunks(1).collect();
        assert_eq!(watched(&key, &bytes), (reply.to_vec(), false));
        assert_eq!(watched(&key, &[]), (Vec::new(), false));
    }

    #[test]
    fn nothing_of_the_key_goes_on_however_the_reply_is_split() {
        let key = Secret::new("fake_cred_model_0123456789".to_owned());
        let before = b"event: content_block_delta\ndata: the key is ".as_slice();
        let reply = [before, key.expose().as_bytes(), b" and more"].concat();
        // What went on must be a start of the reply that ends before the
        // key begins.
        let is_before_the_key = |went_on: &[u8]| {
            went_on.len() <= before.len() && before.get(..went_on.len()) == Some(went_on)
        };
        let (went_on, found) = watched(&key, &[reply.as_slice()]);
        assert!(found && is_before_the_key(&went_on));
        for at in 1..reply.len() {
            let (first, second) = reply.split_at(at);
            let (went_on, found) = watched(&key, &[first, second]);
            assert!(found, "split at {at}");
            assert!(is_before_the_key(&went_on), "split at {at}");
        }
        let bytes: Vec<&[u8]> = reply.chunks(1).collect();
        let (went_on, found) = watched(&key, &bytes);
        assert!(found && is_before_the_key(&went_on));
        // A reply that is the key and nothing else.
        let (went_on, found) = watched(&key, &[key.expose().as_bytes()]);
        assert!(found && went_on.is_empty());
        // A watch without a key lets nothing pass.
        let no_key = Secret::new(String::new());
        assert_eq!(watched(&no_key, &[b"anything"]), (Vec::new(), true));
        assert!(KeyWatch::new(&no_key).is_in(b""));
    }

    /// The head of a reply that arrives in these pieces, and what is left
    /// of them after it.
    fn head_of(pieces: &[&[u8]]) -> Result<(Head, Vec<u8>), CutOff> {
        let mut more = arriving(pieces);
        let mut received = Vec::new();
        let head = read_head(&mut received, &mut more)?;
        Ok((head, received))
    }

    #[test]
    fn a_replys_head_says_its_status_its_framing_and_its_kind() -> TestResult {
        let wire = b"HTTP/1.1 200 OK\r\nDate: today\r\nContent-Type: text/event-stream; charset=utf-8\r\n\
                     Transfer-Encoding: chunked\r\nRequest-Id: req_011CabcXYZ\r\nSet-Cookie: a=b\r\n\r\n5\r\nhel"
            .as_slice();
        let streamed = Head {
            status: 200,
            shape: Some(Shape {
                framing: Framing::Chunked,
                kind: "text/event-stream",
                passed_on: vec![("request-id", "req_011CabcXYZ".to_owned())],
            }),
        };
        // The start of the body is left for the body's reading.
        assert_eq!(head_of(&[wire]), Ok((streamed, b"5\r\nhel".to_vec())));
        // However the head is split in two, it is read the same.
        let head_ends_at = wire.len().saturating_sub(6);
        for at in 1..head_ends_at {
            let (first, second) = wire.split_at(at);
            let (head, _) = head_of(&[first, second]).map_err(|cut_off| cut_off.name())?;
            assert_eq!(head.status, 200, "split at {at}");
            assert_eq!(
                head.shape.map(|shape| shape.framing),
                Some(Framing::Chunked),
                "split at {at}"
            );
        }

        // A refusal: its status, a length, and the two headers that tell
        // a harness when to ask again.
        let (head, rest) = head_of(&[
            b"HTTP/1.1 429 Too Many Requests\r\ncontent-type: application/json\r\ncontent-length: 2\r\n\
              retry-after: 30\r\nx-should-retry: true\r\n\r\n{}",
        ])
        .map_err(|cut_off| cut_off.name())?;
        assert_eq!(
            head,
            Head {
                status: 429,
                shape: Some(Shape {
                    framing: Framing::Length(2),
                    kind: "application/json",
                    passed_on: vec![
                        ("retry-after", "30".to_owned()),
                        ("x-should-retry", "true".to_owned())
                    ],
                }),
            }
        );
        assert_eq!(rest, b"{}");

        // Neither a length nor chunks: the body ends when the provider
        // closes.
        let (head, _) = head_of(&[b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n"])
            .map_err(|cut_off| cut_off.name())?;
        assert_eq!(
            head.shape.map(|shape| shape.framing),
            Some(Framing::UntilClosed)
        );
        Ok(())
    }

    #[test]
    fn a_reply_that_cannot_be_passed_on_still_says_its_status() -> TestResult {
        for (why, headers) in [
            ("no content type", "Content-Length: 2\r\n"),
            ("a page", "Content-Type: text/html\r\nContent-Length: 2\r\n"),
            (
                "two content types",
                "Content-Type: application/json\r\nContent-Type: application/json\r\nContent-Length: 2\r\n",
            ),
            (
                "a length and chunks",
                "Content-Type: application/json\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n",
            ),
            (
                "another transfer encoding",
                "Content-Type: application/json\r\nTransfer-Encoding: gzip, chunked\r\n",
            ),
            (
                "two transfer encodings",
                "Content-Type: application/json\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n",
            ),
            (
                "two lengths",
                "Content-Type: application/json\r\nContent-Length: 2\r\nContent-Length: 2\r\n",
            ),
            (
                "a length that is no number",
                "Content-Type: application/json\r\nContent-Length: 2a\r\n",
            ),
            (
                "a length with a sign",
                "Content-Type: application/json\r\nContent-Length: +2\r\n",
            ),
            (
                "a length too long to be one",
                "Content-Type: application/json\r\nContent-Length: 1000000000000000000\r\n",
            ),
            (
                "a reply that says it is compressed",
                "Content-Type: application/json\r\nContent-Length: 2\r\nContent-Encoding: gzip\r\n",
            ),
            (
                "two content encodings",
                "Content-Type: application/json\r\nContent-Length: 2\r\nContent-Encoding: identity\r\nContent-Encoding: identity\r\n",
            ),
        ] {
            for status in [200, 503] {
                let wire = format!("HTTP/1.1 {status} Something\r\n{headers}\r\n{{}}");
                let (head, _) = head_of(&[wire.as_bytes()]).map_err(|cut_off| cut_off.name())?;
                assert_eq!(
                    head,
                    Head {
                        status,
                        shape: None
                    },
                    "{why}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn a_head_that_is_no_reply_of_this_kind_is_a_reply_that_broke() {
        let too_large = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Long: {}\r\n\r\n",
            "x".repeat(LARGEST_HEAD)
        );
        for (why, wire) in [
            ("not HTTP", "hello\r\n\r\n"),
            (
                "an older HTTP",
                "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n",
            ),
            ("a status below 200", "HTTP/1.1 100 Continue\r\n\r\n"),
            (
                "a status above 599",
                "HTTP/1.1 600 What\r\nContent-Type: application/json\r\n\r\n",
            ),
            (
                "a status that has no body",
                "HTTP/1.1 204 No Content\r\nContent-Type: application/json\r\n\r\n",
            ),
            (
                "another that has none",
                "HTTP/1.1 205 Reset Content\r\nContent-Type: application/json\r\n\r\n",
            ),
            (
                "and a third",
                "HTTP/1.1 304 Not Modified\r\nContent-Type: application/json\r\n\r\n",
            ),
            (
                "a head that never ends",
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n",
            ),
            ("a head that is too large", too_large.as_str()),
            ("nothing", ""),
        ] {
            let pieces: Vec<&[u8]> = if wire.is_empty() {
                Vec::new()
            } else {
                vec![wire.as_bytes()]
            };
            assert_eq!(
                head_of(&pieces).map(|(head, _)| head),
                Err(CutOff::ProviderBroke),
                "{why}"
            );
        }
        // And the wait's own reason comes through.
        let mut over = |_: &mut Vec<u8>| -> Result<usize, CutOff> { Err(CutOff::SessionOver) };
        assert_eq!(
            read_head(&mut Vec::new(), &mut over),
            Err(CutOff::SessionOver)
        );
    }

    #[test]
    fn only_the_three_headers_are_passed_on_and_only_in_their_narrow_shape() -> TestResult {
        let passed_on = |headers: &str| -> Result<Vec<(&'static str, String)>, &'static str> {
            let wire = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 0\r\n{headers}\r\n"
            );
            let (head, _) = head_of(&[wire.as_bytes()]).map_err(|cut_off| cut_off.name())?;
            Ok(head.shape.ok_or("the reply was not passed on")?.passed_on)
        };
        assert_eq!(
            passed_on("X-Should-Retry: false\r\nRetry-After: 5\r\nRequest-Id: req_1-a\r\n")?,
            vec![
                ("request-id", "req_1-a".to_owned()),
                ("retry-after", "5".to_owned()),
                ("x-should-retry", "false".to_owned())
            ]
        );
        let long = "a".repeat(65);
        for left_out in [
            "Request-Id: has a blank\r\n".to_owned(),
            "Request-Id: semi;colon\r\n".to_owned(),
            format!("Request-Id: {long}\r\n"),
            "Request-Id: one\r\nRequest-Id: two\r\n".to_owned(),
            "Retry-After: soon\r\n".to_owned(),
            "Retry-After: 12345\r\n".to_owned(),
            "Retry-After: -1\r\n".to_owned(),
            "X-Should-Retry: maybe\r\n".to_owned(),
            "X-Should-Retry: TRUE\r\n".to_owned(),
            "Server: someone\r\nSet-Cookie: a=b\r\nAnthropic-Organization-Id: org\r\n".to_owned(),
            "X-Api-Key: fake_cred_model_0123456789\r\n".to_owned(),
        ] {
            assert_eq!(passed_on(&left_out)?, Vec::new(), "{left_out:?}");
        }
        Ok(())
    }

    fn parsed(text: &str) -> Result<Json, String> {
        Json::parse(text.as_bytes()).map_err(|error| error.reason)
    }

    #[test]
    fn the_contracts_example_is_a_model_providers_file() -> TestResult {
        let example =
            include_str!("../../../../contracts/model-provider/example-model-provider.json");
        let provider = ModelProvider::from_json(&parsed(example)?)?;
        assert_eq!(provider.at, At::Host("api.anthropic.com".to_owned()));
        assert_eq!(provider.credential.as_str(), "model_key");
        assert_eq!(provider.api_version, "2023-06-01");
        assert_eq!(provider.beta_features.len(), 9);
        Ok(())
    }

    #[test]
    fn a_model_providers_file_is_read_strictly() -> TestResult {
        let good = r#"{"format_version": 1, "at": {"loopback_port": 8701}, "credential": "model_key",
                       "api_version": "2023-06-01", "beta_features": ["feature-a", "feature_b.2"]}"#;
        let provider = ModelProvider::from_json(&parsed(good)?)?;
        assert_eq!(provider.at, At::LoopbackPort(8701));
        assert_eq!(provider.credential.as_str(), "model_key");
        assert_eq!(provider.api_version, "2023-06-01");
        assert_eq!(provider.beta_features, ["feature-a", "feature_b.2"]);
        // The other form of `at`: the provider's own name.
        assert_eq!(provider.roots, None);
        // The other forms of `at`: the provider's own name, and that name
        // at a port of this machine. With a name there may be `roots`.
        let host = "api.provider.example".to_owned();
        let named = good.replace(
            r#"{"loopback_port": 8701}"#,
            r#"{"host": "api.provider.example"}"#,
        );
        let provider = ModelProvider::from_json(&parsed(&named)?)?;
        assert_eq!(provider.at, At::Host(host.clone()));
        let here = good.replace(
            r#"{"loopback_port": 8701}"#,
            r#"{"host": "api.provider.example", "loopback_port": 8701}, "roots": "/etc/roots.pem""#,
        );
        let provider = ModelProvider::from_json(&parsed(&here)?)?;
        assert_eq!(provider.at, At::HostOnThisMachine { host, port: 8701 });
        assert_eq!(provider.roots.as_deref(), Some(Path::new("/etc/roots.pem")));

        let Json::Object(members) = parsed(good)? else {
            return Err("the example is not an object".into());
        };
        // Each member is needed.
        for name in NEEDED {
            let mut without = members.clone();
            without.remove(name);
            assert!(
                ModelProvider::from_json(&Json::Object(without)).is_err(),
                "without {name}"
            );
        }
        // And each is held to its shape.
        let long = format!("\"{}\"", "v".repeat(65));
        let many = format!(
            "[{}]",
            (0..=MOST_BETA_FEATURES)
                .map(|number| format!("\"feature-{number}\""))
                .collect::<Vec<_>>()
                .join(",")
        );
        for (name, value) in [
            ("format_version", "2"),
            ("format_version", "\"1\""),
            ("at", "8701"),
            ("at", "{}"),
            ("at", r#"{"loopback_port": 0}"#),
            ("at", r#"{"loopback_port": 65536}"#),
            ("at", r#"{"loopback_port": -1}"#),
            ("at", r#"{"loopback_port": "8701"}"#),
            (
                "at",
                r#"{"loopback_port": 0, "host": "api.provider.example"}"#,
            ),
            ("at", r#"{"loopback_port": 8701, "host": "elsewhere"}"#),
            // `roots` is for a provider that has a name.
            ("roots", r#""/etc/roots.pem""#),
            // A host is a name of two labels or more, in lower case, and
            // never an address in numbers, a port or a path.
            ("at", r#"{"host": "elsewhere"}"#),
            ("at", r#"{"host": ""}"#),
            ("at", r#"{"host": 443}"#),
            ("at", r#"{"host": "API.provider.example"}"#),
            ("at", r#"{"host": "api.provider.example:8443"}"#),
            ("at", r#"{"host": "api.provider.example/v1"}"#),
            ("at", r#"{"host": "https://api.provider.example"}"#),
            ("at", r#"{"host": "api..example"}"#),
            ("at", r#"{"host": "-api.provider.example"}"#),
            ("at", r#"{"host": "api.provider.example."}"#),
            ("at", r#"{"host": "api provider.example"}"#),
            ("at", r#"{"host": "192.0.2.7"}"#),
            ("at", r#"{"host": "127.0.0.1"}"#),
            ("at", r#"{"host": "api.0x1f"}"#),
            ("at", r#"{"host": "api.provider.example", "port": 8443}"#),
            ("credential", "7"),
            ("credential", "\"\""),
            ("api_version", "20230601"),
            ("api_version", "\"\""),
            ("api_version", "\"2023-06-01\\r\\nx-other: 1\""),
            ("api_version", "\"2023 06 01\""),
            ("api_version", long.as_str()),
            ("beta_features", "\"feature-a\""),
            ("beta_features", "[7]"),
            ("beta_features", "[\"\"]"),
            ("beta_features", "[\"feature-a,feature-b\"]"),
            ("beta_features", "[\"feature-a\", \"feature-a\"]"),
            ("beta_features", many.as_str()),
            ("more", "1"),
        ] {
            let mut changed = members.clone();
            changed.insert(name.to_owned(), parsed(value)?);
            assert!(
                ModelProvider::from_json(&Json::Object(changed)).is_err(),
                "{name}: {value}"
            );
        }
        assert!(ModelProvider::from_json(&parsed("[]")?).is_err());
        // With a name, `roots` is the whole path of a file and nothing else.
        let mut named = members.clone();
        named.insert(
            "at".to_owned(),
            parsed(r#"{"host": "api.provider.example"}"#)?,
        );
        for roots in [r#""roots.pem""#, r#""./roots.pem""#, "\"\"", "7", "null"] {
            let mut changed = named.clone();
            changed.insert("roots".to_owned(), parsed(roots)?);
            assert!(
                ModelProvider::from_json(&Json::Object(changed)).is_err(),
                "roots: {roots}"
            );
        }
        // A list of no beta features is a list.
        let mut none = members.clone();
        none.insert("beta_features".to_owned(), parsed("[]")?);
        assert_eq!(
            ModelProvider::from_json(&Json::Object(none))?.beta_features,
            Vec::<String>::new()
        );
        Ok(())
    }
}
