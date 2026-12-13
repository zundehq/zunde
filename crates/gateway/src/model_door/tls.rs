//! TLS from the model door to the model's provider: the one connection the
//! gateway makes beyond this machine.
//!
//! The provider is named in the operator's file
//! (`contracts/model-provider.md`). A model call goes to that name, at port
//! 443, and nothing of it is written, the model's key least of all, before
//! the handshake has ended ([`Tls::connect`]). By then the provider has
//! shown a certificate that is made out to that name, is valid today, and
//! leads back to one of the trusted roots. A provider that cannot show one
//! gets no call.
//!
//! TLS 1.3 and nothing older. The gateway shows no certificate of its own,
//! offers HTTP/1.1 and nothing else, and resumes no earlier session: each
//! model call has a connection and a handshake of its own.
//!
//! One key exchange and no other: `X25519MLKEM768`, which is post-quantum.
//! A provider that does not speak it gets no call: the handshake fails
//! before anything is written
//! (`docs/decisions/0047-the-model-doors-key-exchange-is-post-quantum.md`).
//!
//! The trusted roots are the machine's own file of them, unless the
//! operator's file names another. They are read once, when the gateway
//! starts. No list is compiled in, so the machine's are as current as the
//! operating system keeps them
//! (`docs/decisions/0034-tls-to-the-models-provider.md`).
//!
//! The operator's file can also say that a provider of that name answers at
//! a port of this machine. The name is then not looked up, and everything
//! else is as above: the certificate must still be made out to the name.
//! That is how the tests' fake provider is reached, which shows
//! certificates of an authority made for the test.
//!
//! Once the handshake has ended, the call is written and the reply read a
//! step at a time ([`send_within`], [`read_some`]), not by the library's
//! own loops: those stay with a provider that sends or takes a few bytes
//! now and then for as long as it likes, and a call ends with its session.

use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::client::Resumption;
use rustls::crypto::CryptoProvider;
use rustls::crypto::aws_lc_rs::{self, kx_group};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};

/// The machine's own file of trusted roots, where Debian and Ubuntu keep
/// it.
pub const THE_MACHINES_ROOTS: &str = "/etc/ssl/certs/ca-certificates.crt";
/// The port a provider is reached at, at its own address.
const PORT: u16 = 443;
/// How many of a name's addresses are tried before the call is given up.
const MOST_ADDRESSES: usize = 4;

/// A connection to the provider on which the handshake has ended.
pub type Secured = StreamOwned<ClientConnection, TcpStream>;

/// Whether a certificate can be checked against this name: the library
/// takes it for the name of a host, and not for an address. A gateway is
/// not started on a name for which every call would fail.
pub fn takes_the_name(host: &str) -> bool {
    matches!(
        ServerName::try_from(host.to_owned()),
        Ok(ServerName::DnsName(_))
    )
}

/// How the gateway speaks TLS. Made once, when the gateway starts.
pub struct Tls {
    config: Arc<ClientConfig>,
}

impl Tls {
    /// Reads the trusted roots from `file`. A certificate in it that
    /// cannot be read is not trusted, and the gateway says how many there
    /// were. A file with none that can be read is refused.
    pub fn with_roots_from(file: &Path) -> Result<Tls, String> {
        let place = file.display();
        let bytes = fs::read(file).map_err(|error| {
            format!("the file of trusted roots {place} cannot be read: {error}")
        })?;
        let mut roots = RootCertStore::empty();
        let mut not_taken = 0_usize;
        for certificate in CertificateDer::pem_slice_iter(&bytes) {
            let taken = certificate.is_ok_and(|certificate| roots.add(certificate).is_ok());
            if !taken {
                not_taken = not_taken.saturating_add(1);
            }
        }
        if roots.is_empty() {
            return Err(format!(
                "the file of trusted roots {place} holds no certificate that could be read"
            ));
        }
        if not_taken > 0 {
            eprintln!(
                "gateway: {not_taken} of the certificates in {place} could not be read and are not trusted"
            );
        }
        Ok(Tls {
            config: Arc::new(config_with(roots)?),
        })
    }

    /// Opens a connection to the provider and ends the handshake on it.
    /// The provider is at the address its name has, or at this port of
    /// this machine if `on_this_machine` names one.
    ///
    /// `None` if that could not be done within `within`: the name has no
    /// address, no address took the connection, or the handshake failed,
    /// which is what a certificate that does not check comes to. Either
    /// way nothing of a model call has been written when this returns.
    pub fn connect(
        &self,
        host: &str,
        on_this_machine: Option<u16>,
        within: Duration,
    ) -> Option<Secured> {
        let until = Instant::now().checked_add(within)?;
        let name = ServerName::try_from(host.to_owned()).ok()?;
        let addresses: Vec<SocketAddr> = match on_this_machine {
            Some(port) => vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))],
            // The look-up is the operating system's, and takes as long as
            // that takes: it is not held to `within`.
            None => match (host, PORT).to_socket_addrs() {
                Ok(found) => found.take(MOST_ADDRESSES).collect(),
                Err(error) => {
                    eprintln!(
                        "gateway: the model's provider {host} could not be looked up: {error}"
                    );
                    return None;
                }
            },
        };
        // Each address gets its share of the time that is left, so that
        // one that says nothing does not use up the time of the others.
        let mut still_to_try = u32::try_from(addresses.len()).ok()?;
        let mut socket = None;
        for address in addresses {
            let share = time_left(until)?.checked_div(still_to_try)?;
            still_to_try = still_to_try.saturating_sub(1);
            if let Ok(opened) = TcpStream::connect_timeout(&address, share) {
                socket = Some(opened);
                break;
            }
        }
        let Some(mut socket) = socket else {
            eprintln!("gateway: no address of the model's provider {host} took a connection");
            return None;
        };

        let mut connection = ClientConnection::new(Arc::clone(&self.config), name).ok()?;
        // The handshake, one step at a time, so that all of it together is
        // held to `within`: a provider that sends a byte now and then
        // cannot keep this call waiting for longer.
        while connection.is_handshaking() || connection.wants_write() {
            let left = time_left(until)?;
            socket.set_read_timeout(Some(left)).ok()?;
            socket.set_write_timeout(Some(left)).ok()?;
            if let Err(error) = one_step(&mut connection, &mut socket) {
                // What went wrong is the provider's certificate, its
                // answer or the network. None of it is a secret.
                eprintln!("gateway: no TLS connection to the model's provider {host}: {error}");
                return None;
            }
        }
        Some(StreamOwned::new(connection, socket))
    }
}

/// One step of a handshake: writes what there is to write, or else reads
/// what has arrived and takes it in.
fn one_step(connection: &mut ClientConnection, socket: &mut TcpStream) -> io::Result<()> {
    if connection.wants_write() {
        return match connection.write_tls(socket) {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == ErrorKind::Interrupted => Ok(()),
            Err(error) => Err(error),
        };
    }
    match connection.read_tls(socket) {
        Ok(0) => Err(ErrorKind::UnexpectedEof.into()),
        Ok(_) => connection
            .process_new_packets()
            .map(|_| ())
            .map_err(|error| {
                // The provider is told why, if there is something to tell it.
                let _ = connection.write_tls(socket);
                io::Error::new(ErrorKind::InvalidData, error)
            }),
        Err(error) if error.kind() == ErrorKind::Interrupted => Ok(()),
        Err(error) => Err(error),
    }
}

/// Gives out what has arrived of the reply, after one read of the socket
/// at the most. `Ok(0)` is the end: the provider said that it is closing.
/// A connection that ends without that word gives an error of the kind
/// `UnexpectedEof`. An error of the kind `WouldBlock` says that nothing of
/// the reply is there yet, whether or not bytes arrived.
///
/// So the caller is back after every read, and can look at its session
/// and its time before it asks again. The library's own reader does not
/// come back until a whole record has arrived.
pub fn read_some(secured: &mut Secured, buffer: &mut [u8]) -> io::Result<usize> {
    // What was taken in before comes first, with no look at the socket.
    match secured.conn.reader().read(buffer) {
        Ok(count) => return Ok(count),
        Err(error) if error.kind() != ErrorKind::WouldBlock => return Err(error),
        Err(_) => {}
    }
    // The library may have a word of its own to send first.
    if secured.conn.wants_write() {
        secured.conn.write_tls(&mut secured.sock)?;
    }
    secured.conn.read_tls(&mut secured.sock)?;
    if let Err(error) = secured.conn.process_new_packets() {
        // The provider is told why, if there is something to tell it.
        let _ = secured.conn.write_tls(&mut secured.sock);
        return Err(io::Error::new(ErrorKind::InvalidData, error));
    }
    secured.conn.reader().read(buffer)
}

/// Writes all of `bytes` to the provider, a step at a time, within
/// `waits`: a provider that takes a call a few bytes at a time, or none,
/// does not hold it past its session's end.
pub fn send_within(
    secured: &mut Secured,
    bytes: &[u8],
    waits: &mut WriteWaits<'_>,
) -> io::Result<()> {
    let mut rest = bytes;
    loop {
        // The library takes what it has room for and makes records of it.
        let taken = secured.conn.writer().write(rest)?;
        rest = rest.get(taken..).unwrap_or_default();
        if taken == 0 && !rest.is_empty() && !secured.conn.wants_write() {
            return Err(ErrorKind::WriteZero.into());
        }
        while secured.conn.wants_write() {
            secured.sock.set_write_timeout(Some(waits.next()?))?;
            match secured.conn.write_tls(&mut secured.sock) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(_) => waits.took(),
                // The records not yet written stay with the library and
                // are written on the next turn.
                Err(error) if only_waited(&error) => {}
                Err(error) => return Err(error),
            }
        }
        if rest.is_empty() {
            return Ok(());
        }
    }
}

/// How long the writes of one call to the provider may wait, over TLS or
/// not. A write gives up when the session's time is up, when the provider
/// has taken nothing for `one_write`, or when `goes_on` says the call is
/// not to go on. `goes_on` is asked before every wait on the socket, and
/// no wait is longer than `look_every`.
pub struct WriteWaits<'call> {
    until: Instant,
    one_write: Duration,
    look_every: Duration,
    goes_on: &'call mut dyn FnMut() -> bool,
    took_last: Instant,
}

impl<'call> WriteWaits<'call> {
    pub fn new(
        until: Instant,
        one_write: Duration,
        look_every: Duration,
        goes_on: &'call mut dyn FnMut() -> bool,
    ) -> WriteWaits<'call> {
        WriteWaits {
            until,
            one_write,
            look_every,
            goes_on,
            took_last: Instant::now(),
        }
    }

    /// How long the next wait on the socket may be, or why there is none.
    pub fn next(&mut self) -> io::Result<Duration> {
        if !(self.goes_on)() {
            return Err(ErrorKind::ConnectionAborted.into());
        }
        let left = time_left(self.until).ok_or(ErrorKind::TimedOut)?;
        let taking = self
            .one_write
            .checked_sub(self.took_last.elapsed())
            .filter(|taking| !taking.is_zero())
            .ok_or(ErrorKind::TimedOut)?;
        Ok(left.min(taking).min(self.look_every))
    }

    /// The provider took some of the call.
    pub fn took(&mut self) {
        self.took_last = Instant::now();
    }
}

/// Whether a write's error is only a wait that ran out, or a signal: the
/// write is then tried again, within its [`WriteWaits`].
pub fn only_waited(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

/// The one way this gateway speaks TLS, trusting `roots`.
fn config_with(roots: RootCertStore) -> Result<ClientConfig, String> {
    // The provider of the cryptography is named here, so that nothing
    // depends on a default set for the whole process. It is `aws-lc-rs`,
    // with one key exchange left of the ones it offers: X25519 and
    // ML-KEM-768 together, so that a recording of the connection stays
    // closed to whoever can one day break X25519 alone. Nothing else is
    // offered, so a provider that does not speak it is not reached.
    let provider = Arc::new(CryptoProvider {
        kx_groups: vec![kx_group::X25519MLKEM768],
        ..aws_lc_rs::default_provider()
    });
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|error| format!("TLS 1.3 cannot be set up: {error}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    config.resumption = Resumption::disabled();
    Ok(config)
}

/// How long there is until `until`. `None` once it has passed.
pub fn time_left(until: Instant) -> Option<Duration> {
    until
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn scratch(name: &str) -> Result<std::path::PathBuf, std::io::Error> {
        let folder =
            std::env::temp_dir().join(format!("platform-tls-{}-{name}", std::process::id()));
        fs::create_dir_all(&folder)?;
        Ok(folder)
    }

    #[test]
    fn a_file_with_no_certificate_in_it_is_refused() -> TestResult {
        let folder = scratch("none")?;
        for (name, text) in [
            ("empty", ""),
            ("words", "not a certificate\n"),
            (
                "broken",
                "-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n",
            ),
        ] {
            let file = folder.join(name);
            fs::write(&file, text)?;
            let refused = Tls::with_roots_from(&file).err().unwrap_or_default();
            assert!(
                refused.contains("holds no certificate"),
                "{name}: {refused}"
            );
        }
        let missing = Tls::with_roots_from(&folder.join("not-there"))
            .err()
            .unwrap_or_default();
        assert!(missing.contains("cannot be read"), "{missing}");
        fs::remove_dir_all(&folder)?;
        Ok(())
    }

    /// The first message of a connection says which versions of TLS the
    /// gateway would take. It must name 1.3 and no other: the extension
    /// `supported_versions` (number 43) with a list of exactly one, 0x0304.
    #[test]
    fn a_connection_offers_tls_1_3_and_nothing_older() -> TestResult {
        let config = config_with(RootCertStore::empty())?;
        assert_eq!(config.alpn_protocols, [b"http/1.1".to_vec()]);
        assert!(!config.enable_early_data);
        assert!(config.enable_sni);
        let name = ServerName::try_from("provider.example".to_owned())?;
        let mut connection = ClientConnection::new(Arc::new(config), name)?;
        let mut hello = Vec::new();
        connection.write_tls(&mut hello)?;
        const ONLY_TLS_1_3: [u8; 7] = [0x00, 0x2b, 0x00, 0x03, 0x02, 0x03, 0x04];
        assert!(
            hello.windows(7).any(|bytes| bytes == ONLY_TLS_1_3),
            "the first message does not offer TLS 1.3 alone"
        );
        // And it asks for the provider by its name, in the clear, as a
        // server with many names needs.
        assert!(hello.windows(16).any(|bytes| bytes == b"provider.example"));
        assert!(connection.is_handshaking());
        Ok(())
    }

    #[test]
    fn a_name_is_taken_only_if_a_certificate_can_be_checked_against_it() {
        for name in ["api.example.com", "provider.test", "a-b.c1.example"] {
            assert!(takes_the_name(name), "{name}");
        }
        // An address in numbers, in any of the ways the library reads
        // one, and what is no name at all.
        for name in ["127.0.0.1", "::1", "api.0x1f", "", "two words.example"] {
            assert!(!takes_the_name(name), "{name}");
        }
    }

    /// The machine's own file of roots is read, and holds at least one.
    /// A machine without that file fails here and says so: the gateway
    /// could reach no provider on it.
    #[test]
    fn the_machines_own_roots_can_be_read() -> TestResult {
        Tls::with_roots_from(Path::new(THE_MACHINES_ROOTS))?;
        Ok(())
    }
}
