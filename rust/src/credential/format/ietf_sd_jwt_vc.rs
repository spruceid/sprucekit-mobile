#![allow(deprecated)]

//! This implements support for SD-JWT-based Verifiable Digital Credentials as defined in
//! [draft-ietf-oauth-sd-jwt-vc 14](https://datatracker.ietf.org/doc/draft-ietf-oauth-sd-jwt-vc/14/).
use crate::{
    credential::{Credential, CredentialFormat},
    crypto::KeyAlias,
    oid4vp::{
        error::OID4VPError,
        field_path,
        permission_request::RequestedField,
        presentation::{CredentialPresentation, PresentationOptions},
    },
    CredentialType,
};

use core::str;
use std::sync::Arc;

use openid4vp::core::{
    credential_format::ClaimFormatDesignation,
    dcql_query::{select_json, DcqlCredentialQuery},
    response::parameters::VpTokenItem,
};
use openid4vp::utils::NonEmptyVec;
use ssi::{
    claims::{
        jws::{JwsSigner, JwsSignerInfo},
        jwt::AnyClaims,
        sd_jwt::{KbJwtPayload, SdAlg, SdJwtBuf},
        SignatureError,
    },
    JsonPointerBuf,
};
use uuid::Uuid;

pub const FORMAT_DC_SD_JWT: &str = "dc+sd-jwt";

/// IETF SD-JWT VC credential.
#[derive(Debug, uniffi::Object)]
pub struct IetfSdJwtVc {
    pub(crate) id: Uuid,
    pub(crate) key_alias: Option<KeyAlias>,
    /// The revealed claims from the SD-JWT
    pub(crate) claims: serde_json::Value,
    /// The raw SD-JWT buffer
    pub(crate) inner: SdJwtBuf,
}

impl IetfSdJwtVc {
    /// Return the revealed claims as a JSON value.
    pub fn revealed_claims_as_json(&self) -> Result<serde_json::Value, IetfSdJwtVcError> {
        Ok(self.claims.clone())
    }

    /// Get the issuer claim.
    pub fn issuer(&self) -> Option<String> {
        self.claims
            .get("iss")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    }
}

#[uniffi::export]
impl IetfSdJwtVc {
    /// Create a new IetfSdJwtVc instance from a compact SD-JWT string.
    #[uniffi::constructor]
    pub fn new_from_compact_sd_jwt(input: String) -> Result<Arc<Self>, IetfSdJwtVcError> {
        let inner: SdJwtBuf =
            SdJwtBuf::new(input).map_err(|e| IetfSdJwtVcError::InvalidSdJwt(format!("{e:?}")))?;

        let mut sd_jwt = IetfSdJwtVc::try_from(inner)?;
        sd_jwt.key_alias = None;

        Ok(Arc::new(sd_jwt))
    }

    /// Create a new IetfSdJwtVc instance from a compact SD-JWT string with a provided key alias.
    #[uniffi::constructor]
    pub fn new_from_compact_sd_jwt_with_key(
        input: String,
        key_alias: KeyAlias,
    ) -> Result<Arc<Self>, IetfSdJwtVcError> {
        let inner: SdJwtBuf =
            SdJwtBuf::new(input).map_err(|e| IetfSdJwtVcError::InvalidSdJwt(format!("{e:?}")))?;

        let mut sd_jwt = IetfSdJwtVc::try_from(inner)?;
        sd_jwt.key_alias = Some(key_alias);

        Ok(Arc::new(sd_jwt))
    }

    #[uniffi::constructor]
    pub fn from_compact_sd_jwt_with_id_and_key(
        id: Uuid,
        input: String,
        key_alias: KeyAlias,
    ) -> Result<Arc<Self>, IetfSdJwtVcError> {
        let inner: SdJwtBuf =
            SdJwtBuf::new(input).map_err(|e| IetfSdJwtVcError::InvalidSdJwt(format!("{e:?}")))?;

        let mut sd_jwt = IetfSdJwtVc::try_from((id, inner))?;
        sd_jwt.key_alias = Some(key_alias);

        Ok(Arc::new(sd_jwt))
    }

    /// Return the ID for the IetfSdJwtVc instance.
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Return the key alias for the credential
    pub fn key_alias(&self) -> Option<KeyAlias> {
        self.key_alias.clone()
    }

    /// Return the Verifiable Credential Type (vct) claim.
    pub fn vct(&self) -> String {
        self.claims
            .get("vct")
            .and_then(|v| v.as_str())
            .expect("vct is validated during construction")
            .to_string()
    }

    /// The type of this credential based on the vct claim.
    pub fn r#type(&self) -> CredentialType {
        CredentialType(self.vct())
    }

    /// Return the revealed claims as a UTF-8 encoded JSON string.
    pub fn revealed_claims_as_json_string(&self) -> Result<String, IetfSdJwtVcError> {
        serde_json::to_string(&self.claims)
            .map_err(|e| IetfSdJwtVcError::Serialization(format!("{e:?}")))
    }
}

impl IetfSdJwtVc {
    /// Get all credential claims as JSON.
    pub fn credential_claims(&self) -> std::collections::HashMap<String, serde_json::Value> {
        if let Some(obj) = self.claims.as_object() {
            obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        } else {
            std::collections::HashMap::new()
        }
    }
}

impl IetfSdJwtVc {
    /// Check if the credential satisfies a DCQL credential query.
    pub fn satisfies_dcql_query(&self, credential_query: &DcqlCredentialQuery) -> bool {
        // Check format
        if credential_query.format() != &ClaimFormatDesignation::DcSdJwt {
            return false;
        }

        // Check vct if specified in meta
        if let Some(vct_values) = credential_query
            .meta()
            .get("vct_values")
            .and_then(|v| v.as_array())
        {
            let credential_vct = self.vct();

            let matches = vct_values.iter().any(|expected_vct| {
                expected_vct
                    .as_str()
                    .map(|s| s == credential_vct)
                    .unwrap_or(false)
            });

            if !matches {
                return false;
            }
        }

        // OID4VP 1.0 Appendix B.3: without `cnf`, an SD-JWT cannot be
        // returned when Holder Binding is required.
        if credential_query.require_cryptographic_holder_binding()
            && !self.supports_holder_binding()
        {
            log::debug!(
                "credential {} has no `cnf`, but query {:?} requires holder binding",
                self.id,
                credential_query.id()
            );
            return false;
        }

        true
    }

    /// Whether the SD-JWT supports Holder Binding, i.e. has a `cnf` claim.
    fn supports_holder_binding(&self) -> bool {
        self.claims.get("cnf").is_some()
    }

    /// Return the requested fields for the credential, according to a DCQL credential query.
    pub fn requested_fields_dcql(
        &self,
        credential_query: &DcqlCredentialQuery,
    ) -> Vec<Arc<RequestedField>> {
        let Some(claims) = credential_query.claims() else {
            return vec![];
        };

        claims
            .iter()
            .map(|claim_query| {
                let path = claim_query.path();
                let values = NonEmptyVec::maybe_new(path.to_vec())
                    .and_then(|path| select_json(&self.claims, &path).ok())
                    .map(|values| values.into_iter().cloned().collect())
                    .unwrap_or_default();

                Arc::new(RequestedField::from_dcql_claim_path(
                    credential_query.id().to_string(),
                    path,
                    values,
                ))
            })
            .collect()
    }

    /// The SD-JWT with only the disclosures the selected fields need. See
    /// [`retain_disclosures`].
    fn retain_selected_disclosures(
        &self,
        selected_fields: &[String],
    ) -> Result<SdJwtBuf, OID4VPError> {
        retain_disclosures(&self.inner, &self.claims, selected_fields, self.id)
    }
}

/// Attach a Key Binding JWT bound to the request's `client_id` (`aud`) and
/// `nonce`, signed with the presentation key (OID4VP 1.0 Appendix B.3.6).
/// Its `alg` must be in the verifier's `kb-jwt_alg_values` for `format`.
pub(crate) async fn attach_key_binding(
    sd_jwt: &mut SdJwtBuf,
    options: &PresentationOptions<'_>,
    format: &ClaimFormatDesignation,
) -> Result<(), OID4VPError> {
    options.ensure_alg_accepted(format, "kb-jwt_alg_values", options.signer_jose_alg())?;

    let aud = options
        .audience()
        .ok_or_else(|| OID4VPError::VpTokenCreate("missing client_id for KB-JWT audience".into()))?
        .clone();
    let nonce = options.nonce().clone();

    let kb_payload = KbJwtPayload::new(aud, nonce, SdAlg::Sha256, sd_jwt);

    let jws_signer = PresentationJwsSigner {
        signer: options.signer.as_ref().as_ref(),
        key_id: options.key_id.clone(),
    };

    let kb_jwt = jws_signer
        .sign(kb_payload)
        .await
        .map_err(|e| OID4VPError::VpTokenCreate(format!("KB-JWT signing failed: {e:?}")))?;

    sd_jwt.set_kb(&kb_jwt);
    Ok(())
}

/// The `alg` of an SD-JWT's Issuer-signed JWT.
pub(crate) fn issuer_jwt_alg(sd_jwt: &SdJwtBuf) -> Result<serde_json::Value, OID4VPError> {
    use base64::{prelude::BASE64_URL_SAFE_NO_PAD, Engine as _};

    sd_jwt
        .as_str()
        .split('.')
        .next()
        .and_then(|header| BASE64_URL_SAFE_NO_PAD.decode(header).ok())
        .and_then(|header| serde_json::from_slice::<serde_json::Value>(&header).ok())
        .and_then(|header| header.get("alg").cloned())
        .ok_or_else(|| OID4VPError::VpTokenCreate("SD-JWT header has no 'alg'".into()))
}

/// The SD-JWT with only the disclosures the selected fields need
/// (OID4VP 1.0 §6.4, §6.4.1). `claims` are its revealed claims.
///
/// A selected claim is delivered only if its own disclosure, those of the
/// selectively disclosable objects and arrays containing it, and those of
/// the claims nested inside it are all kept. SD-JWT `retain` keeps exact
/// pointer matches only, so the pointers are expanded here, `null` path
/// components included. A selected field naming no claim is an error, as
/// the credential would then miss a requested claim.
pub(crate) fn retain_disclosures(
    sd_jwt: &SdJwtBuf,
    claims: &serde_json::Value,
    selected_fields: &[String],
    credential_id: Uuid,
) -> Result<SdJwtBuf, OID4VPError> {
    let mut targets = Vec::new();
    for field in selected_fields {
        let path = field_path::decode_field_path(field)
            .map_err(|e| OID4VPError::JsonPathParse(e.to_string()))?;
        let pointers = field_path::field_pointers(claims, &path);
        if pointers.is_empty() {
            return Err(OID4VPError::JsonPathResolve(format!(
                "selected field {field} names no claim of credential {credential_id}"
            )));
        }
        targets.extend(pointers);
    }

    let revealed = sd_jwt
        .decode_reveal::<AnyClaims>()
        .map_err(|e| OID4VPError::VpTokenParse(e.to_string()))?;

    let retained: Vec<JsonPointerBuf> = revealed
        .disclosures
        .keys()
        .filter(|disclosed| {
            targets.iter().any(|target| {
                is_pointer_prefix(disclosed.as_str(), target.as_str())
                    || is_pointer_prefix(target.as_str(), disclosed.as_str())
            })
        })
        .cloned()
        .collect();

    Ok(revealed.retaining(&retained).into_encoded())
}

/// Whether JSON pointer `prefix` is `pointer` or one of its ancestors.
fn is_pointer_prefix(prefix: &str, pointer: &str) -> bool {
    pointer
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Adapter to use a [`PresentationSigner`] as a [`JwsSigner`] for KB-JWT signing.
struct PresentationJwsSigner<'a> {
    signer: &'a dyn crate::oid4vp::presentation::PresentationSigner,
    /// Per-credential signing key id.
    key_id: String,
}

impl JwsSigner for PresentationJwsSigner<'_> {
    async fn fetch_info(&self) -> Result<JwsSignerInfo, SignatureError> {
        let algorithm = self
            .signer
            .algorithm()
            .try_into()
            .map_err(|e| SignatureError::other(format!("unsupported algorithm: {e:?}")))?;
        Ok(JwsSignerInfo {
            algorithm,
            key_id: None,
        })
    }

    async fn sign_bytes(&self, signing_bytes: &[u8]) -> Result<Vec<u8>, SignatureError> {
        let signature = self
            .signer
            .sign(self.key_id.clone(), signing_bytes.to_vec())
            .await
            .map_err(|e| SignatureError::other(format!("{e:?}")))?;

        // The native signer (iOS SecKey) may return DER-encoded signatures.
        // JWS requires raw fixed-width R||S encoding for ECDSA.
        crate::crypto::CryptoCurveUtils::secp256r1()
            .ensure_raw_fixed_width_signature_encoding(signature)
            .ok_or_else(|| SignatureError::other("failed to encode signature as raw R||S"))
    }
}

impl CredentialPresentation for IetfSdJwtVc {
    type Credential = serde_json::Value;
    type CredentialFormat = ClaimFormatDesignation;
    type PresentationFormat = ClaimFormatDesignation;

    fn credential(&self) -> &Self::Credential {
        &self.claims
    }

    fn presentation_format(&self) -> Self::PresentationFormat {
        ClaimFormatDesignation::DcSdJwt
    }

    fn credential_format(&self) -> Self::CredentialFormat {
        ClaimFormatDesignation::DcSdJwt
    }

    /// Return the credential as a VpToken with Key Binding JWT.
    async fn as_vp_token_item<'a>(
        &self,
        options: &'a PresentationOptions<'a>,
        selected_fields: Option<Vec<String>>,
    ) -> Result<VpTokenItem, OID4VPError> {
        // The Issuer-signed JWT's `alg` must be in `sd-jwt_alg_values`
        // (OID4VP 1.0 Appendix B.3.4).
        options.ensure_alg_accepted(
            &ClaimFormatDesignation::DcSdJwt,
            "sd-jwt_alg_values",
            issuer_jwt_alg(&self.inner)?,
        )?;

        // Build the SD-JWT with selective disclosure filtering.
        let mut sd_jwt = match selected_fields {
            Some(selected_fields) => self.retain_selected_disclosures(&selected_fields)?,
            None => self.inner.clone(),
        };

        // Appendix B.3 lets the KB-JWT go when Holder Binding is not
        // required; omit it only without `cnf`, as there is no key to bind.
        if !options.require_holder_binding && !self.supports_holder_binding() {
            return Ok(VpTokenItem::String(sd_jwt.as_str().to_string()));
        }

        attach_key_binding(&mut sd_jwt, options, &ClaimFormatDesignation::DcSdJwt).await?;

        Ok(VpTokenItem::String(sd_jwt.as_str().to_string()))
    }
}

impl TryFrom<SdJwtBuf> for IetfSdJwtVc {
    type Error = IetfSdJwtVcError;

    fn try_from(value: SdJwtBuf) -> Result<Self, Self::Error> {
        let revealed = value
            .decode_reveal::<AnyClaims>()
            .map_err(|e| IetfSdJwtVcError::SdJwtDecoding(format!("{e:?}")))?;

        let claims = serde_json::to_value(revealed.claims())
            .map_err(|e| IetfSdJwtVcError::Serialization(format!("{e:?}")))?;

        if claims.get("vct").and_then(|v| v.as_str()).is_none() {
            return Err(IetfSdJwtVcError::MissingClaim("vct".to_string()));
        }

        Ok(IetfSdJwtVc {
            id: Uuid::new_v4(),
            key_alias: None,
            inner: value,
            claims,
        })
    }
}

impl TryFrom<(Uuid, SdJwtBuf)> for IetfSdJwtVc {
    type Error = IetfSdJwtVcError;

    fn try_from(value: (Uuid, SdJwtBuf)) -> Result<Self, Self::Error> {
        let revealed = value
            .1
            .decode_reveal::<AnyClaims>()
            .map_err(|e| IetfSdJwtVcError::SdJwtDecoding(format!("{e:?}")))?;

        let claims = serde_json::to_value(revealed.claims())
            .map_err(|e| IetfSdJwtVcError::Serialization(format!("{e:?}")))?;

        if claims.get("vct").and_then(|v| v.as_str()).is_none() {
            return Err(IetfSdJwtVcError::MissingClaim("vct".to_string()));
        }

        Ok(IetfSdJwtVc {
            id: value.0,
            key_alias: None,
            inner: value.1,
            claims,
        })
    }
}

impl TryFrom<&Credential> for IetfSdJwtVc {
    type Error = IetfSdJwtVcError;

    fn try_from(value: &Credential) -> Result<IetfSdJwtVc, IetfSdJwtVcError> {
        let inner = SdJwtBuf::new(value.payload.clone())
            .map_err(|_| IetfSdJwtVcError::InvalidSdJwt(Default::default()))?;

        let mut sd_jwt = IetfSdJwtVc::try_from(inner)?;
        sd_jwt.id = value.id;
        sd_jwt.key_alias = value.key_alias.clone();

        Ok(sd_jwt)
    }
}

impl TryFrom<Credential> for Arc<IetfSdJwtVc> {
    type Error = IetfSdJwtVcError;

    fn try_from(value: Credential) -> Result<Arc<IetfSdJwtVc>, IetfSdJwtVcError> {
        Ok(Arc::new(IetfSdJwtVc::try_from(&value)?))
    }
}

impl TryFrom<Arc<IetfSdJwtVc>> for Credential {
    type Error = IetfSdJwtVcError;

    fn try_from(value: Arc<IetfSdJwtVc>) -> Result<Self, Self::Error> {
        Ok(Credential {
            id: value.id,
            format: CredentialFormat::DcSdJwt,
            r#type: value.r#type(),
            payload: value.inner.as_bytes().into(),
            key_alias: value.key_alias.clone(),
        })
    }
}

#[derive(Debug, uniffi::Error, thiserror::Error)]
pub enum IetfSdJwtVcError {
    #[error("failed to initialize IETF SD-JWT VC: {0}")]
    InitError(String),
    #[error("failed to decode SD-JWT: {0}")]
    SdJwtDecoding(String),
    #[error("invalid SD-JWT: {0}")]
    InvalidSdJwt(String),
    #[error("serialization error: {0}")]
    Serialization(String),
    #[error("failed to encode credential: {0}")]
    CredentialEncoding(String),
    #[error("missing required claim: {0}")]
    MissingClaim(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_identifier() {
        assert_eq!(FORMAT_DC_SD_JWT, "dc+sd-jwt");
    }

    #[test]
    fn test_parse_dc_sd_jwt_credential() {
        let credential = include_str!("../../../tests/examples/dc+sd-jwt.jwt");

        // Verify raw SD-JWT parsing and claim revelation.
        let buf = SdJwtBuf::new(credential.to_string()).expect("SdJwtBuf::new should succeed");
        let revealed = buf
            .decode_reveal::<AnyClaims>()
            .expect("decode_reveal should succeed");
        let claims = revealed.claims();
        assert!(
            claims.private.get("vct").is_some(),
            "revealed claims should contain vct"
        );

        // Verify IetfSdJwtVc construction and accessors.
        let vc = IetfSdJwtVc::new_from_compact_sd_jwt(credential.to_string())
            .expect("new_from_compact_sd_jwt should succeed");

        assert_eq!(vc.vct(), "eu.europa.ec.eudi.hiid.1");
        // This credential conveys issuer via x5c header, so iss claim is absent.
        assert_eq!(vc.issuer(), None);

        // Verify revealed claims include selectively disclosed fields.
        let json = vc
            .revealed_claims_as_json()
            .expect("revealed_claims_as_json should succeed");
        assert_eq!(
            json.get("health_insurance_id").and_then(|v| v.as_str()),
            Some("A123456780101575519DE")
        );
        assert_eq!(
            json.get("affiliation_country").and_then(|v| v.as_str()),
            Some("DE")
        );
        assert_eq!(
            json.get("issuing_country").and_then(|v| v.as_str()),
            Some("DE")
        );
    }

    /// An SD-JWT VC without `cnf` whose `address` object and its
    /// `street_address`, and each `nationalities` element, are selectively
    /// disclosable.
    async fn nested_sd_jwt() -> IetfSdJwtVc {
        use ssi::{
            claims::{jwt::JWTClaims, sd_jwt::ConcealJwtClaims},
            JWK,
        };

        let claims: JWTClaims = serde_json::from_value(serde_json::json!({
            "iss": "https://issuer.example",
            "vct": "https://credentials.example/identity",
            "given_name": "Arthur",
            "address": { "street_address": "42 Market Street", "locality": "Milliways" },
            "nationalities": ["British", "Betelgeusian"]
        }))
        .unwrap();

        let pointers: Vec<JsonPointerBuf> = [
            "/given_name",
            "/address/street_address",
            "/address",
            "/nationalities/0",
            "/nationalities/1",
        ]
        .into_iter()
        .map(|pointer| JsonPointerBuf::new(pointer.to_owned()).unwrap())
        .collect();

        let sd_jwt = claims
            .conceal_and_sign(SdAlg::Sha256, &pointers, &JWK::generate_p256())
            .await
            .unwrap();
        IetfSdJwtVc::try_from(sd_jwt).unwrap()
    }

    fn credential_query(claims: serde_json::Value) -> DcqlCredentialQuery {
        serde_json::from_value(serde_json::json!({
            "id": "identity",
            "format": "dc+sd-jwt",
            "require_cryptographic_holder_binding": false,
            "claims": claims
        }))
        .unwrap()
    }

    /// The presented SD-JWT for `selected_fields`, without Holder Binding.
    async fn present(
        vc: &IetfSdJwtVc,
        selected_fields: Vec<String>,
    ) -> Result<SdJwtBuf, OID4VPError> {
        use crate::oid4vp::{holder::tests::KeySigner, ResponseOptions};
        use openid4vp::core::authorization_request::AuthorizationRequestObject;

        let request: AuthorizationRequestObject = serde_json::from_value(serde_json::json!({
            "client_id": "redirect_uri:https://verifier.example/response",
            "response_uri": "https://verifier.example/response",
            "response_type": "vp_token",
            "response_mode": "direct_post",
            "nonce": "nonce",
            "dcql_query": { "credentials": [{ "id": "identity", "format": "dc+sd-jwt" }] }
        }))
        .unwrap();
        let response_options = ResponseOptions::default();
        let options = PresentationOptions {
            request: &request,
            signer: Arc::new(Box::new(KeySigner {
                jwk: ssi::JWK::generate_p256(),
            })),
            key_id: String::new(),
            context_map: None,
            response_options: &response_options,
            keystore: None,
            require_holder_binding: false,
            query_has_claims: true,
        };

        match vc.as_vp_token_item(&options, Some(selected_fields)).await? {
            VpTokenItem::String(compact) => Ok(SdJwtBuf::new(compact).unwrap()),
            other => panic!("unexpected vp_token item {other:?}"),
        }
    }

    /// The requested fields of `claims`, and the claims disclosed when all
    /// of them are selected.
    async fn present_requested(
        claims: serde_json::Value,
    ) -> (Vec<Arc<RequestedField>>, serde_json::Value) {
        let vc = nested_sd_jwt().await;
        let requested = vc.requested_fields_dcql(&credential_query(claims));
        let presented = present(&vc, requested.iter().map(|field| field.path()).collect())
            .await
            .unwrap();
        let revealed = presented.decode_reveal::<AnyClaims>().unwrap();
        (requested, serde_json::to_value(revealed.claims()).unwrap())
    }

    #[tokio::test]
    async fn nested_claims_keep_their_parent_disclosures() {
        let (requested, claims) =
            present_requested(serde_json::json!([{ "path": ["address", "street_address"] }])).await;

        assert_eq!(requested[0].raw_fields(), ["\"42 Market Street\""]);
        assert_eq!(claims["address"]["street_address"], "42 Market Street");
        // Disclosing `address` reveals its non-selectively-disclosable members.
        assert_eq!(claims["address"]["locality"], "Milliways");
        assert!(claims.get("given_name").is_none());
        // The array is always disclosed; none of its elements is.
        assert_eq!(claims["nationalities"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn selecting_an_object_keeps_its_nested_disclosures() {
        let (_, claims) = present_requested(serde_json::json!([{ "path": ["address"] }])).await;

        assert_eq!(claims["address"]["street_address"], "42 Market Street");
        assert!(claims.get("given_name").is_none());
    }

    #[tokio::test]
    async fn null_path_components_disclose_every_element() {
        let (requested, claims) =
            present_requested(serde_json::json!([{ "path": ["nationalities", null] }])).await;

        assert_eq!(
            requested[0].raw_fields(),
            ["\"British\"", "\"Betelgeusian\""]
        );
        assert_eq!(requested[0].name().as_deref(), Some("nationalities"));
        assert_eq!(
            claims["nationalities"],
            serde_json::json!(["British", "Betelgeusian"])
        );
        assert!(claims.get("address").is_none());
    }

    #[tokio::test]
    async fn a_selected_field_naming_no_claim_is_refused() {
        let vc = nested_sd_jwt().await;
        let requested = vc.requested_fields_dcql(&credential_query(
            serde_json::json!([{ "path": ["birthdate"] }]),
        ));
        assert!(present(&vc, vec![requested[0].path()]).await.is_err());
    }
}
