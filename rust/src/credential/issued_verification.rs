//! Verification of a credential that an issuer sends to the wallet, before the
//! wallet stores it.
//!
//! The result is a report, not a verdict: the caller decides what to show. The
//! function examines the issuer signature, the trust chain of the signer to the
//! trust anchors of the caller, and whether the signer is the issuer that the
//! credential offer names.

use base64::prelude::*;
use isomdl::{
    definitions::{
        helpers::{NonEmptyMap, NonEmptyVec},
        x509::{
            revocation::RevocationFetcher,
            trust_anchor::{PemTrustAnchor, TrustAnchor, TrustAnchorRegistry, TrustPurpose},
            validation::{
                validate_with_options, CertificateProfile, ChainRule, MdocProfile, RevocationRule,
                ValidationOptions,
            },
            x5chain::X5CHAIN_COSE_HEADER_LABEL,
            SupportedCurve, X5Chain,
        },
        IssuerSigned,
    },
    presentation::{
        authentication::mdoc::{check_mso_validity, issuer_authentication},
        device::Document,
        reader::Error as ReaderError,
        Stringify,
    },
};
use serde::Deserialize;
use ssi::claims::cose::coset;
use ssi::{
    claims::{
        jws::{decode_unverified, decode_verify, Header},
        sd_jwt::SdJwt,
    },
    dids::{AnyDidMethod, DIDResolver},
    jwk::JWKResolver,
    verification_methods::AnyMethod,
    JWK,
};
use time::OffsetDateTime;
use url::Url;
use x509_cert::{
    der::{
        asn1::{Ia5StringRef, ObjectIdentifier, PrintableStringRef, Utf8StringRef},
        Any,
    },
    ext::pkix::{name::GeneralName, BasicConstraints, KeyUsage, KeyUsages, SubjectAltName},
    name::Name,
    Certificate,
};

use super::{
    verify_raw_credential, CredentialFormat, InvalidClaims, InvalidCredential, RawCredential,
    VerificationError,
};
use crate::{http_client::HttpClient, https::require_https_str, mdl::revocation::CRL_FETCHER};

/// The longest time that one fetch of SD-JWT VC issuer metadata can take.
const METADATA_FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// `validity_error` when the validity period ended.
const EXPIRED: &str = "expired";
/// `validity_error` when the validity period did not start.
const NOT_YET_VALID: &str = "not yet valid";

const OID_COMMON_NAME: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.4.3");
const OID_ORGANIZATION: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.4.10");

/// The result of the issuer signature examination.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum SignatureState {
    /// The issuer signature is correct for the issuer key.
    Verified,
    /// The signature is not correct, or the payload is malformed.
    Invalid { reason: String },
    /// The wallet is unable to validate the signature: the format or the
    /// method that finds the issuer key is not supported, or the issuer key
    /// lookup failed (DID resolution or the issuer metadata fetch).
    Unsupported { reason: String },
}

/// What [`verify_issued_credential`] found out about a credential.
///
/// Every field other than `signature` describes the signer that the signature
/// identifies. If `signature` is not [`SignatureState::Verified`], the booleans
/// are false and the names are `None`. `validity_error` is then `None` too,
/// except for an `ldp_vc` whose validity period check stops before the proof
/// check.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct IssuedCredentialVerification {
    /// The result of the issuer signature examination.
    pub signature: SignatureState,
    /// The certificate chain of the signer ends at one of the trust anchors.
    pub signer_trusted: bool,
    /// The signer is the `credential_issuer` of the credential offer.
    pub issuer_matches_offer: bool,
    /// A display name for the signer.
    pub signer_name: Option<String>,
    /// The subject of the trust anchor that the chain of the signer ends at.
    pub signer_anchor_subject: Option<String>,
    /// `expired` or `not yet valid` if the credential is outside its validity
    /// period.
    pub validity_error: Option<String>,
}

impl IssuedCredentialVerification {
    fn unverified(signature: SignatureState) -> Self {
        Self {
            signature,
            signer_trusted: false,
            issuer_matches_offer: false,
            signer_name: None,
            signer_anchor_subject: None,
            validity_error: None,
        }
    }

    fn invalid(reason: impl Into<String>) -> Self {
        Self::unverified(SignatureState::Invalid {
            reason: reason.into(),
        })
    }

    fn unsupported(reason: impl Into<String>) -> Self {
        Self::unverified(SignatureState::Unsupported {
            reason: reason.into(),
        })
    }
}

/// Verify a credential that an issuer sent through OID4VCI.
///
/// `payload` is the credential as the issuer sent it, in the encoding of
/// `RawCredential::payload`. For `mso_mdoc`, that is the base64url
/// `IssuerSigned`; a stringified or CBOR `Document`, or CBOR `IssuerSigned`, is
/// also accepted. `expected_issuer` is the `credential_issuer` of the offer.
/// `trust_anchors_pem` holds the IACA or root certificates of the caller, one
/// PEM certificate in each string. The function skips a string that does not
/// parse as a certificate.
///
/// The function returns a report and does not fail. Certificate revocation is
/// examined through the CRL distribution points with the shared HTTP client. A
/// CRL that cannot be fetched does not make the signer untrusted.
#[uniffi::export(async_runtime = "tokio")]
pub async fn verify_issued_credential(
    format: CredentialFormat,
    payload: Vec<u8>,
    expected_issuer: String,
    trust_anchors_pem: Vec<String>,
) -> IssuedCredentialVerification {
    // DID resolution and JSON-LD processing need a Tokio runtime and a large
    // stack, which the threads of the app do not supply.
    crate::big_stack::run_async(move || async move {
        let anchors = parse_trust_anchors(&trust_anchors_pem);
        verify(
            format,
            &payload,
            &expected_issuer,
            &anchors,
            &*CRL_FETCHER,
            OffsetDateTime::now_utc(),
        )
        .await
    })
    .await
    .unwrap_or_else(|e| IssuedCredentialVerification::invalid(format!("verification failed: {e}")))
}

async fn verify<R: RevocationFetcher>(
    format: CredentialFormat,
    payload: &[u8],
    expected_issuer: &str,
    anchors: &[TrustAnchor],
    fetcher: &R,
    now: OffsetDateTime,
) -> IssuedCredentialVerification {
    let options = ValidationOptions {
        validation_time: Some(now),
    };
    match format {
        CredentialFormat::MsoMdoc => verify_mdoc(payload, anchors, fetcher, &options, now).await,
        CredentialFormat::DcSdJwt | CredentialFormat::VCDM2SdJwt => {
            let Ok(sd_jwt) = std::str::from_utf8(payload) else {
                return IssuedCredentialVerification::invalid("the payload is not UTF-8");
            };
            let sd_jwt = sd_jwt.trim();
            let issuer_jwt = sd_jwt.split('~').next().unwrap_or_default();
            verify_jws(
                issuer_jwt,
                Some(sd_jwt),
                expected_issuer,
                anchors,
                fetcher,
                &options,
                now,
            )
            .await
        }
        CredentialFormat::JwtVcJson | CredentialFormat::JwtVcJsonLd => {
            let Ok(jwt) = std::str::from_utf8(payload) else {
                return IssuedCredentialVerification::invalid("the payload is not UTF-8");
            };
            verify_jws(
                jwt.trim(),
                None,
                expected_issuer,
                anchors,
                fetcher,
                &options,
                now,
            )
            .await
        }
        CredentialFormat::LdpVc => verify_ldp_vc(payload, expected_issuer).await,
        other => IssuedCredentialVerification::unsupported(format!(
            "the format {other} is not supported"
        )),
    }
}

/// Parse the trust anchors as IACA anchors. A string that does not parse is
/// skipped with a warning.
fn parse_trust_anchors(pems: &[String]) -> Vec<TrustAnchor> {
    pems.iter()
        .enumerate()
        .filter_map(|(index, pem)| {
            TrustAnchor::try_from(PemTrustAnchor {
                certificate_pem: pem.clone(),
                purpose: TrustPurpose::Iaca,
            })
            .map_err(|e| tracing::warn!("trust anchor {index} is not a PEM certificate: {e:#}"))
            .ok()
        })
        .collect()
}

/// The first anchor of `anchors` that `candidate` accepts and that validates
/// `x5chain` under `profile`.
///
/// Each candidate is validated alone, so the result names the anchor that the
/// chain ends at.
async fn matching_anchor<'a, P: CertificateProfile, R: RevocationFetcher>(
    profile: &P,
    x5chain: &X5Chain,
    anchors: &'a [TrustAnchor],
    fetcher: &R,
    options: &ValidationOptions,
    candidate: impl Fn(&Certificate) -> bool,
) -> Option<&'a TrustAnchor> {
    for anchor in anchors.iter().filter(|a| candidate(&a.certificate)) {
        let registry = TrustAnchorRegistry {
            anchors: vec![anchor.clone()],
        };
        let outcome = validate_with_options(profile, x5chain, &registry, fetcher, options).await;
        if !outcome.revocation_errors.is_empty() {
            tracing::warn!("revocation not examined: {:?}", outcome.revocation_errors);
        }
        if outcome.success() {
            return Some(anchor);
        }
        tracing::debug!(
            "the chain does not validate to {}: {:?}",
            anchor.certificate.tbs_certificate.subject,
            outcome.errors
        );
    }
    None
}

// ---- mdoc ----

async fn verify_mdoc<R: RevocationFetcher>(
    payload: &[u8],
    anchors: &[TrustAnchor],
    fetcher: &R,
    options: &ValidationOptions,
    now: OffsetDateTime,
) -> IssuedCredentialVerification {
    let Some(issuer_signed) = decode_issuer_signed(payload) else {
        return IssuedCredentialVerification::invalid("the payload is not an mdoc IssuerSigned");
    };

    let x5chain = match x5chain_of(&issuer_signed) {
        Ok(x5chain) => x5chain,
        Err(reason) => return IssuedCredentialVerification::invalid(reason),
    };

    // The leaf key verifies the signature also when the chain does not validate.
    let mso = match issuer_authentication(x5chain.clone(), &issuer_signed) {
        Ok(mso) => mso,
        Err(e) => {
            return IssuedCredentialVerification::invalid(format!("issuer authentication: {e}"))
        }
    };

    let leaf = x5chain.end_entity_certificate();
    let anchor = matching_anchor(
        &MdocProfile::MDL.issuer,
        &x5chain,
        anchors,
        fetcher,
        options,
        |anchor| anchor.tbs_certificate.subject == leaf.tbs_certificate.issuer,
    )
    .await;

    let validity_error = match check_mso_validity(&mso.validity_info, now) {
        Ok(()) => None,
        Err(ReaderError::MsoExpired) => Some(EXPIRED.to_string()),
        Err(ReaderError::MsoNotYetValid) => Some(NOT_YET_VALID.to_string()),
        Err(e) => Some(e.to_string()),
    };

    IssuedCredentialVerification {
        signature: SignatureState::Verified,
        signer_trusted: anchor.is_some(),
        // ISO 18013-5 ties a document signer to an IACA, not to an OID4VCI
        // credential issuer. Only `signer_trusted` vouches for an mdoc.
        issuer_matches_offer: false,
        signer_name: anchor
            .and_then(|a| display_name(&a.certificate.tbs_certificate.subject))
            .or_else(|| display_name(&leaf.tbs_certificate.subject)),
        signer_anchor_subject: anchor.map(|a| a.certificate.tbs_certificate.subject.to_string()),
        validity_error,
    }
}

/// Decode an mdoc payload. The order is base64url `IssuerSigned`, stringified
/// `Document`, CBOR `IssuerSigned`, CBOR `Document`.
fn decode_issuer_signed(payload: &[u8]) -> Option<IssuerSigned> {
    if let Ok(text) = std::str::from_utf8(payload) {
        let text = text.trim();
        let base64 = text.trim_end_matches('=');
        if let Ok(bytes) = BASE64_URL_SAFE_NO_PAD.decode(base64) {
            if let Ok(issuer_signed) = isomdl::cbor::from_slice::<IssuerSigned>(&bytes) {
                return Some(issuer_signed);
            }
        }
        if let Ok(document) = Document::parse(text.to_string()) {
            return issuer_signed_from_document(document);
        }
    }
    if let Ok(issuer_signed) = isomdl::cbor::from_slice::<IssuerSigned>(payload) {
        return Some(issuer_signed);
    }
    isomdl::cbor::from_slice::<Document>(payload)
        .ok()
        .and_then(issuer_signed_from_document)
}

/// Rebuild the `IssuerSigned` that a stored `Document` came from.
fn issuer_signed_from_document(document: Document) -> Option<IssuerSigned> {
    let namespaces = document
        .namespaces
        .into_inner()
        .into_iter()
        .map(|(namespace, elements)| {
            NonEmptyVec::maybe_new(elements.into_inner().into_values().collect())
                .map(|elements| (namespace, elements))
        })
        .collect::<Option<_>>()?;
    Some(IssuerSigned {
        namespaces: Some(NonEmptyMap::maybe_new(namespaces)?),
        issuer_auth: document.issuer_auth,
    })
}

fn x5chain_of(issuer_signed: &IssuerSigned) -> Result<X5Chain, String> {
    let x5chain = issuer_signed
        .issuer_auth
        .unprotected
        .rest
        .iter()
        .find(|(label, _)| label == &coset::Label::Int(X5CHAIN_COSE_HEADER_LABEL))
        .map(|(_, value)| value.to_owned())
        .ok_or("issuerAuth has no x5chain")?;
    X5Chain::from_cbor(x5chain).map_err(|e| format!("the x5chain is malformed: {e}"))
}

// ---- JWT and SD-JWT ----

/// The key that verifies the issuer JWS, and where it came from.
enum IssuerKey {
    /// The leaf certificate of the `x5c` header.
    X5c { jwk: JWK, x5chain: X5Chain },
    /// A verification method of the issuer DID.
    Did { jwk: JWK, did: String },
    /// SD-JWT VC issuer metadata of the `iss` URL.
    Metadata { jwk: JWK },
}

impl IssuerKey {
    fn jwk(&self) -> &JWK {
        match self {
            Self::X5c { jwk, .. } | Self::Did { jwk, .. } | Self::Metadata { jwk } => jwk,
        }
    }
}

/// Verify the issuer-signed JWS of a JWT VC or an SD-JWT. For an SD-JWT,
/// `sd_jwt` is the full compact form, and each disclosure must match a digest
/// in the payload. The key binding JWT is not examined.
async fn verify_jws<R: RevocationFetcher>(
    jws: &str,
    sd_jwt: Option<&str>,
    expected_issuer: &str,
    anchors: &[TrustAnchor],
    fetcher: &R,
    options: &ValidationOptions,
    now: OffsetDateTime,
) -> IssuedCredentialVerification {
    let (header, payload) = match decode_unverified(jws) {
        Ok(decoded) => decoded,
        Err(e) => return IssuedCredentialVerification::invalid(format!("malformed JWS: {e}")),
    };
    let Ok(claims) = serde_json::from_slice::<serde_json::Value>(&payload) else {
        return IssuedCredentialVerification::invalid("the JWS payload is not a JSON object");
    };
    let iss = issuer_claim(&claims);

    let key = match issuer_key(&header, iss.as_deref()).await {
        Ok(key) => key,
        Err(state) => return IssuedCredentialVerification::unverified(state),
    };

    if let Err(e) = decode_verify(jws, key.jwk()) {
        return IssuedCredentialVerification::invalid(format!("issuer signature: {e}"));
    }

    if let Some(sd_jwt) = sd_jwt {
        let disclosures = SdJwt::new(sd_jwt)
            .map_err(|e| e.to_string())
            .and_then(|sd_jwt| {
                sd_jwt
                    .decode_reveal_any()
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            });
        if let Err(e) = disclosures {
            return IssuedCredentialVerification::invalid(format!("disclosures: {e}"));
        }
    }

    let iss_matches = iss
        .as_deref()
        .is_some_and(|iss| same_issuer(iss, expected_issuer));

    let (signer_trusted, issuer_matches_offer, signer_name, anchor) = match &key {
        IssuerKey::X5c { x5chain, .. } => {
            let leaf = x5chain.end_entity_certificate();
            let anchor = if ca_certificates_only_above_leaf(x5chain) {
                matching_anchor(&X5cProfile, x5chain, anchors, fetcher, options, |anchor| {
                    x5chain.iter().any(|c| {
                        anchor.tbs_certificate.subject == c.inner.tbs_certificate.issuer
                            || anchor.tbs_certificate.subject == c.inner.tbs_certificate.subject
                    })
                })
                .await
            } else {
                tracing::warn!("x5c has a certificate above the leaf that is not a CA");
                None
            };
            (
                anchor.is_some(),
                // The x5c header does not authenticate `iss`, so only the
                // certificate can name the offer host.
                certificate_names_host(leaf, expected_issuer),
                display_name(&leaf.tbs_certificate.subject),
                anchor,
            )
        }
        IssuerKey::Did { did, .. } => (false, iss_matches, Some(did.clone()), None),
        IssuerKey::Metadata { .. } => (false, iss_matches, iss.clone(), None),
    };

    IssuedCredentialVerification {
        signature: SignatureState::Verified,
        signer_trusted,
        issuer_matches_offer,
        signer_name,
        signer_anchor_subject: anchor.map(|a| a.certificate.tbs_certificate.subject.to_string()),
        validity_error: jwt_validity_error(&claims, now),
    }
}

/// The issuer of a JWT VC payload: `iss`, else the VC `issuer` (string or
/// `id`), at the top level or in `vc`.
fn issuer_claim(claims: &serde_json::Value) -> Option<String> {
    fn issuer_of(value: &serde_json::Value) -> Option<String> {
        match value.get("issuer")? {
            serde_json::Value::String(s) => Some(s.clone()),
            other => other.get("id")?.as_str().map(str::to_string),
        }
    }
    claims
        .get("iss")
        .and_then(|iss| iss.as_str())
        .map(str::to_string)
        .or_else(|| issuer_of(claims))
        .or_else(|| claims.get("vc").and_then(issuer_of))
}

/// Find the issuer key. Precedence: `x5c` header, then a DID (`iss`, or the
/// `kid` DID URL if `iss` is absent), then SD-JWT VC issuer metadata for an
/// http(s) `iss`.
async fn issuer_key(header: &Header, iss: Option<&str>) -> Result<IssuerKey, SignatureState> {
    let invalid = |reason: String| SignatureState::Invalid { reason };
    // A key lookup that fails, for example offline, proves nothing about the
    // signature. The result is then that the wallet is unable to validate it.
    let unable = |reason: String| SignatureState::Unsupported { reason };

    if let Some(x5c) = header
        .x509_certificate_chain
        .as_ref()
        .filter(|c| !c.is_empty())
    {
        let x5chain = x5chain_from_x5c(x5c).map_err(invalid)?;
        let jwk = leaf_jwk(x5chain.end_entity_certificate())?;
        return Ok(IssuerKey::X5c { jwk, x5chain });
    }

    let kid = header.key_id.as_deref();
    let did = match iss {
        Some(iss) if iss.starts_with("did:") => Some(iss),
        None => kid
            .filter(|kid| kid.starts_with("did:"))
            .and_then(|kid| kid.split('#').next()),
        Some(_) => None,
    };
    if let Some(did) = did {
        let key_id = did_key_id(did, kid).map_err(|reason| match reason {
            DidKeyError::Invalid(reason) => SignatureState::Invalid { reason },
            DidKeyError::Unsupported(reason) => SignatureState::Unsupported { reason },
        })?;
        let resolver = AnyDidMethod::default().into_vm_resolver::<AnyMethod>();
        let jwk = resolver
            .fetch_public_jwk(Some(&key_id))
            .await
            .map_err(|e| unable(format!("unable to resolve the issuer key {key_id}: {e}")))?
            .into_owned();
        return Ok(IssuerKey::Did {
            jwk,
            did: did.to_string(),
        });
    }

    match iss {
        Some(iss) if iss.starts_with("https://") || iss.starts_with("http://") => {
            require_https_str(iss, "issuer").map_err(|e| unable(e.to_string()))?;
            let jwk = metadata_jwk(iss, kid).await.map_err(unable)?;
            Ok(IssuerKey::Metadata { jwk })
        }
        Some(iss) => Err(SignatureState::Unsupported {
            reason: format!("no key resolution method for the issuer {iss}"),
        }),
        None => Err(SignatureState::Unsupported {
            reason: "the JWS has no x5c header, no issuer and no DID key id".to_string(),
        }),
    }
}

enum DidKeyError {
    Invalid(String),
    Unsupported(String),
}

/// The DID URL of the issuer key. A `kid` must be a fragment or a DID URL of
/// `did`. Without a `kid`, only `did:jwk` and `did:key` have a known key.
fn did_key_id(did: &str, kid: Option<&str>) -> Result<String, DidKeyError> {
    match kid {
        Some(kid) if kid.starts_with('#') => Ok(format!("{did}{kid}")),
        Some(kid) if kid.split('#').next() == Some(did) && kid.contains('#') => Ok(kid.to_string()),
        Some(kid) if kid.starts_with("did:") => Err(DidKeyError::Invalid(format!(
            "the kid {kid} is not a key of the issuer {did}"
        ))),
        _ => {
            if did.starts_with("did:jwk:") {
                Ok(format!("{did}#0"))
            } else if let Some(id) = did.strip_prefix("did:key:") {
                Ok(format!("{did}#{id}"))
            } else {
                Err(DidKeyError::Unsupported(format!(
                    "the JWS has no DID URL kid for the issuer {did}"
                )))
            }
        }
    }
}

fn x5chain_from_x5c(x5c: &[String]) -> Result<X5Chain, String> {
    x5c.iter()
        .try_fold(X5Chain::builder(), |builder, certificate| {
            let der = BASE64_STANDARD
                .decode(certificate)
                .map_err(|e| format!("an x5c certificate is not base64: {e}"))?;
            builder
                .with_der_certificate(&der)
                .map_err(|e| format!("an x5c certificate is malformed: {e}"))
        })?
        .build()
        .map_err(|e| format!("the x5c chain is malformed: {e}"))
}

fn leaf_jwk(leaf: &Certificate) -> Result<JWK, SignatureState> {
    let key = leaf
        .tbs_certificate
        .subject_public_key_info
        .subject_public_key
        .raw_bytes();
    let jwk = match SupportedCurve::from_certificate(leaf) {
        Some(SupportedCurve::P256) => ssi::jwk::p256_parse(key),
        Some(SupportedCurve::P384) => ssi::jwk::p384_parse(key),
        None => {
            return Err(SignatureState::Unsupported {
                reason: "the x5c leaf key is not P-256 or P-384".to_string(),
            })
        }
    };
    jwk.map_err(|e| SignatureState::Invalid {
        reason: format!("the x5c leaf key is malformed: {e}"),
    })
}

/// Every certificate above the leaf is a CA that can sign certificates.
fn ca_certificates_only_above_leaf(x5chain: &X5Chain) -> bool {
    x5chain.iter().skip(1).all(|c| {
        let tbs = &c.inner.tbs_certificate;
        let is_ca = matches!(tbs.get::<BasicConstraints>(), Ok(Some((_, bc))) if bc.ca);
        let can_sign = match tbs.get::<KeyUsage>() {
            Ok(Some((_, usage))) => usage.0.contains(KeyUsages::KeyCertSign),
            Ok(None) => true,
            Err(_) => false,
        };
        is_ca && can_sign
    })
}

/// The chain rules for an `x5c` header: each link signature and validity
/// period, intermediate CAs allowed, and CRL revocation where the certificates
/// name a CRL. The profile constrains no extension of the leaf or the anchor.
struct X5cProfile;

impl CertificateProfile for X5cProfile {
    fn validate_end_entity(&self, _certificate: &Certificate) -> Vec<String> {
        Vec::new()
    }

    fn trust_purpose(&self) -> TrustPurpose {
        TrustPurpose::Iaca
    }

    fn validate_trust_anchor(&self, _certificate: &Certificate) -> Vec<String> {
        Vec::new()
    }

    fn validate_against_trust_anchor(
        &self,
        _end_entity: &Certificate,
        _trust_anchor: &Certificate,
    ) -> Vec<String> {
        Vec::new()
    }

    fn chain(&self) -> ChainRule {
        ChainRule::WalkToTrustAnchor
    }

    fn revocation(&self) -> RevocationRule {
        RevocationRule::Crl
    }

    fn end_entity_name(&self) -> &'static str {
        "JWS signer certificate"
    }
}

#[derive(Deserialize)]
struct IssuerMetadata {
    issuer: String,
    jwks: Option<KeySet>,
    jwks_uri: Option<String>,
}

#[derive(Deserialize)]
struct KeySet {
    keys: Vec<serde_json::Value>,
}

/// The issuer key from SD-JWT VC issuer metadata
/// (`/.well-known/jwt-vc-issuer`), selected by `kid`, or the only key if the
/// JWS has no `kid`.
async fn metadata_jwk(iss: &str, kid: Option<&str>) -> Result<JWK, String> {
    let url = Url::parse(iss).map_err(|e| format!("the issuer {iss} is not a URL: {e}"))?;
    let host = url
        .host_str()
        .ok_or_else(|| format!("the issuer {iss} has no host"))?;
    let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
    let path = url.path().trim_end_matches('/');
    let metadata_url = format!(
        "{}://{host}{port}/.well-known/jwt-vc-issuer{path}",
        url.scheme()
    );

    let metadata: IssuerMetadata = fetch_json(&metadata_url).await?;
    // SD-JWT VC issuer metadata must name the issuer exactly.
    if metadata.issuer != iss {
        return Err(format!(
            "the issuer metadata names {} and not {iss}",
            metadata.issuer
        ));
    }
    let keys = match (metadata.jwks, metadata.jwks_uri) {
        (Some(jwks), _) => jwks,
        (None, Some(jwks_uri)) => {
            require_https_str(&jwks_uri, "jwks_uri").map_err(|e| e.to_string())?;
            fetch_json(&jwks_uri).await?
        }
        (None, None) => return Err("the issuer metadata has no jwks and no jwks_uri".to_string()),
    };
    let keys: Vec<JWK> = keys
        .keys
        .into_iter()
        .filter_map(|key| serde_json::from_value(key).ok())
        .collect();
    let key = match kid {
        Some(kid) => keys
            .into_iter()
            .find(|key| key.key_id.as_deref() == Some(kid)),
        None if keys.len() == 1 => keys.into_iter().next(),
        None => None,
    };
    key.ok_or_else(|| match kid {
        Some(kid) => format!("the issuer metadata has no key {kid}"),
        None => "the JWS has no kid and the issuer metadata has more than one key".to_string(),
    })
}

async fn fetch_json<T: serde::de::DeserializeOwned>(url: &str) -> Result<T, String> {
    let response = tokio::time::timeout(METADATA_FETCH_TIMEOUT, HttpClient::shared().get(url))
        .await
        .map_err(|_| format!("{url} did not answer in {METADATA_FETCH_TIMEOUT:?}"))?
        .map_err(|e| format!("unable to fetch {url}: {e}"))?;
    if !response.status().is_success() {
        return Err(format!("{url} answered {}", response.status()));
    }
    serde_json::from_slice(response.body()).map_err(|e| format!("{url} is not valid JSON: {e}"))
}

fn jwt_validity_error(claims: &serde_json::Value, now: OffsetDateTime) -> Option<String> {
    let now = now.unix_timestamp() as f64;
    let time = |name: &str| claims.get(name).and_then(|v| v.as_f64());
    if time("exp").is_some_and(|exp| exp < now) {
        Some(EXPIRED.to_string())
    } else if time("nbf").is_some_and(|nbf| nbf > now) {
        Some(NOT_YET_VALID.to_string())
    } else {
        None
    }
}

// ---- ldp_vc ----

async fn verify_ldp_vc(payload: &[u8], expected_issuer: &str) -> IssuedCredentialVerification {
    let issuer = serde_json::from_slice::<serde_json::Value>(payload)
        .ok()
        .and_then(|vc| match vc.get("issuer")? {
            serde_json::Value::String(s) => Some(s.clone()),
            other => other.get("id")?.as_str().map(str::to_string),
        });

    let credential = RawCredential {
        format: CredentialFormat::LdpVc,
        payload: payload.to_vec(),
    };
    let verification = match verify_raw_credential(&credential, None).await {
        Ok(verification) => verification,
        Err(e) if is_bad_proof(&e) => return IssuedCredentialVerification::invalid(e.to_string()),
        Err(e) => return IssuedCredentialVerification::unsupported(e.to_string()),
    };

    match verification.expect_verified() {
        Ok(()) => IssuedCredentialVerification {
            signature: SignatureState::Verified,
            signer_trusted: false,
            issuer_matches_offer: issuer
                .as_deref()
                .is_some_and(|issuer| same_issuer(issuer, expected_issuer)),
            signer_name: issuer,
            signer_anchor_subject: None,
            validity_error: None,
        },
        Err(InvalidCredential::Proof) => {
            IssuedCredentialVerification::invalid("the proof is not valid")
        }
        // The proof is not examined when the claims are not valid.
        Err(InvalidCredential::Claims(claims)) => {
            let validity_error = match &claims {
                InvalidClaims::Expired => Some(EXPIRED.to_string()),
                InvalidClaims::Premature => Some(NOT_YET_VALID.to_string()),
                _ => None,
            };
            IssuedCredentialVerification {
                validity_error,
                ..IssuedCredentialVerification::invalid(format!(
                    "the claims are not valid ({claims}), so the proof was not examined"
                ))
            }
        }
    }
}

/// Whether a verification error shows that the credential or its proof is
/// bad. The other errors show that the verifier cannot get or use what it
/// needs, for example a key that it cannot resolve, so the signature stays
/// unexamined.
fn is_bad_proof(error: &VerificationError) -> bool {
    use ssi::claims::ProofValidationError as E;
    match error {
        VerificationError::InvalidCredentialPayload => true,
        VerificationError::ProofValidation(e) => matches!(
            e,
            E::InvalidInputData(_)
                | E::InvalidProof
                | E::InvalidProofOptions
                | E::InvalidKey
                | E::InvalidKeyUse
                | E::InvalidKeyController
                | E::MissingAlgorithm
                | E::MissingSignature
                | E::InvalidSignature
        ),
        VerificationError::UnsupportedFormat | VerificationError::InvalidContextMap(_) => false,
    }
}

// ---- names and hosts ----

/// Whether two issuer identifiers are the same. URLs compare by scheme, host,
/// port, path without one trailing slash, and query. Other strings must be
/// equal.
fn same_issuer(a: &str, b: &str) -> bool {
    match (Url::parse(a), Url::parse(b)) {
        (Ok(a), Ok(b)) if a.has_host() && b.has_host() => {
            let path = |u: &Url| u.path().strip_suffix('/').unwrap_or(u.path()).to_string();
            a.scheme() == b.scheme()
                && a.host_str() == b.host_str()
                && a.port_or_known_default() == b.port_or_known_default()
                && path(&a) == path(&b)
                && a.query() == b.query()
        }
        _ => a == b,
    }
}

/// Whether a SAN dNSName or URI host of `certificate` is the host of `url`.
fn certificate_names_host(certificate: &Certificate, url: &str) -> bool {
    let Some(host) = Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
    else {
        return false;
    };
    let Ok(Some((_, SubjectAltName(names)))) = certificate.tbs_certificate.get::<SubjectAltName>()
    else {
        return false;
    };
    names.iter().any(|name| match name {
        GeneralName::DnsName(dns) => dns.to_string().eq_ignore_ascii_case(&host),
        GeneralName::UniformResourceIdentifier(uri) => Url::parse(uri.as_ref())
            .ok()
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
            .is_some_and(|uri_host| uri_host == host),
        _ => false,
    })
}

/// The organization of `name`, else its common name.
fn display_name(name: &Name) -> Option<String> {
    name_attribute(name, OID_ORGANIZATION).or_else(|| name_attribute(name, OID_COMMON_NAME))
}

fn name_attribute(name: &Name, oid: ObjectIdentifier) -> Option<String> {
    name.0
        .iter()
        .flat_map(|rdn| rdn.0.iter())
        .find(|attribute| attribute.oid == oid)
        .and_then(|attribute| directory_string(&attribute.value))
}

fn directory_string(value: &Any) -> Option<String> {
    value
        .decode_as::<Utf8StringRef>()
        .map(|s| s.as_str().to_string())
        .or_else(|_| {
            value
                .decode_as::<PrintableStringRef>()
                .map(|s| s.as_str().to_string())
        })
        .or_else(|_| {
            value
                .decode_as::<Ia5StringRef>()
                .map(|s| s.as_str().to_string())
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use isomdl::presentation::Stringify;
    use p256::ecdsa::{signature::Signer as _, SigningKey};
    use serde_json::{json, Value};
    use sha2::{Digest, Sha256};
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };
    use x509_cert::{
        builder::{Builder, CertificateBuilder, Profile},
        der::{asn1::Ia5String, pem::LineEnding, EncodePem},
        spki::SubjectPublicKeyInfoOwned,
        time::Validity,
    };

    use super::*;
    use crate::{
        crypto::{KeyAlias, RustTestKeyManager},
        https::test_support::DevHttp,
    };

    const OFFER_ISSUER: &str = "https://issuer.example/";

    fn now() -> OffsetDateTime {
        OffsetDateTime::now_utc()
    }

    fn b64(bytes: impl AsRef<[u8]>) -> String {
        BASE64_URL_SAFE_NO_PAD.encode(bytes)
    }

    fn random_key() -> SigningKey {
        SigningKey::random(&mut ssi::crypto::rand::thread_rng())
    }

    fn test_iaca_pem() -> String {
        include_str!("../../tests/res/mdl/iaca-certificate.pem").to_string()
    }

    /// A self-signed CA certificate and its key.
    fn root_ca(subject: &str) -> (Certificate, SigningKey) {
        let key = random_key();
        let spki = SubjectPublicKeyInfoOwned::from_key(*key.verifying_key()).unwrap();
        let certificate = CertificateBuilder::new(
            Profile::Root,
            1u64.into(),
            Validity::from_now(Duration::from_secs(60 * 60)).unwrap(),
            subject.parse().unwrap(),
            spki,
            &key,
        )
        .unwrap()
        .build::<p256::ecdsa::DerSignature>()
        .unwrap();
        (certificate, key)
    }

    /// A leaf certificate that `issuer` signs, with the SAN dNSName `dns_name`.
    fn leaf(issuer: &(Certificate, SigningKey), dns_name: &str) -> (Certificate, SigningKey) {
        let key = random_key();
        let spki = SubjectPublicKeyInfoOwned::from_key(*key.verifying_key()).unwrap();
        let mut builder = CertificateBuilder::new(
            Profile::Leaf {
                issuer: issuer.0.tbs_certificate.subject.clone(),
                enable_key_agreement: false,
                enable_key_encipherment: false,
                include_subject_key_identifier: true,
            },
            2u64.into(),
            Validity::from_now(Duration::from_secs(60 * 60)).unwrap(),
            "CN=Test Issuer,O=Test Issuer Org".parse().unwrap(),
            spki,
            &issuer.1,
        )
        .unwrap();
        builder
            .add_extension(&SubjectAltName(vec![GeneralName::DnsName(
                Ia5String::new(dns_name).unwrap(),
            )]))
            .unwrap();
        let certificate = builder.build::<p256::ecdsa::DerSignature>().unwrap();
        (certificate, key)
    }

    fn pem(certificate: &Certificate) -> String {
        certificate.to_pem(LineEnding::LF).unwrap()
    }

    fn anchors(pems: &[String]) -> Vec<TrustAnchor> {
        parse_trust_anchors(pems)
    }

    // ---- mdoc ----

    async fn test_mdoc_issuer_signed() -> IssuerSigned {
        let key_manager = Arc::new(RustTestKeyManager::default());
        let key_alias = KeyAlias(uuid::Uuid::new_v4().to_string());
        key_manager
            .generate_p256_signing_key(key_alias.clone())
            .await
            .unwrap();
        let mdoc = crate::mdl::util::generate_test_mdl(key_manager, key_alias).unwrap();
        issuer_signed_from_document(mdoc.document().clone()).unwrap()
    }

    fn base64url_payload(issuer_signed: &IssuerSigned) -> Vec<u8> {
        b64(isomdl::cbor::to_vec(issuer_signed).unwrap()).into_bytes()
    }

    async fn verify_mdoc_payload(
        payload: &[u8],
        anchors: &[TrustAnchor],
    ) -> IssuedCredentialVerification {
        // `()` does not fetch CRLs, so the test does not use the network.
        verify(
            CredentialFormat::MsoMdoc,
            payload,
            OFFER_ISSUER,
            anchors,
            &(),
            now(),
        )
        .await
    }

    #[tokio::test]
    async fn mdoc_signed_under_a_listed_iaca_is_trusted() {
        let issuer_signed = test_mdoc_issuer_signed().await;
        let result = verify_mdoc_payload(
            &base64url_payload(&issuer_signed),
            &anchors(&[test_iaca_pem()]),
        )
        .await;

        assert_eq!(result.signature, SignatureState::Verified);
        assert!(result.signer_trusted);
        assert_eq!(result.signer_name.as_deref(), Some("SpruceID"));
        let subject = result.signer_anchor_subject.expect("an anchor subject");
        assert!(subject.contains("SpruceID Test IACA"), "{subject}");
        assert_eq!(result.validity_error, None);
        // The test document signer certificate has no SAN.
        assert!(!result.issuer_matches_offer);
    }

    #[tokio::test]
    async fn mdoc_payload_can_be_a_stringified_document() {
        let key_manager = Arc::new(RustTestKeyManager::default());
        let key_alias = KeyAlias(uuid::Uuid::new_v4().to_string());
        key_manager
            .generate_p256_signing_key(key_alias.clone())
            .await
            .unwrap();
        let mdoc = crate::mdl::util::generate_test_mdl(key_manager, key_alias).unwrap();
        let stringified = mdoc.document().stringify().unwrap();

        let result =
            verify_mdoc_payload(stringified.as_bytes(), &anchors(&[test_iaca_pem()])).await;

        assert_eq!(result.signature, SignatureState::Verified);
        assert!(result.signer_trusted);
    }

    #[tokio::test]
    async fn mdoc_under_an_unlisted_iaca_verifies_but_is_not_trusted() {
        let issuer_signed = test_mdoc_issuer_signed().await;
        let payload = base64url_payload(&issuer_signed);
        let other = pem(&root_ca("CN=Other IACA,O=Other,C=US").0);

        for anchors in [anchors(&[other]), Vec::new()] {
            let result = verify_mdoc_payload(&payload, &anchors).await;
            assert_eq!(result.signature, SignatureState::Verified);
            assert!(!result.signer_trusted);
            assert_eq!(result.signer_anchor_subject, None);
            // Without an anchor, the name comes from the document signer.
            assert_eq!(result.signer_name.as_deref(), Some("SpruceID"));
        }
    }

    #[tokio::test]
    async fn tampered_mdoc_is_invalid() {
        let mut issuer_signed = test_mdoc_issuer_signed().await;
        issuer_signed.issuer_auth.inner.signature[0] ^= 0x01;

        let result = verify_mdoc_payload(
            &base64url_payload(&issuer_signed),
            &anchors(&[test_iaca_pem()]),
        )
        .await;

        assert!(
            matches!(result.signature, SignatureState::Invalid { .. }),
            "{result:?}"
        );
        assert!(!result.signer_trusted);
        assert_eq!(result.signer_name, None);
    }

    #[tokio::test]
    async fn malformed_mdoc_is_invalid() {
        let result = verify_mdoc_payload(b"not an mdoc", &[]).await;
        assert!(matches!(result.signature, SignatureState::Invalid { .. }));
    }

    // ---- SD-JWT and JWT ----

    fn sign_jws(header: &Value, claims: &Value, key: &SigningKey) -> String {
        let input = format!("{}.{}", b64(header.to_string()), b64(claims.to_string()));
        let signature: p256::ecdsa::Signature = key.sign(input.as_bytes());
        format!("{input}.{}", b64(signature.to_bytes()))
    }

    fn public_jwk(key: &SigningKey) -> JWK {
        JWK::from(p256::PublicKey::from(key.verifying_key()))
    }

    fn did_jwk(key: &SigningKey) -> String {
        format!(
            "did:jwk:{}",
            b64(serde_json::to_string(&public_jwk(key)).unwrap())
        )
    }

    fn disclosure() -> (String, String) {
        let disclosure = b64(json!(["salt-1", "given_name", "Alice"]).to_string());
        let digest = b64(Sha256::digest(disclosure.as_bytes()));
        (disclosure, digest)
    }

    /// An SD-JWT VC with one disclosure, signed by `key`.
    fn sd_jwt(header: Value, iss: Option<&str>, key: &SigningKey) -> String {
        let (disclosure, digest) = disclosure();
        let mut claims = json!({
            "vct": "https://credentials.example/identity",
            "_sd": [digest],
            "_sd_alg": "sha-256",
            "iat": now().unix_timestamp(),
            "exp": now().unix_timestamp() + 3600,
        });
        if let Some(iss) = iss {
            claims["iss"] = json!(iss);
        }
        format!("{}~{disclosure}~", sign_jws(&header, &claims, key))
    }

    async fn verify_sd_jwt(
        sd_jwt: &str,
        expected_issuer: &str,
        anchors: &[TrustAnchor],
    ) -> IssuedCredentialVerification {
        verify(
            CredentialFormat::DcSdJwt,
            sd_jwt.as_bytes(),
            expected_issuer,
            anchors,
            &(),
            now(),
        )
        .await
    }

    #[tokio::test]
    async fn sd_jwt_from_a_did_jwk_issuer_verifies() {
        let key = random_key();
        let did = did_jwk(&key);
        let credential = sd_jwt(
            json!({ "alg": "ES256", "typ": "dc+sd-jwt", "kid": format!("{did}#0") }),
            Some(&did),
            &key,
        );

        let result = verify_sd_jwt(&credential, OFFER_ISSUER, &[]).await;
        assert_eq!(result.signature, SignatureState::Verified, "{result:?}");
        assert!(!result.signer_trusted);
        assert!(!result.issuer_matches_offer);
        assert_eq!(result.signer_name.as_deref(), Some(did.as_str()));
        assert_eq!(result.validity_error, None);

        // An offer that names the DID matches it.
        let result = verify_sd_jwt(&credential, &did, &[]).await;
        assert!(result.issuer_matches_offer);

        // Without a kid, the did:jwk key is found too.
        let credential = sd_jwt(json!({ "alg": "ES256" }), Some(&did), &key);
        let result = verify_sd_jwt(&credential, OFFER_ISSUER, &[]).await;
        assert_eq!(result.signature, SignatureState::Verified, "{result:?}");
    }

    #[tokio::test]
    async fn tampered_sd_jwt_is_invalid() {
        let key = random_key();
        let did = did_jwk(&key);
        let credential = sd_jwt(json!({ "alg": "ES256" }), Some(&did), &key);

        // Another payload under the same signature.
        let mut parts: Vec<&str> = credential.splitn(3, '.').collect();
        let forged = b64(json!({ "iss": did, "vct": "forged" }).to_string());
        parts[1] = &forged;
        let tampered = parts.join(".");
        let result = verify_sd_jwt(&tampered, OFFER_ISSUER, &[]).await;
        assert!(
            matches!(result.signature, SignatureState::Invalid { .. }),
            "{result:?}"
        );
        assert_eq!(result.signer_name, None);

        // A disclosure that the issuer did not sign.
        let extra = b64(json!(["salt-2", "family_name", "Mallory"]).to_string());
        let result = verify_sd_jwt(&format!("{credential}{extra}~"), OFFER_ISSUER, &[]).await;
        assert!(
            matches!(result.signature, SignatureState::Invalid { .. }),
            "{result:?}"
        );

        // A key of another DID.
        let other = random_key();
        let credential = sd_jwt(json!({ "alg": "ES256" }), Some(&did), &other);
        let result = verify_sd_jwt(&credential, OFFER_ISSUER, &[]).await;
        assert!(matches!(result.signature, SignatureState::Invalid { .. }));
    }

    #[tokio::test]
    async fn kid_of_another_did_is_invalid() {
        let key = random_key();
        let did = did_jwk(&key);
        let other = did_jwk(&random_key());
        let credential = sd_jwt(
            json!({ "alg": "ES256", "kid": format!("{other}#0") }),
            Some(&did),
            &key,
        );
        let result = verify_sd_jwt(&credential, OFFER_ISSUER, &[]).await;
        assert!(matches!(result.signature, SignatureState::Invalid { .. }));
    }

    #[tokio::test]
    async fn sd_jwt_with_x5c_chains_to_its_root_and_matches_the_san() {
        let root = root_ca("CN=Test Root CA,O=Test Root Org");
        let (leaf_certificate, leaf_key) = leaf(&root, "issuer.example");
        let x5c = vec![
            BASE64_STANDARD.encode(x509_cert::der::Encode::to_der(&leaf_certificate).unwrap())
        ];
        let credential = sd_jwt(json!({ "alg": "ES256", "x5c": x5c }), None, &leaf_key);

        let result = verify_sd_jwt(&credential, OFFER_ISSUER, &anchors(&[pem(&root.0)])).await;
        assert_eq!(result.signature, SignatureState::Verified, "{result:?}");
        assert!(result.signer_trusted);
        assert!(result.issuer_matches_offer);
        assert_eq!(result.signer_name.as_deref(), Some("Test Issuer Org"));
        assert!(result
            .signer_anchor_subject
            .is_some_and(|s| s.contains("Test Root CA")));

        // Another root: the signature verifies, the signer is not trusted.
        let other = root_ca("CN=Other Root");
        let result = verify_sd_jwt(&credential, OFFER_ISSUER, &anchors(&[pem(&other.0)])).await;
        assert_eq!(result.signature, SignatureState::Verified);
        assert!(!result.signer_trusted);
        assert_eq!(result.signer_anchor_subject, None);

        // Another host does not match the offer.
        let result = verify_sd_jwt(
            &credential,
            "https://other.example",
            &anchors(&[pem(&root.0)]),
        )
        .await;
        assert!(!result.issuer_matches_offer);
    }

    #[tokio::test]
    async fn x5c_does_not_match_the_offer_through_iss() {
        // The leaf names another host, and `iss` names the offer issuer.
        let root = root_ca("CN=Test Root CA");
        let (leaf_certificate, leaf_key) = leaf(&root, "other.example");
        let x5c = vec![
            BASE64_STANDARD.encode(x509_cert::der::Encode::to_der(&leaf_certificate).unwrap())
        ];
        let credential = sd_jwt(
            json!({ "alg": "ES256", "x5c": x5c }),
            Some(OFFER_ISSUER),
            &leaf_key,
        );

        let result = verify_sd_jwt(&credential, OFFER_ISSUER, &anchors(&[pem(&root.0)])).await;
        assert_eq!(result.signature, SignatureState::Verified, "{result:?}");
        assert!(result.signer_trusted);
        assert!(!result.issuer_matches_offer);
    }

    #[tokio::test]
    async fn x5c_through_a_non_ca_certificate_is_not_trusted() {
        let root = root_ca("CN=Test Root CA");
        let intermediate = leaf(&root, "intermediate.example");
        let (leaf_certificate, leaf_key) = leaf(&intermediate, "issuer.example");
        let x5c: Vec<String> = [&leaf_certificate, &intermediate.0]
            .iter()
            .map(|c| BASE64_STANDARD.encode(x509_cert::der::Encode::to_der(*c).unwrap()))
            .collect();
        let credential = sd_jwt(json!({ "alg": "ES256", "x5c": x5c }), None, &leaf_key);

        let result = verify_sd_jwt(&credential, OFFER_ISSUER, &anchors(&[pem(&root.0)])).await;
        assert_eq!(result.signature, SignatureState::Verified);
        assert!(!result.signer_trusted);
    }

    #[tokio::test]
    async fn expired_jwt_reports_a_validity_error() {
        let key = random_key();
        let did = did_jwk(&key);
        let claims = json!({
            "iss": did,
            "exp": now().unix_timestamp() - 60,
            "vc": { "type": ["VerifiableCredential"] },
        });
        let jwt = sign_jws(&json!({ "alg": "ES256" }), &claims, &key);

        let result = verify(
            CredentialFormat::JwtVcJson,
            jwt.as_bytes(),
            OFFER_ISSUER,
            &[],
            &(),
            now(),
        )
        .await;
        assert_eq!(result.signature, SignatureState::Verified, "{result:?}");
        assert_eq!(result.validity_error.as_deref(), Some(EXPIRED));
    }

    #[tokio::test]
    async fn sd_jwt_key_comes_from_issuer_metadata() {
        let _dev = DevHttp::set(true).await;
        let server = MockServer::start().await;
        let iss = format!("{}/tenant", server.uri());
        let key = random_key();
        let mut jwk = public_jwk(&key);
        jwk.key_id = Some("key-1".to_string());
        Mock::given(method("GET"))
            .and(path("/.well-known/jwt-vc-issuer/tenant"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "issuer": iss,
                "jwks": { "keys": [jwk] },
            })))
            .mount(&server)
            .await;

        let credential = sd_jwt(json!({ "alg": "ES256", "kid": "key-1" }), Some(&iss), &key);
        let result = verify_sd_jwt(&credential, &format!("{iss}/"), &[]).await;
        assert_eq!(result.signature, SignatureState::Verified, "{result:?}");
        assert!(result.issuer_matches_offer);
        assert!(!result.signer_trusted);
        assert_eq!(result.signer_name.as_deref(), Some(iss.as_str()));

        let other = random_key();
        let credential = sd_jwt(
            json!({ "alg": "ES256", "kid": "key-1" }),
            Some(&iss),
            &other,
        );
        let result = verify_sd_jwt(&credential, &iss, &[]).await;
        assert!(matches!(result.signature, SignatureState::Invalid { .. }));
    }

    #[tokio::test]
    async fn failed_issuer_metadata_fetch_is_unable_to_validate() {
        let _dev = DevHttp::set(true).await;
        let server = MockServer::start().await;
        let iss = format!("{}/tenant", server.uri());
        Mock::given(method("GET"))
            .and(path("/.well-known/jwt-vc-issuer/tenant"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;

        let key = random_key();
        let credential = sd_jwt(json!({ "alg": "ES256", "kid": "key-1" }), Some(&iss), &key);
        let result = verify_sd_jwt(&credential, &iss, &[]).await;
        assert!(
            matches!(result.signature, SignatureState::Unsupported { .. }),
            "{result:?}"
        );
        assert!(!result.issuer_matches_offer);
    }

    #[tokio::test]
    async fn http_issuer_is_not_fetched() {
        let _dev = DevHttp::set(false).await;
        let key = random_key();
        let credential = sd_jwt(
            json!({ "alg": "ES256", "kid": "key-1" }),
            Some("http://issuer.example"),
            &key,
        );
        let result = verify_sd_jwt(&credential, "http://issuer.example", &[]).await;
        match result.signature {
            SignatureState::Unsupported { reason } => {
                assert!(reason.contains("https is required"), "{reason}")
            }
            other => panic!("{other:?}"),
        }
        assert!(!result.issuer_matches_offer);
    }

    #[tokio::test]
    async fn issuer_metadata_must_name_the_issuer_exactly() {
        let _dev = DevHttp::set(true).await;
        let server = MockServer::start().await;
        let iss = format!("{}/tenant", server.uri());
        let key = random_key();
        let mut jwk = public_jwk(&key);
        jwk.key_id = Some("key-1".to_string());
        Mock::given(method("GET"))
            .and(path("/.well-known/jwt-vc-issuer/tenant"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "issuer": format!("{iss}/"),
                "jwks": { "keys": [jwk] },
            })))
            .mount(&server)
            .await;

        let credential = sd_jwt(json!({ "alg": "ES256", "kid": "key-1" }), Some(&iss), &key);
        let result = verify_sd_jwt(&credential, &iss, &[]).await;
        assert!(
            matches!(result.signature, SignatureState::Unsupported { .. }),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn http_jwks_uri_is_not_fetched() {
        let _dev = DevHttp::set(true).await;
        let server = MockServer::start().await;
        let iss = format!("{}/tenant", server.uri());
        Mock::given(method("GET"))
            .and(path("/.well-known/jwt-vc-issuer/tenant"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "issuer": iss,
                "jwks_uri": "http://keys.example/jwks",
            })))
            .mount(&server)
            .await;

        let key = random_key();
        let credential = sd_jwt(json!({ "alg": "ES256", "kid": "key-1" }), Some(&iss), &key);
        let result = verify_sd_jwt(&credential, &iss, &[]).await;
        match result.signature {
            SignatureState::Unsupported { reason } => {
                assert!(reason.contains("jwks_uri"), "{reason}")
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn ldp_vc_key_lookup_failures_are_unsupported() {
        use ssi::claims::ProofValidationError as E;
        for error in [
            E::UnknownKey,
            E::MissingPublicKey,
            E::KeyControllerNotFound("did:example:a".to_string()),
            E::UnsupportedKeyController("did:example:a".to_string()),
            E::InvalidVerificationMethod("did:example:a#0".to_string()),
            E::Other("network".to_string()),
        ] {
            assert!(
                !is_bad_proof(&VerificationError::ProofValidation(error)),
                "lookup failure"
            );
        }
        assert!(!is_bad_proof(&VerificationError::UnsupportedFormat));
    }

    #[test]
    fn ldp_vc_bad_proofs_are_invalid() {
        use ssi::claims::ProofValidationError as E;
        for error in [
            E::InvalidProof,
            E::InvalidKey,
            E::InvalidSignature,
            E::MissingSignature,
            E::InvalidInputData("x".to_string()),
        ] {
            assert!(
                is_bad_proof(&VerificationError::ProofValidation(error)),
                "bad proof"
            );
        }
        assert!(is_bad_proof(&VerificationError::InvalidCredentialPayload));
    }

    #[tokio::test]
    async fn issuer_without_a_key_resolution_method_is_unsupported() {
        let key = random_key();
        let credential = sd_jwt(json!({ "alg": "ES256" }), Some("urn:example:issuer"), &key);
        let result = verify_sd_jwt(&credential, OFFER_ISSUER, &[]).await;
        assert!(matches!(
            result.signature,
            SignatureState::Unsupported { .. }
        ));
    }

    #[tokio::test]
    async fn other_formats_are_unsupported() {
        let result = verify(CredentialFormat::Cwt, b"", OFFER_ISSUER, &[], &(), now()).await;
        assert!(matches!(
            result.signature,
            SignatureState::Unsupported { .. }
        ));
    }

    /// The exported function runs without a Tokio runtime of the caller, as
    /// the app executors poll it.
    #[test]
    fn exported_function_runs_without_a_caller_runtime() {
        let key = random_key();
        let did = did_jwk(&key);
        let credential = sd_jwt(json!({ "alg": "ES256" }), Some(&did), &key);

        let result = futures::executor::block_on(verify_issued_credential(
            CredentialFormat::DcSdJwt,
            credential.into_bytes(),
            did.clone(),
            vec!["not a certificate".to_string(), test_iaca_pem()],
        ));
        assert_eq!(result.signature, SignatureState::Verified, "{result:?}");
        assert!(result.issuer_matches_offer);
    }

    // ---- issuer comparison ----

    #[test]
    fn issuer_urls_compare_without_one_trailing_slash() {
        assert!(same_issuer(
            "https://issuer.example",
            "https://issuer.example/"
        ));
        assert!(same_issuer(
            "https://issuer.example/a/",
            "https://issuer.example/a"
        ));
        assert!(same_issuer(
            "https://ISSUER.example/a",
            "https://issuer.example/a"
        ));
        assert!(same_issuer(
            "https://issuer.example:443/a",
            "https://issuer.example/a"
        ));
        assert!(!same_issuer(
            "https://issuer.example/a",
            "https://issuer.example/b"
        ));
        assert!(!same_issuer(
            "https://issuer.example",
            "https://other.example"
        ));
        assert!(!same_issuer(
            "http://issuer.example",
            "https://issuer.example"
        ));
        assert!(!same_issuer(
            "https://issuer.example/a//",
            "https://issuer.example/a"
        ));
        assert!(same_issuer("did:jwk:abc", "did:jwk:abc"));
        assert!(!same_issuer("did:jwk:abc", "did:jwk:abd"));
    }

    #[test]
    fn did_key_id_rules() {
        let did = "did:jwk:abc";
        assert_eq!(
            did_key_id(did, Some("#0")).ok().as_deref(),
            Some("did:jwk:abc#0")
        );
        assert_eq!(
            did_key_id(did, Some("did:jwk:abc#0")).ok().as_deref(),
            Some("did:jwk:abc#0")
        );
        assert!(matches!(
            did_key_id(did, Some("did:jwk:xyz#0")),
            Err(DidKeyError::Invalid(_))
        ));
        assert_eq!(did_key_id(did, None).ok().as_deref(), Some("did:jwk:abc#0"));
        assert_eq!(
            did_key_id("did:key:z6Mk", None).ok().as_deref(),
            Some("did:key:z6Mk#z6Mk")
        );
        assert!(matches!(
            did_key_id("did:web:issuer.example", None),
            Err(DidKeyError::Unsupported(_))
        ));
    }
}
