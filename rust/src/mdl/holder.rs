//! A module to handle presentation of an ISO 18013-5 mobile driving license (mDL).
//!
//! This module manages the session for presentation of an mDL, including generating
//! the QR code and BLE parameters, as well as managing the types of information requested
//! by the reader.
//!
//! The presentation process is begun by calling [`initialize_mdl_presentation`] and
//! passing the id of the mdoc to be used as well as a UUID that the client
//! will use for the BLE central client:
//!

use crate::credential::mdoc::Mdoc;
use crate::{storage_manager::StorageManagerInterface, vdc_collection::VdcCollection};
use crate::{CentralClientDetails, PeripheralServerDetails};
use std::ops::DerefMut;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use isomdl::definitions::device_signed::DeviceAuthType;
use isomdl::presentation::device::DeviceSession;
use isomdl::{
    cbor,
    definitions::{
        device_engagement::{
            nfc::NegotiatedCarrierInfo as IsoMdlNegotiatedCarrierInfo, CentralClientMode,
            DeviceRetrievalMethods,
        },
        helpers::NonEmptyMap,
        session::{self, Handover},
        x509::trust_anchor::{PemTrustAnchor, TrustAnchorRegistry, TrustPurpose},
        BleOptions, DeviceRetrievalMethod, SessionEstablishment,
    },
    presentation::{
        authentication::DocRequestAuthenticationOutcome,
        device::{self, SessionManagerInit},
    },
};
use tracing::warn;
use uuid::Uuid;

use super::profile;

#[derive(uniffi::Object, Debug, Clone)]
pub struct NegotiatedCarrierInfo(IsoMdlNegotiatedCarrierInfo);

#[uniffi::export]
impl NegotiatedCarrierInfo {
    pub fn get_uuid(&self) -> Uuid {
        self.0.uuid
    }

    pub fn to_cbor(&self) -> Result<Vec<u8>, SessionError> {
        cbor::to_vec(&self.0).map_err(|e| SessionError::Generic {
            value: format!("Failed to serialize negotiated carrier info to CBOR: {e:?}"),
        })
    }

    #[uniffi::constructor]
    pub fn from_cbor(value: Vec<u8>) -> Result<Self, SessionError> {
        let info: IsoMdlNegotiatedCarrierInfo =
            cbor::from_slice(&value).map_err(|e| SessionError::Generic {
                value: format!("Failed to serialize negotiated carrier info to CBOR: {e:?}"),
            })?;

        Ok(Self(info))
    }
}

#[derive(uniffi::Object, Debug)]
pub struct ApduHandoverDriver(
    std::sync::Mutex<isomdl::definitions::device_engagement::nfc::ApduHandoverDriver>,
);

#[derive(thiserror::Error, uniffi::Error, Debug, Clone, Copy)]
pub enum ApduHandoverInitError {
    #[error("Failed to generate static BLE keys")]
    KeyGenFailed,
}

#[uniffi::export]
impl ApduHandoverDriver {
    #[uniffi::constructor]
    #[allow(clippy::new_without_default)]
    /// Create a new APDU handover driver.
    ///
    /// * `negotiated`: true -> use negotiated handover (not implemented yet), false -> use static handover.
    /// * `strict`: require selecting the MDOC AID before responding to NDEF reads. If strict is false, we will always return NDEF messages.
    pub fn new(negotiated: bool, strict: bool) -> Result<Self, ApduHandoverInitError> {
        Ok(Self(
            isomdl::definitions::device_engagement::nfc::ApduHandoverDriver::new(
                negotiated, strict,
            )
            .map_err(|_| ApduHandoverInitError::KeyGenFailed)?
            .into(),
        ))
    }
    pub fn reset(&self) {
        if let Ok(mut handover) = self.0.lock() {
            handover.reset();
        }
    }
    pub fn regenerate_static_ble_keys(&self) -> Result<(), ApduHandoverInitError> {
        self.0
            .lock()
            .map_err(|_| ApduHandoverInitError::KeyGenFailed)?
            .regenerate_static_ble_keys()
            .map_err(|_| ApduHandoverInitError::KeyGenFailed)
    }
    pub fn get_carrier_info(&self) -> Option<Arc<NegotiatedCarrierInfo>> {
        if let Ok(mut handover) = self.0.lock() {
            handover
                .get_carrier_info()
                .map(|ci| NegotiatedCarrierInfo(*ci).into())
        } else {
            log::error!("failed to get reference to ApduHandoverDriver in get_carrier_info!");
            None
        }
    }
    pub fn process_apdu(&self, command: &[u8]) -> Vec<u8> {
        if let Ok(mut handover) = self.0.lock() {
            handover.process_apdu(command)
        } else {
            log::error!("failed to get reference to ApduHandoverDriver in process_apdu!");
            vec![]
        }
    }
}

/// Begin the mDL presentation process for the holder when the desired
/// Mdoc is already stored in a [VdcCollection].
///
/// Initializes the presentation session for an ISO 18013-5 mDL and stores
/// the session state object in the device storage_manager.
///
/// Arguments:
/// mdoc_id: unique identifier for the credential to present, to be looked up
///          in the VDC collection
/// uuid:    the Bluetooth Low Energy Client Central Mode UUID to be used
/// reader_trust_anchors: PEM-encoded reader CA certificates to authenticate the reader's
///          request against. See [`initialize_mdl_presentation_from_bytes`].
///
/// Returns:
/// A Result, with the `Ok` containing a tuple consisting of an enum representing
/// the state of the presentation, a String containing the QR code URI, and a
/// String containing the BLE ident.
///
#[uniffi::export(async_runtime = "tokio", default(reader_trust_anchors = None))]
pub async fn initialize_mdl_presentation(
    mdoc_id: Uuid,
    uuid: Uuid,
    engagement: DeviceEngagementData,
    storage_manager: Arc<dyn StorageManagerInterface>,
    reader_trust_anchors: Option<Vec<String>>,
) -> Result<MdlPresentationSession, SessionError> {
    let reader_trust_anchors = build_reader_registry(reader_trust_anchors)?;
    let vdc_collection = VdcCollection::new(storage_manager);

    let document = vdc_collection
        .get(mdoc_id)
        .await
        .map_err(|_| SessionError::Generic {
            value: "Error in VDC Collection".to_string(),
        })?
        .ok_or(SessionError::Generic {
            value: "No credential with that ID in the VDC collection.".to_string(),
        })?;

    let mdoc: Arc<Mdoc> = document.try_into().map_err(|e| SessionError::Generic {
        value: format!("Error retrieving MDoc from storage: {e:}"),
    })?;
    // Keyed by the credential's own doctype: `isomdl` matches an incoming `DocRequest` against
    // this map, so hardcoding mDL here would make any other doctype unanswerable.
    let doc_type = mdoc.doctype();
    let documents = NonEmptyMap::new(doc_type.clone(), mdoc.document().clone());
    let engagement_type = engagement.handover_info();
    let session = match engagement {
        DeviceEngagementData::QR => {
            let drms = DeviceRetrievalMethods::new(DeviceRetrievalMethod::BLE(BleOptions {
                peripheral_server_mode: None,
                central_client_mode: Some(CentralClientMode { uuid }),
            }));
            SessionManagerInit::initialise(documents, Some(drms), None)
        }
        DeviceEngagementData::NFC(negotiated_carrier_info) => {
            if uuid != negotiated_carrier_info.get_uuid() {
                return Err(SessionError::Generic {
                    value: "Expected central client mode UUID to match UUID in NFC engagement"
                        .to_string(),
                });
            }
            SessionManagerInit::initialise_with_prenegotiated_carrier(
                documents,
                &negotiated_carrier_info.0,
            )
        }
    }
    .map_err(|e| SessionError::Generic {
        value: format!("Could not initialize session: {e:?}"),
    })?;
    let ble_ident = session
        .ble_ident()
        .map_err(|e| SessionError::Generic {
            value: format!("Couldn't get BLE identification: {e:?}").to_string(),
        })?
        .to_vec();
    let engaged_state = session
        .engage(engagement_type)
        .map_err(|e| SessionError::Generic {
            value: format!("Could not generate qr engagement: {e:?}"),
        })?;
    Ok(MdlPresentationSession {
        engaged: Mutex::new(engaged_state),
        in_process: Mutex::new(None),
        reader_trust_anchors,
        doc_type,
        ble_ident,
    })
}

/// Begin the mDL presentation process for the holder by passing in the credential
/// to be presented in the form of an [Mdoc] object.
///
/// Initializes the presentation session for an ISO 18013-5 mDL and stores
/// the session state object in the device storage_manager.
///
/// Arguments:
/// mdoc: the Mdoc to be presented, as an [Mdoc] object
/// central_client_mode: optional BLE Central Client Mode engagement details
/// peripheral_server_mode: optional BLE Peripheral Server Mode engagement details
/// reader_trust_anchors: PEM-encoded reader CA certificates to authenticate the reader's
///          request against (ISO/IEC 18013-5 9.1.4). The SDK ships none: per 9.3.3 they are
///          the issuing authority's to provide. With `None` or an empty list every request is
///          reported as [`ReaderAuthenticationStatus::Unchecked`]. A certificate that does not
///          parse is an error.
///
/// Note: At least one engagement mode must be provided.
///
/// Returns:
/// A Result, with the `Ok` containing a tuple consisting of an enum representing
/// the state of the presentation, a String containing the QR code URI, and a
/// String containing the BLE ident.
///
#[uniffi::export(default(reader_trust_anchors = None))]
pub fn initialize_mdl_presentation_from_bytes(
    mdoc: Arc<Mdoc>,
    central_client_mode: Option<CentralClientDetails>,
    peripheral_server_mode: Option<PeripheralServerDetails>,
    engagement: DeviceEngagementData,
    reader_trust_anchors: Option<Vec<String>>,
) -> Result<MdlPresentationSession, SessionError> {
    let reader_trust_anchors = build_reader_registry(reader_trust_anchors)?;

    // Ensure exactly one mode is provided

    if central_client_mode.is_none() && peripheral_server_mode.is_none() {
        return Err(SessionError::Generic {
                value: "At least one engagement mode (central_client_mode or peripheral_server_mode) must be provided".to_string(),
            });
    }

    let drms = DeviceRetrievalMethods::new(DeviceRetrievalMethod::BLE(BleOptions {
        peripheral_server_mode: peripheral_server_mode.map(|mode| {
            isomdl::definitions::device_engagement::PeripheralServerMode {
                uuid: mode.service_uuid,
                ble_device_address: mode.ble_device_address.map(|addr| addr.into()),
            }
        }),
        central_client_mode: central_client_mode.map(|mode| {
            isomdl::definitions::device_engagement::CentralClientMode {
                uuid: mode.service_uuid,
            }
        }),
    }));

    // See `initialize_mdl_presentation`: the map must be keyed by the credential's own doctype.
    let doc_type = mdoc.doctype();
    let documents = NonEmptyMap::new(doc_type.clone(), mdoc.document().clone());
    let handover = engagement.handover_info();

    let session = match engagement {
        DeviceEngagementData::QR => SessionManagerInit::initialise(documents, Some(drms), None),
        DeviceEngagementData::NFC(carrier) => {
            // Validation: PSM is not supported.
            //             CCM UUID must match NFC engagement UUID.
            if drms.len() != 1 {
                return Err(SessionError::Generic { value: format!("Expected a single device retriieval method for NFC present, got {}", drms.len()) });
            }
            if let DeviceRetrievalMethod::BLE(BleOptions {
                peripheral_server_mode,
                central_client_mode,
            }) = &drms[0]
            {
                let Some(central_client) = central_client_mode else {
                    return Err(SessionError::Generic {
                        value: "NFC only supports BLE central client mode".to_string(),
                    });
                };
                if peripheral_server_mode.is_some() {
                    return Err(SessionError::Generic {
                        value: "NFC does not support BLE peripheral support mode".to_string(),
                    });
                }
                if central_client.uuid != carrier.get_uuid() {
                    return Err(SessionError::Generic {
                        value: format!(
                            "Expected central client mode UUID to match UUID in NFC engagement: Central Client UUID: {}, Negotiated UUID: {}",
                            central_client.uuid,
                            carrier.get_uuid(),
                        ),
                    });
                }
            }
            SessionManagerInit::initialise_with_prenegotiated_carrier(documents, &carrier.0)
        }
    }
    .map_err(|e| SessionError::Generic {
        value: format!("Could not initialize session: {e:?}"),
    })?;

    let ble_ident = session
        .ble_ident()
        .map_err(|e| SessionError::Generic {
            value: format!("Couldn't get BLE identification: {e:?}").to_string(),
        })?
        .to_vec();
    let engaged_state = session
        .engage(handover)
        .map_err(|e| SessionError::Generic {
            value: format!("Could not generate qr engagement: {e:?}"),
        })?;
    Ok(MdlPresentationSession {
        engaged: Mutex::new(engaged_state),
        in_process: Mutex::new(None),
        reader_trust_anchors,
        doc_type,
        ble_ident,
    })
}

/// Check that every reader trust anchor parses, with the same code that
/// [`initialize_mdl_presentation_from_bytes`] and [`initialize_mdl_presentation`] use.
///
/// Lets a caller that starts the session later (after Bluetooth is ready, or after an NFC tap)
/// refuse a bad list before it reports that the presentation started. An empty list is valid.
/// The error carries the parse message.
#[uniffi::export]
pub fn validate_reader_trust_anchors(
    reader_trust_anchors: Vec<String>,
) -> Result<(), SessionError> {
    build_reader_registry(Some(reader_trust_anchors)).map(|_| ())
}

/// The holder-side counterpart of the reader's `build_registry`: the same PEM input, but the
/// certificates are trusted to sign reader certificates rather than document signers.
fn build_reader_registry(
    reader_trust_anchors: Option<Vec<String>>,
) -> Result<TrustAnchorRegistry, SessionError> {
    TrustAnchorRegistry::from_pem_certificates(
        reader_trust_anchors
            .into_iter()
            .flatten()
            .map(|certificate_pem| PemTrustAnchor {
                certificate_pem,
                purpose: TrustPurpose::ReaderCa,
            })
            .collect(),
    )
    .map_err(|e| SessionError::Generic {
        value: format!("Could not build the reader trust anchor registry: {e:?}"),
    })
}

/// Device Engagement Data Represents data required to initialize a specific type of device engagement.
///
/// See: [`DeviceEngagementType`]
#[derive(uniffi::Enum, Debug, Clone)]
pub enum DeviceEngagementData {
    /// Indicates the device engagement will be via QR code
    QR,
    /// Indicates the device engagement will be via Near Field Communication (NFC)
    NFC(Arc<NegotiatedCarrierInfo>),
}

impl DeviceEngagementData {
    /// Converts the DeviceEngagementData to its isomdl counterpart
    fn handover_info(&self) -> Handover {
        // 18013-5 §9.1.5.1
        match self {
            DeviceEngagementData::QR => Handover::QR,
            DeviceEngagementData::NFC(nci) => {
                Handover::NFC(nci.0.hs_message.clone(), nci.0.hr_message.clone())
            }
        }
    }
}

#[derive(uniffi::Object)]
pub struct MdlPresentationSession {
    engaged: Mutex<device::SessionManagerEngaged>,
    in_process: Mutex<Option<InProcessRecord>>,
    reader_trust_anchors: TrustAnchorRegistry,
    /// The doc type of the presented mdoc: the holder answers only document requests for it.
    doc_type: String,
    pub ble_ident: Vec<u8>,
}

#[derive(uniffi::Object, Clone)]
struct InProcessRecord {
    session: device::SessionManager,
    items_request: device::RequestedItems,
    reader_authentication: ReaderAuthentication,
}

/// The outcome of ISO/IEC 18013-5 reader authentication (9.1.4) for a request.
///
/// Informational: the SDK does not filter the requested items on it. Per 7.2.1 an mDL shall not
/// require reader authentication for mandatory data elements, so what to do with an
/// unauthenticated reader is the app's decision.
#[derive(uniffi::Enum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReaderAuthenticationStatus {
    /// The reader signed the request with a certificate that chains to a configured reader trust
    /// anchor, and the signature verified.
    Valid,
    /// The reader signed the request, but the signature or its certificate chain did not verify.
    Invalid,
    /// Reader authentication was not checked: the reader did not sign the request, signed only
    /// the request as a whole (readerAuthAll, which the SDK cannot verify yet), did not ask for
    /// the presented doc type, or no reader trust anchors were configured.
    Unchecked,
}

/// Reader authentication for the request being handled.
///
/// A request can hold several document requests, each with its own reader signature. The holder
/// answers only the ones whose doc type is the doc type of the presented mdoc, so only those count
/// here.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct ReaderAuthentication {
    /// The outcome over the document requests for the presented doc type: `Invalid` if any is
    /// invalid, `Valid` only if all are valid, `Unchecked` otherwise, and also when the request
    /// has none for that doc type.
    pub status: ReaderAuthenticationStatus,
    /// The common name of the reader certificate. Only set when `status` is `Valid`: the name is
    /// read before the certificate is verified, so otherwise it is only who the request claims
    /// to be from. Also `None` when the document requests for the presented doc type are signed
    /// by certificates with different common names.
    pub common_name: Option<String>,
    /// Why the status is not `Valid`, for logs and support. Never an identity to show the user.
    pub errors: Option<String>,
}

impl ReaderAuthentication {
    /// Aggregate the outcomes of `process_session_establishment` for the document requests
    /// whose doc type is `doc_type`, the doc type of the presented mdoc. `reader_auth_all` is
    /// whether the reader signed the request as a whole.
    fn from_outcomes(
        doc_requests: &[DocRequestAuthenticationOutcome],
        doc_type: &str,
        reader_auth_all: bool,
        trust_anchors_configured: bool,
    ) -> Self {
        let answered: Vec<_> = doc_requests
            .iter()
            .filter(|d| d.items_request.doc_type == doc_type)
            .collect();
        if answered.is_empty() {
            warn!("Reader authentication: no document request for {doc_type}");
            return Self {
                status: ReaderAuthenticationStatus::Unchecked,
                common_name: None,
                errors: Some(format!(
                    "the request has no document request for {doc_type}"
                )),
            };
        }

        let mut statuses = Vec::with_capacity(answered.len());
        let mut errors = Vec::new();
        let to_json = |errors: &isomdl::presentation::authentication::Errors| {
            serde_json::to_string(errors).unwrap_or_else(|e| format!("unprintable errors: {e}"))
        };
        for doc_request in &answered {
            let status = if !doc_request.reader_auth_present {
                if reader_auth_all {
                    errors.push(format!(
                        "{doc_type}: the reader signed the whole request (readerAuthAll), and \
                         the SDK cannot verify that signature yet"
                    ));
                } else {
                    // isomdl gives the reason as an error with trust anchors, as a warning
                    // without.
                    let reason = if doc_request.errors.is_empty() {
                        &doc_request.warnings
                    } else {
                        &doc_request.errors
                    };
                    errors.push(format!("{doc_type}: {}", to_json(reason)));
                }
                ReaderAuthenticationStatus::Unchecked
            } else if !trust_anchors_configured {
                errors.push(format!(
                    "{doc_type}: no reader trust anchors were configured"
                ));
                ReaderAuthenticationStatus::Unchecked
            } else if doc_request.is_reader_authenticated() {
                ReaderAuthenticationStatus::Valid
            } else {
                errors.push(format!("{doc_type}: {}", to_json(&doc_request.errors)));
                ReaderAuthenticationStatus::Invalid
            };
            if status != ReaderAuthenticationStatus::Valid {
                warn!("Reader authentication for {doc_type}: {status:?}");
            }
            statuses.push(status);
        }

        let status = if statuses.contains(&ReaderAuthenticationStatus::Invalid) {
            ReaderAuthenticationStatus::Invalid
        } else if statuses
            .iter()
            .all(|s| *s == ReaderAuthenticationStatus::Valid)
        {
            ReaderAuthenticationStatus::Valid
        } else {
            ReaderAuthenticationStatus::Unchecked
        };

        // With several document requests for the doc type, a name is only reported when they
        // all carry the same one.
        let common_name = match answered.split_first() {
            Some((first, rest))
                if status == ReaderAuthenticationStatus::Valid
                    && rest.iter().all(|d| d.common_name == first.common_name) =>
            {
                first.common_name.clone()
            }
            _ => None,
        };

        Self {
            status,
            common_name,
            errors: (!errors.is_empty()).then(|| errors.join("; ")),
        }
    }
}

#[uniffi::export]
impl MdlPresentationSession {
    /// Handle a request from a reader that is seeking information from the mDL holder.
    ///
    /// Takes the raw bytes received from the reader by the holder over the transmission
    /// technology. Returns a Vector of information items requested by the reader, or an
    /// error.
    pub fn handle_request(&self, request: Vec<u8>) -> Result<Vec<ItemsRequest>, RequestError> {
        let (session_manager, items_requests) = {
            let session_establishment: SessionEstablishment = isomdl::cbor::from_slice(&request)
                .map_err(|e| RequestError::Generic {
                    value: format!("Could not deserialize request: {e:?}"),
                })?;
            let engaged = self
                .engaged
                .lock()
                .map_err(|_| RequestError::Generic {
                    value: "Could not lock mutex".to_string(),
                })?
                .clone();
            // blocking to avoid turning all functions async as revocation checks are currently unused due
            // to `()`
            // Reader certificates are checked under the ISO/IEC 18013-5 mDL reader profile
            // (Annex B.1.7) against the reader CA trust anchors given at initialization. Not
            // caller-configurable yet, unlike the reader side's issuer profile.
            let profiles = profile::ProfileSelection::AnyDocTypeAsMdl;
            super::block_on(engaged.process_session_establishment(
                session_establishment,
                self.reader_trust_anchors.clone(),
                &profiles,
                &(),
            ))
            .map_err(|e| RequestError::Generic {
                value: format!("Could not process process session establishment: {e:?}"),
            })?
        };

        // `requested_items()`, not `authenticated_requested_items()`: ISO/IEC 18013-5 7.2.1 says an
        // mDL shall not require reader authentication for mandatory data elements, and with no
        // reader trust anchors configured no reader can authenticate at all. The outcome is
        // reported through `reader_authentication()` and the app decides what to do with it.
        let requested_items = items_requests.requested_items();

        if requested_items.is_empty() {
            return Err(RequestError::Generic {
                value: format!(
                    "Request does not have any items, potentially due to errors: {:?}",
                    items_requests.errors
                ),
            });
        }

        for (category, errors) in &items_requests.errors {
            warn!("Errors for {}: {:?}", category, errors);
        }
        // Reported rather than raised: see `ReaderAuthenticationStatus`.
        let reader_authentication = ReaderAuthentication::from_outcomes(
            &items_requests.doc_requests,
            &self.doc_type,
            // The key isomdl sets when the request carries readerAuthAll.
            items_requests.warnings.contains_key("reader_auth_all"),
            !self.reader_trust_anchors.anchors.is_empty(),
        );

        let mut in_process = self.in_process.lock().map_err(|_| RequestError::Generic {
            value: "Could not lock mutex".to_string(),
        })?;

        *in_process = Some(InProcessRecord {
            session: session_manager,
            items_request: requested_items.clone(),
            reader_authentication,
        });

        Ok(requested_items
            .into_iter()
            .map(|req| ItemsRequest {
                doc_type: req.doc_type,
                namespaces: req
                    .namespaces
                    .into_inner()
                    .into_iter()
                    .map(|(ns, es)| {
                        let items_request = es.into_inner().into_iter().collect();
                        (ns, items_request)
                    })
                    .collect(),
            })
            .collect())
    }

    /// Constructs the response to be sent from the holder to the reader containing
    /// the items of information the user has consented to share.
    ///
    /// Takes a HashMap of items the user has authorized the app to share, as well
    /// as the id of a key stored in the key manager to be used to sign the response.
    /// Returns a byte array containing the signed response to be returned to the
    /// reader.
    pub fn generate_response(
        &self,
        permitted_items: HashMap<String, HashMap<String, Vec<String>>>,
    ) -> Result<Vec<u8>, SignatureError> {
        let permitted = permitted_items
            .into_iter()
            .map(|(doc_type, namespaces)| {
                let ns = namespaces.into_iter().collect();
                (doc_type, ns)
            })
            .collect();
        if let Some(ref mut in_process) = self.in_process.lock().unwrap().deref_mut() {
            // WARNING: name resolution affects whether or not this function modifies internal state.
            // Rust will choose the imported trait (DeviceSession::prepare_response)
            // over the method (SessionManager::prepare_response) unless we explicitly choose it.
            // We need SessionManager's impl so that we push the state machine forward.
            // This is probably a good place for an API improvement in isomdl, since if the trait's
            // function is used, it still builds! It just silently fails.
            // See https://github.com/spruceid/isomdl/issues/127
            device::SessionManager::prepare_response(
                &mut in_process.session,
                &in_process.items_request,
                permitted,
            );
            Ok(in_process
                .session
                .get_next_signature_payload()
                .map(|(_, payload)| payload)
                .ok_or(SignatureError::Generic {
                    value: "Failed to get next signature payload".to_string(),
                })?
                .to_vec())
        } else {
            Err(SignatureError::Generic {
                value: "Could not get lock on session".to_string(),
            })
        }
    }

    pub fn submit_response(&self, signature: Vec<u8>) -> Result<Vec<u8>, SignatureError> {
        if let Some(ref mut in_process) = self.in_process.lock().unwrap().deref_mut() {
            let validated_signature = match in_process.session.device_auth_type() {
                DeviceAuthType::Sign1 => p256::ecdsa::Signature::from_slice(&signature)
                    .map_err(|e| SignatureError::InvalidSignature {
                        value: e.to_string(),
                    })?
                    .to_bytes()
                    .to_vec(),
                DeviceAuthType::Mac0 => {
                    // There's no good way to validate the structure of an HMAC signature (aside from length check)
                    // We'll just let isomdl handle it, since it'll get validated later anyway
                    signature
                }
            };
            in_process
                .session
                .submit_next_signature(validated_signature)
                .map_err(|e| SignatureError::Generic {
                    value: format!("Could not submit next signature: {e:?}"),
                })?;
            in_process
                .session
                .retrieve_response()
                .ok_or(SignatureError::TooManyDocuments)
        } else {
            Err(SignatureError::Generic {
                value: "Could not get lock on session".to_string(),
            })
        }
    }

    /// Terminates the mDL exchange session.
    ///
    /// Returns the termination message to be transmitted to the reader.
    pub fn terminate_session(&self) -> Result<Vec<u8>, TerminationError> {
        let msg = session::SessionData {
            data: None,
            status: Some(session::Status::SessionTermination),
        };
        let msg_bytes = isomdl::cbor::to_vec(&msg).map_err(|e| TerminationError::Generic {
            value: format!("Could not serialize message bytes: {e:?}"),
        })?;
        Ok(msg_bytes)
    }

    /// Returns the generated QR code URI formatted from the device
    /// engagement.
    pub fn get_qr_handover(&self) -> Result<String, SessionError> {
        let session = self.engaged.lock().map_err(|e| SessionError::Generic {
            value: format!("Could not get lock on session: {e:?}"),
        })?;
        session.qr_handover().map_err(|e| SessionError::Generic {
            value: format!("Could not generate QR code: {e:?}"),
        })
    }

    /// Returns the BLE identification
    pub fn get_ble_ident(&self) -> Vec<u8> {
        self.ble_ident.clone()
    }

    /// Return the reader's common name if reader authentication was
    /// [`ReaderAuthenticationStatus::Valid`], otherwise `"Unknown Reader"`.
    ///
    /// An unverified name is never returned: it is only who the request claims to be from.
    ///
    /// Will return an error if the session mutex lock cannot be acquired.
    pub fn reader_name(&self) -> Result<String, SessionError> {
        Ok(self
            .in_process
            .lock()
            .map_err(|e| SessionError::Mutex {
                value: e.to_string(),
            })?
            .as_ref()
            .and_then(|r| r.reader_authentication.common_name.clone())
            .unwrap_or("Unknown Reader".into()))
    }

    /// Return the reader authentication outcome for the request passed to
    /// [`Self::handle_request`].
    ///
    /// Will return an error if no request has been handled yet, or if the session mutex lock
    /// cannot be acquired.
    pub fn reader_authentication(&self) -> Result<ReaderAuthentication, SessionError> {
        self.in_process
            .lock()
            .map_err(|e| SessionError::Mutex {
                value: e.to_string(),
            })?
            .as_ref()
            .map(|r| r.reader_authentication.clone())
            .ok_or(SessionError::Generic {
                value: "No request has been handled yet".to_string(),
            })
    }
}

#[derive(uniffi::Record, Clone, Debug)]
pub struct ItemsRequest {
    doc_type: String,
    namespaces: HashMap<String, HashMap<String, bool>>,
}

#[derive(thiserror::Error, uniffi::Error, Debug)]
pub enum SessionError {
    #[error("Session mutex error: {value}")]
    Mutex { value: String },
    #[error("{value}")]
    Generic { value: String },
    #[error("BLE Device Retrieval Error: {0}")]
    BLEDeviceRetrieval(String),
    #[error("NFC NDEF Message Record Error: {0}")]
    NfcRecord(String),
}

#[derive(thiserror::Error, uniffi::Error, Debug)]
pub enum RequestError {
    #[error("{value}")]
    Generic { value: String },
}

#[derive(thiserror::Error, uniffi::Error, Debug)]
pub enum ResponseError {
    #[error("no signature payload received from session manager")]
    MissingSignature,
    #[error("{value}")]
    Generic { value: String },
}

#[derive(thiserror::Error, uniffi::Error, Debug)]
pub enum SignatureError {
    #[error("Invalid DER signature: {value}")]
    InvalidSignature { value: String },
    #[error("there were more documents to sign, but we only expected to sign 1!")]
    TooManyDocuments,
    #[error("{value}")]
    Generic { value: String },
}

#[derive(thiserror::Error, uniffi::Error, Debug)]
pub enum TerminationError {
    #[error("{value}")]
    Generic { value: String },
}

#[derive(thiserror::Error, uniffi::Error, Debug)]
pub enum KeyTransformationError {
    #[error("{value}")]
    ToPKCS8 { value: String },
    #[error("{value}")]
    FromPKCS8 { value: String },
    #[error("{value}")]
    FromSEC1 { value: String },
    #[error("{value}")]
    ToSEC1 { value: String },
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    use isomdl::{
        definitions::{
            device_request::{self, DataElements},
            x509::{
                revocation::RevocationFetcher,
                trust_anchor::{PemTrustAnchor, TrustAnchorRegistry, TrustPurpose},
            },
        },
        presentation::reader,
    };

    use crate::{
        crypto::{KeyAlias, KeyStore, RustTestKeyManager},
        https::test_support::DevHttp,
        local_store,
        mdl::revocation::{test_crl, CRL_FETCHER},
        util::generate_test_mdl_with_crl_url,
        ReaderHandover,
    };

    use super::*;

    fn iaca() -> (x509_cert::Certificate, p256::ecdsa::SigningKey) {
        crate::mdl::util::test_iaca().expect("bundled test IACA loads")
    }

    /// Runs a full QR-engaged presentment of `mdl`, disclosing `given_name`, and returns what the
    /// reader made of the response. The reader trusts the bundled test IACA.
    async fn present_to_reader(
        mdl: Mdoc,
        key_manager: Arc<RustTestKeyManager>,
        key_alias: KeyAlias,
    ) -> crate::reader::MDLReaderResponseData {
        let mdl = Arc::new(mdl).try_into().unwrap();

        let smi = Arc::new(local_store::LocalStore::new());
        let vdc_collection = VdcCollection::new(smi.clone());
        vdc_collection.add(&mdl).await.unwrap();

        let presentation_session = initialize_mdl_presentation(
            mdl.id,
            Uuid::new_v4(),
            DeviceEngagementData::QR,
            smi.clone(),
            None,
        )
        .await
        .unwrap();

        let requested_items = [(
            "org.iso.18013.5.1.mDL".to_string(),
            [(
                "org.iso.18013.5.1".to_string(),
                [
                    ("given_name".to_string(), true),
                    ("family_name".to_string(), false),
                ]
                .into_iter()
                .collect(),
            )]
            .into_iter()
            .collect(),
        )]
        .into_iter()
        .collect();

        let qr_code_uri: String = presentation_session
            .engaged
            .lock()
            .expect("Failed to acquire presentation session lock")
            .qr_handover()
            .expect("failed to generate QR code");

        let reader_session_data = crate::reader::establish_session(
            Arc::new(ReaderHandover::new_qr(qr_code_uri)),
            requested_items,
            Some(vec![include_str!(
                "../../tests/res/mdl/iaca-certificate.pem"
            )
            .to_string()]),
        )
        .unwrap();
        let _request_data = presentation_session
            .handle_request(reader_session_data.request)
            .unwrap();

        let permitted_items = [(
            "org.iso.18013.5.1.mDL".to_string(),
            [(
                "org.iso.18013.5.1".to_string(),
                vec!["given_name".to_string()],
            )]
            .into_iter()
            .collect(),
        )]
        .into_iter()
        .collect();
        let signing_payload = presentation_session
            .generate_response(permitted_items)
            .unwrap();
        let signature = key_manager
            .get_signing_key(key_alias)
            .unwrap()
            .sign(signing_payload)
            .unwrap();
        let response = presentation_session.submit_response(signature).unwrap();

        let res =
            crate::reader::handle_response(reader_session_data.state, response, None).unwrap();
        vdc_collection.delete(mdl.id).await.unwrap();
        res
    }

    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn end_to_end_ble_presentment_holder() {
        let key_alias = KeyAlias(Uuid::new_v4().to_string());
        let key_manager = Arc::new(RustTestKeyManager::default());
        key_manager
            .generate_p256_signing_key(key_alias.clone())
            .await
            .unwrap();
        let mdl = Arc::new(
            crate::mdl::util::generate_test_mdl(key_manager.clone(), key_alias.clone()).unwrap(),
        )
        .try_into()
        .unwrap();

        let smi = Arc::new(local_store::LocalStore::new());

        let vdc_collection = VdcCollection::new(smi.clone());
        vdc_collection.add(&mdl).await.unwrap();

        let presentation_session = initialize_mdl_presentation(
            mdl.id,
            Uuid::new_v4(),
            DeviceEngagementData::QR,
            smi.clone(),
            None,
        )
        .await
        .unwrap();
        let namespaces: device_request::Namespaces = [(
            "org.iso.18013.5.1".to_string(),
            [
                ("given_name".to_string(), true),
                ("family_name".to_string(), false),
            ]
            .into_iter()
            .collect::<BTreeMap<String, bool>>()
            .try_into()
            .unwrap(),
        )]
        .into_iter()
        .collect::<BTreeMap<String, DataElements>>()
        .try_into()
        .unwrap();
        let trust_anchor = TrustAnchorRegistry::from_pem_certificates(vec![PemTrustAnchor {
            certificate_pem: include_str!("../../tests/res/mdl/iaca-certificate.pem").to_string(),
            purpose: TrustPurpose::Iaca,
        }])
        .unwrap();

        let qr_code_uri: String = {
            presentation_session
                .engaged
                .lock()
                .expect("Failed to acquire presentation session lock")
                .qr_handover()
                .expect("failed to generate QR code")
        };

        let (mut reader_session_manager, request, _ble_ident) =
            reader::SessionManager::establish_session(
                reader::Handover::QR(qr_code_uri),
                isomdl::definitions::helpers::NonEmptyVec::new(
                    isomdl::definitions::device_request::ItemsRequest::new(
                        "org.iso.18013.5.1.mDL".to_string(),
                        namespaces.clone(),
                    ),
                ),
                trust_anchor,
            )
            .unwrap();
        let _request_data = presentation_session.handle_request(request).unwrap();
        let permitted_items = [(
            "org.iso.18013.5.1.mDL".to_string(),
            [(
                "org.iso.18013.5.1".to_string(),
                vec!["given_name".to_string()],
            )]
            .into_iter()
            .collect(),
        )]
        .into_iter()
        .collect();
        let signing_payload = presentation_session
            .generate_response(permitted_items)
            .unwrap();
        let key = key_manager.get_signing_key(key_alias).unwrap();
        let signature = key.sign(signing_payload).unwrap();
        let response = presentation_session.submit_response(signature).unwrap();
        let profiles = profile::ProfileSelection::AnyDocTypeAsMdl;
        let res = reader_session_manager
            .handle_response(&response, &profiles, &())
            .await;
        vdc_collection.delete(mdl.id).await.unwrap();
        assert!(res.errors.is_empty(), "unexpected errors: {:?}", res.errors);
        assert_eq!(res.documents.len(), 1);
    }

    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn end_to_end_ble_presentment_holder_reader() {
        let key_alias = KeyAlias(Uuid::new_v4().to_string());
        let key_manager = Arc::new(RustTestKeyManager::default());
        key_manager
            .generate_p256_signing_key(key_alias.clone())
            .await
            .unwrap();
        let mdl = Arc::new(
            crate::mdl::util::generate_test_mdl(key_manager.clone(), key_alias.clone()).unwrap(),
        )
        .try_into()
        .unwrap();

        let smi = Arc::new(local_store::LocalStore::new());

        let vdc_collection = VdcCollection::new(smi.clone());
        vdc_collection.add(&mdl).await.unwrap();

        let presentation_session = initialize_mdl_presentation(
            mdl.id,
            Uuid::new_v4(),
            DeviceEngagementData::QR,
            smi.clone(),
            None,
        )
        .await
        .unwrap();
        let requested_items = [(
            "org.iso.18013.5.1.mDL".to_string(),
            [(
                "org.iso.18013.5.1".to_string(),
                [
                    ("given_name".to_string(), true),
                    ("family_name".to_string(), false),
                ]
                .into_iter()
                .collect(),
            )]
            .into_iter()
            .collect(),
        )]
        .into_iter()
        .collect();

        let qr_code_uri: String = {
            presentation_session
                .engaged
                .lock()
                .expect("Failed to acquire presentation session lock")
                .qr_handover()
                .expect("failed to generate QR code")
        };

        let reader_session_data = crate::reader::establish_session(
            Arc::new(ReaderHandover::new_qr(qr_code_uri)),
            requested_items,
            Some(vec![include_str!(
                "../../tests/res/mdl/iaca-certificate.pem"
            )
            .to_string()]),
        )
        .unwrap();
        let _request_data = presentation_session
            .handle_request(reader_session_data.request)
            .unwrap();
        let permitted_items = [(
            "org.iso.18013.5.1.mDL".to_string(),
            [(
                "org.iso.18013.5.1".to_string(),
                vec!["given_name".to_string()],
            )]
            .into_iter()
            .collect(),
        )]
        .into_iter()
        .collect();
        let signing_payload = presentation_session
            .generate_response(permitted_items)
            .unwrap();
        let key = key_manager.get_signing_key(key_alias).unwrap();
        let signature = key.sign(signing_payload).unwrap();
        let response = presentation_session.submit_response(signature).unwrap();
        let res =
            crate::reader::handle_response(reader_session_data.state, response, None).unwrap();
        assert_eq!(res.errors, None);

        vdc_collection.delete(mdl.id).await.unwrap();
    }

    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn a_revoked_document_signer_fails_the_document() {
        let (iaca, iaca_key) = iaca();
        // wiremock serves plain http, which the SDK refuses unless dev http is on.
        let _dev_http = DevHttp::set(true).await;
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        let url = format!("{}{crl_path}", server.uri());

        let key_alias = KeyAlias(Uuid::new_v4().to_string());
        let key_manager = Arc::new(RustTestKeyManager::default());
        key_manager
            .generate_p256_signing_key(key_alias.clone())
            .await
            .unwrap();
        let (mdl, ds_serial) =
            generate_test_mdl_with_crl_url(key_manager.clone(), key_alias.clone(), &url).unwrap();

        let crl = test_crl::build(&iaca, &iaca_key, &[ds_serial], 3600);
        Mock::given(method("GET"))
            .and(path(crl_path))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(crl))
            .mount(&server)
            .await;

        let res = present_to_reader(mdl, key_manager, key_alias).await;

        assert!(res.documents.is_empty());
        assert_eq!(
            res.failed_doc_types,
            vec!["org.iso.18013.5.1.mDL".to_string()]
        );
        assert!(res
            .errors
            .expect("a failure reason is reported")
            .contains("revoked"));
    }

    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn an_unreachable_crl_verifies_the_document_with_a_warning() {
        // wiremock serves plain http, which the SDK refuses unless dev http is on.
        let _dev_http = DevHttp::set(true).await;
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        let url = format!("{}{crl_path}", server.uri());
        // Nothing mounted: every request gets a 404.

        let key_alias = KeyAlias(Uuid::new_v4().to_string());
        let key_manager = Arc::new(RustTestKeyManager::default());
        key_manager
            .generate_p256_signing_key(key_alias.clone())
            .await
            .unwrap();
        let (mdl, _) =
            generate_test_mdl_with_crl_url(key_manager.clone(), key_alias.clone(), &url).unwrap();

        let res = present_to_reader(mdl, key_manager, key_alias).await;

        assert_eq!(res.documents.len(), 1);
        assert_eq!(res.errors, None);
        assert!(res.warnings.iter().any(|w| w.contains("revocation status")));
    }

    /// The condition isomdl's stale-on-error policy rests on. When a refresh fails, the fetcher
    /// hands isomdl a CRL that is past its `nextUpdate`. That CRL says the document signer is not
    /// revoked, and it no longer has the authority to say so: the verification must carry a
    /// warning, never pass as a clean revocation check.
    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn an_expired_cached_crl_verifies_the_document_with_a_warning() {
        let (iaca, iaca_key) = iaca();
        // wiremock serves plain http, which the SDK refuses unless dev http is on.
        let _dev_http = DevHttp::set(true).await;
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        let url = format!("{}{crl_path}", server.uri());
        // Genuine, revokes nothing, expired a minute ago: served once, to fill the cache. The
        // refresh then fails, so the fetcher falls back to the cached CRL.
        let expired = test_crl::build(&iaca, &iaca_key, &[], -60);
        Mock::given(method("GET"))
            .and(path(crl_path.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(expired))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(crl_path.as_str()))
            .respond_with(ResponseTemplate::new(500))
            .expect(1)
            .mount(&server)
            .await;

        let key_alias = KeyAlias(Uuid::new_v4().to_string());
        let key_manager = Arc::new(RustTestKeyManager::default());
        key_manager
            .generate_p256_signing_key(key_alias.clone())
            .await
            .unwrap();
        let (mdl, _) =
            generate_test_mdl_with_crl_url(key_manager.clone(), key_alias.clone(), &url).unwrap();

        CRL_FETCHER
            .fetch_crl(&url)
            .await
            .expect("the expired CRL is fetched and cached");

        let res = present_to_reader(mdl, key_manager, key_alias).await;

        assert_eq!(res.documents.len(), 1);
        assert_eq!(res.errors, None);
        // The reason is the expiry, not the failed fetch: the stale CRL did reach isomdl, and
        // isomdl refused to rely on it.
        let warning = res
            .warnings
            .iter()
            .find(|w| w.contains("revocation status"))
            .expect("an expired CRL must not pass as a clean revocation check");
        assert!(warning.contains("CRL has expired"), "{warning}");
    }

    /// A reader CA and a reader certificate it issued, minted per test in the shape of the
    /// ISO/IEC 18013-5 Annex B.1.7 reader certificate profile (extended key usage
    /// `1.0.18013.5.1.6`). Mirrors isomdl's `TestPki::reader()`, which is crate-private.
    struct ReaderPki {
        root_pem: String,
        leaf: x509_cert::Certificate,
        leaf_key: p256::ecdsa::SigningKey,
    }

    impl ReaderPki {
        const READER_NAME: &'static str = "Test Reader";

        fn generate() -> Self {
            Self::named(Self::READER_NAME)
        }

        /// A reader whose certificate has `name` as its common name.
        fn named(name: &str) -> Self {
            use std::time::Duration;

            use p256::ecdsa::{Signature, SigningKey};
            use sha1::{Digest, Sha1};
            use signature::Signer;
            use x509_cert::{
                builder::{Builder, CertificateBuilder, Profile},
                der::{asn1::OctetString, pem::LineEnding, EncodePem},
                ext::pkix::{
                    crl::dp::DistributionPoint,
                    name::{DistributionPointName, GeneralName},
                    AuthorityKeyIdentifier, BasicConstraints, CrlDistributionPoints,
                    ExtendedKeyUsage, IssuerAltName, KeyUsage, KeyUsages, SubjectKeyIdentifier,
                },
                name::Name,
                spki::{ObjectIdentifier, SignatureBitStringEncoding, SubjectPublicKeyInfoOwned},
                time::Validity,
                Certificate,
            };

            let root_key = SigningKey::random(&mut ssi::crypto::rand::thread_rng());
            let leaf_key = SigningKey::random(&mut ssi::crypto::rand::thread_rng());
            let validity = Validity::from_now(Duration::from_secs(600)).unwrap();
            let spki = |key: &SigningKey| {
                SubjectPublicKeyInfoOwned::from_key(*key.verifying_key()).unwrap()
            };
            let key_id = |key: &SigningKey| {
                OctetString::new(Sha1::digest(spki(key).subject_public_key.raw_bytes()).to_vec())
                    .unwrap()
            };
            let issuer_alt_name = || {
                IssuerAltName(vec![GeneralName::Rfc822Name(
                    "reader-ca@example.com".to_string().try_into().unwrap(),
                )])
            };
            let crl_distribution_points = || {
                CrlDistributionPoints(vec![DistributionPoint {
                    distribution_point: Some(DistributionPointName::FullName(vec![
                        GeneralName::UniformResourceIdentifier(
                            "http://example.com/reader-ca.crl"
                                .to_string()
                                .try_into()
                                .unwrap(),
                        ),
                    ])),
                    reasons: None,
                    crl_issuer: None,
                }])
            };
            let issuer: Name = "CN=Test Reader CA,C=US".parse().unwrap();

            let mut root = CertificateBuilder::new(
                Profile::Manual { issuer: None },
                ssi::crypto::rand::random::<u64>().into(),
                validity,
                issuer.clone(),
                spki(&root_key),
                &root_key,
            )
            .unwrap();
            root.add_extension(&SubjectKeyIdentifier(key_id(&root_key)))
                .unwrap();
            root.add_extension(&KeyUsage(KeyUsages::KeyCertSign | KeyUsages::CRLSign))
                .unwrap();
            root.add_extension(&BasicConstraints {
                ca: true,
                path_len_constraint: Some(0),
            })
            .unwrap();
            root.add_extension(&issuer_alt_name()).unwrap();
            root.add_extension(&crl_distribution_points()).unwrap();
            let signature: Signature = root_key.sign(&root.finalize().unwrap());
            let root: Certificate = root
                .assemble(signature.to_der().to_bitstring().unwrap())
                .unwrap();

            let mut leaf = CertificateBuilder::new(
                Profile::Manual {
                    issuer: Some(issuer),
                },
                ssi::crypto::rand::random::<u64>().into(),
                validity,
                format!("CN={name},C=US").parse().unwrap(),
                spki(&leaf_key),
                &root_key,
            )
            .unwrap();
            leaf.add_extension(&SubjectKeyIdentifier(key_id(&leaf_key)))
                .unwrap();
            leaf.add_extension(&AuthorityKeyIdentifier {
                key_identifier: Some(key_id(&root_key)),
                ..Default::default()
            })
            .unwrap();
            leaf.add_extension(&KeyUsage(KeyUsages::DigitalSignature.into()))
                .unwrap();
            leaf.add_extension(&issuer_alt_name()).unwrap();
            leaf.add_extension(&crl_distribution_points()).unwrap();
            leaf.add_extension(&ExtendedKeyUsage(vec![ObjectIdentifier::new_unwrap(
                "1.0.18013.5.1.6",
            )]))
            .unwrap();
            let signature: Signature = root_key.sign(&leaf.finalize().unwrap());
            let leaf: Certificate = leaf
                .assemble(signature.to_der().to_bitstring().unwrap())
                .unwrap();

            Self {
                root_pem: root.to_pem(LineEnding::LF).unwrap(),
                leaf,
                leaf_key,
            }
        }
    }

    /// A holder session presenting a freshly issued test mDL.
    async fn holder_session(reader_trust_anchors: Option<Vec<String>>) -> MdlPresentationSession {
        let key_alias = KeyAlias(Uuid::new_v4().to_string());
        let key_manager = Arc::new(RustTestKeyManager::default());
        key_manager
            .generate_p256_signing_key(key_alias.clone())
            .await
            .unwrap();
        let mdoc = crate::mdl::util::generate_test_mdl(key_manager, key_alias).unwrap();
        initialize_mdl_presentation_from_bytes(
            Arc::new(mdoc),
            Some(CentralClientDetails {
                service_uuid: Uuid::new_v4(),
            }),
            None,
            DeviceEngagementData::QR,
            reader_trust_anchors,
        )
        .unwrap()
    }

    const MDL: &str = "org.iso.18013.5.1.mDL";
    const OTHER_DOC_TYPE: &str = "org.example.other";

    /// The reader's SessionEstablishment with one mDL doc request, signed by `signer` if given.
    fn session_establishment(
        session: &MdlPresentationSession,
        signer: Option<&ReaderPki>,
    ) -> Vec<u8> {
        request(session, &[(MDL, signer)], None)
    }

    /// The reader's SessionEstablishment with one doc request per `(doc type, signer)` pair, in
    /// that order. `reader_auth_all` signs the request as a whole.
    ///
    /// Built by hand because the library's reader never signs its requests. Mirrors isomdl's
    /// crate-private `TestReader`.
    fn request(
        session: &MdlPresentationSession,
        doc_requests: &[(&str, Option<&ReaderPki>)],
        reader_auth_all: Option<&ReaderPki>,
    ) -> Vec<u8> {
        use isomdl::definitions::{
            device_request::{DeviceRequest, DocRequest},
            helpers::{NonEmptyVec, Tag24},
            session::{
                create_p256_ephemeral_keys, derive_session_key, encrypt_reader_data,
                get_shared_secret,
            },
            x509::{x5chain::X5CHAIN_COSE_HEADER_LABEL, X5Chain},
            SessionTranscript180135,
        };
        use signature::Signer;

        let engaged = session.engaged.lock().unwrap().clone();
        let (e_reader_private, e_reader_public) = create_p256_ephemeral_keys().unwrap();
        let e_reader_key = Tag24::new(e_reader_public).unwrap();
        let e_device_key = engaged
            .device_engagement
            .as_ref()
            .security
            .1
            .clone()
            .into_inner();
        let shared_secret = get_shared_secret(e_device_key, &e_reader_private.into()).unwrap();
        let session_transcript = SessionTranscript180135(
            engaged.device_engagement.clone(),
            e_reader_key.clone(),
            engaged.handover.clone(),
        );
        let sk_reader = derive_session_key(
            &shared_secret,
            &Tag24::new(session_transcript.clone()).unwrap(),
            true,
        )
        .unwrap();

        let items_request = |doc_type: &str| {
            Tag24::new(device_request::ItemsRequest::new(
                doc_type,
                device_request::Namespaces::new(
                    "org.iso.18013.5.1".to_string(),
                    DataElements::new("given_name".to_string(), false),
                ),
            ))
            .unwrap()
        };

        let sign = |pki: &ReaderPki, items_request: &Tag24<device_request::ItemsRequest>| {
            let detached = isomdl::cbor::to_vec(
                &Tag24::new(isomdl::presentation::reader::ReaderAuthentication(
                    "ReaderAuthentication".into(),
                    session_transcript.clone(),
                    items_request.clone(),
                ))
                .unwrap(),
            )
            .unwrap();
            let x5chain = X5Chain::builder()
                .with_certificate(pki.leaf.clone())
                .unwrap()
                .build()
                .unwrap();
            let prepared = isomdl::cose::sign1::PreparedCoseSign1::new(
                coset::CoseSign1Builder::new()
                    .protected(
                        coset::HeaderBuilder::new()
                            .algorithm(coset::iana::Algorithm::ES256)
                            .build(),
                    )
                    .unprotected(
                        coset::HeaderBuilder::new()
                            .value(X5CHAIN_COSE_HEADER_LABEL, x5chain.into_cbor())
                            .build(),
                    ),
                Some(&detached),
                None,
                false,
            )
            .unwrap();
            let signature: p256::ecdsa::Signature = pki.leaf_key.sign(prepared.signature_payload());
            prepared.finalize(signature.to_vec())
        };

        let doc_requests: Vec<DocRequest> = doc_requests
            .iter()
            .map(|(doc_type, signer)| {
                let items_request = items_request(doc_type);
                DocRequest {
                    reader_auth: signer.map(|pki| sign(pki, &items_request)),
                    items_request,
                }
            })
            .collect();
        // isomdl does not verify readerAuthAll, so what it signs does not matter here.
        let reader_auth_all =
            reader_auth_all.map(|pki| NonEmptyVec::new(sign(pki, &doc_requests[0].items_request)));

        let request = DeviceRequest {
            version: DeviceRequest::VERSION.to_string(),
            doc_requests: doc_requests.try_into().unwrap(),
            device_request_info: None,
            reader_auth_all,
        };
        let data =
            encrypt_reader_data(&sk_reader, &isomdl::cbor::to_vec(&request).unwrap(), &mut 0)
                .unwrap();
        isomdl::cbor::to_vec(&SessionEstablishment {
            e_reader_key,
            data: data.into(),
        })
        .unwrap()
    }

    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn reader_authentication_is_unavailable_before_a_request() {
        let session = holder_session(None).await;
        assert!(session.reader_authentication().is_err());
        assert_eq!(session.reader_name().unwrap(), "Unknown Reader");
    }

    /// Unsigned requests are still served (ISO/IEC 18013-5 7.2.1), even with trust anchors
    /// configured.
    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn a_request_without_reader_auth_is_unchecked() {
        let pki = ReaderPki::generate();
        let session = holder_session(Some(vec![pki.root_pem.clone()])).await;

        let items = session
            .handle_request(session_establishment(&session, None))
            .unwrap();

        assert_eq!(items.len(), 1);
        let reader_authentication = session.reader_authentication().unwrap();
        assert_eq!(
            reader_authentication.status,
            ReaderAuthenticationStatus::Unchecked
        );
        assert_eq!(reader_authentication.common_name, None);
        assert_eq!(session.reader_name().unwrap(), "Unknown Reader");
    }

    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn a_signed_request_without_trust_anchors_is_unchecked() {
        let pki = ReaderPki::generate();
        let session = holder_session(None).await;

        let items = session
            .handle_request(session_establishment(&session, Some(&pki)))
            .unwrap();

        assert_eq!(items.len(), 1);
        let reader_authentication = session.reader_authentication().unwrap();
        assert_eq!(
            reader_authentication.status,
            ReaderAuthenticationStatus::Unchecked
        );
        assert_eq!(reader_authentication.common_name, None);
        assert!(
            reader_authentication
                .errors
                .as_deref()
                .is_some_and(|e| e.contains("no reader trust anchors")),
            "{:?}",
            reader_authentication.errors
        );
        assert_eq!(session.reader_name().unwrap(), "Unknown Reader");
    }

    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn a_reader_chaining_to_a_trust_anchor_is_valid() {
        let pki = ReaderPki::generate();
        let session = holder_session(Some(vec![pki.root_pem.clone()])).await;

        session
            .handle_request(session_establishment(&session, Some(&pki)))
            .unwrap();

        assert_eq!(
            session.reader_authentication().unwrap(),
            ReaderAuthentication {
                status: ReaderAuthenticationStatus::Valid,
                common_name: Some(ReaderPki::READER_NAME.to_string()),
                errors: None,
            }
        );
        assert_eq!(session.reader_name().unwrap(), ReaderPki::READER_NAME);
    }

    /// The common name is read before the chain is checked, so an untrusted reader must not
    /// have it reported.
    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn a_reader_chaining_to_another_anchor_is_invalid() {
        let pki = ReaderPki::generate();
        let other = ReaderPki::generate();
        let session = holder_session(Some(vec![other.root_pem.clone()])).await;

        let items = session
            .handle_request(session_establishment(&session, Some(&pki)))
            .unwrap();

        assert_eq!(items.len(), 1, "requested items are not filtered");
        let reader_authentication = session.reader_authentication().unwrap();
        assert_eq!(
            reader_authentication.status,
            ReaderAuthenticationStatus::Invalid
        );
        assert_eq!(reader_authentication.common_name, None);
        assert!(reader_authentication.errors.is_some());
        assert_eq!(session.reader_name().unwrap(), "Unknown Reader");
    }

    /// The chain is trusted, but the ReaderAuth signature was made with another key.
    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn a_trusted_chain_with_a_bad_signature_is_invalid() {
        let pki = ReaderPki::generate();
        let other = ReaderPki::generate();
        let wrong_key = ReaderPki {
            root_pem: pki.root_pem.clone(),
            leaf: pki.leaf.clone(),
            leaf_key: other.leaf_key.clone(),
        };
        let session = holder_session(Some(vec![pki.root_pem.clone()])).await;

        let items = session
            .handle_request(session_establishment(&session, Some(&wrong_key)))
            .unwrap();

        assert_eq!(items.len(), 1, "requested items are not filtered");
        let reader_authentication = session.reader_authentication().unwrap();
        assert_eq!(
            reader_authentication.status,
            ReaderAuthenticationStatus::Invalid
        );
        assert_eq!(reader_authentication.common_name, None);
        assert!(
            reader_authentication
                .errors
                .as_deref()
                .is_some_and(|e| !e.is_empty()),
            "{:?}",
            reader_authentication.errors
        );
        assert_eq!(session.reader_name().unwrap(), "Unknown Reader");
    }

    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn a_malformed_trust_anchor_is_an_init_error() {
        let key_alias = KeyAlias(Uuid::new_v4().to_string());
        let key_manager = Arc::new(RustTestKeyManager::default());
        key_manager
            .generate_p256_signing_key(key_alias.clone())
            .await
            .unwrap();
        let mdoc = crate::mdl::util::generate_test_mdl(key_manager, key_alias).unwrap();

        let result = initialize_mdl_presentation_from_bytes(
            Arc::new(mdoc),
            Some(CentralClientDetails {
                service_uuid: Uuid::new_v4(),
            }),
            None,
            DeviceEngagementData::QR,
            Some(vec!["not a certificate".to_string()]),
        );

        assert!(matches!(result, Err(SessionError::Generic { .. })));
    }

    fn outcome(
        doc_type: &str,
        reader_auth_present: bool,
        common_name: Option<&str>,
        error: Option<&str>,
    ) -> DocRequestAuthenticationOutcome {
        DocRequestAuthenticationOutcome {
            items_request: device_request::ItemsRequest::new(
                doc_type,
                device_request::Namespaces::new(
                    "org.iso.18013.5.1".to_string(),
                    DataElements::new("given_name".to_string(), false),
                ),
            ),
            reader_auth_present,
            common_name: common_name.map(str::to_string),
            errors: error
                .map(|e| {
                    [(
                        "reader_authentication_errors".to_string(),
                        serde_json::json!([e]),
                    )]
                    .into_iter()
                    .collect()
                })
                .unwrap_or_default(),
            warnings: Default::default(),
        }
    }

    #[test]
    fn the_status_is_aggregated_over_the_doc_requests_for_the_doc_type() {
        let valid = outcome("a", true, Some("Reader"), None);
        let unsigned = outcome("a", false, None, None);
        let invalid = outcome("a", true, Some("Claimed"), Some("bad signature"));
        let other_invalid = outcome("b", true, Some("Claimed"), Some("bad signature"));
        let aggregate = |doc_requests: &[DocRequestAuthenticationOutcome]| {
            ReaderAuthentication::from_outcomes(doc_requests, "a", false, true)
        };

        let all_valid = aggregate(&[valid.clone(), valid.clone(), other_invalid.clone()]);
        assert_eq!(all_valid.status, ReaderAuthenticationStatus::Valid);
        assert_eq!(all_valid.common_name.as_deref(), Some("Reader"));
        assert_eq!(all_valid.errors, None);

        let partly_unsigned = aggregate(&[valid.clone(), unsigned.clone()]);
        assert_eq!(
            partly_unsigned.status,
            ReaderAuthenticationStatus::Unchecked
        );
        assert_eq!(partly_unsigned.common_name, None);

        let partly_invalid = aggregate(&[valid, unsigned, invalid]);
        assert_eq!(partly_invalid.status, ReaderAuthenticationStatus::Invalid);
        assert_eq!(partly_invalid.common_name, None);
        assert!(partly_invalid
            .errors
            .as_deref()
            .is_some_and(|e| e.contains("a: ") && e.contains("bad signature")));

        let none_for_the_doc_type = aggregate(&[other_invalid]);
        assert_eq!(
            none_for_the_doc_type.status,
            ReaderAuthenticationStatus::Unchecked
        );
        assert_eq!(none_for_the_doc_type.common_name, None);
    }

    #[test]
    fn reader_trust_anchors_are_validated_with_the_session_code() {
        let pki = ReaderPki::generate();
        assert!(validate_reader_trust_anchors(vec![]).is_ok());
        assert!(validate_reader_trust_anchors(vec![pki.root_pem.clone()]).is_ok());

        let Err(SessionError::Generic { value }) =
            validate_reader_trust_anchors(vec![pki.root_pem, "not a certificate".to_string()])
        else {
            panic!("a malformed trust anchor must be refused");
        };
        assert!(
            value.starts_with("Could not build the reader trust anchor registry: "),
            "{value}"
        );
    }

    /// The holder answers only the doc request for the doc type of its mdoc, so reader
    /// authentication is judged on that doc request, wherever it sits in the request.
    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn an_unsigned_doc_request_for_another_doc_type_does_not_count() {
        let pki = ReaderPki::generate();
        for doc_requests in [
            [(MDL, Some(&pki)), (OTHER_DOC_TYPE, None)],
            [(OTHER_DOC_TYPE, None), (MDL, Some(&pki))],
        ] {
            let session = holder_session(Some(vec![pki.root_pem.clone()])).await;

            session
                .handle_request(request(&session, &doc_requests, None))
                .unwrap();

            assert_eq!(
                session.reader_authentication().unwrap(),
                ReaderAuthentication {
                    status: ReaderAuthenticationStatus::Valid,
                    common_name: Some(ReaderPki::READER_NAME.to_string()),
                    errors: None,
                },
                "{:?}",
                doc_requests.map(|(doc_type, _)| doc_type)
            );
            assert_eq!(session.reader_name().unwrap(), ReaderPki::READER_NAME);
        }
    }

    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn the_name_comes_from_the_doc_request_the_holder_answers() {
        let mdl_reader = ReaderPki::named("mDL Reader");
        let other_reader = ReaderPki::named("Other Reader");
        let anchors = vec![mdl_reader.root_pem.clone(), other_reader.root_pem.clone()];
        for doc_requests in [
            [
                (OTHER_DOC_TYPE, Some(&other_reader)),
                (MDL, Some(&mdl_reader)),
            ],
            [
                (MDL, Some(&mdl_reader)),
                (OTHER_DOC_TYPE, Some(&other_reader)),
            ],
        ] {
            let session = holder_session(Some(anchors.clone())).await;

            session
                .handle_request(request(&session, &doc_requests, None))
                .unwrap();

            let reader_authentication = session.reader_authentication().unwrap();
            assert_eq!(
                reader_authentication.status,
                ReaderAuthenticationStatus::Valid
            );
            assert_eq!(
                reader_authentication.common_name.as_deref(),
                Some("mDL Reader")
            );
            assert_eq!(session.reader_name().unwrap(), "mDL Reader");
        }
    }

    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn a_request_without_the_presented_doc_type_is_unchecked() {
        let pki = ReaderPki::generate();
        let session = holder_session(Some(vec![pki.root_pem.clone()])).await;

        session
            .handle_request(request(&session, &[(OTHER_DOC_TYPE, Some(&pki))], None))
            .unwrap();

        let reader_authentication = session.reader_authentication().unwrap();
        assert_eq!(
            reader_authentication.status,
            ReaderAuthenticationStatus::Unchecked
        );
        assert_eq!(reader_authentication.common_name, None);
        assert!(
            reader_authentication
                .errors
                .as_deref()
                .is_some_and(|e| e.contains(MDL)),
            "{:?}",
            reader_authentication.errors
        );
        assert_eq!(session.reader_name().unwrap(), "Unknown Reader");
    }

    /// Several doc requests for the presented doc type: all of them must verify, and the name is
    /// reported only when they all carry the same one.
    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn doc_requests_for_the_same_doc_type_must_agree() {
        let reader_a = ReaderPki::named("Reader A");
        let reader_b = ReaderPki::named("Reader B");
        let anchors = vec![reader_a.root_pem.clone(), reader_b.root_pem.clone()];

        let session = holder_session(Some(anchors.clone())).await;
        session
            .handle_request(request(
                &session,
                &[(MDL, Some(&reader_a)), (MDL, Some(&reader_a))],
                None,
            ))
            .unwrap();
        let same_reader = session.reader_authentication().unwrap();
        assert_eq!(same_reader.status, ReaderAuthenticationStatus::Valid);
        assert_eq!(same_reader.common_name.as_deref(), Some("Reader A"));

        for doc_requests in [
            [(MDL, Some(&reader_a)), (MDL, Some(&reader_b))],
            [(MDL, Some(&reader_b)), (MDL, Some(&reader_a))],
        ] {
            let session = holder_session(Some(anchors.clone())).await;
            session
                .handle_request(request(&session, &doc_requests, None))
                .unwrap();
            let two_readers = session.reader_authentication().unwrap();
            assert_eq!(two_readers.status, ReaderAuthenticationStatus::Valid);
            assert_eq!(two_readers.common_name, None);
            assert_eq!(session.reader_name().unwrap(), "Unknown Reader");
        }

        for doc_requests in [
            [(MDL, Some(&reader_a)), (MDL, None)],
            [(MDL, None), (MDL, Some(&reader_a))],
        ] {
            let session = holder_session(Some(anchors.clone())).await;
            session
                .handle_request(request(&session, &doc_requests, None))
                .unwrap();
            let partly_unsigned = session.reader_authentication().unwrap();
            assert_eq!(
                partly_unsigned.status,
                ReaderAuthenticationStatus::Unchecked
            );
            assert_eq!(partly_unsigned.common_name, None);
        }
    }

    /// `errors` says why the status is not `Valid`, also when the doc request carries no
    /// signature.
    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn an_unsigned_request_reports_why_it_is_unchecked() {
        let pki = ReaderPki::generate();
        for anchors in [Some(vec![pki.root_pem.clone()]), None] {
            let session = holder_session(anchors.clone()).await;

            session
                .handle_request(session_establishment(&session, None))
                .unwrap();

            let reader_authentication = session.reader_authentication().unwrap();
            assert_eq!(
                reader_authentication.status,
                ReaderAuthenticationStatus::Unchecked
            );
            assert!(
                reader_authentication
                    .errors
                    .as_deref()
                    .is_some_and(|e| e.contains("does not contain reader auth")),
                "{anchors:?}: {:?}",
                reader_authentication.errors
            );
        }
    }

    /// A request signed as a whole (readerAuthAll) is told apart from an unsigned one.
    #[test_log::test(tokio::test(flavor = "multi_thread"))]
    async fn a_request_signed_with_reader_auth_all_is_reported_as_such() {
        let pki = ReaderPki::generate();
        let session = holder_session(Some(vec![pki.root_pem.clone()])).await;

        session
            .handle_request(request(&session, &[(MDL, None)], Some(&pki)))
            .unwrap();

        let reader_authentication = session.reader_authentication().unwrap();
        assert_eq!(
            reader_authentication.status,
            ReaderAuthenticationStatus::Unchecked
        );
        assert_eq!(reader_authentication.common_name, None);
        assert_eq!(
            reader_authentication.errors.as_deref(),
            Some(
                "org.iso.18013.5.1.mDL: the reader signed the whole request (readerAuthAll), \
                 and the SDK cannot verify that signature yet"
            )
        );
    }
}
