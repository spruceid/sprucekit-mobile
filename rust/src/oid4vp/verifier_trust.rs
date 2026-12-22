//! Trust in the verifier behind an X.509 Client Identifier Prefix
//! (`x509_san_dns`, `x509_hash`, and draft 18 `x509_san_uri`).
//!
//! OID4VP 1.0 §5.9.3 requires the Wallet to validate the trust chain of the
//! Request Object's `x5c` certificate. The integrator passes the trust anchors
//! (PEM). A request must be a signed Request Object, and its `x5c` chain must
//! be sound (see [`validate_chain`]: validity periods, signatures, CA and path
//! length constraints, name constraints, critical extensions). A sound chain
//! that does not lead to one of the anchors, or any chain when none are
//! configured, is unanchored: the verifier is not trusted.
//!
//! The SDK keeps no list of trusted `client_id`s, so under §5.9.3 a request
//! whose certificate names a host must send its response back to that name,
//! whether or not the chain is trusted:
//! - `x509_san_dns`: the `response_uri` host equals the `client_id`. Over the
//!   DC API the response goes to the calling origin, which the platform
//!   reports and the consent screen shows, so any `expected_origins` that
//!   holds that origin is accepted;
//! - draft 18 `x509_san_uri`: the `response_uri` equals the `client_id`;
//! - `x509_hash` names no host, so its response may go anywhere.
//!
//! An unanchored chain that meets this rule is accepted and reported as
//! [`VerifierAuthentication::X509Unverified`], so that the app can warn the
//! user and let them decide. This is SDK policy: §5.9.3 itself requires a
//! validated chain. Every other X.509 verifier is refused with an
//! [`UntrustedVerifier`] error (or the `openid4vp` crate's
//! `UntrustedCertificate`); see [`is_untrusted_verifier`].

use std::{cell::Cell, future::Future};

use anyhow::{bail, Context, Result};
use openid4vp::core::{
    authorization_request::{
        verification::{
            verifier::P256Verifier,
            x509::{
                get_header_certificate, validate_chain, validate_signature, UntrustedCertificate,
                X509Trust,
            },
            x509_hash,
        },
        AuthorizationRequestObject,
    },
    metadata::WalletMetadata,
};
use url::Url;
use x509_cert::Certificate;

/// Client Identifier Prefixes whose verifier is identified by an X.509
/// certificate. `x509_san_uri` exists only in draft 18.
const X509_CLIENT_ID_SCHEMES: [&str; 3] = ["x509_san_dns", "x509_hash", "x509_san_uri"];

/// How the verifier behind a request was authenticated.
///
/// Read it before showing the verifier's `client_id` to the user: only
/// [`VerifierAuthentication::X509TrustedChain`] means an X.509 identity was
/// checked against the configured trust roots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum VerifierAuthentication {
    /// `x509_san_dns` / `x509_hash` (and draft 18 `x509_san_dns` /
    /// `x509_san_uri`): the Request Object is signed by the `x5c` leaf, and
    /// the chain was validated to a configured trust root (RFC 5280 path
    /// validation): every certificate within its validity period, each issuer
    /// signature, CA and path length constraints, name constraints of every CA
    /// in the path (DNS, directory and URI names), and no unrecognized
    /// critical extension.
    ///
    /// Not checked: revocation (no CRL or OCSP lookup), and the leaf's
    /// extendedKeyUsage (OID4VP 1.0 defines none for verifiers).
    X509TrustedChain,
    /// An X.509 request whose signed chain is sound but does not lead to a
    /// configured trust root (or none are configured). OID4VP 1.0 §5.9.3
    /// itself requires a trusted chain; the SDK accepts the request so that
    /// the user can decide. No trusted root vouches for this verifier, so warn
    /// the user and treat it as unauthenticated: name it by the host its
    /// response goes to (over the DC API, the calling origin), not by its
    /// `client_id`.
    ///
    /// Also reported for an X.509 prefix by a [`PermissionRequest`] built
    /// with [`PermissionRequest::new`], which does not know whether the
    /// request was verified.
    ///
    /// [`PermissionRequest`]: super::permission_request::PermissionRequest
    /// [`PermissionRequest::new`]: super::permission_request::PermissionRequest::new
    X509Unverified,
    /// Any other Client Identifier Prefix: not judged by this flag.
    NotX509,
}

impl VerifierAuthentication {
    /// The result for a request that passed client authentication, where
    /// `x509_trust` is what that authentication recorded (see
    /// [`with_x509_trust`]).
    pub(crate) fn authenticated(
        client_id_scheme: Option<&str>,
        x509_trust: Option<X509Trust>,
    ) -> Self {
        match x509_trust {
            Some(X509Trust::TrustedChain) if is_x509_client_id_scheme(client_id_scheme) => {
                Self::X509TrustedChain
            }
            _ => Self::unauthenticated(client_id_scheme),
        }
    }

    /// The result for a request whose client authentication was not run here.
    /// Never [`VerifierAuthentication::X509TrustedChain`].
    pub(crate) fn unauthenticated(client_id_scheme: Option<&str>) -> Self {
        if is_x509_client_id_scheme(client_id_scheme) {
            Self::X509Unverified
        } else {
            Self::NotX509
        }
    }
}

fn is_x509_client_id_scheme(client_id_scheme: Option<&str>) -> bool {
    client_id_scheme.is_some_and(|scheme| X509_CLIENT_ID_SCHEMES.contains(&scheme))
}

/// A request refused because its X.509 verifier is not trusted: the request
/// is not signed, its `x5c` chain is not sound, or the chain is unanchored and
/// the response does not go to the name the certificate is bound to.
///
/// The `openid4vp` crate refuses the v1 cases with its own
/// [`UntrustedCertificate`]; [`is_untrusted_verifier`] recognizes both.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct UntrustedVerifier(String);

/// Whether `error`, or an error it wraps, refuses the verifier as untrusted
/// ([`UntrustedVerifier`] or the `openid4vp` crate's
/// [`UntrustedCertificate`]). Every entry point turns it into its error
/// enum's `UntrustedVerifier` case.
pub(crate) fn is_untrusted_verifier(error: &anyhow::Error) -> bool {
    error.downcast_ref::<UntrustedCertificate>().is_some()
        || error.downcast_ref::<UntrustedVerifier>().is_some()
}

/// The Request Object JWT an X.509 Client Identifier Prefix must come with
/// (OID4VP 1.0 §5.9.3). Without one there is no certificate to check, so the
/// verifier is refused as untrusted.
pub(crate) fn signed_request_jwt(scheme: &str, request_jwt: Option<String>) -> Result<String> {
    request_jwt.ok_or_else(|| unsigned_x509_request(scheme).into())
}

fn unsigned_x509_request(scheme: &str) -> UntrustedVerifier {
    UntrustedVerifier(format!(
        "an {scheme} request must be a signed Request Object, so the verifier of this unsigned request is not trusted"
    ))
}

tokio::task_local! {
    /// What X.509 client authentication established for the request being
    /// validated in this task.
    static X509_TRUST: Cell<Option<X509Trust>>;
}

/// Run `validation`, which runs client authentication through the
/// `openid4vp` crate's `RequestVerifier` callbacks, and return its output with
/// the trust those callbacks recorded with [`record_x509_trust`]. The callbacks
/// can only return `()`, so the result travels through a task-local value
/// scoped to this one validation.
pub(crate) async fn with_x509_trust<F: Future>(validation: F) -> (F::Output, Option<X509Trust>) {
    X509_TRUST
        .scope(Cell::new(None), async move {
            let output = validation.await;
            (output, X509_TRUST.with(Cell::get))
        })
        .await
}

/// Record the trust X.509 client authentication established. Outside
/// [`with_x509_trust`] it is dropped, and the verifier is reported as
/// unauthenticated.
pub(crate) fn record_x509_trust(trust: X509Trust) {
    let _ = X509_TRUST.try_with(|cell| cell.set(Some(trust)));
}

/// Accept a request that was refused only because nothing configured vouches
/// for its certificate, as [`X509Trust::Untrusted`]. The chain is sound (see
/// `X509VerificationError::is_unanchored`) and the crate checks the request
/// signature before the chain, so the caller must only make sure that the app
/// is not left showing a name the certificate claims. Any other error stays an
/// error.
pub(crate) fn accept_unanchored(result: Result<X509Trust>) -> Result<X509Trust> {
    result.or_else(|error| {
        let unanchored = error
            .downcast_ref::<UntrustedCertificate>()
            .is_some_and(|untrusted| untrusted.chain_error.is_unanchored());
        if unanchored {
            log::debug!("accepting an unverified verifier: {error:#}");
            Ok(X509Trust::Untrusted)
        } else {
            Err(error)
        }
    })
}

/// Validate an `x509_hash` request: the certificate hash, the request
/// signature and the `x5c` chain. A sound chain that leads to no trusted root
/// gives [`X509Trust::Untrusted`]: a hash claims no name, so the user can
/// decide on an unverified verifier without being shown a false one.
pub(crate) fn validate_x509_hash(
    metadata: &WalletMetadata,
    request: &AuthorizationRequestObject,
    request_jwt: String,
    trusted_roots: Option<&[Certificate]>,
) -> Result<X509Trust> {
    accept_unanchored(
        x509_hash::validate::<P256Verifier>(metadata, request, request_jwt, trusted_roots)
            .map(|()| X509Trust::TrustedChain),
    )
}

/// Parse the trusted verifier roots an integrator passes (PEM), which anchor
/// the `x5c` chain of `x509_san_dns` and `x509_hash` requests (OID4VP 1.0
/// §5.9.3). An entry may hold several certificates.
///
/// `None` stays `None` and `Some` of an empty list stays empty; both mean that
/// no certificate is trusted, so an accepted X.509 request is unverified. An
/// entry that is empty or not a PEM certificate is an error.
pub(crate) fn parse_trusted_verifier_roots(
    pems: Option<&[String]>,
) -> Result<Option<Vec<Certificate>>> {
    let Some(pems) = pems else {
        return Ok(None);
    };
    let mut roots = Vec::new();
    for (index, pem) in pems.iter().enumerate() {
        // `load_pem_chain` panics on empty input, and does not strip trailing
        // spaces or tabs, so a PEM pasted with them would not parse. Trim first.
        let pem = pem.trim();
        if pem.is_empty() {
            bail!("trusted verifier root {index} is empty");
        }
        let certificates = Certificate::load_pem_chain(pem.as_bytes())
            .map_err(|e| anyhow::anyhow!("{e}"))
            .with_context(|| format!("trusted verifier root {index} is not a PEM certificate"))?;
        if certificates.is_empty() {
            bail!("trusted verifier root {index} holds no PEM certificate");
        }
        roots.extend(certificates);
    }
    Ok(Some(roots))
}

/// Refuse a request object whose signature the SDK does not check (passed
/// already parsed, as JSON, or decoded from a JWT without verification) if it
/// uses an X.509 Client Identifier Prefix: without a checked signature under
/// the `x5c` leaf there is no certificate to trust (OID4VP 1.0 §5.9.3), so the
/// error is an [`UntrustedVerifier`]. Other prefixes are not judged here.
pub(crate) fn check_unverified_x509_request(client_id_scheme: Option<&str>) -> Result<()> {
    match client_id_scheme.filter(|s| is_x509_client_id_scheme(Some(s))) {
        Some(scheme) => Err(UntrustedVerifier(format!(
            "an {scheme} request must be a signed Request Object that the SDK verifies, and this request is not signed or its signature is not checked, so its verifier is not trusted"
        ))
        .into()),
        None => Ok(()),
    }
}

/// The draft 18 X.509 Client Identifier Schemes.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Draft18X509Scheme {
    SanDns,
    SanUri,
}

impl Draft18X509Scheme {
    fn name(self) -> &'static str {
        match self {
            Self::SanDns => "x509_san_dns",
            Self::SanUri => "x509_san_uri",
        }
    }
}

/// Validate a draft 18 Request Object's signature under the leaf and its
/// `x5c` chain to `trusted_roots` (OID4VP 1.0 §5.9.3), and require the response
/// to go to the name the certificate is bound to, whether or not the chain is
/// trusted: the `response_uri` host (`x509_san_dns`) or the `response_uri`
/// itself (`x509_san_uri`) must equal `client_id`. The caller must also run the
/// draft 18 validator, which binds the leaf's SAN to `client_id`.
///
/// Only a sound but unanchored chain (see
/// `X509VerificationError::is_unanchored`) may rely on that rule, and gives
/// [`X509Trust::Untrusted`]. A chain that is not sound, or an unanchored one
/// whose response goes elsewhere, is an [`UntrustedVerifier`] error.
pub(crate) fn validate_draft18_x509(
    metadata: &WalletMetadata,
    jwt: &str,
    trusted_roots: Option<&[Certificate]>,
    scheme: Draft18X509Scheme,
    client_id: &str,
    response_uri: &Url,
) -> Result<X509Trust> {
    let (chain, alg) = get_header_certificate(metadata, jwt)?;
    validate_signature::<P256Verifier>(&chain, alg, jwt.into())?;
    let chain_error = match validate_chain(&chain, trusted_roots) {
        Ok(()) => None,
        Err(chain_error) if chain_error.is_unanchored() => Some(chain_error),
        Err(chain_error) => {
            return Err(UntrustedVerifier(format!(
                "the {} certificate chain is not valid: {chain_error}",
                scheme.name()
            ))
            .into())
        }
    };
    let mismatch = match scheme {
        Draft18X509Scheme::SanDns => {
            let host = response_uri.host_str().unwrap_or_default();
            (!host.eq_ignore_ascii_case(client_id))
                .then(|| format!("redirect_uri FQDN {host} does not match client_id {client_id}"))
        }
        Draft18X509Scheme::SanUri => (response_uri.as_str() != client_id)
            .then(|| format!("redirect_uri {response_uri} does not match client_id {client_id}")),
    };
    match (mismatch, chain_error) {
        (Some(mismatch), Some(chain_error)) => Err(UntrustedVerifier(format!(
            "{mismatch}, and the certificate is not trusted: {chain_error}"
        ))
        .into()),
        (Some(mismatch), None) => bail!("{mismatch}"),
        (None, Some(_)) => Ok(X509Trust::Untrusted),
        (None, None) => Ok(X509Trust::TrustedChain),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oid4vp::test_x509::TestPki;

    #[test]
    fn x509_client_id_schemes() {
        for scheme in ["x509_san_dns", "x509_hash", "x509_san_uri"] {
            assert_eq!(
                VerifierAuthentication::unauthenticated(Some(scheme)),
                VerifierAuthentication::X509Unverified
            );
        }
        for scheme in [None, Some("redirect_uri"), Some("decentralized_identifier")] {
            assert_eq!(
                VerifierAuthentication::unauthenticated(scheme),
                VerifierAuthentication::NotX509
            );
        }
    }

    #[test]
    fn authenticated_needs_a_trusted_chain() {
        let x509 = Some("x509_san_dns");
        assert_eq!(
            VerifierAuthentication::authenticated(x509, Some(X509Trust::TrustedChain)),
            VerifierAuthentication::X509TrustedChain
        );
        for trust in [Some(X509Trust::Untrusted), None] {
            assert_eq!(
                VerifierAuthentication::authenticated(x509, trust),
                VerifierAuthentication::X509Unverified
            );
        }
        assert_eq!(
            VerifierAuthentication::authenticated(
                Some("redirect_uri"),
                Some(X509Trust::TrustedChain)
            ),
            VerifierAuthentication::NotX509
        );
    }

    #[test]
    fn unsigned_or_unverified_x509_requests_are_refused() {
        for scheme in [Some("redirect_uri"), Some("decentralized_identifier"), None] {
            check_unverified_x509_request(scheme).unwrap_or_else(|e| panic!("{scheme:?}: {e:#}"));
        }
        for scheme in ["x509_san_dns", "x509_hash", "x509_san_uri"] {
            let err = check_unverified_x509_request(Some(scheme))
                .expect_err("an unverified X.509 request was accepted");
            assert!(is_untrusted_verifier(&err), "{err:#}");
            let err = signed_request_jwt(scheme, None).unwrap_err();
            assert!(is_untrusted_verifier(&err.context("wrapped")), "{scheme}");
        }
        assert_eq!(
            signed_request_jwt("x509_hash", Some("jwt".into())).unwrap(),
            "jwt"
        );
    }

    /// Concurrent validations in one task each see only their own result.
    #[tokio::test]
    async fn x509_trust_does_not_leak_between_validations() {
        let validation = |trust: Option<X509Trust>| async move {
            tokio::task::yield_now().await;
            if let Some(trust) = trust {
                record_x509_trust(trust);
            }
            tokio::task::yield_now().await;
        };
        let ((_, trusted), (_, untrusted), (_, none)) = tokio::join!(
            with_x509_trust(validation(Some(X509Trust::TrustedChain))),
            with_x509_trust(validation(Some(X509Trust::Untrusted))),
            with_x509_trust(validation(None)),
        );
        assert_eq!(trusted, Some(X509Trust::TrustedChain));
        assert_eq!(untrusted, Some(X509Trust::Untrusted));
        assert_eq!(none, None);

        // A nested validation does not overwrite the outer one's result.
        let ((), outer) = with_x509_trust(async {
            record_x509_trust(X509Trust::Untrusted);
            let ((), inner) =
                with_x509_trust(async { record_x509_trust(X509Trust::TrustedChain) }).await;
            assert_eq!(inner, Some(X509Trust::TrustedChain));
        })
        .await;
        assert_eq!(outer, Some(X509Trust::Untrusted));
    }

    #[tokio::test]
    async fn x509_trust_is_recorded_only_inside_its_scope() {
        record_x509_trust(X509Trust::TrustedChain);
        let ((), trust) = with_x509_trust(async {}).await;
        assert_eq!(trust, None);

        let ((), trust) = with_x509_trust(async { record_x509_trust(X509Trust::Untrusted) }).await;
        assert_eq!(trust, Some(X509Trust::Untrusted));
    }

    #[test]
    fn parse_roots() {
        assert_eq!(parse_trusted_verifier_roots(None).unwrap(), None);
        assert_eq!(
            parse_trusted_verifier_roots(Some(&[])).unwrap(),
            Some(vec![])
        );

        for bad in ["not a certificate", "", "  \n"] {
            parse_trusted_verifier_roots(Some(&[bad.to_string()]))
                .expect_err("an invalid trusted verifier root was accepted");
        }

        // Several certificates in one entry.
        let pki = TestPki::new("bank.example");
        let bundle = format!("{}{}", pki.root.pem(), pki.other_root.pem());
        let roots = parse_trusted_verifier_roots(Some(&[bundle]))
            .unwrap()
            .unwrap();
        assert_eq!(
            roots,
            vec![pki.root.cert.clone(), pki.other_root.cert.clone()]
        );

        // Whitespace around a PEM, as pasted into a settings field, is ignored.
        for padded in [
            format!("{} \n\t", pki.root.pem()),
            format!("\n  {}", pki.root.pem()),
            format!("{}\r\n", pki.root.pem()),
        ] {
            let roots = parse_trusted_verifier_roots(Some(&[padded]))
                .unwrap()
                .unwrap();
            assert_eq!(roots, vec![pki.root.cert.clone()]);
        }

        // Trailing content after the last certificate is refused.
        let trailing = format!("{}garbage", pki.root.pem());
        parse_trusted_verifier_roots(Some(&[trailing]))
            .expect_err("trailing content after a PEM certificate was accepted");
    }
}
