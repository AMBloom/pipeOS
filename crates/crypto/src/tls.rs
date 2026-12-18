//! Encrypted connections (`docs/core.md` section 9): what a browser opens to
//! the dashboard ([`Browsers`]), and what one box opens to another ([`Link`]).
//!
//! TLS 1.3 and nothing older, in both. Both agree on their keys with a
//! classical and a post-quantum exchange together, and offer no other: X25519
//! with ML-KEM-768 to a browser, P-384 with ML-KEM-1024 between boxes.
//!
//! A browser is shown an ordinary certificate. A box proves who it is to
//! another with two keys, its [`Identity`]. The ML-DSA-87 one makes the
//! connection. The Ed25519 one then signs a value that only the two ends of
//! that one connection know, so neither proof can be taken from one
//! connection and used in another. There are no certificates between boxes:
//! what a box is known by is its keys, so there is nothing that runs out, and
//! nothing that a box with a wrong clock would refuse.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::signature::{KeyPair, ML_DSA_87_SIGNING, PqdsaKeyPair};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{AlwaysResolvesClientRawPublicKeys, Resumption, WebPkiServerVerifier};
use rustls::crypto::aws_lc_rs::{self as with_aws_lc, kx_group};
use rustls::crypto::{
    CryptoProvider, SupportedKxGroup, WebPkiSupportedAlgorithms, verify_tls13_signature_with_raw_key,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, SubjectPublicKeyInfoDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::{AlwaysResolvesServerRawPublicKeys, ClientHello, NoServerSessionStorage, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use rustls::version::{TLS12, TLS13};
use rustls::{
    ClientConfig, ClientConnection, DigitallySignedStruct, DistinguishedName, RootCertStore, ServerConfig,
    ServerConnection, SignatureScheme, StreamOwned,
};

use crate::password::{hex, unhex};
use crate::{Algorithm, Failed, SEED_LEN, SigningKey, sha256, verify};

/// aws-lc, offering this one way to agree on keys.
fn only(group: &'static dyn SupportedKxGroup) -> Arc<CryptoProvider> {
    Arc::new(CryptoProvider {
        kx_groups: vec![group],
        ..with_aws_lc::default_provider()
    })
}

fn other(e: impl fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

/// A connection with one moment by which all of it has to be over. A limit
/// on each read alone would let the other end send a byte now and then for
/// ever.
#[derive(Debug)]
pub struct Timed {
    stream: TcpStream,
    until: Instant,
}

impl Timed {
    /// `stream`, until `until`.
    #[must_use]
    pub fn new(stream: TcpStream, until: Instant) -> Self {
        Timed { stream, until }
    }

    /// Gives it until another moment.
    pub fn set_until(&mut self, until: Instant) {
        self.until = until;
    }

    fn left(&self) -> io::Result<Option<Duration>> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(Some(left))
    }
}

impl Read for Timed {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.stream.set_read_timeout(self.left()?)?;
        self.stream.read(buffer)
    }
}

impl Write for Timed {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.stream.set_write_timeout(self.left()?)?;
        self.stream.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

// ---- a browser and the dashboard

/// The dashboard's end: the certificates it can show, each for one name. A
/// browser says which name it was given, and is shown that one; a name
/// without its own is shown the first.
#[derive(Debug)]
pub struct Browsers {
    config: Arc<ServerConfig>,
    shown: Arc<Shown>,
}

#[derive(Debug, Default)]
struct Shown(Mutex<(String, BTreeMap<String, Arc<CertifiedKey>>)>);

impl ResolvesServerCert for Shown {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        let held = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let named = hello
            .server_name()
            .and_then(|name| held.1.get(&name.to_ascii_lowercase()));
        named.or_else(|| held.1.get(&held.0)).cloned()
    }
}

/// A connection to a browser: read what it asks, and write the answer.
pub type ToBrowser = StreamOwned<ServerConnection, Timed>;

impl Browsers {
    /// With no certificate yet: [`Browsers::show`] gives it one.
    ///
    /// # Errors
    ///
    /// When the library refuses the settings.
    pub fn new() -> Result<Self, Failed> {
        let shown = Arc::new(Shown::default());
        let mut config = ServerConfig::builder_with_provider(only(kx_group::X25519MLKEM768))
            .with_protocol_versions(&[&TLS13])
            .map_err(|_| Failed("set up encrypted connections"))?
            .with_no_client_auth()
            .with_cert_resolver(shown.clone());
        // every connection starts from new keys; nothing is kept to go on from
        config.session_storage = Arc::new(NoServerSessionStorage {});
        config.send_tls13_tickets = 0;
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Browsers {
            config: Arc::new(config),
            shown,
        })
    }

    /// Shows `certificate` to a browser that asks for `name`. Both it and its
    /// `key` are PEM text.
    ///
    /// # Errors
    ///
    /// When either cannot be read, or they do not belong together.
    pub fn show(&self, name: &str, certificate: &[u8], key: &[u8]) -> Result<(), Failed> {
        let failed = Failed("use the certificate");
        let chain = CertificateDer::pem_slice_iter(certificate)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| failed)?;
        let key = PrivateKeyDer::from_pem_slice(key).map_err(|_| failed)?;
        let both = CertifiedKey::from_der(chain, key, &with_aws_lc::default_provider()).map_err(|_| failed)?;
        let mut held = self.shown.0.lock().unwrap_or_else(PoisonError::into_inner);
        if held.1.is_empty() {
            held.0 = name.into();
        }
        held.1.insert(name.into(), Arc::new(both));
        Ok(())
    }

    /// The box's end of a connection a browser opened. What is wrong with it
    /// is found when it is first read.
    ///
    /// # Errors
    ///
    /// When the library refuses.
    pub fn accept(&self, stream: Timed) -> io::Result<ToBrowser> {
        Ok(StreamOwned::new(
            ServerConnection::new(self.config.clone()).map_err(other)?,
            stream,
        ))
    }
}

// ---- one box and another

/// What a box proves who it is with: an Ed25519 and an ML-DSA-87 key.
#[derive(Debug)]
pub struct Identity {
    ed25519: SigningKey,
    ml_dsa_87: Arc<CertifiedKey>,
    known_by: KnownBy,
}

/// What the other boxes know a box by: the SHA-256 of each of its public
/// keys. Not a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnownBy {
    /// Of the Ed25519 key's 32 bytes.
    pub ed25519: [u8; 32],
    /// Of the ML-DSA-87 key, as X.509 writes a public key.
    pub ml_dsa_87: [u8; 32],
}

impl KnownBy {
    /// The box's permanent id: 32 hexadecimal digits, worked out from both
    /// keys, so that no box can take another's.
    #[must_use]
    pub fn id(&self) -> String {
        hex(&sha256(&[&b"pipeos-box-id"[..], &self.ed25519, &self.ml_dsa_87].concat())[..16])
    }

    /// Both fingerprints, as hexadecimal text.
    #[must_use]
    pub fn as_text(&self) -> (String, String) {
        (hex(&self.ed25519), hex(&self.ml_dsa_87))
    }

    /// The same, read again; `None` if either is not 32 bytes of it.
    #[must_use]
    pub fn from_text(ed25519: &str, ml_dsa_87: &str) -> Option<Self> {
        Some(KnownBy {
            ed25519: unhex(ed25519)?.try_into().ok()?,
            ml_dsa_87: unhex(ml_dsa_87)?.try_into().ok()?,
        })
    }
}

impl Identity {
    /// The identity two seeds stand for ([`SigningKey::new_seed`]). They are
    /// all that has to be kept, and they are secret.
    ///
    /// # Errors
    ///
    /// When the library refuses a seed.
    pub fn from_seeds(ed25519: &[u8; SEED_LEN], ml_dsa_87: &[u8; SEED_LEN]) -> Result<Self, Failed> {
        let failed = Failed("make a key from the seed");
        let ed25519 = SigningKey::from_seed(Algorithm::Ed25519, ed25519)?;
        let pair = PqdsaKeyPair::from_seed(&ML_DSA_87_SIGNING, ml_dsa_87).map_err(|_| failed)?;
        let public = pair.public_key().as_der().map_err(|_| failed)?.as_ref().to_vec();
        let private = pair.to_pkcs8v1().map_err(|_| failed)?.as_ref().to_vec();
        let private = PrivateKeyDer::try_from(private).map_err(|_| failed)?;
        let known_by = KnownBy {
            ed25519: sha256(&ed25519.public_key()),
            ml_dsa_87: sha256(&public),
        };
        let signs = with_aws_lc::sign::any_supported_type(&private).map_err(|_| failed)?;
        Ok(Identity {
            ed25519,
            ml_dsa_87: Arc::new(CertifiedKey::new(vec![public.into()], signs)),
            known_by,
        })
    }

    /// What other boxes know this one by.
    #[must_use]
    pub fn known_by(&self) -> KnownBy {
        self.known_by
    }
}

/// Accepts any ML-DSA-87 key, once the other end has shown that it has the
/// secret half. Whose key it is gets decided in [`Link`], for both keys at
/// once, before a byte is passed on.
#[derive(Debug)]
struct HasTheKey(WebPkiSupportedAlgorithms);

impl HasTheKey {
    fn new() -> Arc<Self> {
        Arc::new(HasTheKey(
            with_aws_lc::default_provider().signature_verification_algorithms,
        ))
    }

    fn check(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        if signed.scheme != SignatureScheme::ML_DSA_87 {
            return Err(rustls::Error::General("not an ML-DSA-87 signature".into()));
        }
        verify_tls13_signature_with_raw_key(message, &SubjectPublicKeyInfoDer::from(key.as_ref()), signed, &self.0)
    }
}

const NOT_TLS13: &str = "TLS 1.2 is not spoken here";

impl ServerCertVerifier for HasTheKey {
    fn verify_server_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General(NOT_TLS13.into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.check(message, key, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ML_DSA_87]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

impl ClientCertVerifier for HasTheKey {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General(NOT_TLS13.into()))
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        key: &CertificateDer<'_>,
        signed: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.check(message, key, signed)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ML_DSA_87]
    }

    fn requires_raw_public_keys(&self) -> bool {
        true
    }
}

/// A connection between two boxes, each of which has shown the other both
/// its keys.
pub struct Link {
    stream: Either,
    peer: KnownBy,
    tied: [u8; 32],
}

enum Either {
    Opened(Box<StreamOwned<ClientConnection, Timed>>),
    Accepted(Box<StreamOwned<ServerConnection, Timed>>),
}

impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Link to {:?}", self.peer)
    }
}

impl Link {
    /// Opens a link to the box at the other end of `stream`. `known` is asked
    /// whether that is the box that was meant; on a no the link is closed
    /// before anything is sent over it.
    ///
    /// # Errors
    ///
    /// When the other end is not the box meant, does not prove both its keys,
    /// or offers anything older.
    pub fn open(me: &Identity, stream: Timed, known: impl Fn(&KnownBy) -> bool) -> io::Result<Self> {
        let mut config = ClientConfig::builder_with_provider(only(kx_group::SECP384R1MLKEM1024))
            .with_protocol_versions(&[&TLS13])
            .map_err(other)?
            .dangerous()
            .with_custom_certificate_verifier(HasTheKey::new())
            .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(me.ml_dsa_87.clone())));
        config.resumption = Resumption::disabled();
        config.enable_sni = false;
        // asked for by the library, and not sent: a box is known by its keys
        let name = ServerName::try_from("box.invalid").map_err(other)?;
        let connection = ClientConnection::new(Arc::new(config), name).map_err(other)?;
        let stream = Either::Opened(Box::new(StreamOwned::new(connection, stream)));
        Self::prove(me, stream, known)
    }

    /// The other end of [`Link::open`], for a connection another box opened.
    ///
    /// # Errors
    ///
    /// As for [`Link::open`].
    pub fn accept(me: &Identity, stream: Timed, known: impl Fn(&KnownBy) -> bool) -> io::Result<Self> {
        let mut config = ServerConfig::builder_with_provider(only(kx_group::SECP384R1MLKEM1024))
            .with_protocol_versions(&[&TLS13])
            .map_err(other)?
            .with_client_cert_verifier(HasTheKey::new())
            .with_cert_resolver(Arc::new(AlwaysResolvesServerRawPublicKeys::new(me.ml_dsa_87.clone())));
        config.session_storage = Arc::new(NoServerSessionStorage {});
        config.send_tls13_tickets = 0;
        let connection = ServerConnection::new(Arc::new(config)).map_err(other)?;
        let stream = Either::Accepted(Box::new(StreamOwned::new(connection, stream)));
        Self::prove(me, stream, known)
    }

    /// The second proof: each end signs, with its Ed25519 key, a value only
    /// the two ends of this connection can work out, and which end it is.
    fn prove(me: &Identity, stream: Either, known: impl Fn(&KnownBy) -> bool) -> io::Result<Self> {
        let refused = |why: &str| io::Error::new(io::ErrorKind::PermissionDenied, why.to_owned());
        let mut link = Link {
            stream,
            peer: KnownBy {
                ed25519: [0; 32],
                ml_dsa_87: [0; 32],
            },
            tied: [0; 32],
        };
        // the handshake, to its end: only then is there such a value
        while link.handshaking() {
            match &mut link.stream {
                Either::Opened(s) => s.conn.complete_io(&mut s.sock)?,
                Either::Accepted(s) => s.conn.complete_io(&mut s.sock)?,
            };
        }
        let (mine, theirs): (&[u8], &[u8]) = match &link.stream {
            Either::Opened(_) => (b"opened", b"accepted"),
            Either::Accepted(_) => (b"accepted", b"opened"),
        };
        let signing = link.export(b"EXPORTER-pipeos-link-ed25519")?;
        link.tied = link.export(b"EXPORTER-pipeos-link-tied")?;
        link.write_all(&me.ed25519.public_key())?;
        link.write_all(&me.ed25519.sign(&[mine, &signing].concat()).map_err(other)?)?;
        link.flush()?;

        let (mut key, mut signature) = ([0; 32], [0; 64]);
        link.read_exact(&mut key)?;
        link.read_exact(&mut signature)?;
        if !verify(Algorithm::Ed25519, &key, &[theirs, &signing].concat(), &signature) {
            return Err(refused("the other box did not prove its Ed25519 key"));
        }
        let shown = match &link.stream {
            Either::Opened(s) => s.conn.peer_certificates(),
            Either::Accepted(s) => s.conn.peer_certificates(),
        };
        let shown = shown
            .and_then(<[_]>::first)
            .ok_or_else(|| refused("the other box showed no key"))?;
        link.peer = KnownBy {
            ed25519: sha256(&key),
            ml_dsa_87: sha256(shown),
        };
        if !known(&link.peer) {
            return Err(refused("the other box is not the one that was meant"));
        }
        Ok(link)
    }

    fn handshaking(&self) -> bool {
        match &self.stream {
            Either::Opened(s) => s.conn.is_handshaking(),
            Either::Accepted(s) => s.conn.is_handshaking(),
        }
    }

    fn export(&self, label: &[u8]) -> io::Result<[u8; 32]> {
        match &self.stream {
            Either::Opened(s) => s.conn.export_keying_material([0; 32], label, None),
            Either::Accepted(s) => s.conn.export_keying_material([0; 32], label, None),
        }
        .map_err(other)
    }

    /// Gives the whole link until another moment.
    pub fn set_until(&mut self, until: Instant) {
        match &mut self.stream {
            Either::Opened(s) => s.sock.set_until(until),
            Either::Accepted(s) => s.sock.set_until(until),
        }
    }

    /// The box at the other end.
    #[must_use]
    pub fn peer(&self) -> KnownBy {
        self.peer
    }

    /// A value both ends of this one connection have and nobody else can: two
    /// people who compare something made from it know that nobody sits between
    /// the boxes.
    #[must_use]
    pub fn tied(&self) -> [u8; 32] {
        self.tied
    }
}

impl Read for Link {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        match &mut self.stream {
            Either::Opened(s) => s.read(buffer),
            Either::Accepted(s) => s.read(buffer),
        }
    }
}

impl Write for Link {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match &mut self.stream {
            Either::Opened(s) => s.write(data),
            Either::Accepted(s) => s.write(data),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.stream {
            Either::Opened(s) => s.flush(),
            Either::Accepted(s) => s.flush(),
        }
    }
}

// ---- the box and an external site (egress gateway)

/// Verified TLS client for outbound HTTPS connections from the egress proxy.
///
/// Prefers hybrid post-quantum key exchange (`X25519MLKEM768`) with standard
/// ECDHE fallback for external APIs. Enforces TLS 1.3 unless `allow_tls12`
/// is explicitly enabled by an Owner.
#[derive(Debug, Clone)]
pub struct Upstream {
    tls13_only: Arc<ClientConfig>,
    with_tls12: Arc<ClientConfig>,
}

/// An encrypted connection to an external HTTPS server.
pub type ToUpstream = StreamOwned<ClientConnection, Timed>;

fn upstream_provider() -> Arc<CryptoProvider> {
    let base = with_aws_lc::default_provider();
    let mut kx_groups: Vec<&'static dyn SupportedKxGroup> = vec![kx_group::X25519MLKEM768];
    for group in base.kx_groups {
        if group.name() != kx_group::X25519MLKEM768.name() {
            kx_groups.push(group);
        }
    }
    Arc::new(CryptoProvider { kx_groups, ..base })
}

impl Upstream {
    /// Builds an [`Upstream`] verifier from the PEM certificate bundle at `path`.
    ///
    /// # Errors
    ///
    /// When the file cannot be read or contains no usable root certificates.
    pub fn from_ca_file(path: &Path) -> Result<Self, Failed> {
        let bytes = fs::read(path).map_err(|_| Failed("read the certificate authorities"))?;
        Self::from_ca_pem(&bytes)
    }

    /// Builds an [`Upstream`] verifier from PEM-encoded root certificates.
    ///
    /// # Errors
    ///
    /// When `pem_bytes` contains no usable root certificates.
    pub fn from_ca_pem(pem_bytes: &[u8]) -> Result<Self, Failed> {
        let failed = Failed("load the certificate authorities");
        let certs: Vec<CertificateDer<'_>> = CertificateDer::pem_slice_iter(pem_bytes)
            .filter_map(Result::ok)
            .collect();
        let mut roots = RootCertStore::empty();
        let (added, _) = roots.add_parsable_certificates(certs);
        if added == 0 {
            return Err(failed);
        }
        let provider = upstream_provider();
        let verifier = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider.clone())
            .build()
            .map_err(|_| failed)?;
        let make = |versions: &[&'static rustls::SupportedProtocolVersion]| -> Result<Arc<ClientConfig>, Failed> {
            let mut config = ClientConfig::builder_with_provider(provider.clone())
                .with_protocol_versions(versions)
                .map_err(|_| Failed("set up encrypted connections"))?
                .with_webpki_verifier(verifier.clone())
                .with_no_client_auth();
            config.resumption = Resumption::disabled();
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            Ok(Arc::new(config))
        };
        Ok(Self {
            tls13_only: make(&[&TLS13])?,
            with_tls12: make(&[&TLS13, &TLS12])?,
        })
    }

    /// Completes a verified TLS handshake with `host` over `stream`.
    ///
    /// # Errors
    ///
    /// When `host` is not a valid server name, certificate verification fails,
    /// or the server only speaks TLS 1.2 while `allow_tls12` is `false`.
    pub fn connect(&self, host: &str, stream: Timed, allow_tls12: bool) -> io::Result<ToUpstream> {
        let name = ServerName::try_from(host.to_owned()).map_err(other)?;
        let config = if allow_tls12 {
            &self.with_tls12
        } else {
            &self.tls13_only
        };
        let conn = ClientConnection::new(config.clone(), name).map_err(other)?;
        let mut tls = StreamOwned::new(conn, stream);
        while tls.conn.is_handshaking() {
            tls.conn.complete_io(&mut tls.sock)?;
        }
        Ok(tls)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn identity(number: u8) -> Identity {
        Identity::from_seeds(&[number; 32], &[number + 100; 32]).unwrap()
    }

    fn pair() -> (Timed, Timed) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let opened = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        (
            Timed::new(opened, until),
            Timed::new(listener.accept().unwrap().0, until),
        )
    }

    /// Box 1 opens a link to box 2; each takes the other for who is given.
    fn link(one_means: KnownBy, two_means: KnownBy) -> (io::Result<Link>, io::Result<Link>) {
        let (opened, accepted) = pair();
        let two = thread::spawn(move || Link::accept(&identity(2), accepted, |who| *who == two_means));
        let one = Link::open(&identity(1), opened, |who| *who == one_means);
        (one, two.join().unwrap())
    }

    #[test]
    fn two_boxes_that_know_each_other_talk() {
        let (one, two) = link(identity(2).known_by(), identity(1).known_by());
        let (mut one, mut two) = (one.unwrap(), two.unwrap());
        assert_eq!(
            (one.peer(), two.peer()),
            (identity(2).known_by(), identity(1).known_by())
        );
        assert_eq!(one.tied(), two.tied());
        one.write_all(b"hello").unwrap();
        one.flush().unwrap();
        let mut said = [0; 5];
        two.read_exact(&mut said).unwrap();
        assert_eq!(&said, b"hello");

        let (again, _) = link(identity(2).known_by(), identity(1).known_by());
        assert_ne!(again.unwrap().tied(), one.tied(), "the value belongs to one connection");
    }

    #[test]
    fn both_keys_have_to_be_the_ones_known() {
        let (one, two) = (identity(1).known_by(), identity(2).known_by());
        let mixed = |good: KnownBy| {
            [
                KnownBy {
                    ed25519: [9; 32],
                    ..good
                },
                KnownBy {
                    ml_dsa_87: [9; 32],
                    ..good
                },
            ]
        };
        for wrong in mixed(two) {
            assert_eq!(link(wrong, one).0.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
        for wrong in mixed(one) {
            assert_eq!(link(two, wrong).1.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
    }

    /// A box without the ML-DSA key cannot use another's, and one that offers
    /// only the classical exchange gets no connection.
    #[test]
    fn a_classical_only_peer_is_refused() {
        let (opened, accepted) = pair();
        let two = thread::spawn(move || Link::accept(&identity(2), accepted, |_| true));
        let me = identity(1);
        let config = ClientConfig::builder_with_provider(only(kx_group::SECP384R1))
            .with_protocol_versions(&[&TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(HasTheKey::new())
            .with_client_cert_resolver(Arc::new(AlwaysResolvesClientRawPublicKeys::new(me.ml_dsa_87.clone())));
        let connection = ClientConnection::new(Arc::new(config), ServerName::try_from("box.invalid").unwrap()).unwrap();
        assert!(StreamOwned::new(connection, opened).write_all(b"hello").is_err());
        assert!(two.join().unwrap().is_err());
    }

    #[test]
    fn an_end_that_sends_a_byte_now_and_then_is_not_waited_for_for_ever() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut slow = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let stream = listener.accept().unwrap().0;
        let began = Instant::now();
        let feeds = thread::spawn(move || {
            // the beginning of a long record, and then a byte at a time
            let mut sent = slow.write_all(&[22, 3, 1, 16, 0]);
            while sent.is_ok() && began.elapsed() < Duration::from_secs(5) {
                sent = slow.write_all(&[1]);
                thread::sleep(Duration::from_millis(50));
            }
        });
        let until = began + Duration::from_millis(400);
        assert!(Link::accept(&identity(1), Timed::new(stream, until), |_| true).is_err());
        assert!(began.elapsed() < Duration::from_secs(2));
        feeds.join().unwrap();
    }

    #[test]
    fn upstream_enforces_tls13_by_default_and_allows_tls12_only_when_permitted() {
        use crate::certificate::{authority, signed_by};

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let ca = authority("api.example", now).unwrap();
        let leaf = signed_by(&ca, "api.example", now).unwrap();
        let chain: Vec<CertificateDer<'_>> = CertificateDer::pem_slice_iter(leaf.certificate.as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        let key = PrivateKeyDer::from_pem_slice(leaf.key.as_bytes()).unwrap();
        let server_cfg = |versions: &[&'static rustls::SupportedProtocolVersion]| {
            Arc::new(
                ServerConfig::builder_with_provider(Arc::new(with_aws_lc::default_provider()))
                    .with_protocol_versions(versions)
                    .unwrap()
                    .with_no_client_auth()
                    .with_single_cert(chain.clone(), key.clone_key())
                    .unwrap(),
            )
        };
        let run_server = |cfg: Arc<ServerConfig>| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let handle = thread::spawn(move || {
                let (sock, _) = listener.accept().unwrap();
                let mut tls = StreamOwned::new(
                    ServerConnection::new(cfg).unwrap(),
                    Timed::new(sock, Instant::now() + Duration::from_secs(5)),
                );
                let mut buf = [0u8; 4];
                if tls.read_exact(&mut buf).is_ok() {
                    let _ = tls.write_all(b"pong");
                    let _ = tls.flush();
                }
            });
            (addr, handle)
        };

        let upstream = Upstream::from_ca_pem(ca.certificate.as_bytes()).unwrap();

        // TLS 1.3 server works with allow_tls12 = false
        let (addr, h) = run_server(server_cfg(&[&TLS13]));
        let sock = TcpStream::connect(addr).unwrap();
        let mut client = upstream
            .connect(
                "api.example",
                Timed::new(sock, Instant::now() + Duration::from_secs(5)),
                false,
            )
            .unwrap();
        client.write_all(b"ping").unwrap();
        client.flush().unwrap();
        let mut back = [0u8; 4];
        client.read_exact(&mut back).unwrap();
        assert_eq!(&back, b"pong");
        h.join().unwrap();

        // Wrong hostname is rejected
        let (addr, h) = run_server(server_cfg(&[&TLS13]));
        let sock = TcpStream::connect(addr).unwrap();
        assert!(
            upstream
                .connect(
                    "other.example",
                    Timed::new(sock, Instant::now() + Duration::from_secs(5)),
                    false
                )
                .is_err()
        );
        h.join().unwrap();

        // TLS 1.2-only server is refused when allow_tls12 = false
        let (addr, h) = run_server(server_cfg(&[&TLS12]));
        let sock = TcpStream::connect(addr).unwrap();
        assert!(
            upstream
                .connect(
                    "api.example",
                    Timed::new(sock, Instant::now() + Duration::from_secs(5)),
                    false
                )
                .is_err()
        );
        h.join().unwrap();

        // TLS 1.2-only server succeeds when allow_tls12 = true
        let (addr, h) = run_server(server_cfg(&[&TLS12]));
        let sock = TcpStream::connect(addr).unwrap();
        let mut client = upstream
            .connect(
                "api.example",
                Timed::new(sock, Instant::now() + Duration::from_secs(5)),
                true,
            )
            .unwrap();
        client.write_all(b"ping").unwrap();
        client.flush().unwrap();
        let mut back = [0u8; 4];
        client.read_exact(&mut back).unwrap();
        assert_eq!(&back, b"pong");
        h.join().unwrap();
    }
}
