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
        x509::trust_anchor::TrustAnchorRegistry,
        BleOptions, DeviceRetrievalMethod, SessionEstablishment,
    },
    presentation::device::{self, SessionManagerInit},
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
///
/// Returns:
/// A Result, with the `Ok` containing a tuple consisting of an enum representing
/// the state of the presentation, a String containing the QR code URI, and a
/// String containing the BLE ident.
///
#[uniffi::export(async_runtime = "tokio")]
pub async fn initialize_mdl_presentation(
    mdoc_id: Uuid,
    uuid: Uuid,
    engagement: DeviceEngagementData,
    storage_manager: Arc<dyn StorageManagerInterface>,
) -> Result<MdlPresentationSession, SessionError> {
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
    let documents = NonEmptyMap::new(mdoc.doctype(), mdoc.document().clone());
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
///
/// Note: At least one engagement mode must be provided.
///
/// Returns:
/// A Result, with the `Ok` containing a tuple consisting of an enum representing
/// the state of the presentation, a String containing the QR code URI, and a
/// String containing the BLE ident.
///
#[uniffi::export]
pub fn initialize_mdl_presentation_from_bytes(
    mdoc: Arc<Mdoc>,
    central_client_mode: Option<CentralClientDetails>,
    peripheral_server_mode: Option<PeripheralServerDetails>,
    engagement: DeviceEngagementData,
) -> Result<MdlPresentationSession, SessionError> {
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
    let documents = NonEmptyMap::new(mdoc.doctype(), mdoc.document().clone());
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
        ble_ident,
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
    pub ble_ident: Vec<u8>,
}

#[derive(uniffi::Object, Clone)]
struct InProcessRecord {
    session: device::SessionManager,
    items_request: device::RequestedItems,
    reader_common_name: Option<String>,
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
            // Not caller-configurable, unlike the reader side: the profile governs reader
            // authentication, and the registry passed below is empty, so no reader can
            // authenticate whatever profile is chosen. A profile parameter here would be a knob
            // with no observable effect until holder-side reader CA trust anchors are
            // configurable, which is a separate change.
            let profiles = profile::ProfileSelection::AnyDocTypeAsMdl;
            super::block_on(engaged.process_session_establishment(
                session_establishment,
                TrustAnchorRegistry::default(),
                &profiles,
                &(),
            ))
            .map_err(|e| RequestError::Generic {
                value: format!("Could not process process session establishment: {e:?}"),
            })?
        };

        // `requested_items()`, not `authenticated_requested_items()`: the trust anchor registry
        // passed above is empty, so no reader can ever authenticate and the authenticated variant
        // would always be empty -- the holder would disclose nothing at all. Filtering on reader
        // authentication only becomes meaningful once a reader CA trust list is configured.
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
        // Reader authentication doesn't raise errors to avoid breaking changes, but also because
        // we do not currently ask for a trust list of reader CAs (so verification will always fail)
        for doc_request in &items_requests.doc_requests {
            if !doc_request.is_reader_authenticated() {
                if doc_request.reader_auth_present {
                    warn!("Request authentication was invalid");
                } else {
                    warn!("Request authentication was unchecked");
                }
            }
        }

        let mut in_process = self.in_process.lock().map_err(|_| RequestError::Generic {
            value: "Could not lock mutex".to_string(),
        })?;

        *in_process = Some(InProcessRecord {
            session: session_manager,
            items_request: requested_items.clone(),
            // Read from the certificate before its signature is verified, so this names who the
            // request claims to be from. Taken per doc request now that `readerAuth` is per
            // `DocRequest`; the first is the one this single-credential flow answers.
            reader_common_name: items_requests
                .doc_requests
                .first()
                .and_then(|doc_request| doc_request.common_name.clone()),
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

    /// Return the Reader common name, if available from the session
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
            .and_then(|r| r.reader_common_name.clone())
            .unwrap_or("Unknown Reader".into()))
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
}
