use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};

use anyhow::{anyhow, Context, Result};
use isomdl::{
    definitions::{
        device_request::{self, ItemsRequest},
        helpers::{non_empty_map, NonEmptyMap, NonEmptyVec},
        x509::{
            self,
            trust_anchor::{PemTrustAnchor, TrustAnchorRegistry},
            validation::ValidationOptions,
        },
    },
    presentation::{
        authentication::ResponseValidationOutcome,
        reader,
        reader_utils::{self, ReaderValidationConfig},
    },
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    profile::{self, MdocCertificateProfiles},
    revocation::CrlFetcher,
};

#[derive(uniffi::Record)]
pub struct ReaderApduHandoverDriverInit {
    pub driver: Arc<ReaderApduHandoverDriver>,
    pub initial_apdu: Vec<u8>,
}

/// Create a new APDU handover driver for a reader.
///
/// Returns: the driver along with the initial APDU to send to the holder.
#[uniffi::export]
pub fn new_reader_apdu_handover_driver() -> ReaderApduHandoverDriverInit {
    let (driver, apdu) =
        isomdl::definitions::device_engagement::nfc::ReaderApduHandoverDriver::new();
    ReaderApduHandoverDriverInit {
        driver: Arc::new(ReaderApduHandoverDriver(Mutex::new(driver))),
        initial_apdu: apdu,
    }
}

#[derive(uniffi::Enum)]
pub enum ReaderApduProgress {
    InProgress(Vec<u8>),
    Done(Arc<ReaderHandover>),
}

#[derive(thiserror::Error, uniffi::Error, Debug, Clone)]
pub enum ReaderApduHandoverError {
    #[error("Generic error: {0}")]
    General(String),
}

impl From<anyhow::Error> for ReaderApduHandoverError {
    fn from(value: anyhow::Error) -> Self {
        Self::General(format!("{value:#?}"))
    }
}

#[derive(uniffi::Object, Debug)]
pub struct ReaderApduHandoverDriver(
    Mutex<isomdl::definitions::device_engagement::nfc::ReaderApduHandoverDriver>,
);

#[uniffi::export]
impl ReaderApduHandoverDriver {
    pub fn process_rapdu(
        &self,
        command: &[u8],
    ) -> Result<ReaderApduProgress, ReaderApduHandoverError> {
        if let Ok(mut handover) = self.0.lock() {
            Ok(
                match handover
                    .process_rapdu(command)
                    .context("response APDU processing failed")?
                {
                    isomdl::definitions::device_engagement::nfc::ReaderApduProgress::InProgress(
                        items,
                    ) => ReaderApduProgress::InProgress(items),
                    isomdl::definitions::device_engagement::nfc::ReaderApduProgress::Done(
                        carrier_info,
                    ) => ReaderApduProgress::Done(Arc::new(ReaderHandover(reader::Handover::NFC(
                        carrier_info,
                    )))),
                },
            )
        } else {
            Err(anyhow!(
                "failed to get reference to ReaderApduHandoverDriver in process_rapdu!"
            ))?
        }
    }

    /// Recommended delay before transmitting the command returned by the last
    /// [Self::process_rapdu] call, per TNEP's minimum waiting time. 0 when no
    /// wait is needed.
    pub fn recommended_delay_ms(&self) -> u32 {
        self.0.lock().map(|d| d.recommended_delay_ms()).unwrap_or(0)
    }
}

#[derive(thiserror::Error, uniffi::Error, Debug)]
pub enum MDLReaderSessionError {
    #[error("{value}")]
    Generic { value: String },
}

/// The `isomdl` reader session, and the certificates trusted to sign CRLs for it: the trust
/// anchors the session was established with. `isomdl` keeps its copy of them private, and the
/// CRL fetcher needs them to tell an authentic CRL from one it must not cache.
#[derive(uniffi::Object)]
pub struct MDLSessionManager(reader::SessionManager, Arc<[x509_cert::Certificate]>);

/// Connection details for connecting to an mdoc that is using BLE Central Client mode.
#[derive(uniffi::Record, Clone, Copy)]
pub struct CentralClientDetails {
    /// The UUID of the service that the mdoc is listening for.
    pub service_uuid: Uuid,
}

/// Connection details for connecting to an mdoc that is using BLE Peripheral Server mode.
#[derive(uniffi::Record)]
pub struct PeripheralServerDetails {
    /// The UUID of the service that the mdoc is advertising.
    pub service_uuid: Uuid,
    /// The Bluetooth device address of the peripheral server. If available, this can be used
    /// to more quickly identify the correct device to connect to.
    pub ble_device_address: Option<Vec<u8>>,
}

#[derive(uniffi::Enum)]
pub enum BleMode {
    CentralClient(CentralClientDetails),
    PeripheralServer(PeripheralServerDetails),
}

#[uniffi::export]
impl MDLSessionManager {
    pub fn ble_central_client_details(&self) -> Vec<CentralClientDetails> {
        self.0
            .ble_central_client_options()
            .map(|cc| CentralClientDetails {
                service_uuid: cc.uuid,
            })
            .collect()
    }

    pub fn ble_peripheral_server_details(&self) -> Vec<PeripheralServerDetails> {
        self.0
            .ble_peripheral_server_options()
            .map(|ps| PeripheralServerDetails {
                service_uuid: ps.uuid,
                ble_device_address: ps.ble_device_address.clone().map(Vec::from),
            })
            .collect()
    }

    pub fn preferred_ble_mode(&self) -> Option<BleMode> {
        match self.0.preferred_ble_mode() {
            None => None,
            Some(isomdl::definitions::device_engagement::BleMode::CentralClient(d)) => {
                Some(BleMode::CentralClient(CentralClientDetails {
                    service_uuid: d.uuid,
                }))
            }
            Some(isomdl::definitions::device_engagement::BleMode::PeripheralServer(d)) => {
                Some(BleMode::PeripheralServer(PeripheralServerDetails {
                    service_uuid: d.uuid,
                    ble_device_address: d.ble_device_address.map(Vec::from),
                }))
            }
        }
    }
}

impl std::fmt::Debug for MDLSessionManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Debug for SessionManager not implemented")
    }
}

#[derive(uniffi::Record)]
pub struct MDLReaderSessionData {
    pub state: Arc<MDLSessionManager>,
    pub request: Vec<u8>,
    pub ble_ident: Vec<u8>,
}

#[derive(uniffi::Object)]
pub struct ReaderHandover(reader::Handover);

#[uniffi::export]
impl ReaderHandover {
    #[uniffi::constructor]
    pub fn new_qr(qr: String) -> Self {
        Self(reader::Handover::QR(qr))
    }
}

/// One document type's worth of requested elements, as `isomdl`'s non-empty namespace map.
fn build_namespaces(
    namespaces: HashMap<String, HashMap<String, bool>>,
) -> Result<device_request::Namespaces, MDLReaderSessionError> {
    let namespaces: Result<BTreeMap<_, NonEmptyMap<_, _>>, non_empty_map::Error> = namespaces
        .into_iter()
        .map(|(namespace, elements)| {
            let elements: BTreeMap<_, _> = elements.into_iter().collect();
            elements.try_into().map(|elements| (namespace, elements))
        })
        .collect();
    let namespaces = namespaces.map_err(|e| MDLReaderSessionError::Generic {
        value: format!("Unable to build data elements: {e:?}"),
    })?;
    namespaces
        .try_into()
        .map_err(|e| MDLReaderSessionError::Generic {
            value: format!("Unable to build namespaces: {e:?}"),
        })
}

/// Establish a reader session and build the request.
///
/// Arguments:
/// handover: the engagement handover, from a scanned QR code or an NFC exchange.
/// requested_items: the data elements to request, keyed by document type, then namespace, then
///                  element identifier, with the value indicating intent to retain. One
///                  `DocRequest` is built per document type, so a reader can ask for several
///                  credentials in one exchange. At least one document type is required: a
///                  request carrying none is answered with nothing rather than an error.
/// trust_anchor_registry: PEM-encoded IACA certificates to validate the issuer against.
#[uniffi::export]
pub fn establish_session(
    handover: Arc<ReaderHandover>,
    requested_items: HashMap<String, HashMap<String, HashMap<String, bool>>>,
    trust_anchor_registry: Option<Vec<String>>,
) -> Result<MDLReaderSessionData, MDLReaderSessionError> {
    let registry =
        build_registry(trust_anchor_registry).map_err(|e| MDLReaderSessionError::Generic {
            value: format!("unable to construct TrustAnchorRegistry: {e:?}"),
        })?;

    // Ordered by doctype so the request bytes do not depend on `HashMap` iteration order.
    // `isomdl` correlates the response by doctype membership rather than by position, so the
    // order is ours to pick.
    let items_requests = requested_items
        .into_iter()
        .collect::<BTreeMap<_, _>>()
        .into_iter()
        .map(|(doc_type, namespaces)| {
            Ok(ItemsRequest::new(doc_type, build_namespaces(namespaces)?))
        })
        .collect::<Result<Vec<_>, MDLReaderSessionError>>()?;
    let items_requests =
        NonEmptyVec::try_from(items_requests).map_err(|_| MDLReaderSessionError::Generic {
            value: "at least one document type must be requested".to_string(),
        })?;

    let crl_signers = crl_signers(&registry);
    let (manager, request, ble_ident) =
        reader::SessionManager::establish_session(handover.0.clone(), items_requests, registry)
            .map_err(|e| MDLReaderSessionError::Generic {
                value: format!("unable to establish session: {e:?}"),
            })?;

    Ok(MDLReaderSessionData {
        state: Arc::new(MDLSessionManager(manager, crl_signers)),
        request,
        ble_ident: ble_ident.to_vec(),
    })
}

fn build_registry(
    trust_anchor_registry: Option<Vec<String>>,
) -> Result<TrustAnchorRegistry, anyhow::Error> {
    let registry = TrustAnchorRegistry::from_pem_certificates(
        trust_anchor_registry
            .into_iter()
            .flat_map(|v| v.into_iter())
            .map(|certificate_pem| PemTrustAnchor {
                certificate_pem,
                purpose: x509::trust_anchor::TrustPurpose::Iaca,
            })
            .collect(),
    )?;

    Ok(registry)
}

/// The certificates a CRL must be signed by to be cached: every trust anchor in `registry`.
fn crl_signers(registry: &TrustAnchorRegistry) -> Arc<[x509_cert::Certificate]> {
    registry
        .anchors
        .iter()
        .map(|anchor| anchor.certificate.clone())
        .collect()
}

#[derive(thiserror::Error, uniffi::Error, Debug, PartialEq)]
pub enum MDLReaderResponseError {
    #[error("Invalid decryption")]
    InvalidDecryption,
    #[error("Invalid parsing")]
    InvalidParsing,
    #[error("Invalid issuer authentication")]
    InvalidIssuerAuthentication,
    #[error("Invalid device authentication")]
    InvalidDeviceAuthentication,
    #[error("{value}")]
    Generic { value: String },
}

// Currently, a lot of information is lost in `isomdl`. For example, bytes are
// converted to strings, but we could also imagine detecting images and having
// a specific enum variant for them.
#[derive(uniffi::Enum, Debug)]
pub enum MDocItem {
    Text(String),
    Bool(bool),
    Integer(i64),
    ItemMap(HashMap<String, MDocItem>),
    Array(Vec<MDocItem>),
}

impl From<serde_json::Value> for MDocItem {
    fn from(value: serde_json::Value) -> Self {
        match value {
            serde_json::Value::Null => unreachable!("No null allowed in namespaces"),
            serde_json::Value::Bool(b) => Self::Bool(b),
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    Self::Integer(i)
                } else {
                    unreachable!("Only integers allowed in namespaces")
                }
            }
            serde_json::Value::String(s) => Self::Text(s),
            serde_json::Value::Array(a) => {
                Self::Array(a.iter().map(|o| Into::<Self>::into(o.clone())).collect())
            }
            serde_json::Value::Object(m) => Self::ItemMap(
                m.iter()
                    .map(|(k, v)| (k.clone(), Into::<Self>::into(v.clone())))
                    .collect(),
            ),
        }
    }
}

impl From<&MDocItem> for serde_json::Value {
    fn from(val: &MDocItem) -> Self {
        match val {
            MDocItem::Text(s) => Self::String(s.to_owned()),
            MDocItem::Bool(b) => Self::Bool(*b),
            MDocItem::Integer(i) => Self::Number(i.to_owned().into()),
            MDocItem::ItemMap(m) => {
                Self::Object(m.iter().map(|(k, v)| (k.clone(), v.into())).collect())
            }
            MDocItem::Array(a) => Self::Array(a.iter().map(|o| o.into()).collect()),
        }
    }
}

/// One document from a response that passed every check, with the elements it disclosed.
///
/// Kept as its own document rather than merged into the response: a response may legally carry
/// several credentials, two of which may share a doc type or a namespace, and flattening them
/// would let one silently overwrite another's elements.
#[derive(uniffi::Record, Debug)]
pub struct VerifiedDocument {
    /// Taken from the signature-verified MSO, not from the holder's label.
    pub doc_type: String,
    /// The disclosed elements, keyed by namespace then element identifier.
    pub namespaces: HashMap<String, HashMap<String, MDocItem>>,
}

#[derive(uniffi::Record, Debug)]
pub struct MDLReaderResponseData {
    state: Arc<MDLSessionManager>,
    /// The documents that passed every check, each with the elements it disclosed.
    pub documents: Vec<VerifiedDocument>,
    /// Doc types claimed by documents that were evaluated and did not pass.
    ///
    /// Unauthenticated labels, carried only so the UI can name what it could not verify; the
    /// reasons are in [`errors`](Self::errors). Never decide anything on these.
    pub failed_doc_types: Vec<String>,
    pub warnings: Vec<String>,
    /// Errors that occurred during response processing.
    pub errors: Option<String>,
}

#[derive(thiserror::Error, uniffi::Error, Debug)]
pub enum MDLReaderResponseSerializeError {
    #[error("{value}")]
    Generic { value: String },
}

/// The verified documents as JSON: an array of `{"docType", "namespaces"}` objects.
///
/// An array rather than an object keyed by doc type, because two documents in one response may
/// share a doc type and keying on it would drop one of them.
fn verified_documents_to_json(
    documents: &[VerifiedDocument],
) -> Result<serde_json::Value, MDLReaderResponseSerializeError> {
    serde_json::to_value(
        documents
            .iter()
            .map(|document| {
                serde_json::json!({
                    "docType": document.doc_type,
                    "namespaces": document
                        .namespaces
                        .iter()
                        .map(|(namespace, elements)| {
                            (
                                namespace.clone(),
                                elements
                                    .iter()
                                    .map(|(identifier, value)| (identifier.clone(), value.into()))
                                    .collect::<HashMap<String, serde_json::Value>>(),
                            )
                        })
                        .collect::<HashMap<_, _>>(),
                })
            })
            .collect::<Vec<_>>(),
    )
    .map_err(|e| MDLReaderResponseSerializeError::Generic {
        value: e.to_string(),
    })
}

impl MDLReaderResponseData {
    pub fn verified_response_as_json(
        &self,
    ) -> Result<serde_json::Value, MDLReaderResponseSerializeError> {
        verified_documents_to_json(&self.documents)
    }
}

#[uniffi::export]
pub fn verified_response_as_json_string(
    response: MDLReaderResponseData,
) -> Result<String, MDLReaderResponseSerializeError> {
    serde_json::to_string(&response.verified_response_as_json()?).map_err(|e| {
        MDLReaderResponseSerializeError::Generic {
            value: e.to_string(),
        }
    })
}

/// The verified documents, the failed doctypes to display, and any errors, from a validation
/// outcome.
///
/// Only documents that passed every check contribute elements: showing a holder's claimed values as
/// if they were verified would be worse than showing nothing. Verified doctypes come from the
/// signature-verified MSO and stay attached to the document they were signed with; the claimed
/// labels of documents that failed are returned separately, so the UI can name what it could not
/// verify without those labels ever being mistaken for authenticated ones.
/// Everything that went wrong with a response, flattened into one diagnostic payload.
///
/// The per-document reasons matter as much as the response-level ones: a document that fails on
/// its own contributes only a bare
/// [`DocumentsFailed`](isomdl::presentation::authentication::ResponseError::DocumentsFailed) to
/// the response-level list, so reporting only that leaves "issuer authentication invalid" with no
/// explanation. Misconfigured certificate profiles land here, as `no_profile_configured`.
#[derive(Serialize, Default)]
struct ResponseErrors {
    /// Reasons the response as a whole is not wholly good.
    response: Vec<String>,
    /// Per-document failures, keyed by the doctype the holder claimed. Unauthenticated, since a
    /// document that failed has no verified doctype to key on.
    documents: BTreeMap<String, Vec<String>>,
    /// Doctypes that arrived without being asked for. Dropped without validation, so they are
    /// reported rather than silently discarded.
    unrequested: Vec<String>,
}

impl ResponseErrors {
    /// `None` when there is nothing at all to report, so the field stays absent rather than
    /// carrying an empty structure that reads as a problem.
    fn into_json(self) -> Result<Option<String>, serde_json::Error> {
        if self.response.is_empty() && self.documents.is_empty() && self.unrequested.is_empty() {
            return Ok(None);
        }
        serde_json::to_string(&self).map(Some)
    }
}

impl From<&ResponseValidationOutcome> for ResponseErrors {
    fn from(outcome: &ResponseValidationOutcome) -> Self {
        let mut documents: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for failed in &outcome.failed {
            documents
                .entry(failed.claimed_doc_type.clone())
                .or_default()
                .extend(failed.errors.iter().map(ToString::to_string));
        }
        Self {
            response: outcome.errors.iter().map(ToString::to_string).collect(),
            documents,
            unrequested: outcome
                .rejected
                .iter()
                .map(|rejected| rejected.claimed_doc_type.clone())
                .collect(),
        }
    }
}

/// The three fields both response records carry, derived once from a validation outcome.
struct DerivedResponse {
    documents: Vec<VerifiedDocument>,
    failed_doc_types: Vec<String>,
    warnings: Vec<String>,
    errors: Option<String>,
}

fn derive_response(
    outcome: &ResponseValidationOutcome,
) -> Result<DerivedResponse, MDLReaderResponseError> {
    let errors =
        ResponseErrors::from(outcome)
            .into_json()
            .map_err(|e| MDLReaderResponseError::Generic {
                value: format!("Could not serialize errors: {e:?}"),
            })?;

    let warnings = outcome
        .warnings
        .iter()
        .map(ToString::to_string)
        .chain(outcome.documents.iter().flat_map(|document| {
            document
                .warnings
                .iter()
                .map(move |warning| format!("{}: {warning}", document.doc_type))
        }))
        .collect();

    let documents = outcome
        .documents
        .iter()
        .map(|document| VerifiedDocument {
            doc_type: document.doc_type.clone(),
            namespaces: document
                .namespaces
                .iter()
                .map(|(namespace, elements)| {
                    (
                        namespace.clone(),
                        elements
                            .iter()
                            .map(|(identifier, value)| (identifier.clone(), value.clone().into()))
                            .collect(),
                    )
                })
                .collect(),
        })
        .collect();

    let failed_doc_types = outcome
        .failed
        .iter()
        .map(|failed| failed.claimed_doc_type.clone())
        .collect();

    Ok(DerivedResponse {
        documents,
        failed_doc_types,
        errors,
        warnings,
    })
}

/// Arguments:
/// state: the session established by [`establish_session`]
/// response: the cbor encoded `DeviceResponse` received from the holder
/// certificate_profiles: certificate rules per doctype. `None` validates every doctype under the
///                       ISO/IEC 18013-5 mDL profile, which is what every credential this SDK
///                       generates is signed under, including the 23220-4 Photo ID. Supplying a
///                       map also means a doctype absent from it is refused rather than validated
///                       under a guess.
#[uniffi::export(default(certificate_profiles = None))]
pub fn handle_response(
    state: Arc<MDLSessionManager>,
    response: Vec<u8>,
    certificate_profiles: Option<HashMap<String, MdocCertificateProfiles>>,
) -> Result<MDLReaderResponseData, MDLReaderResponseError> {
    let crl_signers = state.1.clone();
    let mut state = state.0.clone();
    let profiles =
        profile::resolve(certificate_profiles).map_err(|e| MDLReaderResponseError::Generic {
            value: format!("unable to build certificate profiles: {e}"),
        })?;
    // Blocking, to avoid turning every caller async. The revocation check may fetch a CRL, so
    // this can take as long as the fetch timeout for each CRL URL: call it off the UI thread.
    let crl_fetcher = CrlFetcher::new(crl_signers.clone());
    let validated_response =
        super::block_on(state.handle_response(&response, &profiles, &crl_fetcher));
    let derived = derive_response(&validated_response)?;
    Ok(MDLReaderResponseData {
        state: Arc::new(MDLSessionManager(state, crl_signers)),
        documents: derived.documents,
        failed_doc_types: derived.failed_doc_types,
        errors: derived.errors,
        warnings: derived.warnings,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ProvidedSessionTranscript(ciborium::Value);

impl isomdl::definitions::session::SessionTranscript for ProvidedSessionTranscript {}

impl ProvidedSessionTranscript {
    /// Decodes a CBOR-encoded `SessionTranscript`, also accepting `SessionTranscriptBytes`
    /// (`#6.24(bstr .cbor SessionTranscript)`), which some platforms hand the reader instead
    /// (e.g. Apple's ProximityReader `sessionTranscript`).
    ///
    /// isomdl embeds the transcript in `DeviceAuthentication` as-is and wraps it in Tag24 itself
    /// for the EMacKey salt, so it must be the bare array: a tagged transcript would never pass
    /// device authentication.
    fn from_cbor(bytes: &[u8]) -> Result<Self, MDLReaderResponseError> {
        let decode = |bytes: &[u8]| {
            isomdl::cbor::from_slice::<ciborium::Value>(bytes).map_err(|e| {
                MDLReaderResponseError::Generic {
                    value: format!("unable to decode session transcript: {e:?}"),
                }
            })
        };
        match decode(bytes)? {
            ciborium::Value::Tag(24, inner) => match *inner {
                ciborium::Value::Bytes(inner) => Ok(Self(decode(&inner)?)),
                other => Err(MDLReaderResponseError::Generic {
                    value: format!(
                        "unable to decode session transcript: tag 24 must wrap a byte string, got {other:?}"
                    ),
                }),
            },
            transcript => Ok(Self(transcript)),
        }
    }
}

/// The result of verifying a `DeviceResponse` against an externally-supplied session transcript.
///
/// Mirrors [`MDLReaderResponseData`] but carries no reader [`MDLSessionManager`], since the
/// transcript is provided directly rather than established during BLE/NFC engagement.
#[derive(uniffi::Record, Debug)]
pub struct MDLDeviceResponseVerification {
    /// The documents that passed every check, each with the elements it disclosed.
    pub documents: Vec<VerifiedDocument>,
    /// Doc types claimed by documents that were evaluated and did not pass. Unauthenticated
    /// labels; see [`MDLReaderResponseData::failed_doc_types`].
    pub failed_doc_types: Vec<String>,
    /// Recovation Warnings.
    pub warnings: Vec<String>,
    /// Errors that occurred during response processing.
    pub errors: Option<String>,
}

impl MDLDeviceResponseVerification {
    pub fn verified_response_as_json(
        &self,
    ) -> Result<serde_json::Value, MDLReaderResponseSerializeError> {
        verified_documents_to_json(&self.documents)
    }
}

#[uniffi::export]
pub fn device_response_verification_as_json_string(
    response: MDLDeviceResponseVerification,
) -> Result<String, MDLReaderResponseSerializeError> {
    serde_json::to_string(&response.verified_response_as_json()?).map_err(|e| {
        MDLReaderResponseSerializeError::Generic {
            value: e.to_string(),
        }
    })
}

/// Verifies an mDL device response by using the session transcript and ephemeral
/// reader key, and an optional trust anchor registry.
///
/// Arguments:
/// device_response: cbor encoded `isomdl::definitions::DeviceResponse`
/// session_transcript: cbor encoded `isomdl::definitions::session::SessionTranscript`
/// ephemeral_reader_key: 32-byte private key
/// trust_anchor_registry: optional list of PEM encoded certificates
/// certificate_profiles: certificate rules per doctype, as for [`handle_response`]
///
/// Returns:
/// An object with the verified response, document types, and an optional error string.
#[uniffi::export(default(certificate_profiles = None))]
pub fn verify_device_response(
    device_response: Vec<u8>,
    session_transcript: Vec<u8>,
    ephemeral_reader_key: Vec<u8>,
    trust_anchor_registry: Option<Vec<String>>,
    certificate_profiles: Option<HashMap<String, MdocCertificateProfiles>>,
) -> Result<MDLDeviceResponseVerification, MDLReaderResponseError> {
    let device_response: isomdl::definitions::DeviceResponse =
        isomdl::cbor::from_slice(&device_response).map_err(|e| {
            MDLReaderResponseError::Generic {
                value: format!("unable to decode device response: {e:?}"),
            }
        })?;

    let session_transcript = ProvidedSessionTranscript::from_cbor(&session_transcript)?;

    let registry =
        build_registry(trust_anchor_registry).map_err(|e| MDLReaderResponseError::Generic {
            value: format!("unable to construct TrustAnchorRegistry: {e:?}"),
        })?;

    // `requested_doc_types` is `None` because the caller supplies a transcript rather than having
    // built a request through a `SessionManager`, so there is no recorded request to filter
    // against. `isomdl` treats that as "validate everything that arrived" and records a
    // `RequestedDocTypesUnknown` warning, which matches what this entry point did before.
    let profiles =
        profile::resolve(certificate_profiles).map_err(|e| MDLReaderResponseError::Generic {
            value: format!("unable to build certificate profiles: {e}"),
        })?;
    let options = ValidationOptions::default();
    let config = ReaderValidationConfig {
        trust_anchors: &registry,
        requested_doc_types: None,
        options: &options,
        profiles: &profiles,
    };

    let ephemeral_reader_key: [u8; 32] = if ephemeral_reader_key.is_empty() {
        [0u8; 32]
    } else {
        ephemeral_reader_key
            .try_into()
            .map_err(|e: Vec<u8>| MDLReaderResponseError::Generic {
                value: format!(
                    "unable to parse ephemeral_reader_key: expected 32 bytes, got {}",
                    e.len()
                ),
            })?
    };

    let validated_response = super::block_on(reader_utils::validate_response(
        &device_response,
        &session_transcript,
        &config,
        &CrlFetcher::new(crl_signers(&registry)),
        &ephemeral_reader_key,
    ));

    let derived = derive_response(&validated_response)?;
    Ok(MDLDeviceResponseVerification {
        documents: derived.documents,
        failed_doc_types: derived.failed_doc_types,
        warnings: derived.warnings,
        errors: derived.errors,
    })
}

#[cfg(test)]
mod tests {
    use isomdl::{
        definitions::mso::DigestAlgorithm,
        presentation::authentication::{
            DocumentError, DocumentWarning, FailedDocument, RejectedDocument, ResponseError,
            ValidatedDocument, VerifiedMso,
        },
    };
    use time::OffsetDateTime;

    use super::*;

    /// A representative, deterministically-encoded session-transcript-shaped value:
    /// a 3-element array of `[ #6.24(bstr), {1: 2}, "QR" ]`.
    const BARE_TRANSCRIPT: [u8; 13] = [
        0x83, // array(3)
        0xd8, 0x18, 0x43, 0x01, 0x02, 0x03, // 24(h'010203')
        0xa1, 0x01, 0x02, // map: {1: 2}
        0x62, 0x51, 0x52, // text: "QR"
    ];

    fn outcome() -> ResponseValidationOutcome {
        ResponseValidationOutcome {
            documents: Vec::new(),
            failed: Vec::new(),
            rejected: Vec::new(),
            errors: Vec::new(),
            status: None,
            document_errors: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// A failed document with no `mso`, i.e. one that did not get past issuer authentication.
    fn failed(error: DocumentError) -> FailedDocument {
        FailedDocument {
            claimed_doc_type: "org.iso.18013.5.1.mDL".to_string(),
            errors: NonEmptyVec::new(error),
            mso: None,
            namespaces: BTreeMap::new(),
            warnings: Vec::new(),
        }
    }

    /// A document that passed every check, disclosing one element in one namespace.
    fn validated(
        doc_type: &str,
        namespace: &str,
        identifier: &str,
        value: &str,
    ) -> ValidatedDocument {
        let mut namespaces = BTreeMap::new();
        namespaces.insert(
            namespace.to_string(),
            [(identifier.to_string(), serde_json::json!(value))]
                .into_iter()
                .collect(),
        );
        ValidatedDocument {
            doc_type: doc_type.to_string(),
            namespaces,
            mso: VerifiedMso {
                doc_type: doc_type.to_string(),
                version: "1.0".to_string(),
                digest_algorithm: DigestAlgorithm::SHA256,
                signed: OffsetDateTime::UNIX_EPOCH,
                valid_from: OffsetDateTime::UNIX_EPOCH,
                valid_until: OffsetDateTime::UNIX_EPOCH,
                expected_update: None,
            },
            warnings: Vec::new(),
        }
    }

    /// The reason the response is reported per document rather than as one merged namespace map:
    /// two credentials in one response may share a namespace, and merging them let whichever came
    /// second silently overwrite the first's elements. Both must survive, each attached to the
    /// doctype its own MSO signed.
    #[test]
    fn two_documents_sharing_a_namespace_keep_their_own_elements() {
        let mut outcome = outcome();
        outcome.documents = vec![
            validated(
                "org.iso.18013.5.1.mDL",
                "org.iso.23220.1",
                "issuing_country",
                "US",
            ),
            validated(
                "org.iso.23220.photoid.1",
                "org.iso.23220.1",
                "issuing_country",
                "UT",
            ),
        ];

        let DerivedResponse {
            documents,
            failed_doc_types,
            errors,
            warnings,
        } = derive_response(&outcome).expect("derivation failed");

        assert!(warnings.is_empty());
        assert!(errors.is_none());
        assert!(failed_doc_types.is_empty());
        assert_eq!(documents.len(), 2, "neither document may be dropped");
        for (document, expected_doc_type, expected_country) in [
            (&documents[0], "org.iso.18013.5.1.mDL", "US"),
            (&documents[1], "org.iso.23220.photoid.1", "UT"),
        ] {
            assert_eq!(document.doc_type, expected_doc_type);
            let element = &document.namespaces["org.iso.23220.1"]["issuing_country"];
            assert!(
                matches!(element, MDocItem::Text(country) if country == expected_country),
                "{expected_doc_type} lost its own element: {element:?}"
            );
        }
    }

    /// With no separate authentication statuses, this payload is the only thing that can say a
    /// document failed -- so a failure must never produce an empty one. It cannot: `errors` here
    /// is derived from `FailedDocument::errors`, a `NonEmptyVec`, so every failed document
    /// contributes at least one reason. The top-level `errors` collection is *not* enough on its
    /// own: it holds only reasons nothing could be evaluated, and is empty for a document that
    /// failed its own checks.
    #[test]
    fn a_failed_document_contributes_no_elements_but_always_reports_a_reason() {
        let mut outcome = outcome();
        outcome.failed = vec![failed(DocumentError::IssuerAuthentication {
            detail: "bad signature".to_string(),
        })];
        // What `isomdl` actually reports alongside a self-failed document: a bare marker that
        // says nothing about why.
        outcome.errors = vec![ResponseError::DocumentsFailed];

        let DerivedResponse {
            documents,
            failed_doc_types,
            errors,
            warnings,
        } = derive_response(&outcome).expect("derivation failed");

        assert!(warnings.is_empty());
        assert!(
            documents.is_empty(),
            "a document that failed must contribute no elements"
        );
        assert_eq!(failed_doc_types, vec!["org.iso.18013.5.1.mDL".to_string()]);

        let errors = errors.expect("a failed document must always be reported");
        assert!(
            errors.contains("bad signature"),
            "the reason must reach the caller: {errors}"
        );
    }

    /// A rejected document was never validated, so its claimed doctype must not leak into the
    /// verified documents or the failed-doctype list -- it was not evaluated, so it did not fail.
    /// It must still be reported, or a response that arrived and was dropped looks identical to no
    /// response at all.
    #[test]
    fn rejected_documents_contribute_no_elements_but_are_still_reported() {
        let mut rejected_only = outcome();
        rejected_only.rejected = vec![RejectedDocument {
            claimed_doc_type: "org.iso.18013.5.1.mDL".to_string(),
        }];
        let DerivedResponse {
            documents,
            failed_doc_types,
            errors,
            warnings,
        } = derive_response(&rejected_only).expect("derivation failed");
        assert!(warnings.is_empty());
        assert!(documents.is_empty());
        assert!(failed_doc_types.is_empty());
        let errors = errors.expect("an unrequested doctype must not be dropped silently");
        assert!(errors.contains("org.iso.18013.5.1.mDL"), "{errors}");
    }

    /// Nothing wrong at all reports nothing, so an empty payload never reads as a problem.
    #[test]
    fn a_clean_response_reports_no_errors() {
        let derived = derive_response(&outcome()).expect("derivation failed");
        assert!(derived.errors.is_none());
    }

    /// A request must name at least one document type. Building the request from an empty map
    /// would put an empty `DocRequests` on the wire, which the holder answers with nothing --
    /// indistinguishable from a refusal to disclose.
    #[test]
    fn a_request_naming_no_document_type_is_an_error() {
        let handover = Arc::new(ReaderHandover::new_qr("mdoc:".to_string()));
        let Err(MDLReaderSessionError::Generic { value }) =
            establish_session(handover, HashMap::new(), None)
        else {
            panic!("a request naming no document type must be refused");
        };
        assert!(
            value.contains("at least one document type"),
            "refused for the wrong reason: {value}"
        );
    }

    /// Configuring certificate profiles that do not cover the doctype the holder sent is a new
    /// failure mode, and the only diagnosis a caller gets is this payload. The response-level
    /// error is a bare `DocumentsFailed`, so without the per-document reason the UI would show
    /// "issuer authentication invalid" and no explanation at all.
    #[test]
    fn a_missing_certificate_profile_is_reported_with_its_reason() {
        let mut outcome = outcome();
        outcome.failed = vec![failed(DocumentError::NoProfileConfigured {
            doc_type: "org.iso.18013.5.1.mDL".to_string(),
        })];
        outcome.errors = vec![ResponseError::DocumentsFailed];

        let DerivedResponse {
            failed_doc_types,
            errors,
            ..
        } = derive_response(&outcome).expect("derivation failed");
        assert_eq!(failed_doc_types, vec!["org.iso.18013.5.1.mDL".to_string()]);

        let errors = errors.expect("a failed document must be reported");
        assert!(
            errors.contains("org.iso.18013.5.1.mDL"),
            "the doctype whose profile is missing must be named: {errors}"
        );
        assert!(
            errors.contains("profile"),
            "the reason must survive into the payload, not just `DocumentsFailed`: {errors}"
        );
    }

    /// A CRL that could not be fetched must not fail the document, and must not vanish either:
    /// without the warning, "could not check" reads the same as "checked and clean".
    #[test]
    fn an_unchecked_revocation_is_reported_without_failing_the_document() {
        let mut document = validated(
            "org.iso.18013.5.1.mDL",
            "org.iso.18013.5.1",
            "given_name",
            "A",
        );
        document.warnings.push(DocumentWarning::Revocation {
            detail: "all CRL distribution point URLs failed".to_string(),
        });
        let mut outcome = outcome();
        outcome.documents.push(document);

        let DerivedResponse {
            documents,
            failed_doc_types,
            errors,
            warnings,
        } = derive_response(&outcome).expect("derivation failed");

        assert_eq!(documents.len(), 1);
        assert!(failed_doc_types.is_empty());
        assert!(errors.is_none());
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].starts_with("org.iso.18013.5.1.mDL: revocation status"));
    }

    /// Device authentication verifies a signature over a `DeviceAuthentication` structure that
    /// embeds the `SessionTranscript`. For verification to succeed against an externally-supplied
    /// transcript, [`ProvidedSessionTranscript`] must re-encode it byte-for-byte — so a transparent
    /// decode/encode round-trip of deterministic CBOR must be the identity.
    #[test]
    fn provided_session_transcript_roundtrips_cbor_verbatim() {
        let transcript: ProvidedSessionTranscript =
            isomdl::cbor::from_slice(&BARE_TRANSCRIPT).expect("decode session transcript");
        let reencoded = isomdl::cbor::to_vec(&transcript).expect("encode session transcript");

        assert_eq!(
            BARE_TRANSCRIPT.to_vec(),
            reencoded,
            "session transcript must round-trip byte-for-byte"
        );
    }

    /// A bare `SessionTranscript` is used byte-for-byte.
    #[test]
    fn provided_session_transcript_accepts_bare_transcript() {
        let transcript =
            ProvidedSessionTranscript::from_cbor(&BARE_TRANSCRIPT).expect("decode transcript");
        assert_eq!(
            isomdl::cbor::to_vec(&transcript).unwrap(),
            BARE_TRANSCRIPT.to_vec()
        );
    }

    /// `SessionTranscriptBytes` (`#6.24(bstr .cbor SessionTranscript)`) is unwrapped to exactly
    /// the bare transcript bytes, which is what device authentication must sign over.
    #[test]
    fn provided_session_transcript_unwraps_tag24() {
        let mut tagged = vec![0xd8, 0x18, 0x40 | BARE_TRANSCRIPT.len() as u8]; // 24(bstr(13))
        tagged.extend_from_slice(&BARE_TRANSCRIPT);

        let transcript =
            ProvidedSessionTranscript::from_cbor(&tagged).expect("decode tagged transcript");
        assert_eq!(
            isomdl::cbor::to_vec(&transcript).unwrap(),
            BARE_TRANSCRIPT.to_vec()
        );
    }

    /// Tag 24 must wrap a byte string.
    #[test]
    fn provided_session_transcript_rejects_tag24_without_bytes() {
        // 24([]) — tag 24 around an empty array instead of a bstr.
        let result = ProvidedSessionTranscript::from_cbor(&[0xd8, 0x18, 0x80]);
        assert!(matches!(
            result,
            Err(MDLReaderResponseError::Generic { .. })
        ));
    }

    /// An invalid CBOR device response surfaces as an error rather than panicking.
    #[test]
    fn verify_device_response_rejects_malformed_cbor() {
        let result = verify_device_response(vec![0xff, 0xff, 0xff], vec![0x80], vec![], None, None);
        assert!(matches!(
            result,
            Err(MDLReaderResponseError::Generic { .. })
        ));
    }
}
