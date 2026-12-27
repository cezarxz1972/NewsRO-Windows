//! Site certificates, checked without leaving traces in the Windows account. Windows' own check
//! downloads revocation lists and keeps them in `AppData\LocalLow\Microsoft\CryptnetUrlCache`.
//! NewsRO first checks the certificate itself, against the authorities Mozilla trusts and those this
//! computer trusts (a company's own, for its proxy). Only what it cannot place, such as a site that
//! forgets to send its intermediate certificate, or what the computer explicitly distrusts, goes to
//! Windows, which has the last word.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, Error, RootCertStore, SignatureScheme};

#[derive(Debug)]
struct Verifier {
    own: Arc<WebPkiServerVerifier>,
    distrusted: Vec<CertificateDer<'static>>,
    system: Arc<dyn ServerCertVerifier>,
}

/// The same as in `Http::new`: classic suites are fine for news sites.
#[allow(deprecated)]
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

impl Verifier {
    fn new(
        mut roots: RootCertStore,
        distrusted: Vec<CertificateDer<'static>>,
        system: Arc<dyn ServerCertVerifier>,
        provider: Arc<CryptoProvider>,
    ) -> Option<Verifier> {
        let mut refused = RootCertStore::empty();
        refused.add_parsable_certificates(distrusted.iter().cloned());
        roots.roots.retain(|root| !refused.roots.iter().any(|r| r.subject_public_key_info == root.subject_public_key_info));
        let own = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider).build().ok()?;
        Some(Verifier { own, distrusted, system })
    }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, Error> {
        let known = !self.distrusted.iter().any(|d| d == end_entity || intermediates.contains(d));
        if known {
            match self.own.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now) {
                Err(Error::InvalidCertificate(CertificateError::UnknownIssuer)) => {}
                decided => return decided,
            }
        }
        self.system.verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.own.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(&self, message: &[u8], cert: &CertificateDer<'_>, dss: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.own.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.own.supported_verify_schemes()
    }
}

#[cfg(windows)]
pub use windows::config;

#[cfg(windows)]
mod windows {
    use rustls::ClientConfig;
    use schannel::cert_context::ValidUses;
    use schannel::cert_store::CertStoreBuilder;

    use super::*;

    const SERVER_AUTH: &str = "1.3.6.1.5.5.7.3.1";

    /// The certificates of one Windows store, opened for reading only.
    fn stored(name: &str, usable: fn(ValidUses) -> bool) -> Vec<CertificateDer<'static>> {
        let Ok(store) = CertStoreBuilder::new().read_only().open_current_user(name) else { return Vec::new() };
        store.certs().filter(|c| c.valid_uses().is_ok_and(usable)).map(|c| CertificateDer::from(c.to_der().to_vec())).collect()
    }

    fn for_sites(uses: ValidUses) -> bool {
        match uses {
            ValidUses::All => true,
            ValidUses::Oids(oids) => oids.iter().any(|o| o == SERVER_AUTH),
        }
    }

    /// None: reqwest keeps using the check of Windows alone.
    pub fn config() -> Option<ClientConfig> {
        let provider = provider();
        let mut roots = RootCertStore { roots: webpki_roots::TLS_SERVER_ROOTS.to_vec() };
        roots.add_parsable_certificates(stored("ROOT", for_sites));
        let system = Arc::new(rustls_platform_verifier::Verifier::new(provider.clone()).ok()?);
        let verifier = Verifier::new(roots, stored("Disallowed", |_| true), system, provider.clone())?;
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .ok()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        Some(config)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn windows_gives_its_authorities() {
            assert!(config().is_some());
            assert!(!stored("ROOT", for_sites).is_empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;

    // Signed by `root`, valid 2026-12-27 to 2035-03-15, for stiri.test.
    const KNOWN: &[u8] = include_bytes!("../tests/fixtures/tls/known.der");
    // The same, signed by an authority nobody knows.
    const UNKNOWN: &[u8] = include_bytes!("../tests/fixtures/tls/unknown.der");
    const ROOT: &[u8] = include_bytes!("../tests/fixtures/tls/root.der");
    const IN_2030: u64 = 1_900_000_000;
    const IN_2040: u64 = 2_210_000_000;

    /// Stands for Windows: counts the questions and refuses every certificate.
    #[derive(Debug, Default)]
    struct System(AtomicUsize);

    impl ServerCertVerifier for System {
        fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, Error> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(Error::InvalidCertificate(CertificateError::Revoked))
        }
        fn verify_tls12_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
            unreachable!()
        }
        fn verify_tls13_signature(&self, _: &[u8], _: &CertificateDer<'_>, _: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
            unreachable!()
        }
        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            Vec::new()
        }
    }

    /// The answer, and how many times Windows was asked.
    fn check(cert: &'static [u8], host: &'static str, at: u64, distrusted: &[&'static [u8]]) -> (Result<(), Error>, usize) {
        let mut roots = RootCertStore::empty();
        roots.add(ROOT.into()).unwrap();
        let system = Arc::new(System::default());
        // Without a single trusted authority there is nothing to build; Mozilla's are always there.
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let distrusted = distrusted.iter().map(|d| CertificateDer::from(*d)).collect();
        let provider = provider();
        let verifier = Verifier::new(roots, distrusted, system.clone(), provider).unwrap();
        let answer = verifier.verify_server_cert(&cert.into(), &[], &host.try_into().unwrap(), &[], UnixTime::since_unix_epoch(Duration::from_secs(at)));
        (answer.map(|_| ()), system.0.load(Ordering::Relaxed))
    }

    #[test]
    fn a_known_authority_is_enough() {
        assert_eq!(check(KNOWN, "stiri.test", IN_2030, &[]), (Ok(()), 0));
    }

    #[test]
    fn an_expired_or_foreign_certificate_is_refused_at_once() {
        for (host, at) in [("stiri.test", IN_2040), ("alt.test", IN_2030)] {
            let (answer, asked) = check(KNOWN, host, at, &[]);
            assert!(answer.is_err());
            assert_eq!(asked, 0);
        }
    }

    #[test]
    fn windows_decides_what_is_unknown_or_distrusted() {
        let refused = Err(Error::InvalidCertificate(CertificateError::Revoked));
        assert_eq!(check(UNKNOWN, "stiri.test", IN_2030, &[]), (refused.clone(), 1));
        assert_eq!(check(KNOWN, "stiri.test", IN_2030, &[KNOWN]), (refused.clone(), 1));
        assert_eq!(check(KNOWN, "stiri.test", IN_2030, &[ROOT]), (refused, 1));
    }
}
