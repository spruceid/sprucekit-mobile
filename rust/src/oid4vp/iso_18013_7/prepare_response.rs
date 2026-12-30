use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Debug,
    sync::Arc,
};

use anyhow::{bail, Context, Result};
use ciborium::Value as Cbor;
use isomdl::{
    cose::sign1::PreparedCoseSign1,
    definitions::{
        device_response::DocumentErrorCode,
        device_signed::{DeviceAuthentication, DeviceNamespaces},
        helpers::{NonEmptyMap, NonEmptyVec, Tag24},
        session::SessionTranscript as SessionTranscriptTrait,
        DeviceResponse, DeviceSigned, Document, IssuerSigned, IssuerSignedItem,
    },
};
use openid4vp::core::{
    authorization_request::AuthorizationRequestObject,
    iso_18013_7::{Handover as ISO180137Handover, SessionTranscript},
    object::{ParsingErrorContext, TypedParameter},
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value as Json;
use ssi::claims::cose::coset::{self, CoseSign1Builder};

use crate::crypto::KeyStore;

use super::{
    requested_values::{FieldId180137, FieldMap},
    Mdoc,
};

/// Re-export the library's Handover type for convenience.
pub use openid4vp::core::iso_18013_7::Handover;

/// Values to return in DeviceSigned, by namespace and element identifier.
pub type DeviceSignedValues = BTreeMap<String, BTreeMap<String, Cbor>>;

/// Wrapper around the library's SessionTranscript to implement isomdl's SessionTranscript trait.
#[derive(Debug, Clone)]
pub struct OID4VPSessionTranscript<H>(SessionTranscript<H>);

impl<H> OID4VPSessionTranscript<H> {
    pub fn new(handover: H) -> Self {
        Self(SessionTranscript::new(handover))
    }
}

impl<H: Serialize> serde::Serialize for OID4VPSessionTranscript<H> {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.0.serialize(serializer)
    }
}

impl<'de, H: serde::Deserialize<'de>> serde::Deserialize<'de> for OID4VPSessionTranscript<H> {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        SessionTranscript::<H>::deserialize(deserializer).map(Self)
    }
}

impl<H: Serialize + DeserializeOwned> SessionTranscriptTrait for OID4VPSessionTranscript<H> {}

/// Creates a Handover from an AuthorizationRequestObject.
///
/// This is a convenience function that extracts the required values from the request
/// and creates a Handover according to OID4VP 1.0 §B.2.6.1 (Invocation via Redirects).
///
/// # Arguments
///
/// * `request` - The authorization request object
/// * `jwk_thumbprint` - Optional SHA-256 JWK Thumbprint of the verifier's encryption key (32 bytes).
///   Should be provided when using `direct_post.jwt` response mode, None for unencrypted responses.
///   Use `compute_jwk_thumbprint` from the library to compute this value.
pub fn handover_from_request(
    request: &AuthorizationRequestObject,
    jwk_thumbprint: Option<&[u8; 32]>,
) -> Result<Handover> {
    let client_id = request.client_id().context("missing client_id")?.0.clone();
    let nonce = request.nonce().to_string();
    let response_uri = request.get::<RawResponseUri>().parsing_error()?.0;

    handover_from_components(&client_id, &nonce, &response_uri, jwk_thumbprint)
}

/// COSE algorithm of the DeviceAuth signature: ES256, as device keys are
/// P-256. DeviceAuth is always a DeviceSignature, never a DeviceMac.
const DEVICE_AUTH_ALG: i64 = -7;
const DEVICE_AUTH_CURVE: SigningCurve = SigningCurve::P256;

/// Curve of a signing key, as far as fully specified COSE algorithms
/// (RFC 9864) name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigningCurve {
    P256,
    P384,
    P521,
    Ed25519,
    Ed448,
}

/// The fully specified COSE algorithm (RFC 9864) for the polymorphic `alg`
/// used with a key on `curve`: ES256 on P-256 is ESP256 (-9), ES384 on
/// P-384 is ESP384 (-51), ES512 on P-521 is ESP512 (-52), and EdDSA (-8) is
/// Ed25519 (-19) or Ed448 (-53). `None` when the pair has no such id.
pub fn fully_specified_cose_alg(alg: i64, curve: SigningCurve) -> Option<i64> {
    match (alg, curve) {
        (-7, SigningCurve::P256) => Some(-9),
        (-35, SigningCurve::P384) => Some(-51),
        (-36, SigningCurve::P521) => Some(-52),
        (-8, SigningCurve::Ed25519) => Some(-19),
        (-8, SigningCurve::Ed448) => Some(-53),
        _ => None,
    }
}

/// Refuse an mdoc presentation whose IssuerAuth or DeviceAuth algorithm is
/// not in the verifier's `issuerauth_alg_values` or `deviceauth_alg_values`
/// (OID4VP 1.0 Appendix B.2.2). Lists left out restrict nothing.
///
/// A listed value matches the COSE `alg` of the signature, or the fully
/// specified id for that `alg` and the curve of the signing key: ES256 (-7)
/// signed with a P-256 key matches both -7 and -9. The IssuerAuth curve is
/// read from the leaf certificate of its `x5chain`; when it cannot be read,
/// only the `alg` itself matches.
pub fn ensure_mdoc_algs_accepted(request: &AuthorizationRequestObject, mdoc: &Mdoc) -> Result<()> {
    let Ok(vp_formats) = request.vp_formats() else {
        return Ok(());
    };

    let issuer_auth_alg = mdoc.issuer_auth_alg();
    if !mdoc_alg_accepted(
        &vp_formats.0,
        "issuerauth_alg_values",
        issuer_auth_alg,
        mdoc.issuer_auth_curve(),
    ) {
        let alg = issuer_auth_alg.map_or(Json::Null, Json::from);
        bail!("IssuerAuth algorithm {alg} is not in the verifier's issuerauth_alg_values")
    }

    if !mdoc_alg_accepted(
        &vp_formats.0,
        "deviceauth_alg_values",
        Some(DEVICE_AUTH_ALG),
        Some(DEVICE_AUTH_CURVE),
    ) {
        bail!("DeviceAuth algorithm {DEVICE_AUTH_ALG} (ES256 on P-256) is not in the verifier's deviceauth_alg_values")
    }

    Ok(())
}

/// Whether the `mso_mdoc` list at `key` accepts a COSE signature with `alg`
/// by a key on `curve`. A signature without a numeric `alg` passes only
/// when the list is absent.
fn mdoc_alg_accepted(
    vp_formats: &openid4vp::core::credential_format::ClaimFormatMap,
    key: &str,
    alg: Option<i64>,
    curve: Option<SigningCurve>,
) -> bool {
    use crate::oid4vp::presentation::vp_formats_accept_alg;
    use openid4vp::core::credential_format::ClaimFormatDesignation;

    let fully_specified = alg
        .zip(curve)
        .and_then(|(alg, curve)| fully_specified_cose_alg(alg, curve));
    [alg.map_or(Json::Null, Json::from)]
        .into_iter()
        .chain(fully_specified.map(Json::from))
        .any(|value| {
            vp_formats_accept_alg(vp_formats, &ClaimFormatDesignation::MsoMDoc, key, &value)
        })
}

/// The Handover's `jwkThumbprint` (OID4VP 1.0 Appendix B.2.6.1): the
/// SHA-256 JWK Thumbprint of the key the response is encrypted to, and
/// `None` ("MUST be `null`") when the response is not encrypted.
///
/// The key is picked with `find_encryption_jwk`, as
/// `openid4vp::core::jwe::build_encrypted_response` picks it. With any other
/// key the SessionTranscript differs from the verifier's, and DeviceAuth
/// fails.
pub fn response_encryption_jwk_thumbprint(
    request: &AuthorizationRequestObject,
) -> Option<[u8; 32]> {
    use openid4vp::core::{
        authorization_request::parameters::ResponseMode, iso_18013_7::compute_jwk_thumbprint,
        jwe::find_encryption_jwk,
    };

    if !matches!(request.response_mode(), ResponseMode::DirectPostJwt) {
        return None;
    }

    let jwks = request
        .client_metadata()
        .ok()?
        .jwks()
        .parsing_error()
        .ok()?;
    let jwk = find_encryption_jwk(jwks.keys.iter()).ok()?.jwk;
    let jwk = serde_json::to_value(&jwk).ok()?;
    compute_jwk_thumbprint(&jwk)
        .inspect_err(|e| tracing::warn!("cannot compute the encryption key thumbprint: {e}"))
        .ok()
}

pub fn handover_from_components(
    client_id: &str,
    nonce: &str,
    response_uri: &str,
    jwk_thumbprint: Option<&[u8; 32]>,
) -> Result<Handover> {
    tracing::debug!(
        "Creating OID4VP 1.0 Handover - client_id: {}, nonce: {}, jwk_thumbprint: {:?}, response_uri: {}",
        client_id, nonce, jwk_thumbprint.is_some(), response_uri
    );

    ISO180137Handover::new(
        client_id,
        nonce,
        jwk_thumbprint.map(|t| t.as_slice()),
        response_uri,
    )
    .context("failed to create Handover")
}

/// Unprocessed response_uri for use in the Handover. We don't use the default response uri type to
/// avoid signature errors that could be caused by URL normalisation through the Url type.
#[derive(Debug, Clone)]
pub struct RawResponseUri(pub String);

impl TypedParameter for RawResponseUri {
    const KEY: &'static str = "response_uri";
}

impl TryFrom<Json> for RawResponseUri {
    type Error = anyhow::Error;

    fn try_from(value: Json) -> std::result::Result<Self, Self::Error> {
        let Json::String(uri) = value else {
            bail!("unexpected type")
        };

        Ok(Self(uri))
    }
}

impl From<RawResponseUri> for Json {
    fn from(value: RawResponseUri) -> Self {
        Json::String(value.0)
    }
}

/// Core function to build a DeviceResponse with device authentication.
///
/// It handles DeviceAuthentication signing and DeviceResponse construction.
///
/// # Arguments
///
/// * `key_store` - KeyStore to retrieve the device signing key
/// * `credential` - The mdoc credential being presented
/// * `revealed_namespaces` - Pre-selected namespaces and elements to reveal, or
///   `None` to reveal no issuer-signed data element
/// * `errors` - Optional map of namespace -> element -> error for missing fields
/// * `device_namespaces` - Elements returned in DeviceSigned
/// * `handover` - The handover structure for the SessionTranscript
pub fn build_device_response<H: Serialize + DeserializeOwned + Debug>(
    key_store: Arc<dyn KeyStore>,
    credential: &Mdoc,
    revealed_namespaces: Option<NonEmptyMap<String, NonEmptyVec<Tag24<IssuerSignedItem>>>>,
    errors: Option<NonEmptyMap<String, NonEmptyMap<String, DocumentErrorCode>>>,
    device_namespaces: DeviceNamespaces,
    handover: H,
) -> Result<DeviceResponse> {
    let mdoc = credential.document();

    let device_namespaces =
        Tag24::new(device_namespaces).context("failed to encode device namespaces as CBOR")?;

    let session_transcript = OID4VPSessionTranscript::new(handover);

    let device_authentication_payload = Tag24::new(DeviceAuthentication::new(
        session_transcript,
        mdoc.mso.doc_type.clone(),
        device_namespaces.clone(),
    ))
    .context("failed to encode device auth payload as CBOR")?;

    tracing::debug!("device authentication payload: {device_authentication_payload:?}");

    let device_authentication_bytes = isomdl::cbor::to_vec(&device_authentication_payload)
        .context("failed to encode device auth payload as CBOR bytes")?;

    tracing::debug!("device authentication payload bytes: {device_authentication_bytes:?}");

    let header = coset::HeaderBuilder::new()
        .algorithm(coset::iana::Algorithm::ES256)
        .build();

    let cose_sign1_builder = CoseSign1Builder::new().protected(header);
    let prepared_cose_sign1 = PreparedCoseSign1::new(
        cose_sign1_builder,
        Some(&device_authentication_bytes),
        None,
        false,
    )
    .context("failed to prepare CoseSign1")?;

    let device_key = key_store
        .get_signing_key(credential.key_alias())
        .context("failed to retrieve DeviceKey from the keystore")?;

    let signature = device_key
        .sign(prepared_cose_sign1.signature_payload().to_vec())
        .context("failed to generate device_signature")?;

    // COSE requires raw (r||s) format signatures. Native keystores (iOS/Android) may return
    // DER-encoded signatures. This conversion is idempotent - raw signatures pass through unchanged.
    let signature = crate::crypto::CryptoCurveUtils::secp256r1()
        .ensure_raw_fixed_width_signature_encoding(signature)
        .context("failed to convert signature to raw format for COSE")?;

    let device_signature = prepared_cose_sign1.finalize(signature);

    let device_auth = isomdl::definitions::DeviceAuth::DeviceSignature(device_signature);

    let device_signed = DeviceSigned {
        namespaces: device_namespaces,
        device_auth,
    };

    let document = Document {
        doc_type: mdoc.mso.doc_type.clone(),
        issuer_signed: IssuerSigned {
            issuer_auth: mdoc.issuer_auth.clone(),
            namespaces: revealed_namespaces,
        },
        device_signed,
        errors,
    };

    let documents = NonEmptyVec::new(document);

    Ok(DeviceResponse {
        version: "1.0".into(),
        documents: Some(documents),
        document_errors: None,
        status: isomdl::definitions::device_response::Status::OK,
    })
}

/// Prepares a DeviceResponse for ISO 18013-7 Annex B flow.
///
/// This function handles field selection based on FieldId180137 and FieldMap,
/// then delegates to `build_device_response` for the core signing logic.
///
/// Missing fields with a value in `device_signed` are returned in DeviceSigned,
/// the others as `DataNotReturned` errors.
pub fn prepare_response<H: Serialize + DeserializeOwned + Debug>(
    key_store: Arc<dyn KeyStore>,
    credential: &Mdoc,
    approved_fields: Vec<FieldId180137>,
    missing_fields: &BTreeMap<String, BTreeSet<String>>,
    device_signed: &DeviceSignedValues,
    mut field_map: FieldMap,
    handover: H,
) -> Result<DeviceResponse> {
    let mut revealed_namespaces: BTreeMap<String, NonEmptyVec<Tag24<IssuerSignedItem>>> =
        BTreeMap::new();

    for field in approved_fields {
        let (namespace, element) = field_map
            .remove(&field)
            .context(field.0)
            .context("missing approved field from field_map")?;

        tracing::info!(
            "revealing field: {namespace} {}",
            element.as_ref().element_identifier
        );

        if let Some(items) = revealed_namespaces.get_mut(&namespace) {
            items.push(element);
        } else {
            revealed_namespaces.insert(namespace, NonEmptyVec::new(element));
        }
    }

    let revealed_namespaces: NonEmptyMap<String, NonEmptyVec<Tag24<IssuerSignedItem>>> =
        NonEmptyMap::maybe_new(revealed_namespaces).context("no approved fields")?;

    let mut device_namespaces = DeviceNamespaces::new();
    let mut errors: BTreeMap<String, NonEmptyMap<String, DocumentErrorCode>> = BTreeMap::new();
    for (namespace, element_identifiers) in missing_fields {
        for element_identifier in element_identifiers {
            let device_value = device_signed
                .get(namespace)
                .and_then(|elements| elements.get(element_identifier));
            if let Some(value) = device_value {
                tracing::info!("device signing field: {namespace} {element_identifier}");
                if let Some(elems) = device_namespaces.get_mut(namespace) {
                    elems.insert(element_identifier.clone(), value.clone());
                } else {
                    let element_map = NonEmptyMap::new(element_identifier.clone(), value.clone());
                    device_namespaces.insert(namespace.clone(), element_map);
                }
            } else if let Some(elems) = errors.get_mut(namespace) {
                elems.insert(
                    element_identifier.clone(),
                    DocumentErrorCode::DataNotReturned,
                );
            } else {
                let element_map = NonEmptyMap::new(
                    element_identifier.clone(),
                    DocumentErrorCode::DataNotReturned,
                );
                errors.insert(namespace.clone(), element_map);
            }
        }
    }

    build_device_response(
        key_store,
        credential,
        Some(revealed_namespaces),
        NonEmptyMap::maybe_new(errors),
        device_namespaces,
        handover,
    )
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, sync::Arc};

    use ciborium::Value as Cbor;
    use isomdl::definitions::device_response::DocumentErrorCode;
    use openid4vp::core::dcql_query::DcqlQuery;
    use serde_json::json;

    use super::{handover_from_components, prepare_response, DeviceSignedValues};
    use crate::{
        crypto::{KeyAlias, RustTestKeyManager},
        oid4vp::iso_18013_7::requested_values::parse_request,
    };

    const NAMESPACE: &str = "org.example.wallet";

    #[tokio::test]
    async fn requested_device_signed_values_are_returned_in_device_signed() {
        let key_manager = Arc::new(RustTestKeyManager::default());
        let key_alias = KeyAlias("".to_string());
        key_manager
            .generate_p256_signing_key(key_alias.clone())
            .await
            .unwrap();
        let credential =
            crate::mdl::util::generate_test_mdl(key_manager.clone(), key_alias).unwrap();

        let dcql_query: DcqlQuery = serde_json::from_value(json!({
            "credentials": [{
                "id": "mDL",
                "format": "mso_mdoc",
                "meta": { "doctype_value": "org.iso.18013.5.1.mDL" },
                "claims": [
                    { "path": ["org.iso.18013.5.1", "family_name"] },
                    { "path": [NAMESPACE, "verified"] },
                    { "path": [NAMESPACE, "score"] },
                    { "path": [NAMESPACE, "method"] }
                ]
            }]
        }))
        .unwrap();
        let request_match = parse_request(&dcql_query, [&credential].into_iter()).remove(0);

        // `unrequested` is not requested and `method` has no value.
        let device_signed: DeviceSignedValues = BTreeMap::from([(
            NAMESPACE.to_string(),
            BTreeMap::from([
                ("verified".to_string(), Cbor::Bool(true)),
                ("score".to_string(), Cbor::Float(0.61)),
                ("unrequested".to_string(), Cbor::Float(0.93)),
            ]),
        )]);

        let response = prepare_response(
            key_manager,
            &credential,
            request_match
                .requested_fields
                .iter()
                .map(|field| field.id.clone())
                .collect(),
            &request_match.missing_fields,
            &device_signed,
            request_match.field_map.clone(),
            handover_from_components("client", "nonce", "https://example.com/response", None)
                .unwrap(),
        )
        .unwrap();

        let document = &response.documents.unwrap()[0];
        let device_namespaces = document.device_signed.namespaces.as_ref();
        let namespace = &device_namespaces[NAMESPACE];
        assert_eq!(namespace.len(), 2);
        assert_eq!(namespace["verified"], Cbor::Bool(true));
        assert_eq!(namespace["score"], Cbor::Float(0.61));

        let errors = document.errors.as_ref().unwrap();
        assert_eq!(errors[NAMESPACE].len(), 1);
        assert_eq!(
            errors[NAMESPACE]["method"],
            DocumentErrorCode::DataNotReturned
        );
    }
}

#[cfg(test)]
mod thumbprint_tests {
    use super::*;
    use serde_json::json;

    fn p256_enc_key() -> Json {
        json!({
            "kty": "EC", "crv": "P-256", "use": "enc", "alg": "ECDH-ES", "kid": "enc-1",
            "x": "DxiH5Q4Yx3UrukE2lWCErq8N8bqC9CHLLrAwLz5BmE0",
            "y": "XtLM4-3h5o3HUH0MHVJV0kyq0iBlrBwlh8qEDMZ4-Pc"
        })
    }

    fn request(response_mode: &str, keys: Json) -> AuthorizationRequestObject {
        serde_json::from_value(json!({
            "client_id": "x509_san_dns:verifier.example",
            "response_uri": "https://verifier.example/post",
            "response_type": "vp_token",
            "response_mode": response_mode,
            "nonce": "n",
            "client_metadata": { "jwks": { "keys": keys } },
            "dcql_query": { "credentials": [] }
        }))
        .unwrap()
    }

    fn thumbprint(key: &Json) -> [u8; 32] {
        openid4vp::core::iso_18013_7::compute_jwk_thumbprint(key).unwrap()
    }

    #[test]
    fn thumbprint_is_of_the_key_used_to_encrypt() {
        // The response is encrypted to the P-256 ECDH-ES key, not to the
        // RSA key listed before it.
        let rsa_first = json!([
            { "kty": "RSA", "use": "enc", "alg": "RSA-OAEP-256", "e": "AQAB", "n": "sXch" },
            p256_enc_key()
        ]);
        assert_eq!(
            response_encryption_jwk_thumbprint(&request("direct_post.jwt", rsa_first)),
            Some(thumbprint(&p256_enc_key()))
        );

        // Nor to a signing key without `use` listed before it.
        let signing_first = json!([
            {
                "kty": "EC", "crv": "P-256", "alg": "ES256", "kid": "sig-1",
                "x": "f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU",
                "y": "x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0"
            },
            p256_enc_key()
        ]);
        assert_eq!(
            response_encryption_jwk_thumbprint(&request("direct_post.jwt", signing_first)),
            Some(thumbprint(&p256_enc_key()))
        );
    }

    #[test]
    fn thumbprint_is_null_without_encryption() {
        // Appendix B.2.6.1: `null` when the response is not encrypted, even
        // if `client_metadata` lists an encryption key.
        assert_eq!(
            response_encryption_jwk_thumbprint(&request("direct_post", json!([p256_enc_key()]))),
            None
        );
    }
}

#[cfg(test)]
mod fully_specified_alg_tests {
    use super::*;

    #[test]
    fn polymorphic_alg_and_curve_map_to_the_fully_specified_id() {
        assert_eq!(fully_specified_cose_alg(-7, SigningCurve::P256), Some(-9));
        assert_eq!(fully_specified_cose_alg(-35, SigningCurve::P384), Some(-51));
        assert_eq!(fully_specified_cose_alg(-36, SigningCurve::P521), Some(-52));
        assert_eq!(
            fully_specified_cose_alg(-8, SigningCurve::Ed25519),
            Some(-19)
        );
        assert_eq!(fully_specified_cose_alg(-8, SigningCurve::Ed448), Some(-53));
    }

    #[test]
    fn alg_on_another_curve_has_no_fully_specified_id() {
        assert_eq!(fully_specified_cose_alg(-7, SigningCurve::P384), None);
        assert_eq!(fully_specified_cose_alg(-35, SigningCurve::P256), None);
        assert_eq!(fully_specified_cose_alg(-8, SigningCurve::P256), None);
        // Already fully specified: matched as the `alg` itself.
        assert_eq!(fully_specified_cose_alg(-9, SigningCurve::P256), None);
    }

    #[test]
    fn unknown_curve_matches_the_alg_only() {
        let formats = openid4vp::core::credential_format::ClaimFormatMap::from([(
            openid4vp::core::credential_format::ClaimFormatDesignation::MsoMDoc,
            openid4vp::core::credential_format::ClaimFormatPayload::Other(
                serde_json::json!({ "issuerauth_alg_values": [-9] }),
            ),
        )]);
        assert!(!mdoc_alg_accepted(
            &formats,
            "issuerauth_alg_values",
            Some(-7),
            None
        ));
        assert!(mdoc_alg_accepted(
            &formats,
            "issuerauth_alg_values",
            Some(-7),
            Some(SigningCurve::P256)
        ));
        assert!(!mdoc_alg_accepted(
            &formats,
            "issuerauth_alg_values",
            None,
            None
        ));
        // No list: no restriction, also without a numeric `alg`.
        assert!(mdoc_alg_accepted(
            &formats,
            "deviceauth_alg_values",
            None,
            None
        ));
    }
}
