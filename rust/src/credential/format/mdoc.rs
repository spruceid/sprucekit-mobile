use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use anyhow::Context as _;
use base64::prelude::*;
use isomdl::{
    cbor,
    definitions::{
        device_signed::DeviceNamespaces,
        helpers::{NonEmptyMap, NonEmptyVec, Tag24},
        issuer_signed_dehydrated::{IssuerSignedDehydrated, NameSpacedData},
        x509::{x5chain::X5CHAIN_COSE_HEADER_LABEL, X5Chain},
        IssuerSigned, IssuerSignedItem, Mso,
    },
    presentation::{device::Document, Stringify},
};
use openid4vp::core::{
    credential_format::ClaimFormatDesignation, dcql_query::DcqlCredentialQuery,
    response::parameters::VpTokenItem,
};
use ssi::claims::cose::coset;
use time::{format_description::well_known::Iso8601, OffsetDateTime};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    credential::{
        activity_log::{self, ActivityLog},
        {Credential, CredentialEncodingError, CredentialFormat},
    },
    crypto::KeyAlias,
    oid4vp::{
        error::OID4VPError,
        iso_18013_7::prepare_response::{
            build_device_response, ensure_mdoc_algs_accepted, handover_from_request,
            response_encryption_jwk_thumbprint, SigningCurve,
        },
        permission_request::RequestedField,
        presentation::PresentationOptions,
    },
    storage_manager::StorageManagerInterface,
    CredentialType,
};

uniffi::custom_newtype!(Namespace, String);
#[derive(Debug, Clone, Hash, PartialEq, Eq, PartialOrd, Ord)]
/// A namespace for mdoc data elements.
pub struct Namespace(String);

#[derive(Debug, Clone, uniffi::Record)]
/// Simple representation of an mdoc data element.
pub struct Element {
    /// Name of the data element.
    pub identifier: String,
    /// JSON representation of the data element, missing if the value cannot be represented as JSON.
    pub value: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
/// The validity of an mdoc relative to the current time, derived from the MSO
/// `validityInfo` (`validFrom`/`validUntil`) and the validity period of the document signer
/// certificate.
pub enum MdocValidityStatus {
    /// The current time is within `[validFrom, validUntil]` and the document signer certificate's
    /// validity period.
    Valid,
    /// `validUntil` or the document signer certificate's `notAfter` is in the past.
    Expired,
    /// `validFrom` or the document signer certificate's `notBefore` is in the future.
    NotYetValid,
    /// The document signer certificate can't be read.
    Invalid,
}

#[derive(uniffi::Object, Debug, Clone)]
pub struct Mdoc {
    inner: Document,
    key_alias: KeyAlias,
}

#[uniffi::export]
impl Mdoc {
    #[uniffi::constructor]
    /// Construct a new MDoc from base64url-encoded IssuerSigned.
    pub fn new_from_base64url_encoded_issuer_signed(
        base64url_encoded_issuer_signed: String,
        key_alias: KeyAlias,
    ) -> Result<Arc<Self>, MdocInitError> {
        let issuer_signed = isomdl::cbor::from_slice(&Zeroizing::new(
            BASE64_URL_SAFE_NO_PAD
                .decode(base64url_encoded_issuer_signed)
                .map_err(|_| MdocInitError::IssuerSignedBase64UrlDecoding)?,
        ))
        .map_err(|_| MdocInitError::IssuerSignedCborDecoding)?;
        Self::new_from_issuer_signed(key_alias, issuer_signed)
    }

    #[uniffi::constructor]
    /// Construct a new MDoc from IssuerSigned CBOR bytes.
    ///
    /// Provisioned data represents the element values in the issuer signed namespaces.
    /// If provisioned data exists, it will update the issuer signed namespace values
    /// with the provisioned data.
    pub fn new_from_cbor_encoded_issuer_signed_dehydrated(
        cbor_encoded_issuer_signed_dehydrated: Vec<u8>,
        namespaced_data: Vec<u8>,
        key_alias: KeyAlias,
    ) -> Result<Arc<Self>, MdocInitError> {
        Self::new_from_cbor_encoded_issuer_signed_dehydrated_with_id(
            Uuid::new_v4(),
            cbor_encoded_issuer_signed_dehydrated,
            namespaced_data,
            key_alias,
        )
    }

    #[uniffi::constructor]
    /// Construct a new MDoc from IssuerSigned CBOR bytes.
    ///
    /// Provisioned data represents the element values in the issuer signed namespaces.
    /// If provisioned data exists, it will update the issuer signed namespace values
    /// with the provisioned data.
    pub fn from_cbor_encoded_issuer_signed_dehydrated_with_id(
        id: Uuid,
        cbor_encoded_issuer_signed_dehydrated: Vec<u8>,
        namespaced_data: Vec<u8>,
        key_alias: KeyAlias,
    ) -> Result<Arc<Self>, MdocInitError> {
        Self::new_from_cbor_encoded_issuer_signed_dehydrated_with_id(
            id,
            cbor_encoded_issuer_signed_dehydrated,
            namespaced_data,
            key_alias,
        )
    }

    #[uniffi::constructor]
    /// Compatibility feature: construct an MDoc from a
    /// [stringified spruceid/isomdl `Document`](https://github.com/spruceid/isomdl/blob/main/src/presentation/mod.rs#L100)
    pub fn from_stringified_document(
        stringified_document: String,
        key_alias: KeyAlias,
    ) -> Result<Arc<Self>, MdocInitError> {
        let inner = Document::parse(stringified_document)
            .map_err(|_| MdocInitError::DocumentUtf8Decoding)?;
        Ok(Arc::new(Self { inner, key_alias }))
    }

    #[uniffi::constructor]
    /// Construct a SpruceKit MDoc from a cbor-encoded
    /// [spruceid/isomdl `Document`](https://github.com/spruceid/isomdl/blob/main/src/presentation/device.rs#L145-L152)
    pub fn from_cbor_encoded_document(
        cbor_encoded_document: Vec<u8>,
        key_alias: KeyAlias,
    ) -> Result<Arc<Self>, MdocInitError> {
        let cbor_encoded_document = Zeroizing::new(cbor_encoded_document);
        let inner = isomdl::cbor::from_slice(&cbor_encoded_document)
            .map_err(|e| MdocInitError::DocumentCborDecoding(e.to_string()))?;
        Ok(Arc::new(Self { inner, key_alias }))
    }

    /// The local ID of this credential.
    pub fn id(&self) -> Uuid {
        self.inner.id
    }

    /// The document type of this mdoc, for example `org.iso.18013.5.1.mDL`.
    pub fn doctype(&self) -> String {
        self.inner.mso.doc_type.clone()
    }

    /// Simple representation of mdoc namespace and data elements for display in the UI.
    pub fn details(&self) -> HashMap<Namespace, Vec<Element>> {
        self.document()
            .namespaces
            .clone()
            .into_inner()
            .into_iter()
            .map(|(namespace, elements)| {
                (
                    Namespace(namespace),
                    elements
                        .into_inner()
                        .into_values()
                        .map(|tagged| {
                            let element = tagged.into_inner();
                            let identifier = element.element_identifier;
                            let mut value = to_json_for_display(&element.element_value)
                                .and_then(|v| serde_json::to_string_pretty(&v).ok());
                            tracing::debug!("{identifier}: {value:?}");
                            if identifier == "portrait" {
                                if let Some(s) = value {
                                    value =
                                        Some(s.replace("application/octet-stream", "image/jpeg"));
                                }
                            }
                            Element { identifier, value }
                        })
                        .collect(),
                )
            })
            .collect()
    }

    pub fn key_alias(&self) -> KeyAlias {
        self.key_alias.clone()
    }

    pub fn invalidation_date(&self) -> Result<String, MdocDateError> {
        self.inner
            .mso
            .validity_info
            .valid_until
            .format(&Iso8601::DEFAULT)
            .map_err(|e| MdocDateError::Formatting(format!("{e:?}")))
    }

    /// The validity of this mdoc relative to the current time, derived from `validityInfo` and the
    /// document signer certificate.
    pub fn validity_status(&self) -> MdocValidityStatus {
        let now = time::OffsetDateTime::now_utc();
        let validity_info = &self.inner.mso.validity_info;
        let mso_status =
            validity_status_at(now, validity_info.valid_from, validity_info.valid_until);
        if mso_status != MdocValidityStatus::Valid {
            return mso_status;
        }
        match self.document_signer_validity() {
            Ok((not_before, not_after)) => validity_status_at(now, not_before, not_after),
            Err(e) => {
                tracing::error!("failed to read the document signer certificate validity: {e:#}");
                MdocValidityStatus::Invalid
            }
        }
    }

    pub async fn activity_log(
        &self,
        storage: Arc<dyn StorageManagerInterface>,
    ) -> Result<ActivityLog, activity_log::ActivityLogError> {
        let credential_id = self.document().id;
        ActivityLog::load(credential_id, storage).await
    }
}

fn validity_status_at(
    now: OffsetDateTime,
    valid_from: OffsetDateTime,
    valid_until: OffsetDateTime,
) -> MdocValidityStatus {
    if now < valid_from {
        MdocValidityStatus::NotYetValid
    } else if now > valid_until {
        MdocValidityStatus::Expired
    } else {
        MdocValidityStatus::Valid
    }
}

impl Mdoc {
    pub(crate) fn document(&self) -> &Document {
        &self.inner
    }

    fn document_signer_validity(&self) -> anyhow::Result<(OffsetDateTime, OffsetDateTime)> {
        let x5chain = self
            .inner
            .issuer_auth
            .unprotected
            .rest
            .iter()
            .find(|(label, _)| label == &coset::Label::Int(X5CHAIN_COSE_HEADER_LABEL))
            .map(|(_, value)| value.clone())
            .context("issuerAuth has no x5chain header")?;
        let x5chain = X5Chain::from_cbor(x5chain).context("failed to decode the x5chain")?;
        let validity = &x5chain.end_entity_certificate().tbs_certificate.validity;
        Ok((
            validity.not_before.to_system_time().into(),
            validity.not_after.to_system_time().into(),
        ))
    }

    /// The COSE algorithm of the IssuerAuth signature.
    pub(crate) fn issuer_auth_alg(&self) -> Option<i64> {
        use ssi::claims::cose::coset::{iana::EnumI64, RegisteredLabelWithPrivate};

        match self.inner.issuer_auth.inner.protected.header.alg.as_ref()? {
            RegisteredLabelWithPrivate::Assigned(alg) => Some(alg.to_i64()),
            RegisteredLabelWithPrivate::PrivateUse(alg) => Some(*alg),
            RegisteredLabelWithPrivate::Text(_) => None,
        }
    }

    /// The curve of the IssuerAuth signing key, from the leaf certificate of
    /// the `x5chain` header (unprotected, or protected). `None` when there is
    /// no such header, the certificate does not parse, or the key is on
    /// another curve.
    pub(crate) fn issuer_auth_curve(&self) -> Option<SigningCurve> {
        use isomdl::definitions::x509::x5chain::X5CHAIN_COSE_HEADER_LABEL;
        use ssi::claims::cose::coset::{cbor::Value, Label};
        use x509_cert::{
            der::{asn1::ObjectIdentifier, Decode},
            Certificate,
        };

        const EC_PUBLIC_KEY: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.2.1");
        const P256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.3.1.7");
        const P384: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.0.34");
        const P521: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.132.0.35");
        const ED25519: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.101.112");
        const ED448: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.101.113");

        let issuer_auth = &self.inner.issuer_auth.inner;
        let x5chain = issuer_auth
            .unprotected
            .rest
            .iter()
            .chain(&issuer_auth.protected.header.rest)
            .find(|(label, _)| *label == Label::Int(X5CHAIN_COSE_HEADER_LABEL))
            .map(|(_, value)| value)?;
        // A single certificate, or an array with the leaf first.
        let leaf = match x5chain {
            Value::Bytes(der) => der,
            Value::Array(certificates) => match certificates.first()? {
                Value::Bytes(der) => der,
                _ => return None,
            },
            _ => return None,
        };
        let algorithm = Certificate::from_der(leaf)
            .ok()?
            .tbs_certificate
            .subject_public_key_info
            .algorithm;

        match algorithm.oid {
            EC_PUBLIC_KEY => match algorithm.parameters?.decode_as::<ObjectIdentifier>().ok()? {
                P256 => Some(SigningCurve::P256),
                P384 => Some(SigningCurve::P384),
                P521 => Some(SigningCurve::P521),
                _ => None,
            },
            ED25519 => Some(SigningCurve::Ed25519),
            ED448 => Some(SigningCurve::Ed448),
            _ => None,
        }
    }

    pub(crate) fn new_from_parts(inner: Document, key_alias: KeyAlias) -> Self {
        Self { inner, key_alias }
    }

    /// Whether the mdoc holds the data element `element` in `namespace`.
    pub(crate) fn has_element(&self, namespace: &str, element: &str) -> bool {
        self.document()
            .namespaces
            .get(namespace)
            .is_some_and(|elements| elements.contains_key(element))
    }

    /// Check if the mdoc satisfies a DCQL credential query.
    /// Used for OID4VP 1.0 flow with mso_mdoc format.
    pub fn satisfies_dcql_query(&self, credential_query: &DcqlCredentialQuery) -> bool {
        if *credential_query.format() != ClaimFormatDesignation::MsoMDoc {
            return false;
        }

        // Check if doctype matches (if specified in meta)
        let meta = credential_query.meta();
        if let Some(doctype_value) = meta.get("doctype_value") {
            if let Some(expected_doctype) = doctype_value.as_str() {
                if self.doctype() != expected_doctype {
                    return false;
                }
            }
        }

        true
    }

    /// Return the requested fields for the credential, according to the DCQL credential query.
    /// Used for OID4VP 1.0 flow with mso_mdoc format.
    pub fn requested_fields_dcql(
        &self,
        credential_query: &DcqlCredentialQuery,
    ) -> Vec<Arc<RequestedField>> {
        log::debug!(
            "mdoc requested_fields_dcql - credential_query id: {}, format: {:?}, claims present: {}",
            credential_query.id(),
            credential_query.format(),
            credential_query.claims().is_some()
        );

        let Some(claims) = credential_query.claims() else {
            log::debug!(
                "mdoc requested_fields_dcql - no claims in credential_query, returning empty"
            );
            return vec![];
        };

        log::debug!("mdoc requested_fields_dcql - found {} claims", claims.len());

        claims
            .iter()
            .map(|claim| {
                let path: Vec<String> = claim
                    .path()
                    .iter()
                    .filter_map(|p| match p {
                        openid4vp::core::dcql_query::DcqlCredentialClaimsQueryPath::String(s) => {
                            Some(s.clone())
                        }
                        openid4vp::core::dcql_query::DcqlCredentialClaimsQueryPath::Integer(i) => {
                            Some(i.to_string())
                        }
                        openid4vp::core::dcql_query::DcqlCredentialClaimsQueryPath::Null => None,
                    })
                    .collect();

                let name = path.last().cloned();

                Arc::new(RequestedField::from_dcql_claims_with_name(
                    credential_query.id().to_string(),
                    path,
                    vec![],
                    name,
                ))
            })
            .collect()
    }

    /// Generate a VP Token item for OID4VP presentation.
    /// This creates a DeviceResponse with the selected fields and signs it.
    pub async fn as_vp_token_item<'a>(
        &self,
        options: &'a PresentationOptions<'a>,
        selected_fields: Option<Vec<String>>,
    ) -> Result<VpTokenItem, OID4VPError> {
        let keystore = options.keystore.clone().ok_or_else(|| {
            OID4VPError::CredentialEncoding(CredentialEncodingError::VpToken(
                "KeyStore is required for mdoc presentation".into(),
            ))
        })?;

        let mdoc = self.document();

        // Build the revealed namespaces based on selected fields
        let mut revealed_namespaces: BTreeMap<String, NonEmptyVec<Tag24<IssuerSignedItem>>> =
            BTreeMap::new();

        // If selected_fields is None, reveal all fields
        // If selected_fields is Some, only reveal those fields
        for (namespace, elements) in mdoc.namespaces.clone().into_inner() {
            for element in elements.into_inner().into_values() {
                let element_id = element.as_ref().element_identifier.clone();

                // Check if this field should be included
                let should_include = match &selected_fields {
                    None => true, // No selection means include all
                    Some(fields) => {
                        // Field path format is "namespace,element_id" base64 encoded
                        // Check if any selected field matches
                        fields.iter().any(|f| {
                            // Decode the path and check
                            let parts: Vec<&str> = f.split(',').collect();
                            if parts.len() >= 2 {
                                // Decode base64
                                let decoded_namespace = base64::engine::general_purpose::URL_SAFE
                                    .decode(parts[0])
                                    .ok()
                                    .and_then(|b| String::from_utf8(b).ok());
                                let decoded_element = base64::engine::general_purpose::URL_SAFE
                                    .decode(parts[1])
                                    .ok()
                                    .and_then(|b| String::from_utf8(b).ok());

                                decoded_namespace.as_deref() == Some(&namespace)
                                    && decoded_element.as_deref() == Some(&element_id)
                            } else {
                                false
                            }
                        })
                    }
                };

                if should_include {
                    log::debug!("Including mdoc field: {}.{}", namespace, element_id);
                    if let Some(items) = revealed_namespaces.get_mut(&namespace) {
                        items.push(element);
                    } else {
                        revealed_namespaces.insert(namespace.clone(), NonEmptyVec::new(element));
                    }
                }
            }
        }

        let revealed_namespaces: Option<NonEmptyMap<String, NonEmptyVec<Tag24<IssuerSignedItem>>>> =
            NonEmptyMap::maybe_new(revealed_namespaces);
        if revealed_namespaces.is_none() && options.query_has_claims {
            return Err(OID4VPError::CredentialEncoding(
                CredentialEncodingError::VpToken("No fields selected for mdoc presentation".into()),
            ));
        }

        ensure_mdoc_algs_accepted(options.request, self)
            .map_err(|e| CredentialEncodingError::VpToken(e.to_string()))?;

        // Create Handover per OID4VP 1.0 §B.2.6.1 (Invocation via Redirects)
        let jwk_thumbprint = response_encryption_jwk_thumbprint(options.request);
        let handover =
            handover_from_request(options.request, jwk_thumbprint.as_ref()).map_err(|e| {
                CredentialEncodingError::VpToken(format!("Failed to create Handover: {e}"))
            })?;

        // Build and sign the DeviceResponse
        let device_response = build_device_response(
            keystore,
            self,
            revealed_namespaces,
            None,
            DeviceNamespaces::new(),
            handover,
        )
        .map_err(|e| {
            CredentialEncodingError::VpToken(format!("Failed to build device response: {e}"))
        })?;

        // Encode as base64url. Only the CBOR buffer is zeroized. The base64url
        // string and the vp_token built from it hold the same claims and are not.
        let device_response_bytes =
            Zeroizing::new(cbor::to_vec(&device_response).map_err(|e| {
                CredentialEncodingError::VpToken(format!("Failed to encode device response: {e}"))
            })?);

        let device_response_b64 = BASE64_URL_SAFE_NO_PAD.encode(&device_response_bytes);

        Ok(VpTokenItem::from(device_response_b64))
    }

    fn new_from_issuer_signed(
        key_alias: KeyAlias,
        issuer_signed: IssuerSigned,
    ) -> Result<Arc<Self>, MdocInitError> {
        Self::new_from_issuer_signed_with_id(Uuid::new_v4(), key_alias, issuer_signed)
    }

    fn new_from_issuer_signed_with_id(
        id: Uuid,
        key_alias: KeyAlias,
        IssuerSigned {
            namespaces,
            issuer_auth,
        }: IssuerSigned,
    ) -> Result<Arc<Self>, MdocInitError> {
        let namespaces = namespaces
            .ok_or(MdocInitError::NamespacesMissing)?
            .into_inner()
            .into_iter()
            .map(|(k, v)| {
                let m = v
                    .into_inner()
                    .into_iter()
                    .map(|i| (i.as_ref().element_identifier.clone(), i))
                    .collect::<BTreeMap<_, _>>()
                    .try_into()
                    // Unwrap safety: safe to convert BTreeMap to NonEmptyMap since we're iterating over a NonEmptyVec.
                    .unwrap();
                (k, m)
            })
            .collect::<BTreeMap<_, _>>()
            .try_into()
            // Unwrap safety: safe to convert BTreeMap to NonEmptyMap since we're iterating over a NonEmptyMap.
            .unwrap();

        let mso: Tag24<Mso> = isomdl::cbor::from_slice(
            issuer_auth
                .payload
                .as_ref()
                .ok_or(MdocInitError::IssuerAuthPayloadMissing)?,
        )
        .map_err(|_| MdocInitError::IssuerAuthPayloadDecoding)?;

        Ok(Arc::new(Self {
            key_alias,
            inner: Document {
                id,
                issuer_auth,
                namespaces,
                mso: mso.into_inner(),
            },
        }))
    }

    fn new_from_cbor_encoded_issuer_signed_dehydrated_with_id(
        id: Uuid,
        cbor_encoded_issuer_signed_dehydrated: Vec<u8>,
        namespaced_data: Vec<u8>,
        key_alias: KeyAlias,
    ) -> Result<Arc<Self>, MdocInitError> {
        let cbor_encoded_issuer_signed_dehydrated =
            Zeroizing::new(cbor_encoded_issuer_signed_dehydrated);
        let namespaced_data = Zeroizing::new(namespaced_data);
        let issuer_signed_dehdrated: IssuerSignedDehydrated =
            isomdl::cbor::from_slice(&cbor_encoded_issuer_signed_dehydrated)
                .map_err(|_| MdocInitError::IssuerSignedCborDecoding)?;

        let namespace_data: NameSpacedData = isomdl::cbor::from_slice(&namespaced_data)
            .map_err(|e| MdocInitError::ProvisionedDataCborDecoding(e.to_string()))?;

        let issuer_signed = issuer_signed_dehdrated
            .combine_namespaced_data(&namespace_data)
            .map_err(|e| MdocInitError::ProvisionedDataCborDecoding(e.to_string()))?;

        Self::new_from_issuer_signed_with_id(id, key_alias, issuer_signed)
    }
}

impl TryFrom<Credential> for Arc<Mdoc> {
    type Error = MdocInitError;

    fn try_from(credential: Credential) -> Result<Self, Self::Error> {
        Mdoc::from_cbor_encoded_document(
            credential.payload,
            credential.key_alias.ok_or(MdocInitError::KeyAliasMissing)?,
        )
    }
}

impl TryFrom<Arc<Mdoc>> for Credential {
    type Error = MdocEncodingError;

    fn try_from(mdoc: Arc<Mdoc>) -> Result<Self, Self::Error> {
        Ok(Credential {
            id: mdoc.id(),
            format: CredentialFormat::MsoMdoc,
            r#type: CredentialType(mdoc.doctype()),
            payload: isomdl::cbor::to_vec(mdoc.document())
                .map_err(|_| MdocEncodingError::DocumentCborEncoding)?,
            key_alias: Some(mdoc.key_alias()),
        })
    }
}

#[derive(Debug, uniffi::Error, thiserror::Error)]
pub enum MdocInitError {
    #[error("failed to decode Document from CBOR: {0}")]
    DocumentCborDecoding(String),
    #[error("failed to decode base64url_encoded_issuer_signed from base64url-encoded bytes")]
    IssuerSignedBase64UrlDecoding,
    #[error("failed to decode IssuerSigned from CBOR")]
    IssuerSignedCborDecoding,
    #[error("failed to decode ProvisionedData from CBOR: {0}")]
    ProvisionedDataCborDecoding(String),
    #[error("failed to populate ProvisionedData")]
    ProvisionedDataPopulation,
    #[error("IssuerAuth CoseSign1 has no payload")]
    IssuerAuthPayloadMissing,
    #[error("failed to decode IssuerAuth CoseSign1 payload as an MSO")]
    IssuerAuthPayloadDecoding,
    #[error("a key alias is required for an mdoc, and none was provided")]
    KeyAliasMissing,
    #[error("IssuerSigned did not contain namespaces")]
    NamespacesMissing,
    #[error("failed to decode Document from UTF-8 string")]
    DocumentUtf8Decoding,
}

#[derive(Debug, uniffi::Error, thiserror::Error)]
pub enum MdocEncodingError {
    #[error("failed to encode Document to CBOR")]
    DocumentCborEncoding,
}

#[derive(Debug, uniffi::Error, thiserror::Error)]
pub enum MdocDateError {
    #[error("failed to encode date as ISO 8601: {0}")]
    Formatting(String),
}

/// Convert a ciborium value to a serde_json value for display.
fn to_json_for_display(value: &ciborium::Value) -> Option<serde_json::Value> {
    /// Convert integer and text keys to strings for display.
    fn key_to_string_for_display(value: &ciborium::Value) -> Option<String> {
        match value {
            ciborium::Value::Integer(i) => Some(<i128>::from(*i).to_string()),
            ciborium::Value::Text(s) => Some(s.clone()),
            ciborium::Value::Float(f) => Some(f.to_string()),
            ciborium::Value::Bool(b) => Some(b.to_string()),
            ciborium::Value::Null => Some("null".to_string()),
            ciborium::Value::Tag(_, v) => key_to_string_for_display(v),
            _ => {
                tracing::warn!("unsupported key type: {:?}", value);
                None
            }
        }
    }

    match value {
        ciborium::Value::Integer(i) => Some(serde_json::Value::Number(i128::from(*i).into())),
        ciborium::Value::Text(s) => Some(serde_json::Value::String(s.clone())),
        ciborium::Value::Array(a) => Some(serde_json::Value::Array(
            a.iter().filter_map(to_json_for_display).collect::<Vec<_>>(),
        )),
        ciborium::Value::Map(m) => Some(serde_json::Value::Object(
            m.iter()
                .filter_map(|(k, v)| {
                    let key = key_to_string_for_display(k)?;
                    let value = to_json_for_display(v)?;
                    Some((key, value))
                })
                .collect(),
        )),
        ciborium::Value::Bytes(items) => Some(
            format!(
                "data:application/octet-stream;base64,{}",
                BASE64_STANDARD.encode(items)
            )
            .into(),
        ),
        ciborium::Value::Float(f) => {
            let Some(num) = serde_json::Number::from_f64(*f) else {
                tracing::warn!("failed to convert float to number: {}", f);
                return None;
            };
            Some(serde_json::Value::Number(num))
        }
        ciborium::Value::Bool(b) => Some(serde_json::Value::Bool(*b)),
        ciborium::Value::Null => Some(serde_json::Value::Null),
        ciborium::Value::Tag(_, value) => to_json_for_display(value),
        _ => {
            tracing::warn!("unsupported value type: {:?}", value);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use base64::{prelude::BASE64_STANDARD, Engine};

    use std::{
        sync::Arc,
        time::{Duration, SystemTime},
    };

    use isomdl::definitions::x509::x5chain::X5CHAIN_COSE_HEADER_LABEL;
    use ssi::claims::cose::coset;
    use x509_cert::time::{Time, Validity};

    use crate::{
        credential::{
            mdoc::{Mdoc, MdocValidityStatus},
            Credential, CredentialFormat,
        },
        crypto::{KeyAlias, RustTestKeyManager},
        mdl::util::generate_test_mdl_with_signer_validity,
        CredentialType,
    };

    const DAY: Duration = Duration::from_secs(60 * 60 * 24);

    const B64_AUTH_DATA: &str = include_str!("../../../tests/examples/auth_data.txt");
    const B64_PROVISIONED_DATA: &str = include_str!("../../../tests/examples/provision_data.txt");

    #[test]
    fn test_cbor_auth_data_parsing() {
        let decoded_auth_data = BASE64_STANDARD
            .decode(B64_AUTH_DATA)
            .expect("failed to decode b64 auth data");

        let decoded_provisioned_data = BASE64_STANDARD
            .decode(B64_PROVISIONED_DATA)
            .expect("failed to decode b64 provisioned data");

        let mdoc = Mdoc::new_from_cbor_encoded_issuer_signed_dehydrated(
            decoded_auth_data,
            decoded_provisioned_data,
            KeyAlias("default".into()),
        )
        .expect("failed to create mdoc");

        println!("Mdoc: {mdoc:?}")
    }

    /// Test that mdoc element values are preserved through storage roundtrip.
    ///
    /// This test verifies that when an mdoc is created from dehydrated issuer signed data,
    /// converted to a Credential for storage, serialized with CBOR, deserialized, and
    /// converted back to an Mdoc, all element values are preserved.
    #[test]
    fn test_cbor_auth_data_storage_roundtrip() {
        let decoded_auth_data = BASE64_STANDARD
            .decode(B64_AUTH_DATA)
            .expect("failed to decode b64 auth data");

        let decoded_provisioned_data = BASE64_STANDARD
            .decode(B64_PROVISIONED_DATA)
            .expect("failed to decode b64 provisioned data");

        let mdoc = Mdoc::new_from_cbor_encoded_issuer_signed_dehydrated(
            decoded_auth_data,
            decoded_provisioned_data,
            KeyAlias("default".into()),
        )
        .expect("failed to create mdoc");

        let details_before = mdoc.details();
        assert!(
            !details_before.is_empty(),
            "mdoc should have namespaces before storage"
        );

        // Verify element values are present before storage.
        for (namespace, elements) in &details_before {
            for element in elements {
                assert!(
                    element.value.is_some(),
                    "element '{}' in namespace '{}' should have a value before storage",
                    element.identifier,
                    namespace.0
                );
                assert_ne!(
                    element.value.as_deref(),
                    Some("null"),
                    "element '{}' in namespace '{}' should not be null before storage",
                    element.identifier,
                    namespace.0
                );
            }
        }

        // Convert to Credential (storage format).
        let credential: Credential = mdoc
            .clone()
            .try_into()
            .expect("failed to convert mdoc to credential");

        assert_eq!(credential.format, CredentialFormat::MsoMdoc);
        assert_eq!(credential.r#type, CredentialType(mdoc.doctype()));

        // Step 1: Test that the payload alone roundtrips correctly.
        let payload_before = credential.payload.clone();
        let mdoc_from_payload: std::sync::Arc<Mdoc> =
            Mdoc::from_cbor_encoded_document(payload_before.clone(), KeyAlias("default".into()))
                .expect("failed to create mdoc from payload");

        let details_from_payload = mdoc_from_payload.details();
        for (namespace, elements) in &details_from_payload {
            for element in elements {
                assert_ne!(
                    element.value.as_deref(),
                    Some("null"),
                    "element '{}' in namespace '{}' should not be null after payload-only roundtrip",
                    element.identifier,
                    namespace.0
                );
            }
        }

        // Step 2: Simulate storage roundtrip using ciborium (same as VdcCollection).
        let mut serialized = Vec::new();
        ciborium::into_writer(&credential, &mut serialized)
            .expect("failed to serialize credential");

        let deserialized: Credential = ciborium::from_reader(std::io::Cursor::new(&serialized))
            .expect("failed to deserialize credential");

        // Check if the payload bytes are preserved.
        assert_eq!(
            payload_before, deserialized.payload,
            "payload bytes should be identical after ciborium roundtrip"
        );

        // Convert back to Mdoc.
        let restored_mdoc: std::sync::Arc<Mdoc> = deserialized
            .try_into()
            .expect("failed to convert credential back to mdoc");

        let details_after = restored_mdoc.details();

        // Verify namespaces are preserved.
        assert_eq!(
            details_before.len(),
            details_after.len(),
            "namespace count should be preserved after storage roundtrip"
        );

        // Verify element values are still present after storage.
        for (namespace, elements) in &details_after {
            for element in elements {
                assert!(
                    element.value.is_some(),
                    "element '{}' in namespace '{}' should have a value after storage roundtrip",
                    element.identifier,
                    namespace.0
                );
                assert_ne!(
                    element.value.as_deref(),
                    Some("null"),
                    "element '{}' in namespace '{}' should not be null after storage roundtrip",
                    element.identifier,
                    namespace.0
                );
            }
        }
    }

    async fn mdoc_with_signer_validity(not_before: SystemTime, not_after: SystemTime) -> Mdoc {
        let key_manager = Arc::new(RustTestKeyManager::default());
        let key_alias = KeyAlias(uuid::Uuid::new_v4().to_string());
        key_manager
            .generate_p256_signing_key(key_alias.clone())
            .await
            .expect("key generation failed");
        let validity = Validity {
            not_before: Time::try_from(not_before).unwrap(),
            not_after: Time::try_from(not_after).unwrap(),
        };
        generate_test_mdl_with_signer_validity(key_manager, key_alias, validity)
            .expect("test mDL generation failed")
    }

    #[tokio::test]
    async fn mdoc_with_expired_signer_certificate_is_expired() {
        let now = SystemTime::now();
        let mdoc = mdoc_with_signer_validity(now - DAY * 2, now - DAY).await;

        assert_eq!(mdoc.validity_status(), MdocValidityStatus::Expired);
    }

    #[tokio::test]
    async fn mdoc_with_not_yet_valid_signer_certificate_is_not_yet_valid() {
        let now = SystemTime::now();
        let mdoc = mdoc_with_signer_validity(now + DAY, now + DAY * 2).await;

        assert_eq!(mdoc.validity_status(), MdocValidityStatus::NotYetValid);
    }

    #[tokio::test]
    async fn mdoc_without_x5chain_is_invalid() {
        let now = SystemTime::now();
        let mut mdoc = mdoc_with_signer_validity(now - DAY, now + DAY).await;
        mdoc.inner
            .issuer_auth
            .unprotected
            .rest
            .retain(|(label, _)| label != &coset::Label::Int(X5CHAIN_COSE_HEADER_LABEL));

        assert_eq!(mdoc.validity_status(), MdocValidityStatus::Invalid);
    }
}

#[cfg(test)]
mod issuer_auth_curve_tests {
    use std::sync::Arc;

    use isomdl::definitions::x509::x5chain::X5CHAIN_COSE_HEADER_LABEL;
    use ssi::claims::cose::coset::{cbor::Value, Label};
    use x509_cert::{
        der::{asn1::ObjectIdentifier, Any, Decode, Encode},
        spki::AlgorithmIdentifierOwned,
        Certificate,
    };

    use super::Mdoc;
    use crate::{
        crypto::{KeyAlias, RustTestKeyManager},
        oid4vp::iso_18013_7::prepare_response::SigningCurve,
    };

    const EC_PUBLIC_KEY: &str = "1.2.840.10045.2.1";

    /// A test mDL: IssuerAuth by a P-256 key, its certificate as a single
    /// bstr in the unprotected `x5chain` header.
    async fn test_mdl() -> Mdoc {
        let key_manager = Arc::new(RustTestKeyManager::default());
        let alias = KeyAlias("issuer_auth_curve".to_string());
        key_manager
            .generate_p256_signing_key(alias.clone())
            .await
            .unwrap();
        crate::mdl::util::generate_test_mdl(key_manager, alias).unwrap()
    }

    fn take_x5chain(mdoc: &mut Mdoc) -> Value {
        let rest = &mut mdoc.inner.issuer_auth.inner.unprotected.rest;
        let index = rest
            .iter()
            .position(|(label, _)| *label == Label::Int(X5CHAIN_COSE_HEADER_LABEL))
            .expect("the test mDL has an unprotected x5chain");
        rest.remove(index).1
    }

    fn set_x5chain(mdoc: &mut Mdoc, x5chain: Value) {
        mdoc.inner
            .issuer_auth
            .inner
            .unprotected
            .rest
            .push((Label::Int(X5CHAIN_COSE_HEADER_LABEL), x5chain));
    }

    /// The leaf certificate with its key algorithm replaced. Only the
    /// subject public key info is read, so the signature need not match.
    fn with_key_algorithm(leaf: &Value, oid: &str, curve: Option<&str>) -> Value {
        let Value::Bytes(der) = leaf else {
            panic!("expected a single certificate")
        };
        let mut certificate = Certificate::from_der(der).unwrap();
        certificate
            .tbs_certificate
            .subject_public_key_info
            .algorithm = AlgorithmIdentifierOwned {
            oid: ObjectIdentifier::new_unwrap(oid),
            parameters: curve
                .map(|curve| Any::encode_from(&ObjectIdentifier::new_unwrap(curve)).unwrap()),
        };
        Value::Bytes(certificate.to_der().unwrap())
    }

    #[tokio::test]
    async fn curve_is_read_from_the_leaf_certificate() {
        let mut mdoc = test_mdl().await;
        assert_eq!(mdoc.issuer_auth_curve(), Some(SigningCurve::P256));

        let leaf = take_x5chain(&mut mdoc);
        let cases = [
            (
                EC_PUBLIC_KEY,
                Some("1.3.132.0.34"),
                Some(SigningCurve::P384),
            ),
            (
                EC_PUBLIC_KEY,
                Some("1.3.132.0.35"),
                Some(SigningCurve::P521),
            ),
            ("1.3.101.112", None, Some(SigningCurve::Ed25519)),
            ("1.3.101.113", None, Some(SigningCurve::Ed448)),
            // secp256k1 has no fully specified COSE id here.
            (EC_PUBLIC_KEY, Some("1.3.132.0.10"), None),
            // An EC key without a named curve.
            (EC_PUBLIC_KEY, None, None),
        ];
        for (oid, curve, expected) in cases {
            set_x5chain(&mut mdoc, with_key_algorithm(&leaf, oid, curve));
            assert_eq!(mdoc.issuer_auth_curve(), expected, "{oid} {curve:?}");
            take_x5chain(&mut mdoc);
        }
    }

    #[tokio::test]
    async fn x5chain_shapes_and_headers() {
        let mut mdoc = test_mdl().await;
        let leaf = take_x5chain(&mut mdoc);

        // An array, leaf first; what follows it is not read.
        set_x5chain(
            &mut mdoc,
            Value::Array(vec![leaf.clone(), Value::Bytes(vec![0x30, 0x00])]),
        );
        assert_eq!(mdoc.issuer_auth_curve(), Some(SigningCurve::P256));
        take_x5chain(&mut mdoc);

        // In the protected header.
        mdoc.inner
            .issuer_auth
            .inner
            .protected
            .header
            .rest
            .push((Label::Int(X5CHAIN_COSE_HEADER_LABEL), leaf));
        assert_eq!(mdoc.issuer_auth_curve(), Some(SigningCurve::P256));
        mdoc.inner.issuer_auth.inner.protected.header.rest.clear();

        // No x5chain, or one that does not parse: no curve.
        assert_eq!(mdoc.issuer_auth_curve(), None);
        for x5chain in [
            Value::Bytes(vec![0x30, 0x00]),
            Value::Array(vec![]),
            Value::Array(vec![Value::Text("leaf".into())]),
            Value::Text("leaf".into()),
        ] {
            set_x5chain(&mut mdoc, x5chain);
            assert_eq!(mdoc.issuer_auth_curve(), None);
            take_x5chain(&mut mdoc);
        }
    }
}
