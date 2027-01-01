//! HTTP transport shared by the Worker and account API.
use std::sync::Arc;
use std::time::Duration;

use reqwest::{Client, Url, redirect};
use rustls_platform_verifier::BuilderVerifierExt;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// The longest wait for any bytes of a reply before the attempt is retried.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain("localhost")) => true,
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    }
}

/// The hub's TLS settings: ring, safe protocol versions and the platform's
/// certificate verifier.
fn tls_config() -> Result<rustls::ClientConfig, String> {
    // rustls deprecates ring's provider only for lacking post-quantum key
    // exchange. aws-lc-rs has it, at the cost of a large C build; moving
    // to it is a follow-up. Downloads also require signatures (ADR 0003).
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_platform_verifier()
        .map_err(|e| e.to_string())?
        .with_no_client_auth())
}

/// The client [`report_client`] returns.
pub type ReportClient = Client;

/// An HTTPS-only client with the hub's TLS settings and no credentials, for
/// the shell's crash reports, so they need no second TLS stack.
pub fn report_client() -> Result<Client, String> {
    Client::builder()
        .tls_backend_preconfigured(tls_config()?)
        .redirect(redirect::Policy::none())
        .referer(false)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .https_only(true)
        .build()
        .map_err(|e| e.to_string())
}

/// Both the download Worker and account API carry credentials.
pub(crate) fn http_client(origin: &Url) -> Result<Client, String> {
    let loopback = origin.scheme() == "http" && is_loopback(origin);
    let mut builder = Client::builder()
        .tls_backend_preconfigured(tls_config()?)
        .redirect(redirect::Policy::none())
        .referer(false)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .https_only(!loopback);
    if loopback {
        // A proxy from the environment would see a plain-HTTP key.
        builder = builder.no_proxy();
        if origin.host_str() == Some("localhost") {
            builder = builder.resolve("localhost", (std::net::Ipv4Addr::LOCALHOST, 0).into());
        }
    }
    builder.build().map_err(|e| e.to_string())
}

/// Why a request got no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    Offline,
    /// The server's certificate looks expired or not yet valid. The services
    /// renew theirs long before that, so this PC's clock is the likely cause.
    ClockWrong,
}

pub(crate) fn failure(error: &reqwest::Error) -> Failure {
    if is_date_error(error) {
        Failure::ClockWrong
    } else {
        Failure::Offline
    }
}

fn is_date_error(error: &(dyn std::error::Error + 'static)) -> bool {
    use rustls::CertificateError as C;
    let mut next = Some(error);
    while let Some(error) = next {
        if let Some(rustls::Error::InvalidCertificate(
            C::Expired | C::ExpiredContext { .. } | C::NotValidYet | C::NotValidYetContext { .. },
        )) = error.downcast_ref()
        {
            return true;
        }
        // An I/O error's `source` skips the error it was made from.
        next = match error
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref)
        {
            Some(inner) => Some(inner),
            None => error.source(),
        };
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::{CertificateError, Error};

    #[test]
    fn a_certificate_date_is_told_from_other_failures() {
        // As the HTTP client wraps it: an I/O error inside an I/O error.
        let wrapped = |e: Error| std::io::Error::other(std::io::Error::other(e));
        for date in [CertificateError::Expired, CertificateError::NotValidYet] {
            assert!(is_date_error(&wrapped(Error::InvalidCertificate(date))));
        }
        for other in [
            Error::InvalidCertificate(CertificateError::UnknownIssuer),
            Error::InvalidCertificate(CertificateError::Revoked),
            Error::HandshakeNotComplete,
        ] {
            assert!(!is_date_error(&wrapped(other)));
        }
        assert!(!is_date_error(&std::io::Error::other("refused")));
    }
}
