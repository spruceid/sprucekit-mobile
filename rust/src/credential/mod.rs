use std::{borrow::Cow, sync::Arc};

use crate::{
    crypto::KeyAlias,
    oid4vp::{
        error::OID4VPError,
        permission_request::RequestedField,
        presentation::{CredentialPresentation, PresentationError, PresentationOptions},
    },
    CredentialType,
};
use cwt::{Cwt, CwtError};
use ietf_sd_jwt_vc::{IetfSdJwtVc, IetfSdJwtVcError};
use json_vc::{JsonVc, JsonVcEncodingError, JsonVcInitError};
use jwt_vc::{JwtVc, JwtVcInitError};
use mdoc::{Mdoc, MdocEncodingError, MdocInitError};
use openid4vp::core::{
    dcql_query::{DcqlCredentialClaimsQuery, DcqlCredentialQuery, DcqlQuery},
    response::parameters::VpTokenItem,
};
use openid4vp::utils::NonEmptyVec;
use optical_barcode_credential::{OpticalBarcodeCred, OpticalBarcodeCredError};
use serde::{Deserialize, Serialize};
use status::BitStringStatusListResolver;
use status_20240406::BitStringStatusListResolver20240406;
use uuid::Uuid;
use vcdm2_sd_jwt::{SdJwtError, VCDM2SdJwt};

pub mod activity_log;
pub(crate) mod format;
mod issued_verification;
mod raw;
pub mod status;
pub mod status_20240406;
mod verification;
mod wipe;

pub use format::*;
pub use issued_verification::*;
pub use raw::*;
pub use verification::*;
pub(crate) use wipe::Wipeable;

/// An unparsed credential, retrieved from storage.
#[derive(Debug, Clone, Serialize, Deserialize, uniffi::Record)]
pub struct Credential {
    /// The local ID of this credential.
    pub id: Uuid,
    /// The format of this credential.
    pub format: CredentialFormat,
    /// The type of this credential.
    pub r#type: CredentialType,
    /// The raw payload of this credential. The encoding depends on the format.
    pub payload: Vec<u8>,
    /// The alias of the key that is authorized to present this credential.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_alias: Option<KeyAlias>,
}

// Internal helper methods.
impl Credential {
    /// Convert the parsed credential into a specialized JSON credential.
    pub fn try_into_parsed(&self) -> Result<Arc<ParsedCredential>, CredentialDecodingError> {
        self.to_owned().try_into()
    }
}

/// A credential that has been parsed as a known variant.
#[derive(Debug, Clone, uniffi::Object)]
pub struct ParsedCredential {
    pub(crate) inner: ParsedCredentialInner,
}
/// A credential that has been parsed as a known variant.
#[derive(Debug, Clone, uniffi::Object)]
pub struct PresentableCredential {
    pub(crate) inner: ParsedCredentialInner,
    pub(crate) selected_fields: Option<Vec<String>>,
    /// The ID of the credential query (from DCQL) that matches the credential being presented.
    pub(crate) credential_query_id: String,
}

/// A credential that has been parsed as a known variant.
#[derive(Debug, Clone)]
pub(crate) enum ParsedCredentialInner {
    MsoMdoc(Arc<Mdoc>),
    JwtVcJson(Arc<JwtVc>),
    JwtVcJsonLd(Arc<JwtVc>),
    VCDM2SdJwt(Arc<VCDM2SdJwt>),
    DcSdJwt(Arc<IetfSdJwtVc>),
    LdpVc(Arc<JsonVc>),
    Cwt(Arc<Cwt>),
    /// W3C OpticalBarcodeCredential (issuer-signed JSON-LD VC, used by the
    /// PDF-417 VCB pipeline). Wallet has no holder key for this credential.
    OpticalBarcodeCredential(Arc<OpticalBarcodeCred>),
}

/// The per-credential signing key alias carried by a parsed credential, if any.
/// mdoc is always device-bound so it always has one; issuer-signed non-mdoc
/// formats may be keyless (`None`), in which case presentation falls back to
/// the holder's shared key.
pub(crate) fn key_alias_of(inner: &ParsedCredentialInner) -> Option<KeyAlias> {
    match inner {
        ParsedCredentialInner::MsoMdoc(arc) => Some(arc.key_alias()),
        ParsedCredentialInner::JwtVcJson(arc) => arc.key_alias(),
        ParsedCredentialInner::JwtVcJsonLd(arc) => arc.key_alias(),
        ParsedCredentialInner::LdpVc(arc) => arc.key_alias(),
        ParsedCredentialInner::VCDM2SdJwt(arc) => arc.key_alias(),
        ParsedCredentialInner::DcSdJwt(arc) => arc.key_alias(),
        ParsedCredentialInner::Cwt(arc) => arc.key_alias(),
        ParsedCredentialInner::OpticalBarcodeCredential(arc) => arc.key_alias(),
    }
}

/// Resolve the signing key id from an optional per-credential alias, falling
/// back to the holder's shared key for legacy credentials stored without one.
pub(crate) fn resolve_key_id(alias: Option<KeyAlias>, fallback: &str) -> String {
    alias
        .map(|alias| alias.0)
        .unwrap_or_else(|| fallback.to_string())
}

#[uniffi::export]
impl PresentableCredential {
    /// Converts to the primitive ParsedCredential type
    pub fn as_parsed_credential(&self) -> Arc<ParsedCredential> {
        Arc::new(ParsedCredential {
            inner: self.inner.clone(),
        })
    }

    /// Return if the credential supports selective disclosure.
    ///
    /// SD-JWT formats always do; `ldp_vc` does when the credential carries an
    /// `ecdsa-sd-2023` base proof to derive presentations from.
    pub fn selective_disclosable(&self) -> bool {
        match &self.inner {
            ParsedCredentialInner::MsoMdoc(_) => false,
            ParsedCredentialInner::JwtVcJson(_) => false,
            ParsedCredentialInner::JwtVcJsonLd(_) => false,
            ParsedCredentialInner::VCDM2SdJwt(_) => true,
            ParsedCredentialInner::DcSdJwt(_) => true,
            ParsedCredentialInner::LdpVc(vc) => vc.selective_disclosable(),
            ParsedCredentialInner::Cwt(_) => false,
            ParsedCredentialInner::OpticalBarcodeCredential(_) => false,
        }
    }

    /// Return true if the credential is an mdoc (mso_mdoc format).
    pub fn is_mdoc(&self) -> bool {
        matches!(&self.inner, ParsedCredentialInner::MsoMdoc(_))
    }
}

impl PresentableCredential {
    /// The per-credential signing key alias, if this credential was stored with one.
    pub(crate) fn key_alias(&self) -> Option<KeyAlias> {
        key_alias_of(&self.inner)
    }

    /// Resolve this credential's signing key id, falling back to the holder's
    /// shared key when it has no per-credential alias.
    pub(crate) fn resolve_key_id(&self, fallback: &str) -> String {
        resolve_key_id(self.key_alias(), fallback)
    }
}

#[uniffi::export]
impl ParsedCredential {
    /// This method attempts to parse the credential depending on the credential format type provided.
    #[uniffi::constructor]
    pub fn new_from_string_with_format(
        format: String,
        credential: String,
        key_alias: KeyAlias,
    ) -> Result<Arc<Self>, CredentialDecodingError> {
        let format = CredentialFormat::from(format);

        match format {
            CredentialFormat::MsoMdoc => {
                let mdoc = Mdoc::from_stringified_document(credential, key_alias)?;
                Ok(ParsedCredential::new_mso_mdoc(mdoc))
            }
            CredentialFormat::JwtVcJson => {
                let jwt_vc = JwtVc::new_from_compact_jws_with_key(credential, key_alias)?;
                Ok(ParsedCredential::new_jwt_vc_json(jwt_vc))
            }
            CredentialFormat::JwtVcJsonLd => {
                let jwt_vc = JwtVc::new_from_compact_jws_with_key(credential, key_alias)?;
                Ok(ParsedCredential::new_jwt_vc_json_ld(jwt_vc))
            }
            CredentialFormat::LdpVc => {
                let json_vc = JsonVc::new_from_json_with_key(credential, key_alias)?;
                Ok(ParsedCredential::new_ldp_vc(json_vc))
            }
            CredentialFormat::VCDM2SdJwt => {
                let sd_jwt = VCDM2SdJwt::new_from_compact_sd_jwt_with_key(credential, key_alias)?;
                Ok(ParsedCredential::new_sd_jwt(sd_jwt))
            }
            CredentialFormat::DcSdJwt => {
                let sd_jwt = IetfSdJwtVc::new_from_compact_sd_jwt_with_key(credential, key_alias)?;
                Ok(ParsedCredential::new_dc_sd_jwt(sd_jwt))
            }
            CredentialFormat::Cwt => {
                let cwt = Cwt::new_from_base10(credential)?;
                Ok(ParsedCredential::new_cwt(cwt))
            }
            CredentialFormat::OpticalBarcodeCredential => {
                // VCBs are issuer-signed and not bound to a holder key; the
                // supplied `key_alias` is intentionally ignored.
                let _ = key_alias;
                let cred = OpticalBarcodeCred::new(credential)?;
                Ok(ParsedCredential::new_optical_barcode_credential(cred))
            }
            CredentialFormat::Other(_) => Err(
                CredentialDecodingError::UnsupportedCredentialFormat(format.to_string()),
            ),
        }
    }

    /// This method attempts to parse the credential depending on the credential format type provided, and provides
    /// an external UUID that can be used instead of creating a new UUID for the credential. This allows external reference
    /// IDs to parsed credentials.
    #[uniffi::constructor]
    pub fn from_string_with_id_and_format(
        id: Uuid,
        format: String,
        credential: String,
        key_alias: KeyAlias,
    ) -> Result<Arc<Self>, CredentialDecodingError> {
        let format = CredentialFormat::from(format);

        match format {
            CredentialFormat::MsoMdoc => {
                let mdoc = Mdoc::from_stringified_document(credential, key_alias)?;
                Ok(ParsedCredential::new_mso_mdoc(mdoc))
            }
            CredentialFormat::JwtVcJson => {
                let jwt_vc = JwtVc::from_compact_jws(id, credential, Some(key_alias))?;
                Ok(ParsedCredential::new_jwt_vc_json(jwt_vc))
            }
            CredentialFormat::JwtVcJsonLd => {
                let jwt_vc = JwtVc::from_compact_jws(id, credential, Some(key_alias))?;
                Ok(ParsedCredential::new_jwt_vc_json_ld(jwt_vc))
            }
            CredentialFormat::LdpVc => {
                let json_vc = JsonVc::from_json_with_id_and_key(id, credential, key_alias)?;
                Ok(ParsedCredential::new_ldp_vc(json_vc))
            }
            CredentialFormat::VCDM2SdJwt => {
                let sd_jwt =
                    VCDM2SdJwt::from_compact_sd_jwt_with_id_and_key(id, credential, key_alias)?;
                Ok(ParsedCredential::new_sd_jwt(sd_jwt))
            }
            CredentialFormat::DcSdJwt => {
                let sd_jwt =
                    IetfSdJwtVc::from_compact_sd_jwt_with_id_and_key(id, credential, key_alias)?;
                Ok(ParsedCredential::new_dc_sd_jwt(sd_jwt))
            }
            CredentialFormat::Cwt => {
                let cwt = Cwt::from_base10(id, credential.into_bytes())?.into();
                Ok(ParsedCredential::new_cwt(cwt))
            }
            CredentialFormat::OpticalBarcodeCredential => {
                let _ = key_alias;
                let cred = OpticalBarcodeCred::new_with_id(id, credential)?;
                Ok(ParsedCredential::new_optical_barcode_credential(cred))
            }
            CredentialFormat::Other(_) => Err(
                CredentialDecodingError::UnsupportedCredentialFormat(format.to_string()),
            ),
        }
    }

    #[uniffi::constructor]
    pub fn new_from_json(json_string: String) -> Result<Arc<Self>, CredentialDecodingError> {
        let credential: Credential = serde_json::from_str(&json_string)
            .map_err(|e| CredentialDecodingError::Serialization(format!("{e:?}")))?;
        credential.try_into_parsed()
    }

    #[uniffi::constructor]
    /// Construct a new `mso_mdoc` credential.
    pub fn new_mso_mdoc(mdoc: Arc<Mdoc>) -> Arc<Self> {
        Arc::new(Self {
            inner: ParsedCredentialInner::MsoMdoc(mdoc),
        })
    }

    #[uniffi::constructor]
    /// Construct a new `jwt_vc_json` credential.
    pub fn new_jwt_vc_json(jwt_vc: Arc<JwtVc>) -> Arc<Self> {
        Arc::new(Self {
            inner: ParsedCredentialInner::JwtVcJson(jwt_vc),
        })
    }

    #[uniffi::constructor]
    /// Construct a new `jwt_vc_json-ld` credential.
    pub fn new_jwt_vc_json_ld(jwt_vc: Arc<JwtVc>) -> Arc<Self> {
        Arc::new(Self {
            inner: ParsedCredentialInner::JwtVcJsonLd(jwt_vc),
        })
    }

    #[uniffi::constructor]
    /// Construct a new `ldp_vc` credential.
    pub fn new_ldp_vc(json_vc: Arc<JsonVc>) -> Arc<Self> {
        Arc::new(Self {
            inner: ParsedCredentialInner::LdpVc(json_vc),
        })
    }

    #[uniffi::constructor]
    /// Construct a new `sd_jwt_vc` credential (VCDM2 format).
    pub fn new_sd_jwt(sd_jwt_vc: Arc<VCDM2SdJwt>) -> Arc<Self> {
        Arc::new(Self {
            inner: ParsedCredentialInner::VCDM2SdJwt(sd_jwt_vc),
        })
    }

    #[uniffi::constructor]
    /// Construct a new `dc+sd-jwt` credential (IETF SD-JWT VC format).
    pub fn new_dc_sd_jwt(dc_sd_jwt: Arc<IetfSdJwtVc>) -> Arc<Self> {
        Arc::new(Self {
            inner: ParsedCredentialInner::DcSdJwt(dc_sd_jwt),
        })
    }

    #[uniffi::constructor]
    /// Construct a new `cwt` credential.
    pub fn new_cwt(cwt: Arc<Cwt>) -> Arc<Self> {
        Arc::new(Self {
            inner: ParsedCredentialInner::Cwt(cwt),
        })
    }

    #[uniffi::constructor]
    /// Construct a new `optical_barcode_credential` (W3C VCB).
    ///
    /// VCBs are issuer-signed JSON-LD VCs intended for embedding in optical
    /// barcodes (PDF-417 ZZA, QR). The wallet stores the credential verbatim
    /// and surfaces it to the PDF pipeline, which handles CBOR-LD compression
    /// and AAMVA assembly.
    pub fn new_optical_barcode_credential(cred: Arc<OpticalBarcodeCred>) -> Arc<Self> {
        Arc::new(Self {
            inner: ParsedCredentialInner::OpticalBarcodeCredential(cred),
        })
    }

    #[uniffi::constructor]
    /// Parse a credential from the generic form retrieved from storage.
    pub fn parse_from_credential(
        credential: Credential,
    ) -> Result<Arc<Self>, CredentialDecodingError> {
        // NOTE: due to the Arc<Credential> type needed in the constructor,
        // given the uniffi::Object trait, we need to have an inner reference
        // to the credential that provided the type conversion, which avoids the
        // TryFrom<Arc<Credential>> that cannot be implemented given the compiler
        // constraints on foreign types.
        credential.try_into_parsed()
    }

    /// Convert a parsed credential into the generic form for storage.
    pub fn into_generic_form(&self) -> Result<Credential, CredentialEncodingError> {
        match &self.inner {
            ParsedCredentialInner::MsoMdoc(mdoc) => Ok(mdoc.clone().try_into()?),
            ParsedCredentialInner::JwtVcJson(vc) => Ok(Credential {
                id: vc.id(),
                format: CredentialFormat::JwtVcJson,
                r#type: vc.r#type(),
                payload: vc.to_compact_jws_bytes(),
                key_alias: vc.key_alias(),
            }),
            ParsedCredentialInner::VCDM2SdJwt(sd_jwt) => Ok(Credential {
                id: sd_jwt.id(),
                format: CredentialFormat::VCDM2SdJwt,
                r#type: sd_jwt.r#type(),
                payload: sd_jwt.inner.as_bytes().into(),
                key_alias: sd_jwt.key_alias(),
            }),
            ParsedCredentialInner::DcSdJwt(sd_jwt) => Ok(Credential {
                id: sd_jwt.id(),
                format: CredentialFormat::DcSdJwt,
                r#type: sd_jwt.r#type(),
                payload: sd_jwt.inner.as_bytes().into(),
                key_alias: sd_jwt.key_alias(),
            }),
            ParsedCredentialInner::JwtVcJsonLd(vc) => Ok(Credential {
                id: vc.id(),
                format: CredentialFormat::JwtVcJsonLd,
                r#type: vc.r#type(),
                payload: vc.to_compact_jws_bytes(),
                key_alias: vc.key_alias(),
            }),
            ParsedCredentialInner::LdpVc(vc) => Ok(Credential {
                id: vc.id(),
                format: CredentialFormat::LdpVc,
                r#type: vc.r#type(),
                payload: vc.to_json_bytes()?,
                key_alias: vc.key_alias(),
            }),
            ParsedCredentialInner::Cwt(cwt) => {
                // A parsed CWT never has an empty payload, so an empty one was wiped.
                let payload = cwt.payload();
                if payload.is_empty() {
                    return Err(CredentialEncodingError::Wiped);
                }
                Ok(Credential {
                    id: cwt.id(),
                    format: CredentialFormat::Cwt,
                    r#type: cwt.r#type(),
                    payload,
                    key_alias: cwt.key_alias(),
                })
            }
            ParsedCredentialInner::OpticalBarcodeCredential(cred) => cred.to_credential(),
        }
    }

    /// End of life call: zeroizes, in place, the raw credential encodings this
    /// credential owns. Call it when the credential is no longer needed, for
    /// example after it is deleted or on sign out, and do not use it after.
    ///
    /// What is wiped depends on the format:
    /// - `cwt`: the raw payload.
    /// - `jwt_vc_json` and `jwt_vc_json-ld`: the decoded credential, header and
    ///   payload JSON strings. The compact JWS is not wiped.
    /// - `ldp_vc`: the JSON encoded credential string.
    /// - `optical_barcode_credential`: the verbatim JSON-LD.
    /// - `mso_mdoc`, `vcdm2_sd_jwt` and `dc+sd-jwt`: nothing. Their material
    ///   is held in third party types that cannot be zeroized.
    ///
    /// Limits:
    /// - The wipe is shared. The format object sits behind an `Arc`, so every
    ///   handle to it sees the wiped buffers, including handles returned by
    ///   `as_cwt()` and similar accessors and presentable credentials built
    ///   from this credential. After the wipe, accessors for the wiped
    ///   material return empty values. For `cwt` and
    ///   `optical_barcode_credential`, `into_generic_form` then fails with
    ///   `CredentialEncodingError::Wiped`, so the credential cannot be saved
    ///   with an empty payload. JWT VCs keep the compact JWS
    ///   and `ldp_vc` keeps its raw JSON, so for those formats the full
    ///   credential stays in memory until it is dropped.
    /// - Parsed structures (claims, COSE and JWS structures, mdoc documents,
    ///   SD-JWT buffers) are third party types. They are not zeroized and stay
    ///   in memory until the last `Arc` clone of the format object is dropped,
    ///   and then they are freed without being overwritten.
    /// - This call does not free the object. Kotlin callers should still call
    ///   `close()` (or `destroy()`), and Swift callers should drop their
    ///   references, so the Rust side can drop it.
    /// - Copies already handed to the platform (for example the `payload` of a
    ///   `Credential` returned by `into_generic_form`, or strings returned by
    ///   accessors) are owned by the platform and are not wiped by this call.
    pub fn wipe(&self) {
        match &self.inner {
            ParsedCredentialInner::JwtVcJson(arc) | ParsedCredentialInner::JwtVcJsonLd(arc) => {
                arc.wipe()
            }
            ParsedCredentialInner::LdpVc(arc) => arc.wipe(),
            ParsedCredentialInner::Cwt(arc) => arc.wipe(),
            ParsedCredentialInner::OpticalBarcodeCredential(arc) => arc.wipe(),
            ParsedCredentialInner::MsoMdoc(_)
            | ParsedCredentialInner::VCDM2SdJwt(_)
            | ParsedCredentialInner::DcSdJwt(_) => {}
        }
    }

    /// Return the format of the credential.
    pub fn format(&self) -> CredentialFormat {
        match &self.inner {
            ParsedCredentialInner::MsoMdoc(_) => CredentialFormat::MsoMdoc,
            ParsedCredentialInner::JwtVcJson(_) => CredentialFormat::JwtVcJson,
            ParsedCredentialInner::JwtVcJsonLd(_) => CredentialFormat::JwtVcJsonLd,
            ParsedCredentialInner::VCDM2SdJwt(_) => CredentialFormat::VCDM2SdJwt,
            ParsedCredentialInner::DcSdJwt(_) => CredentialFormat::DcSdJwt,
            ParsedCredentialInner::Cwt(_) => CredentialFormat::Cwt,
            ParsedCredentialInner::LdpVc(_) => CredentialFormat::LdpVc,
            ParsedCredentialInner::OpticalBarcodeCredential(_) => {
                CredentialFormat::OpticalBarcodeCredential
            }
        }
    }

    /// Get the local ID for this credential.
    pub fn id(&self) -> Uuid {
        match &self.inner {
            ParsedCredentialInner::MsoMdoc(arc) => arc.id(),
            ParsedCredentialInner::JwtVcJson(arc) => arc.id(),
            ParsedCredentialInner::JwtVcJsonLd(arc) => arc.id(),
            ParsedCredentialInner::LdpVc(arc) => arc.id(),
            ParsedCredentialInner::VCDM2SdJwt(arc) => arc.id(),
            ParsedCredentialInner::DcSdJwt(arc) => arc.id(),
            ParsedCredentialInner::Cwt(arc) => arc.id(),
            ParsedCredentialInner::OpticalBarcodeCredential(arc) => arc.id(),
        }
    }

    /// Get the key alias for this credential.
    pub fn key_alias(&self) -> Option<KeyAlias> {
        key_alias_of(&self.inner)
    }

    /// Return the CredentialType from the parsed credential.
    pub fn r#type(&self) -> CredentialType {
        match &self.inner {
            ParsedCredentialInner::MsoMdoc(arc) => CredentialType(arc.doctype()),
            ParsedCredentialInner::JwtVcJson(arc) => arc.r#type(),
            ParsedCredentialInner::JwtVcJsonLd(arc) => arc.r#type(),
            ParsedCredentialInner::LdpVc(arc) => arc.r#type(),
            ParsedCredentialInner::VCDM2SdJwt(arc) => arc.r#type(),
            ParsedCredentialInner::DcSdJwt(arc) => arc.r#type(),
            ParsedCredentialInner::Cwt(arc) => arc.r#type(),
            ParsedCredentialInner::OpticalBarcodeCredential(arc) => arc.r#type(),
        }
    }

    /// Return the credential as a JwtVc if it is of that format.
    pub fn as_jwt_vc(&self) -> Option<Arc<JwtVc>> {
        match &self.inner {
            ParsedCredentialInner::JwtVcJson(jwt_vc)
            | ParsedCredentialInner::JwtVcJsonLd(jwt_vc) => Some(jwt_vc.clone()),
            _ => None,
        }
    }

    /// Return the credential as a JsonVc if it is of that format.
    pub fn as_json_vc(&self) -> Option<Arc<JsonVc>> {
        match &self.inner {
            ParsedCredentialInner::LdpVc(ldp_vc) => Some(ldp_vc.clone()),
            _ => None,
        }
    }

    /// Return the credential as an Mdoc if it is of that format.
    pub fn as_mso_mdoc(&self) -> Option<Arc<Mdoc>> {
        match &self.inner {
            ParsedCredentialInner::MsoMdoc(mdoc) => Some(mdoc.clone()),
            _ => None,
        }
    }

    /// Return the credential as an SD-JWT (VCDM2 format), if it is of that format.
    pub fn as_sd_jwt(&self) -> Option<Arc<VCDM2SdJwt>> {
        match &self.inner {
            ParsedCredentialInner::VCDM2SdJwt(sd_jwt) => Some(sd_jwt.clone()),
            _ => None,
        }
    }

    /// Return the credential as an IETF SD-JWT VC (dc+sd-jwt format), if it is of that format.
    pub fn as_dc_sd_jwt(&self) -> Option<Arc<IetfSdJwtVc>> {
        match &self.inner {
            ParsedCredentialInner::DcSdJwt(sd_jwt) => Some(sd_jwt.clone()),
            _ => None,
        }
    }

    /// Return the credential as an CWT, if it is of that format.
    pub fn as_cwt(&self) -> Option<Arc<Cwt>> {
        match &self.inner {
            ParsedCredentialInner::Cwt(cwt) => Some(cwt.clone()),
            _ => None,
        }
    }

    /// Return the credential as an OpticalBarcodeCredential (W3C VCB),
    /// if it is of that format.
    pub fn as_optical_barcode_credential(&self) -> Option<Arc<OpticalBarcodeCred>> {
        match &self.inner {
            ParsedCredentialInner::OpticalBarcodeCredential(cred) => Some(cred.clone()),
            _ => None,
        }
    }
}

impl PresentableCredential {
    /// Return a VP Token from the credential, given provided
    /// options for constructing the VP Token.
    pub async fn as_vp_token<'a>(
        &self,
        options: &'a PresentationOptions<'a>,
    ) -> Result<VpTokenItem, OID4VPError> {
        match &self.inner {
            ParsedCredentialInner::VCDM2SdJwt(sd_jwt) => {
                sd_jwt
                    .as_vp_token_item(options, self.selected_fields.clone())
                    .await
            }
            ParsedCredentialInner::DcSdJwt(sd_jwt) => {
                sd_jwt
                    .as_vp_token_item(options, self.selected_fields.clone())
                    .await
            }
            ParsedCredentialInner::JwtVcJson(vc) | ParsedCredentialInner::JwtVcJsonLd(vc) => {
                vc.as_vp_token_item(options, None).await
            }
            ParsedCredentialInner::LdpVc(vc) => {
                vc.as_vp_token_item(options, self.selected_fields.clone())
                    .await
            }
            ParsedCredentialInner::MsoMdoc(mdoc) => {
                mdoc.as_vp_token_item(options, self.selected_fields.clone())
                    .await
            }
            ParsedCredentialInner::Cwt(_) => Err(CredentialEncodingError::VpToken(
                "Credential encoding for VP Token is not implemented for CWT.".to_string(),
            )
            .into()),
            ParsedCredentialInner::OpticalBarcodeCredential(_) => {
                Err(CredentialEncodingError::VpToken(
                    "Credential encoding for VP Token is not implemented for \
                     OpticalBarcodeCredential."
                        .to_string(),
                )
                .into())
            }
        }
    }
}

// Internal Parsed Credential methods
impl ParsedCredential {
    /// Check if the credential satisfies a DCQL credential query.
    pub fn satisfies_dcql_query(&self, credential_query: &DcqlCredentialQuery) -> bool {
        let format_and_meta = match &self.inner {
            ParsedCredentialInner::JwtVcJson(vc) => vc.satisfies_dcql_query(credential_query),
            ParsedCredentialInner::JwtVcJsonLd(vc) => vc.satisfies_dcql_query(credential_query),
            ParsedCredentialInner::LdpVc(vc) => vc.satisfies_dcql_query(credential_query),
            ParsedCredentialInner::VCDM2SdJwt(sd_jwt) => {
                sd_jwt.satisfies_dcql_query(credential_query)
            }
            ParsedCredentialInner::DcSdJwt(sd_jwt) => sd_jwt.satisfies_dcql_query(credential_query),
            ParsedCredentialInner::MsoMdoc(mdoc) => mdoc.satisfies_dcql_query(credential_query),
            ParsedCredentialInner::Cwt(_cwt) => false,
            ParsedCredentialInner::OpticalBarcodeCredential(_) => false,
        };

        format_and_meta && self.satisfies_claims_query(credential_query)
    }

    fn satisfies_claims_query(&self, credential_query: &DcqlCredentialQuery) -> bool {
        self.select_claims_query(credential_query).is_some()
    }

    fn select_claims_query<'q>(
        &self,
        credential_query: &'q DcqlCredentialQuery,
    ) -> Option<Vec<&'q DcqlCredentialClaimsQuery>> {
        let id = self.id();

        if let ParsedCredentialInner::MsoMdoc(mdoc) = &self.inner {
            return credential_query.select_claims(|claim| {
                let value = claim
                    .mdoc_path()
                    .map(|(namespace, element)| mdoc.element_value(namespace, element));
                let satisfied = matches!(value, Ok(Some(value))
                    if claim.matches_values(|expected| expected.matches_cbor(value)));
                if !satisfied {
                    log::debug!(
                        "credential {id} does not satisfy claim {:?}, element present: {:?}",
                        claim.path(),
                        value.map(|value| value.is_some())
                    );
                }
                satisfied
            });
        }

        let credential = self.claims_json()?;

        credential_query.select_claims(|claim| {
            claim
                .is_satisfied_by_json(&credential)
                .inspect_err(|e| {
                    log::debug!(
                        "credential {id} does not satisfy claim {:?}: {e}",
                        claim.path()
                    )
                })
                .is_ok()
        })
    }

    fn narrow_to_claim_set(
        &self,
        credential_query: &DcqlCredentialQuery,
    ) -> Option<DcqlCredentialQuery> {
        credential_query.claim_sets()?;
        let selected = self.select_claims_query(credential_query)?;
        let mut narrowed = credential_query.clone();
        narrowed.set_claims(NonEmptyVec::maybe_new(
            selected.into_iter().cloned().collect(),
        ));
        narrowed.set_claim_sets(None);
        Some(narrowed)
    }

    /// The JSON claims path pointers apply to (OID4VP 1.0 §7.1):
    /// [`Self::w3c_vc_json`], or the disclosed SD-JWT VC claims.
    fn claims_json(&self) -> Option<Cow<'_, serde_json::Value>> {
        match &self.inner {
            ParsedCredentialInner::DcSdJwt(sd_jwt) => Some(Cow::Borrowed(&sd_jwt.claims)),
            _ => self.w3c_vc_json(),
        }
    }

    /// The W3C VCDM credential (for a JWT VC, its `vc` claim), which
    /// `type_values` and claims path pointers apply to (OID4VP 1.0 Appendix
    /// B.1.1, B.1.2).
    pub(crate) fn w3c_vc_json(&self) -> Option<Cow<'_, serde_json::Value>> {
        match &self.inner {
            ParsedCredentialInner::LdpVc(vc) => Some(Cow::Borrowed(&vc.raw)),
            ParsedCredentialInner::JwtVcJson(vc) | ParsedCredentialInner::JwtVcJsonLd(vc) => {
                vc.vc_claim().map(Cow::Borrowed)
            }
            ParsedCredentialInner::VCDM2SdJwt(sd_jwt) => {
                sd_jwt.revealed_claims_as_json().ok().map(Cow::Owned)
            }
            ParsedCredentialInner::DcSdJwt(_)
            | ParsedCredentialInner::MsoMdoc(_)
            | ParsedCredentialInner::Cwt(_)
            | ParsedCredentialInner::OpticalBarcodeCredential(_) => None,
        }
    }

    /// Return the requested fields for the credential, according to the DCQL query.
    pub fn requested_fields_dcql(
        &self,
        dcql_query: &DcqlQuery,
        credential_query_id: &str,
    ) -> Vec<Arc<RequestedField>> {
        // Find the credential query that matches the ID
        let credential_query = dcql_query
            .credentials()
            .iter()
            .find(|q| q.id() == credential_query_id);

        let Some(credential_query) = credential_query else {
            return vec![];
        };

        let narrowed = self.narrow_to_claim_set(credential_query);
        let credential_query = narrowed.as_ref().unwrap_or(credential_query);

        match &self.inner {
            ParsedCredentialInner::VCDM2SdJwt(sd_jwt) => {
                sd_jwt.requested_fields_dcql(credential_query)
            }
            ParsedCredentialInner::DcSdJwt(sd_jwt) => {
                sd_jwt.requested_fields_dcql(credential_query)
            }
            ParsedCredentialInner::JwtVcJson(vc) => vc.requested_fields_dcql(credential_query),
            ParsedCredentialInner::JwtVcJsonLd(vc) => vc.requested_fields_dcql(credential_query),
            ParsedCredentialInner::LdpVc(vc) => vc.requested_fields_dcql(credential_query),
            ParsedCredentialInner::MsoMdoc(mdoc) => mdoc.requested_fields_dcql(credential_query),
            ParsedCredentialInner::Cwt(_cwt) => {
                log::warn!("Cwt requested fields not implemented");
                vec![]
            }
            ParsedCredentialInner::OpticalBarcodeCredential(_) => {
                log::warn!("OpticalBarcodeCredential requested fields not implemented");
                vec![]
            }
        }
    }
}

impl BitStringStatusListResolver for ParsedCredential {
    fn status_list_entry(
        &self,
    ) -> Result<ssi::status::bitstring_status_list::BitstringStatusListEntry, status::StatusListError>
    {
        match &self.inner {
            ParsedCredentialInner::LdpVc(cred) => cred.status_list_entry(),
            _ => Err(status::StatusListError::UnsupportedCredentialFormat),
        }
    }
}

impl BitStringStatusListResolver20240406 for ParsedCredential {
    fn status_list_entries(
        &self,
    ) -> Result<
        Vec<ssi::status::bitstring_status_list_20240406::BitstringStatusListEntry>,
        status::StatusListError,
    > {
        match &self.inner {
            ParsedCredentialInner::VCDM2SdJwt(cred) => cred.status_list_entries(),
            _ => Err(status::StatusListError::UnsupportedCredentialFormat),
        }
    }
}

impl TryFrom<Credential> for Arc<ParsedCredential> {
    type Error = CredentialDecodingError;

    fn try_from(credential: Credential) -> Result<Self, Self::Error> {
        match credential.format {
            CredentialFormat::MsoMdoc => Ok(ParsedCredential::new_mso_mdoc(credential.try_into()?)),
            CredentialFormat::JwtVcJson => {
                Ok(ParsedCredential::new_jwt_vc_json(credential.try_into()?))
            }
            CredentialFormat::JwtVcJsonLd => {
                Ok(ParsedCredential::new_jwt_vc_json_ld(credential.try_into()?))
            }
            CredentialFormat::VCDM2SdJwt => {
                Ok(ParsedCredential::new_sd_jwt(credential.try_into()?))
            }
            CredentialFormat::DcSdJwt => {
                Ok(ParsedCredential::new_dc_sd_jwt(credential.try_into()?))
            }
            CredentialFormat::LdpVc => Ok(ParsedCredential::new_ldp_vc(credential.try_into()?)),
            CredentialFormat::OpticalBarcodeCredential => {
                Ok(ParsedCredential::new_optical_barcode_credential(
                    OpticalBarcodeCred::from_credential(credential)?,
                ))
            }
            _ => Err(CredentialDecodingError::UnsupportedCredentialFormat(
                credential.format.to_string(),
            )),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, uniffi::Enum)]
pub enum VcdmVersion {
    V1,
    V2,
}

#[derive(Debug, uniffi::Error, thiserror::Error)]
pub enum CredentialEncodingError {
    #[error("MsoDoc encoding error: {0}")]
    MsoMdoc(#[from] MdocEncodingError),
    #[error("JsonVc encoding error: {0}")]
    JsonVc(#[from] JsonVcEncodingError),
    #[error("SD-JWT encoding error: {0}")]
    SdJwt(#[from] SdJwtError),
    #[error("VP Token encoding error: {0}")]
    VpToken(String),
    #[error(transparent)]
    Presentation(#[from] PresentationError),
    #[error("the credential was wiped and cannot be encoded")]
    Wiped,
}

#[derive(Debug, uniffi::Error, thiserror::Error)]
pub enum CredentialDecodingError {
    #[error("MsoDoc decoding error: {0}")]
    MsoMdoc(#[from] MdocInitError),
    #[error("JsonVc decoding error: {0}")]
    JsonVc(#[from] JsonVcInitError),
    #[error("JWT VC decoding error: {0}")]
    JwtVc(#[from] JwtVcInitError),
    #[error("SD JWT VC decoding error: {0}")]
    SdJwt(#[from] SdJwtError),
    #[error("IETF SD-JWT VC decoding error: {0}")]
    IetfSdJwtVc(#[from] IetfSdJwtVcError),
    #[error("Cwt decoding error: {0}")]
    Cwt(#[from] CwtError),
    #[error("OpticalBarcodeCredential decoding error: {0}")]
    OpticalBarcodeCredential(#[from] OpticalBarcodeCredError),
    #[error("Credential format is not yet supported for type: {0}")]
    UnsupportedCredentialFormat(String),
    #[error("Serialization error: {0}")]
    Serialization(String),
    #[error("Deserialization error: {0}")]
    Deserialization(String),
}

#[derive(Debug, uniffi::Error, thiserror::Error)]
pub enum CredentialPresentationError {
    #[error("Credential decoding error: {0}")]
    Decoding(String),
    #[error("JSON path selector error: {0}")]
    JsonPath(String),
}

/// The format of the credential.
#[derive(uniffi::Enum, PartialEq, Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "snake_case")]
pub enum CredentialFormat {
    MsoMdoc,
    JwtVcJson,
    #[serde(rename = "jwt_vc_json-ld")]
    JwtVcJsonLd,
    LdpVc,
    #[serde(rename = "vcdm2_sd_jwt")]
    VCDM2SdJwt,
    #[serde(rename = "dc+sd-jwt")]
    DcSdJwt,
    Cwt,
    /// W3C OpticalBarcodeCredential — JSON-LD VC carried inside an optical
    /// barcode (e.g. PDF-417 ZZA, QR). Issuer-signed; not bound to a holder
    /// key, not presentable via OID4VP.
    #[serde(rename = "optical_barcode_credential")]
    OpticalBarcodeCredential,
    #[serde(untagged)]
    Other(String), // For ease of expansion.
}

impl std::fmt::Display for CredentialFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CredentialFormat::MsoMdoc => write!(f, "mso_mdoc"),
            CredentialFormat::JwtVcJson => write!(f, "jwt_vc_json"),
            CredentialFormat::JwtVcJsonLd => write!(f, "jwt_vc_json-ld"),
            CredentialFormat::LdpVc => write!(f, "ldp_vc"),
            CredentialFormat::VCDM2SdJwt => write!(f, "vcdm2_sd_jwt"),
            CredentialFormat::DcSdJwt => write!(f, "dc+sd-jwt"),
            CredentialFormat::Cwt => write!(f, "cwt"),
            CredentialFormat::OpticalBarcodeCredential => write!(f, "optical_barcode_credential"),
            CredentialFormat::Other(s) => write!(f, "{s}"),
        }
    }
}

impl From<CredentialFormat> for String {
    fn from(format: CredentialFormat) -> Self {
        format.to_string()
    }
}

impl From<String> for CredentialFormat {
    fn from(value: String) -> Self {
        match value.as_str() {
            "mso_mdoc" => CredentialFormat::MsoMdoc,
            "jwt_vc_json" => CredentialFormat::JwtVcJson,
            "jwt_vc_json-ld" => CredentialFormat::JwtVcJsonLd,
            "ldp_vc" => CredentialFormat::LdpVc,
            "vcdm2_sd_jwt" => CredentialFormat::VCDM2SdJwt,
            "dc+sd-jwt" => CredentialFormat::DcSdJwt,
            _ => CredentialFormat::Other(value),
        }
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[rstest::rstest]
    #[case::mso_mdoc(r#""mso_mdoc""#, CredentialFormat::MsoMdoc)]
    #[case::jwt_vc_json(r#""jwt_vc_json""#, CredentialFormat::JwtVcJson)]
    #[case::jwt_vc_json_ld(r#""jwt_vc_json-ld""#, CredentialFormat::JwtVcJsonLd)]
    #[case::ldp_vc(r#""ldp_vc""#, CredentialFormat::LdpVc)]
    #[case::ldp_vc(r#""vcdm2_sd_jwt""#, CredentialFormat::VCDM2SdJwt)]
    #[case::cwt(r#""cwt""#, CredentialFormat::Cwt)]
    #[case::other(r#""something_else""#, CredentialFormat::Other("something_else".into()))]
    fn credential_format_roundtrips(#[case] expected: String, #[case] value: CredentialFormat) {
        let serialized = serde_json::to_string(&value).unwrap();
        assert_eq!(expected, serialized);

        let roundtripped: CredentialFormat = serde_json::from_str(&serialized).unwrap();

        assert_eq!(value, roundtripped);
    }

    #[test]
    fn credential_format_roundtrips_other() {
        let value = CredentialFormat::Other("mso_mdoc".into());

        let serialized = serde_json::to_string(&value).unwrap();
        assert_eq!(r#""mso_mdoc""#, serialized);

        let roundtripped: CredentialFormat = serde_json::from_str(&serialized).unwrap();

        assert_eq!(CredentialFormat::MsoMdoc, roundtripped);
    }
}
