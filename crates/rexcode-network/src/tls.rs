//! Certificate loading and Rustls configuration.
//!
//! Rustls and webpki verify the chain, validity period, names and key
//! possession. Callers additionally require the peer's certificate to be byte
//! for byte one that was provisioned, so a certificate issued by a provisioned
//! one is not accepted.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, anyhow, ensure};
use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, RootCertStore, ServerConfig};

/// This end's certificate and private key.
pub struct Identity {
    certificate: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

impl Identity {
    /// The key file must not be accessible to other users.
    pub fn load(certificate: &Path, key: &Path) -> anyhow::Result<Self> {
        let mode = std::fs::metadata(key)
            .with_context(|| format!("cannot read key {}", key.display()))?
            .permissions()
            .mode();
        ensure!(
            mode & 0o077 == 0,
            "key {} is accessible to other users; use chmod 600",
            key.display()
        );
        let pem = std::fs::read(key)?;
        Ok(Self {
            certificate: load_certificate(certificate)?,
            key: PrivateKeyDer::from_pem_slice(&pem)
                .map_err(|error| anyhow!("invalid key {}: {error}", key.display()))?,
        })
    }

    /// Fails if the certificate and key cannot be used together.
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        ServerConfig::builder_with_provider(provider())
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(vec![self.certificate.clone()], self.key.clone_key())
            .context("unusable certificate or key")?;
        Ok(())
    }
}

/// Reads a PEM file holding exactly one certificate.
pub fn load_certificate(path: &Path) -> anyhow::Result<CertificateDer<'static>> {
    let pem = std::fs::read(path)
        .with_context(|| format!("cannot read certificate {}", path.display()))?;
    parse_certificate(&pem).with_context(|| format!("invalid certificate {}", path.display()))
}

pub(crate) fn parse_certificate(pem: &[u8]) -> anyhow::Result<CertificateDer<'static>> {
    let mut certificates = CertificateDer::pem_slice_iter(pem);
    let first = certificates
        .next()
        .context("no certificate found")?
        .map_err(|error| anyhow!("{error}"))?;
    ensure!(certificates.next().is_none(), "expected one certificate");
    // Reject unsupported certificates now rather than at the first handshake.
    roots([first.clone()])?;
    Ok(first)
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(aws_lc_rs::default_provider())
}

fn roots(
    certificates: impl IntoIterator<Item = CertificateDer<'static>>,
) -> anyhow::Result<RootCertStore> {
    let mut store = RootCertStore::empty();
    for certificate in certificates {
        store.add(certificate).context("unusable certificate")?;
    }
    Ok(store)
}

/// Requires a client certificate anchored in `peers`, which must not be empty.
pub(crate) fn server_config(
    identity: &Identity,
    peers: Vec<CertificateDer<'static>>,
) -> anyhow::Result<Arc<ServerConfig>> {
    let verifier =
        WebPkiClientVerifier::builder_with_provider(Arc::new(roots(peers)?), provider()).build()?;
    let mut config = ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_client_cert_verifier(verifier)
        .with_single_cert(vec![identity.certificate.clone()], identity.key.clone_key())?;
    // Every connection verifies the client certificate again.
    config.send_tls13_tickets = 0;
    Ok(Arc::new(config))
}

pub(crate) fn client_config(
    identity: &Identity,
    server: CertificateDer<'static>,
) -> anyhow::Result<Arc<ClientConfig>> {
    let config = ClientConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots([server])?)
        .with_client_auth_cert(vec![identity.certificate.clone()], identity.key.clone_key())?;
    Ok(Arc::new(config))
}
