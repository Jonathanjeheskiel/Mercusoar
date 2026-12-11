//! Encryption between the lab PCs and the hub.
//!
//! Every connection to the hub uses TLS 1.3, so nobody else on the network
//! (another laptop on the same Wi-Fi or hotspot) can read Flares, PC numbers
//! or the assistant passcode.
//!
//! The hub signs with its own key (`HubKey`), kept on the hub PC, so it stays
//! the same from session to session. A lab has no certificate authority, so
//! the lab admins pin the hub instead: they copy the key's fingerprint, shown
//! on the front assistant's screen, into each lab PC's config
//! (`hub_fingerprint`). A PC with a pinned fingerprint only talks to that hub.
//! Without one (developer laptops), any hub is accepted.
//!
//! The assistant login does not depend on the pin:
//!   - Encryption alone stops anyone who only listens to the network.
//!   - The passcode is never sent, not even encrypted. The assistant and the
//!     hub run SPAKE2 (RFC 9382), a key exchange made for short passwords:
//!     each side learns only whether the other knows the same passcode.
//!     Someone who pretends to be the hub (or the assistant) gets ONE guess
//!     per login and nothing to test more guesses on later, so a 6-character
//!     passcode is enough.
//!   - Both sides mix this TLS session's channel binding (RFC 9266) into the
//!     exchange. A fake hub in the middle has a different TLS session with
//!     each side, so it cannot pass a login on to the real hub.
//!   - The hub proves it knows the passcode first, and the app checks that
//!     before it says anything more. So an assistant who logged in is sure to
//!     be talking to the real hub, through an encryption only the two share.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use rcgen::{CertificateParams, KeyPair, PublicKeyData};
use ring::{digest, hmac};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{CertificateError, ClientConfig, ConnectionCommon, DigitallySignedStruct, ServerConfig, SignatureScheme};
use tokio_rustls::{TlsAcceptor, TlsConnector};

/// Length of the per-session value both ends derive from TLS.
pub const BINDING_LEN: usize = 32;
pub type Binding = [u8; BINDING_LEN];

/// RFC 9266 label for TLS 1.3 channel binding.
const BINDING_LABEL: &[u8] = b"EXPORTER-Channel-Binding";
/// SPAKE2 names of the two sides. The hub's includes the channel binding,
/// so the shared key differs on every TLS session.
const ASSISTANT_ID: &[u8] = b"mercusoar assistant v2";
const HUB_ID: &[u8] = b"mercusoar hub v2, TLS session ";
/// What each side signs with the shared key to show it got the same key.
const HUB_CONFIRMS: &[u8] = b"mercusoar hub confirms";
const ASSISTANT_CONFIRMS: &[u8] = b"mercusoar assistant confirms";

/// ring needs no extra build tools on Windows besides the C++ Build Tools
/// that Tauri already requires (aws-lc-rs, rustls' default, also needs CMake
/// and NASM). rustls marks ring deprecated because it lacks post-quantum key
/// exchange; that protects recordings decrypted years later, which does not
/// matter for one lab session's Flares and passcode.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Compare passcodes the way people type them: ignore case, spaces and the dash,
/// so "k7q4mz" and "K7Q-4MZ" both match.
pub fn normalize_passcode(text: &str) -> String {
    text.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_uppercase()).collect()
}

/// SHA-256 of the hub's public key (its SubjectPublicKeyInfo), the value
/// lab PCs pin. It stays the same as long as the hub keeps its key file.
pub type Fingerprint = [u8; 32];

fn fingerprint_of(spki: &[u8]) -> Fingerprint {
    let mut out = [0u8; 32];
    out.copy_from_slice(digest::digest(&digest::SHA256, spki).as_ref());
    out
}

/// How people see a fingerprint: 16 groups of 4 hex digits, e.g. "3FA9 C10B ...".
pub fn fingerprint_text(fp: &Fingerprint) -> String {
    let hex = to_hex(fp).to_uppercase();
    hex.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(" ")
}

/// Reads a fingerprint as typed in the lab config: case, spaces, colons and
/// dashes do not matter.
pub fn parse_fingerprint(text: &str) -> Option<Fingerprint> {
    let hex: String = text.chars().filter(|c| !matches!(c, ' ' | ':' | '-')).collect();
    from_hex(&hex)?.try_into().ok()
}

/// The hub's signing key. Kept in a file on the hub PC, so its fingerprint
/// (the value lab PCs pin) stays the same from session to session.
pub struct HubKey(KeyPair);

impl HubKey {
    /// A new random key (ECDSA P-256).
    pub fn generate() -> Result<Self, String> {
        KeyPair::generate().map(HubKey).map_err(|e| format!("could not make the hub key: {e}"))
    }

    /// Loads the key from `path`, or makes one and saves it there the first
    /// time. A damaged file is an error rather than silently replaced,
    /// because a new key means a new fingerprint on every lab PC.
    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        match std::fs::read(path) {
            Ok(der) => KeyPair::try_from(der.as_slice()).map(HubKey).map_err(|e| {
                format!(
                    "the hub key {} is damaged ({e}). Delete it to make a new one, then update \
                     hub_fingerprint on the lab PCs.",
                    path.display()
                )
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let key = Self::generate()?;
                key.save(path).map_err(|e| format!("could not save the hub key to {}: {e}", path.display()))?;
                Ok(key)
            }
            Err(e) => Err(format!("could not read the hub key {}: {e}", path.display())),
        }
    }

    /// Writes the key to a temporary file first, so a crash never leaves a
    /// half-written key behind.
    fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(&self.0.serialize_der())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    }

    pub fn fingerprint(&self) -> Fingerprint {
        fingerprint_of(&self.0.subject_public_key_info())
    }
}

/// TLS for the hub: a fresh self-signed certificate for the hub's key.
pub fn hub_tls(key: &HubKey) -> Result<TlsAcceptor, String> {
    let fail = |e: &dyn std::fmt::Display| format!("could not set up encryption: {e}");
    let params = CertificateParams::new(vec!["mercusoar-hub".to_string()]).map_err(|e| fail(&e))?;
    let cert = params.self_signed(&key.0).map_err(|e| fail(&e))?;
    let der_key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.0.serialize_der()));
    let config = ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| fail(&e))?
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], der_key)
        .map_err(|e| fail(&e))?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// TLS for the app's connection to the hub. With `pin`, only the hub whose
/// key has that fingerprint is accepted.
pub fn client_tls(pin: Option<Fingerprint>) -> Result<TlsConnector, String> {
    let provider = provider();
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("could not set up encryption: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(HubCert { provider, pin }))
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

/// The per-session value used for channel binding. Both ends get the same
/// value only if they share one TLS session (no one in the middle).
pub fn binding<D>(conn: &ConnectionCommon<D>) -> Result<Binding, String> {
    conn.export_keying_material([0u8; BINDING_LEN], BINDING_LABEL, None)
        .map_err(|e| format!("no channel binding: {e}"))
}

fn identities(binding: &Binding) -> (Identity, Identity) {
    (Identity::new(ASSISTANT_ID), Identity::new(&[HUB_ID, binding.as_slice()].concat()))
}

/// The key both sides end up with, used only to sign the two confirmations.
fn confirm_key(shared: &[u8]) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, shared)
}

fn confirm_message(who: &[u8], binding: &Binding) -> Vec<u8> {
    [who, binding.as_slice()].concat()
}

fn sign_hex(key: &hmac::Key, who: &[u8], binding: &Binding) -> String {
    to_hex(hmac::sign(key, &confirm_message(who, binding)).as_ref())
}

/// Constant-time check of a confirmation sent as hex.
fn verify_hex(key: &hmac::Key, who: &[u8], binding: &Binding, tag: &str) -> bool {
    from_hex(tag).is_some_and(|tag| hmac::verify(key, &confirm_message(who, binding), &tag).is_ok())
}

/// The assistant's side of the login.
pub struct AssistantLogin {
    spake: Spake2<Ed25519Group>,
    binding: Binding,
}

impl AssistantLogin {
    /// Step 1. Returns the state and the message (hex) to send in `hello_assistant`.
    pub fn start(passcode: &str, binding: &Binding) -> (Self, String) {
        let (id_a, id_b) = identities(binding);
        let (spake, msg) = Spake2::<Ed25519Group>::start_a(&Password::new(normalize_passcode(passcode)), &id_a, &id_b);
        (AssistantLogin { spake, binding: *binding }, to_hex(&msg))
    }

    /// Step 3, with the hub's answer. Returns this side's confirmation (hex),
    /// or None if the hub does not know the passcode: either it was typed
    /// wrong, or this is not the real hub.
    pub fn finish(self, hub_msg: &str, hub_confirm: &str) -> Option<String> {
        let binding = self.binding;
        let key = confirm_key(&self.spake.finish(&from_hex(hub_msg)?).ok()?);
        verify_hex(&key, HUB_CONFIRMS, &binding, hub_confirm).then(|| sign_hex(&key, ASSISTANT_CONFIRMS, &binding))
    }

    /// What an attacker who ignores the hub's confirmation would send.
    #[cfg(test)]
    pub fn confirm_without_checking(self, hub_msg: &str) -> String {
        let binding = self.binding;
        let key = confirm_key(&self.spake.finish(&from_hex(hub_msg).unwrap()).unwrap());
        sign_hex(&key, ASSISTANT_CONFIRMS, &binding)
    }
}

/// The hub's side of one login, waiting for the assistant's confirmation.
pub struct HubLogin {
    key: hmac::Key,
    binding: Binding,
}

impl HubLogin {
    /// Step 2, with the assistant's message. Returns the state, the hub's
    /// message and the hub's confirmation (both hex). None if the message is
    /// malformed.
    pub fn answer(passcode: &str, binding: &Binding, assistant_msg: &str) -> Option<(Self, String, String)> {
        let (id_a, id_b) = identities(binding);
        let (spake, msg) = Spake2::<Ed25519Group>::start_b(&Password::new(normalize_passcode(passcode)), &id_a, &id_b);
        let key = confirm_key(&spake.finish(&from_hex(assistant_msg)?).ok()?);
        let confirm = sign_hex(&key, HUB_CONFIRMS, binding);
        Some((HubLogin { key, binding: *binding }, to_hex(&msg), confirm))
    }

    /// Step 4: does the assistant's confirmation show it knows the passcode?
    pub fn check(&self, assistant_confirm: &str) -> bool {
        verify_hex(&self.key, ASSISTANT_CONFIRMS, &self.binding, assistant_confirm)
    }
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || text.len() > 128 {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| text.get(i..i + 2).and_then(|pair| u8::from_str_radix(pair, 16).ok()))
        .collect()
}

/// Checks the hub's self-signed certificate: with a pin, its key must have
/// the pinned fingerprint; without one, any key is accepted. Either way the
/// hub must prove it holds that key's private half (the signature checks
/// below), so a pinned key cannot be copied from the certificate alone.
#[derive(Debug)]
struct HubCert {
    provider: Arc<CryptoProvider>,
    pin: Option<Fingerprint>,
}

impl ServerCertVerifier for HubCert {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let Some(pin) = &self.pin else { return Ok(ServerCertVerified::assertion()) };
        let cert = webpki::EndEntityCert::try_from(end_entity)
            .map_err(|_| rustls::Error::InvalidCertificate(CertificateError::BadEncoding))?;
        if fingerprint_of(cert.subject_public_key_info().as_ref()) != *pin {
            return Err(rustls::Error::InvalidCertificate(CertificateError::ApplicationVerificationFailure));
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs one whole login between an assistant who typed `typed` and a hub
    /// whose passcode is `real`, each on its own TLS session.
    fn log_in(typed: &str, real: &str, app: &Binding, hub: &Binding) -> (Option<String>, Option<HubLogin>) {
        let (login, hello) = AssistantLogin::start(typed, app);
        let Some((hub_login, reply, confirm)) = HubLogin::answer(real, hub, &hello) else { return (None, None) };
        (login.finish(&reply, &confirm), Some(hub_login))
    }

    #[test]
    fn fingerprints_read_back_however_they_are_written() {
        let key = HubKey::generate().unwrap();
        let fp = key.fingerprint();
        let text = fingerprint_text(&fp);
        assert_eq!(text.len(), 64 + 15);
        assert_eq!(parse_fingerprint(&text), Some(fp));
        assert_eq!(parse_fingerprint(&text.replace(' ', ":").to_lowercase()), Some(fp));
        assert_eq!(parse_fingerprint(&text.replace(' ', "")), Some(fp));
        assert_eq!(parse_fingerprint(&text[..60]), None);
        assert_eq!(parse_fingerprint("not a fingerprint"), None);
    }

    #[test]
    fn the_certificate_carries_the_key_fingerprint() {
        // The hub computes the fingerprint from its key; the app computes it
        // from the certificate it receives. They must agree.
        let key = HubKey::generate().unwrap();
        let cert = CertificateParams::new(vec!["mercusoar-hub".into()]).unwrap().self_signed(&key.0).unwrap();
        let parsed = webpki::EndEntityCert::try_from(cert.der()).unwrap();
        assert_eq!(fingerprint_of(parsed.subject_public_key_info().as_ref()), key.fingerprint());
    }

    #[test]
    fn the_hub_key_is_kept_and_a_damaged_one_is_not_replaced() {
        let dir = std::env::temp_dir().join(format!("mercusoar-key-test-{}", std::process::id()));
        let path = dir.join("hub-key.der");
        let _ = std::fs::remove_dir_all(&dir);
        let first = HubKey::load_or_create(&path).unwrap();
        let again = HubKey::load_or_create(&path).unwrap();
        assert_eq!(first.fingerprint(), again.fingerprint());
        std::fs::write(&path, b"garbage").unwrap();
        assert!(HubKey::load_or_create(&path).err().unwrap().contains("damaged"));
        assert_eq!(std::fs::read(&path).unwrap(), b"garbage");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn right_passcode_logs_in_however_it_is_typed() {
        let session = [7u8; BINDING_LEN];
        let (confirm, hub) = log_in("k7q 4mz", "K7Q-4MZ", &session, &session);
        assert!(hub.unwrap().check(&confirm.unwrap()));
    }

    #[test]
    fn wrong_passcode_fails_on_both_sides() {
        let session = [7u8; BINDING_LEN];
        // The app sees the hub does not know its passcode...
        let (confirm, _) = log_in("AAA-AAA", "K7Q-4MZ", &session, &session);
        assert!(confirm.is_none());
        // ...and the hub refuses a confirmation sent anyway.
        let (login, hello) = AssistantLogin::start("AAA-AAA", &session);
        let (hub, reply, _) = HubLogin::answer("K7Q-4MZ", &session, &hello).unwrap();
        assert!(!hub.check(&login.confirm_without_checking(&reply)));
    }

    #[test]
    fn a_login_passed_on_through_another_session_fails() {
        // Someone in the middle has one TLS session with the app and another
        // with the hub, so the two sides see different bindings.
        let (confirm, _) = log_in("K7Q-4MZ", "K7Q-4MZ", &[7u8; BINDING_LEN], &[8u8; BINDING_LEN]);
        assert!(confirm.is_none());
        let (login, hello) = AssistantLogin::start("K7Q-4MZ", &[7u8; BINDING_LEN]);
        let (hub, reply, _) = HubLogin::answer("K7Q-4MZ", &[8u8; BINDING_LEN], &hello).unwrap();
        assert!(!hub.check(&login.confirm_without_checking(&reply)));
    }

    #[test]
    fn nothing_sent_contains_the_passcode_and_junk_is_refused() {
        let session = [7u8; BINDING_LEN];
        let (_, hello) = AssistantLogin::start("K7Q-4MZ", &session);
        assert!(!hello.to_uppercase().contains("K7Q") && !hello.to_uppercase().contains("4MZ"));
        assert!(HubLogin::answer("K7Q-4MZ", &session, "not hex").is_none());
        assert!(HubLogin::answer("K7Q-4MZ", &session, "").is_none());
        assert!(HubLogin::answer("K7Q-4MZ", &session, &"00".repeat(33)).is_none());
        let (_, hello) = AssistantLogin::start("K7Q-4MZ", &session);
        let (hub, _, _) = HubLogin::answer("K7Q-4MZ", &session, &hello).unwrap();
        assert!(!hub.check("") && !hub.check("zz") && !hub.check(&"00".repeat(32)));
    }
}
