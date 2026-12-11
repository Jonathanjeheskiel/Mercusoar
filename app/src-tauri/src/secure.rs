//! Encryption between the lab PCs and the hub.
//!
//! Every connection to the hub uses TLS 1.3, so nobody else on the network
//! (another laptop on the same Wi-Fi or hotspot) can read Flares, PC numbers
//! or the assistant passcode.
//!
//! The hub makes a new self-signed certificate every session, like the
//! passcode. A lab has no certificate authority, so the app cannot check the
//! certificate against one. Two things still protect the important parts:
//!   - Encryption alone stops anyone who only listens to the network.
//!   - The assistant passcode is never sent, not even encrypted. The app sends
//!     an HMAC of the passcode over a value both ends take from this one TLS
//!     session ("channel binding", RFC 9266). A fake hub in the middle has a
//!     different TLS session with each side, so a proof it passes on is
//!     refused by the real hub.

use std::sync::Arc;

use ring::hmac;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{ClientConfig, ConnectionCommon, DigitallySignedStruct, ServerConfig, SignatureScheme};
use tokio_rustls::{TlsAcceptor, TlsConnector};

/// Length of the per-session value both ends derive from TLS.
pub const BINDING_LEN: usize = 32;
pub type Binding = [u8; BINDING_LEN];

/// RFC 9266 label for TLS 1.3 channel binding.
const BINDING_LABEL: &[u8] = b"EXPORTER-Channel-Binding";
/// Separates this HMAC from any other use of the passcode.
const PROOF_CONTEXT: &[u8] = b"mercusoar assistant login v1";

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

/// TLS for the hub, with a fresh self-signed certificate.
pub fn hub_tls() -> Result<TlsAcceptor, String> {
    let fail = |e: &dyn std::fmt::Display| format!("could not set up encryption: {e}");
    let cert = rcgen::generate_simple_self_signed(vec!["mercusoar-hub".to_string()]).map_err(|e| fail(&e))?;
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()));
    let config = ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| fail(&e))?
        .with_no_client_auth()
        .with_single_cert(vec![cert.cert.der().clone()], key)
        .map_err(|e| fail(&e))?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

/// TLS for the app's connection to the hub.
pub fn client_tls() -> Result<TlsConnector, String> {
    let provider = provider();
    let config = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| format!("could not set up encryption: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(SessionCert(provider)))
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(config)))
}

/// The per-session value used for channel binding. Both ends get the same
/// value only if they share one TLS session (no one in the middle).
pub fn binding<D>(conn: &ConnectionCommon<D>) -> Result<Binding, String> {
    conn.export_keying_material([0u8; BINDING_LEN], BINDING_LABEL, None)
        .map_err(|e| format!("no channel binding: {e}"))
}

fn proof_key(passcode: &str) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, normalize_passcode(passcode).as_bytes())
}

fn proof_message(binding: &Binding) -> Vec<u8> {
    [PROOF_CONTEXT, binding.as_slice()].concat()
}

/// What an assistant sends instead of the passcode (hex).
pub fn assistant_proof(passcode: &str, binding: &Binding) -> String {
    let tag = hmac::sign(&proof_key(passcode), &proof_message(binding));
    tag.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Hub side: does `proof` show the sender knows `passcode`, on this session?
/// Compares in constant time.
pub fn check_assistant_proof(passcode: &str, binding: &Binding, proof: &str) -> bool {
    let Some(tag) = from_hex(proof) else { return false };
    hmac::verify(&proof_key(passcode), &proof_message(binding), &tag).is_ok()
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

/// Accepts the hub's self-signed session certificate. It still checks that
/// the hub holds that certificate's private key; channel binding (above)
/// protects the assistant login.
#[derive(Debug)]
struct SessionCert(Arc<CryptoProvider>);

impl ServerCertVerifier for SessionCert {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_needs_the_right_passcode_and_session() {
        let session = [7u8; BINDING_LEN];
        let proof = assistant_proof("k7q-4mz", &session);
        assert!(check_assistant_proof("K7Q4MZ", &session, &proof));
        assert!(!check_assistant_proof("AAA-AAA", &session, &proof));
        // Passed on by someone in the middle: a different TLS session.
        assert!(!check_assistant_proof("K7Q-4MZ", &[8u8; BINDING_LEN], &proof));
        assert!(!check_assistant_proof("K7Q-4MZ", &session, "not hex"));
        assert!(!check_assistant_proof("K7Q-4MZ", &session, ""));
        assert!(!proof.contains("K7Q"));
    }
}
