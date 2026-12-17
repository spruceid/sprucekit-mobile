#![allow(deprecated)]

use super::dynamic_credential::{
    DynamicCredentialOffer, DynamicCredentialProvider, PresentationBinding,
};
use super::error::OID4VPError;
use super::field_path;
use super::presentation::{PresentationError, PresentationOptions, PresentationSigner};
use super::verifier_trust::VerifierAuthentication;
use crate::credential::{Credential, ParsedCredential, PresentableCredential};

use std::collections::{HashMap, HashSet};
use std::fmt::Debug;
use std::sync::{Arc, RwLock};

use base64::{engine::general_purpose::URL_SAFE, Engine as _};
use itertools::Itertools;
use openid4vp::core::authorization_request::parameters::ResponseMode;
use openid4vp::core::authorization_request::AuthorizationRequestObject;
use openid4vp::core::dcql_query::{DcqlCredentialClaimsQueryPath, DcqlQuery};
use openid4vp::core::response::parameters::{VpToken, VpTokenItem};
use openid4vp::core::response::{AuthorizationResponse, UnencodedAuthorizationResponse};
use uuid::Uuid;

/// Type alias for mapping credential query ids to matching credentials
/// stored in the VDC collection. This mapping is used to provide a
/// shared state between native code and the rust code, to select
/// the appropriate credentials for a given credential query.
pub type CredentialQueryCredentialMap = HashMap<String, Vec<Credential>>;

/// A clonable and thread-safe reference to the credential query credential map.
pub type CredentialQueryCredentialMapRef = Arc<RwLock<CredentialQueryCredentialMap>>;

/// A clonable and thread-safe reference to the selected credential map.
pub type SelectedCredentialMapRef = Arc<RwLock<HashMap<String, Vec<Uuid>>>>;

#[derive(uniffi::Error, thiserror::Error, Debug)]
pub enum PermissionRequestError {
    /// Permission denied for requested presentation.
    #[error("Permission denied for requested presentation.")]
    PermissionDenied,

    /// No credentials found matching the DCQL query.
    #[error("No credentials found matching the DCQL query.")]
    NoCredentialsFound,

    /// Credential not found for credential query id.
    #[error("Credential not found for credential query id: {0}")]
    CredentialNotFound(String),

    /// Credential query not found for credential query id.
    #[error("Credential query not found for credential query id: {0}")]
    CredentialQueryNotFound(String),

    /// Invalid selected credential for requested field. Selected
    /// credential does not match optional credentials.
    #[error("Selected credential type, {0}, does not match requested credential types: {1}")]
    InvalidSelectedCredential(String, String),

    /// Credential Presentation Error
    ///
    /// failed to present the credential.
    #[error("Credential Presentation Error: {0}")]
    CredentialPresentation(String),

    #[error("Failed to obtain permission request read/write lock: {0}")]
    RwLock(String),

    #[error("Failed to cryptographically sign verifiable presentation: {0}")]
    PresentationSigning(String),

    #[error("Invalid or Missing Cryptographic Suite: {0}")]
    CryptographicSuite(String),

    #[error("Invalid Verification Method Identifier: {0}")]
    VerificationMethod(String),

    #[error(transparent)]
    Presentation(#[from] PresentationError),
}

#[derive(Debug, uniffi::Object)]
pub struct RequestedField {
    /// A unique ID for the requested field
    pub(crate) id: Uuid,
    pub(crate) name: Option<String>,
    pub(crate) path: String,
    pub(crate) required: bool,
    pub(crate) retained: bool,
    pub(crate) purpose: Option<String>,
    pub(crate) credential_query_id: String,
    // the `raw_field` represents the actual field
    // being selected by the DCQL claims query path
    pub(crate) raw_fields: Vec<serde_json::Value>,
}

impl RequestedField {
    /// Create a new RequestedField from DCQL claims query
    pub fn from_dcql_claims(
        credential_query_id: String,
        path: Vec<String>,
        raw_fields: Vec<serde_json::Value>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: None,
            path: path.into_iter().map(|v| URL_SAFE.encode(v)).join(","),
            required: true, // DCQL claims are required by default
            retained: false,
            purpose: None,
            credential_query_id,
            raw_fields,
        }
    }

    /// Create a new RequestedField from DCQL claims query with an explicit name
    pub fn from_dcql_claims_with_name(
        credential_query_id: String,
        path: Vec<String>,
        raw_fields: Vec<serde_json::Value>,
        name: Option<String>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            name,
            path: path.into_iter().map(|v| URL_SAFE.encode(v)).join(","),
            required: true, // DCQL claims are required by default
            retained: false,
            purpose: None,
            credential_query_id,
            raw_fields,
        }
    }

    /// Create a new RequestedField from a DCQL claims path pointer. The
    /// `path` encoding keeps `null` components (see
    /// [`field_path::encode_field_path`]), so a selected field resolves back
    /// to every claim it names.
    pub(crate) fn from_dcql_claim_path(
        credential_query_id: String,
        path: &[DcqlCredentialClaimsQueryPath],
        raw_fields: Vec<serde_json::Value>,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: Some(Self::dcql_display_name(path)),
            path: field_path::encode_field_path(path),
            required: true, // DCQL claims are required by default
            retained: false,
            purpose: None,
            credential_query_id,
            raw_fields,
        }
    }

    /// The display name of a claims path pointer: its keys and indices
    /// joined by dots, `null` components left out.
    fn dcql_display_name(path: &[DcqlCredentialClaimsQueryPath]) -> String {
        path.iter()
            .filter_map(|component| match component {
                DcqlCredentialClaimsQueryPath::String(key) => Some(key.clone()),
                DcqlCredentialClaimsQueryPath::Integer(index) => Some(index.to_string()),
                DcqlCredentialClaimsQueryPath::Null => None,
            })
            .collect::<Vec<_>>()
            .join(".")
    }
}

/// Public methods for the RequestedField struct.
#[uniffi::export]
impl RequestedField {
    /// Return the unique ID for the request field.
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Return the credential query id the requested field belongs to
    pub fn credential_query_id(&self) -> String {
        self.credential_query_id.clone()
    }

    /// Return the field name
    pub fn name(&self) -> Option<String> {
        self.name.clone()
    }

    /// Return the JsonPath of the field
    pub fn path(&self) -> String {
        self.path.clone()
    }

    /// Return the field required status
    pub fn required(&self) -> bool {
        self.required
    }

    /// Return the field retained status
    pub fn retained(&self) -> bool {
        self.retained
    }

    /// Return the purpose of the requested field.
    pub fn purpose(&self) -> Option<String> {
        self.purpose.clone()
    }

    /// Return the stringified JSON raw fields.
    pub fn raw_fields(&self) -> Vec<String> {
        self.raw_fields
            .iter()
            .filter_map(|value| serde_json::to_string(value).ok())
            .collect()
    }
}

/// A group of credentials that match a specific credential query.
///
/// This struct is used to group credentials by their credential_query_id,
/// allowing the UI to display credentials in sections based on what the
/// verifier is requesting.
#[derive(Debug, Clone, uniffi::Record)]
pub struct CredentialQueryGroup {
    /// The credential query ID from the DCQL query.
    pub credential_query_id: String,
    /// The list of credentials that match this credential query.
    pub credentials: Vec<Arc<PresentableCredential>>,
}

/// A requirement that the user must satisfy by selecting credentials.
///
/// When `credential_sets` is present in the DCQL query, each credential_set
/// becomes a requirement. When absent, each credential_query is a requirement.
///
/// Within a requirement, multiple credential queries may be alternatives (OR),
/// meaning the user only needs to select ONE credential to satisfy the requirement.
#[derive(Debug, Clone, uniffi::Record)]
pub struct CredentialRequirement {
    /// A display-friendly name for this requirement section.
    /// Derived from the credential query IDs.
    pub display_name: String,
    /// Whether this requirement is mandatory.
    pub required: bool,
    /// The credential query IDs that can satisfy this requirement (OR relationship).
    pub credential_query_ids: Vec<String>,
    /// All credentials that can satisfy this requirement.
    /// User should select ONE credential from this list.
    pub credentials: Vec<Arc<PresentableCredential>>,
}

#[derive(Clone, uniffi::Object)]
pub struct PermissionRequest {
    pub(crate) dcql_query: DcqlQuery,
    pub(crate) credentials: Vec<Arc<PresentableCredential>>,
    pub(crate) request: AuthorizationRequestObject,
    pub(crate) signer: Arc<Box<dyn PresentationSigner>>,
    /// Signing key id used for credentials with no `key_alias`.
    pub(crate) key_id: String,
    pub(crate) context_map: Option<HashMap<String, String>>,
    pub(crate) keystore: Option<Arc<dyn crate::crypto::KeyStore>>,
    /// Dynamic credential offers surfaced by the holder's
    /// [`DynamicCredentialProvider`]s for this request. Exposed via
    /// [`PermissionRequest::dynamic_offers`], kept separate from
    /// [`PermissionRequest::credentials`] (which stays stored-only).
    pub(crate) dynamic_offers: Vec<DynamicCredentialOffer>,
    /// Map from a [`DynamicCredentialOffer::offer_id`] to the provider that
    /// produced it, used to mint the offer when building the response.
    pub(crate) offer_providers: HashMap<String, Arc<dyn DynamicCredentialProvider>>,
    /// How the verifier behind `request` was authenticated. See
    /// [`PermissionRequest::verifier_authentication`].
    pub(crate) verifier_authentication: VerifierAuthentication,
}

impl std::fmt::Debug for PermissionRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PermissionRequest")
            .field("dcql_query", &self.dcql_query)
            .field("credentials", &self.credentials)
            .field("request", &self.request)
            .field("context_map", &self.context_map)
            .field("keystore", &self.keystore.as_ref().map(|_| "KeyStore"))
            .field("verifier_authentication", &self.verifier_authentication)
            .finish()
    }
}

impl PermissionRequest {
    /// The verifier is reported as not authenticated
    /// ([`VerifierAuthentication::X509Unverified`] for an X.509 prefix), as
    /// this constructor does not know whether `request` was verified.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        dcql_query: DcqlQuery,
        credentials: Vec<Arc<PresentableCredential>>,
        request: AuthorizationRequestObject,
        signer: Arc<Box<dyn PresentationSigner>>,
        key_id: String,
        context_map: Option<HashMap<String, String>>,
        keystore: Option<Arc<dyn crate::crypto::KeyStore>>,
    ) -> Arc<Self> {
        let verifier_authentication = VerifierAuthentication::unauthenticated(
            request.client_id_scheme().map(|scheme| scheme.0.as_str()),
        );
        Arc::new(Self {
            dcql_query,
            credentials,
            request,
            signer,
            key_id,
            context_map,
            keystore,
            dynamic_offers: vec![],
            offer_providers: HashMap::new(),
            verifier_authentication,
        })
    }

    /// Like [`PermissionRequest::new`], but additionally carries the dynamic
    /// credential offers surfaced for this request and the map from each
    /// offer's id to the provider that can mint it, and how the verifier was
    /// authenticated.
    ///
    /// Crate-internal; the public surface is unchanged.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with_offers(
        dcql_query: DcqlQuery,
        credentials: Vec<Arc<PresentableCredential>>,
        request: AuthorizationRequestObject,
        signer: Arc<Box<dyn PresentationSigner>>,
        key_id: String,
        context_map: Option<HashMap<String, String>>,
        keystore: Option<Arc<dyn crate::crypto::KeyStore>>,
        dynamic_offers: Vec<DynamicCredentialOffer>,
        offer_providers: HashMap<String, Arc<dyn DynamicCredentialProvider>>,
        verifier_authentication: VerifierAuthentication,
    ) -> Arc<Self> {
        Arc::new(Self {
            dcql_query,
            credentials,
            request,
            signer,
            key_id,
            context_map,
            keystore,
            dynamic_offers,
            offer_providers,
            verifier_authentication,
        })
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl PermissionRequest {
    /// Return the filtered list of credentials that matched
    /// the DCQL query.
    pub fn credentials(&self) -> Vec<Arc<PresentableCredential>> {
        self.credentials.clone()
    }

    /// Return the requested fields for a given credential.
    ///
    /// NOTE: This will return only the requested fields for a given credential.
    pub fn requested_fields(
        &self,
        credential: &Arc<PresentableCredential>,
    ) -> Vec<Arc<RequestedField>> {
        ParsedCredential {
            inner: credential.inner.clone(),
        }
        .requested_fields_dcql(&self.dcql_query, &credential.credential_query_id)
    }

    /// Return the dynamic (mintable) credential offers surfaced for this
    /// request by the holder's [`DynamicCredentialProvider`]s.
    ///
    /// These are separate from [`Self::credentials`], which lists only stored
    /// credentials. The UI can present these offers for explicit user opt-in;
    /// selected offers are passed to
    /// [`Self::create_permission_response_with_offers`].
    pub fn dynamic_offers(&self) -> Vec<DynamicCredentialOffer> {
        self.dynamic_offers.clone()
    }

    /// Return the client ID for the authorization request.
    ///
    /// This can be used by the user interface to show who
    /// is requesting the presentation from the wallet holder.
    pub fn client_id(&self) -> Option<String> {
        self.request.client_id().map(|id| id.0.clone())
    }

    /// How the verifier named by [`Self::client_id`] was authenticated.
    ///
    /// Only [`VerifierAuthentication::X509TrustedChain`] means an X.509
    /// `client_id` was checked against the holder's trusted verifier roots.
    /// Show [`VerifierAuthentication::X509Unverified`] as an unauthenticated
    /// verifier.
    pub fn verifier_authentication(&self) -> VerifierAuthentication {
        self.verifier_authentication
    }

    /// Return the domain name of the redirect URI.
    ///
    /// This can be used by the user interface to show where
    /// the presentation will be sent. It may also be used to show
    /// the domain name of the verifier as an alternative to the client_id.
    pub fn domain(&self) -> Option<String> {
        self.request.return_uri().domain().map(ToOwned::to_owned)
    }

    /// Construct a new permission response for the given credential.
    pub async fn create_permission_response(
        &self,
        selected_credentials: Vec<Arc<PresentableCredential>>,
        selected_fields: Vec<Vec<String>>,
        response_options: ResponseOptions,
    ) -> Result<Arc<PermissionResponse>, OID4VPError> {
        log::debug!("Creating Permission Response");

        // Ensure that the selected credentials are not empty.
        if selected_credentials.is_empty() {
            return Err(PermissionRequestError::InvalidSelectedCredential(
                "No selected credentials".to_string(),
                "DCQL query credentials".to_string(),
            )
            .into());
        }

        // Ensure that there are selected fields for all credentials.
        if selected_fields.len() != selected_credentials.len() {
            return Err(PermissionRequestError::InvalidSelectedCredential(
                "Selected credentials length must match selected fields length".to_string(),
                "DCQL query credentials".to_string(),
            )
            .into());
        }

        let selected_query_ids = || {
            selected_credentials
                .iter()
                .map(|credential| credential.credential_query_id.as_str())
        };
        self.ensure_multiple_allowed(selected_query_ids())?;
        self.ensure_credential_selection(selected_query_ids())?;

        let (selected_credentials, vp_token_map) = self
            .build_stored_vp_token(selected_credentials, selected_fields, &response_options)
            .await?;

        let vp_token = VpToken(vp_token_map);

        Ok(Arc::new(PermissionResponse {
            selected_credentials,
            dcql_query: self.dcql_query.clone(),
            authorization_request: self.request.clone(),
            vp_token,
            options: response_options,
        }))
    }

    /// Construct a permission response that includes both stored credentials and
    /// dynamic (mintable) credential offers.
    ///
    /// The stored `vp_token` is built exactly as in
    /// [`Self::create_permission_response`]. Then, for each selected offer, the
    /// owning [`DynamicCredentialProvider`] (looked up by `offer_id`) is asked to
    /// [`mint`] the credential, bound to this presentation's nonce/client_id, and
    /// the resulting item is inserted under the offer's `credential_query_id`.
    ///
    /// `selected_offers` must be a subset of [`Self::dynamic_offers`]. Either
    /// `selected_credentials` or `selected_offers` (or both) may be non-empty.
    ///
    /// [`mint`]: DynamicCredentialProvider::mint
    pub async fn create_permission_response_with_offers(
        &self,
        selected_credentials: Vec<Arc<PresentableCredential>>,
        selected_fields: Vec<Vec<String>>,
        selected_offers: Vec<DynamicCredentialOffer>,
        response_options: ResponseOptions,
    ) -> Result<Arc<PermissionResponse>, OID4VPError> {
        log::debug!("Creating Permission Response (with dynamic offers)");

        // At least one of stored credentials or dynamic offers must be selected.
        if selected_credentials.is_empty() && selected_offers.is_empty() {
            return Err(PermissionRequestError::InvalidSelectedCredential(
                "No selected credentials or offers".to_string(),
                "DCQL query credentials".to_string(),
            )
            .into());
        }

        // Ensure that there are selected fields for all stored credentials.
        if selected_fields.len() != selected_credentials.len() {
            return Err(PermissionRequestError::InvalidSelectedCredential(
                "Selected credentials length must match selected fields length".to_string(),
                "DCQL query credentials".to_string(),
            )
            .into());
        }

        // Only offers this request surfaced, under their own query.
        if let Some(offer) = selected_offers.iter().find(|offer| {
            !self.dynamic_offers.iter().any(|surfaced| {
                surfaced.offer_id == offer.offer_id
                    && surfaced.credential_query_id == offer.credential_query_id
            })
        }) {
            return Err(PermissionRequestError::InvalidSelectedCredential(
                format!("dynamic offer {}", offer.offer_id),
                "dynamic offers of this request".to_string(),
            )
            .into());
        }

        // Offers share the queries' `vp_token` entries, so they count too.
        let selected_query_ids = || {
            selected_credentials
                .iter()
                .map(|credential| credential.credential_query_id.as_str())
                .chain(
                    selected_offers
                        .iter()
                        .map(|offer| offer.credential_query_id.as_str()),
                )
        };
        self.ensure_multiple_allowed(selected_query_ids())?;
        self.ensure_credential_selection(selected_query_ids())?;

        // Build the stored-credential vp_token exactly like the existing path.
        let (selected_credentials, mut vp_token_map) = self
            .build_stored_vp_token(selected_credentials, selected_fields, &response_options)
            .await?;

        // Mint each selected dynamic offer, bound to this presentation. The
        // nonce/client_id are sourced identically to the stored response build.
        let options = self.presentation_options(self.key_id.clone(), &response_options);
        let binding = PresentationBinding {
            nonce: options.nonce().to_owned(),
            client_id: options.audience().cloned().ok_or_else(|| {
                OID4VPError::from(PermissionRequestError::CredentialPresentation(
                    "request is missing a client_id for the presentation binding".to_string(),
                ))
            })?,
        };

        for offer in &selected_offers {
            let provider = self.offer_providers.get(&offer.offer_id).ok_or_else(|| {
                OID4VPError::from(PermissionRequestError::CredentialPresentation(format!(
                    "no dynamic credential provider for offer id {}",
                    offer.offer_id
                )))
            })?;

            let minted = provider
                .issue(offer.offer_id.clone(), binding.clone())
                .await
                .map_err(|e| {
                    OID4VPError::from(PermissionRequestError::CredentialPresentation(format!(
                        "dynamic credential mint failed: {e}"
                    )))
                })?;

            vp_token_map
                .entry(offer.credential_query_id.clone())
                .or_default()
                .push(VpTokenItem::String(minted.vp_token_item));
        }

        let vp_token = VpToken(vp_token_map);

        Ok(Arc::new(PermissionResponse {
            selected_credentials,
            dcql_query: self.dcql_query.clone(),
            authorization_request: self.request.clone(),
            vp_token,
            options: response_options,
        }))
    }

    /// Return the purpose of the presentation request.
    /// Note: In OID4VP v1.0, the purpose field is not part of the DCQL credential set query.
    /// This method is kept for API compatibility but always returns None.
    pub fn purpose(&self) -> Option<String> {
        // Purpose is not available in OID4VP v1.0 DCQL specification
        None
    }

    /// Return whether the DCQL query is requesting
    /// multiple credentials to satisfy the presentation.
    ///
    /// Will return true IFF multiple credential queries exist
    /// in the DCQL query.
    pub fn is_multi_credential_selection(&self) -> bool {
        self.dcql_query.credentials().len() > 1
    }

    /// Returns boolean whether the DCQL query
    /// matches multiple credentials of the same type that
    /// can satisfy the request.
    pub fn is_multi_credential_matching(&self) -> bool {
        // Group credentials by credential_query_id and check if any group has multiple credentials
        let mut query_counts: HashMap<&String, usize> = HashMap::new();
        for cred in &self.credentials {
            *query_counts.entry(&cred.credential_query_id).or_insert(0) += 1;
        }
        query_counts.values().any(|&count| count > 1)
    }

    /// Return credentials grouped by their credential_query_id.
    ///
    /// This method returns a list of `CredentialQueryGroup` structs, each containing
    /// a credential_query_id and the list of credentials that match that query.
    /// The groups are ordered according to the DCQL query's credential order.
    pub fn credentials_grouped_by_query(&self) -> Vec<CredentialQueryGroup> {
        // Get the credential query IDs in order from the DCQL query
        let query_ids: Vec<String> = self
            .dcql_query
            .credentials()
            .iter()
            .map(|c| c.id().to_string())
            .collect();

        // Group credentials by their credential_query_id
        let mut grouped: HashMap<String, Vec<Arc<PresentableCredential>>> = HashMap::new();
        for cred in &self.credentials {
            grouped
                .entry(cred.credential_query_id.clone())
                .or_default()
                .push(cred.clone());
        }

        // Return groups in the order defined by the DCQL query
        query_ids
            .into_iter()
            .filter_map(|query_id| {
                grouped
                    .remove(&query_id)
                    .map(|credentials| CredentialQueryGroup {
                        credential_query_id: query_id,
                        credentials,
                    })
            })
            .collect()
    }

    /// Return the list of credential query IDs from the DCQL query.
    ///
    /// This is useful for understanding how many distinct credential types
    /// are being requested by the verifier.
    pub fn credential_query_ids(&self) -> Vec<String> {
        self.dcql_query
            .credentials()
            .iter()
            .map(|c| c.id().to_string())
            .collect()
    }

    /// Return credential requirements that the user must satisfy.
    ///
    /// This method respects the DCQL query's `credential_sets` if present.
    /// A Credential Set Query whose options each name one credential query
    /// becomes a single requirement, its options being alternatives (OR).
    /// When an option names several credential queries, all of which must be
    /// returned together (AND, OID4VP 1.0 §6.4.2), the first option the
    /// wallet can satisfy is chosen (the first option if none can be), and
    /// each of its credential queries becomes its own requirement.
    ///
    /// If `credential_sets` is absent, each credential query becomes its own requirement.
    ///
    /// The user should select ONE credential per requirement to satisfy the presentation.
    pub fn credential_requirements(&self) -> Vec<CredentialRequirement> {
        // Group credentials by their credential_query_id
        let mut creds_by_query: HashMap<String, Vec<Arc<PresentableCredential>>> = HashMap::new();
        for cred in &self.credentials {
            creds_by_query
                .entry(cred.credential_query_id.clone())
                .or_default()
                .push(cred.clone());
        }

        let single_query_requirement = |query_id: &String, required: bool| CredentialRequirement {
            display_name: Self::format_display_name(std::slice::from_ref(query_id)),
            required,
            credential_query_ids: vec![query_id.clone()],
            credentials: creds_by_query.get(query_id).cloned().unwrap_or_default(),
        };

        let Some(credential_sets) = self.dcql_query.credential_sets() else {
            // No credential_sets: each credential query is its own requirement
            return self
                .dcql_query
                .credentials()
                .iter()
                .map(|query| single_query_requirement(&query.id().to_string(), true))
                .collect();
        };

        let available = self.available_query_ids();

        credential_sets
            .iter()
            .flat_map(|cred_set| {
                if cred_set.options().iter().any(|option| option.len() > 1) {
                    // An AND option: list the queries of the option to return.
                    let option = cred_set
                        .options()
                        .iter()
                        .find(|option| option.iter().all(|id| available.contains(id.as_str())))
                        .unwrap_or(&cred_set.options()[0]);
                    return option
                        .iter()
                        .map(|query_id| single_query_requirement(query_id, cred_set.is_required()))
                        .collect::<Vec<_>>();
                }

                // Each option names one credential query: they are alternatives.
                let credential_query_ids: Vec<String> = cred_set
                    .options()
                    .iter()
                    .flat_map(|option| option.iter().cloned())
                    .collect();

                // Collect all credentials that match any of these query IDs
                // Use a seen set to deduplicate by credential ID (same credential may match multiple queries)
                let mut seen_ids = HashSet::new();
                let credentials: Vec<Arc<PresentableCredential>> = credential_query_ids
                    .iter()
                    .filter_map(|query_id| creds_by_query.get(query_id))
                    .flatten()
                    .filter(|cred| seen_ids.insert(cred.as_parsed_credential().id()))
                    .cloned()
                    .collect();

                // Generate display name from query IDs
                let display_name = Self::format_display_name(&credential_query_ids);

                vec![CredentialRequirement {
                    display_name,
                    required: cred_set.is_required(),
                    credential_query_ids,
                    credentials,
                }]
            })
            .collect()
    }
}

impl PermissionRequest {
    /// Return the DCQL query associated with the authorization request.
    pub fn dcql_query(&self) -> &DcqlQuery {
        &self.dcql_query
    }

    /// Build the `PresentationOptions` used when constructing a verifiable
    /// presentation for this request, pinned to the signing key `key_id`.
    fn presentation_options<'a>(
        &'a self,
        key_id: String,
        response_options: &'a ResponseOptions,
    ) -> PresentationOptions<'a> {
        PresentationOptions {
            request: &self.request,
            signer: self.signer.clone(),
            key_id,
            context_map: self.context_map.clone(),
            response_options,
            keystore: self.keystore.clone(),
            require_holder_binding: true,
            query_has_claims: true,
        }
    }

    fn ensure_multiple_allowed<'a>(
        &self,
        credential_query_ids: impl Iterator<Item = &'a str>,
    ) -> Result<(), OID4VPError> {
        self.dcql_query
            .check_multiple(credential_query_ids)
            .map_err(|e| PermissionRequestError::CredentialPresentation(e.to_string()).into())
    }

    /// The credential query ids with a stored credential or a dynamic offer.
    fn available_query_ids(&self) -> HashSet<&str> {
        self.credentials
            .iter()
            .map(|credential| credential.credential_query_id.as_str())
            .chain(
                self.dynamic_offers
                    .iter()
                    .map(|offer| offer.credential_query_id.as_str()),
            )
            .collect()
    }

    /// Reject a selection that does not satisfy the DCQL query
    /// (OID4VP 1.0 §6.4.2): see [`credential_selection_error`].
    fn ensure_credential_selection<'a>(
        &self,
        credential_query_ids: impl Iterator<Item = &'a str>,
    ) -> Result<(), OID4VPError> {
        let selected: HashSet<&str> = credential_query_ids.collect();
        match credential_selection_error(&self.dcql_query, &selected) {
            Some(error) => Err(PermissionRequestError::InvalidSelectedCredential(
                error,
                "DCQL query credentials".to_string(),
            )
            .into()),
            None => Ok(()),
        }
    }

    /// Reject a selected credential that is not one this request matched
    /// for its credential query: "Credentials not matching the respective
    /// constraints expressed within credentials MUST NOT be returned"
    /// (OID4VP 1.0 §6.4.2).
    fn ensure_matched(&self, credential: &PresentableCredential) -> Result<(), OID4VPError> {
        let id = credential.as_parsed_credential().id();
        let matched = self.credentials.iter().any(|matched| {
            matched.credential_query_id == credential.credential_query_id
                && matched.as_parsed_credential().id() == id
        });

        if !matched {
            return Err(PermissionRequestError::InvalidSelectedCredential(
                format!("credential {id}"),
                format!(
                    "credentials matching credential query {}",
                    credential.credential_query_id
                ),
            )
            .into());
        }

        Ok(())
    }

    /// Reject selected fields other than the requested ones, and a selection
    /// missing a required one.
    ///
    /// The wallet "MUST NOT send selectively disclosable claims that have
    /// not been selected" (OID4VP 1.0 §6.4), and when it "cannot deliver all
    /// claims requested", it "MUST NOT return the respective Credential"
    /// (§6.4.1).
    fn ensure_requested_fields(
        &self,
        credential: &Arc<PresentableCredential>,
        selected_fields: &[String],
    ) -> Result<(), OID4VPError> {
        let requested = self.requested_fields(credential);

        if let Some(field) = selected_fields
            .iter()
            .find(|field| !requested.iter().any(|requested| &requested.path == *field))
        {
            return Err(PermissionRequestError::CredentialPresentation(format!(
                "selected field {field} was not requested by credential query {}",
                credential.credential_query_id
            ))
            .into());
        }

        if let Some(field) = requested
            .iter()
            .find(|requested| requested.required && !selected_fields.contains(&requested.path))
        {
            return Err(PermissionRequestError::CredentialPresentation(format!(
                "required field {} of credential query {} was not selected",
                field.name.as_deref().unwrap_or(&field.path),
                credential.credential_query_id
            ))
            .into());
        }

        Ok(())
    }

    /// Apply the selected fields to the selected stored credentials and build
    /// the `vp_token` map for them.
    ///
    /// This is the shared stored-credential logic behind both
    /// [`Self::create_permission_response`] and
    /// [`Self::create_permission_response_with_offers`]. Callers are responsible
    /// for validating the selection (non-empty, matching lengths) beforehand.
    async fn build_stored_vp_token(
        &self,
        selected_credentials: Vec<Arc<PresentableCredential>>,
        selected_fields: Vec<Vec<String>>,
        response_options: &ResponseOptions,
    ) -> Result<
        (
            Vec<Arc<PresentableCredential>>,
            HashMap<String, Vec<VpTokenItem>>,
        ),
        OID4VPError,
    > {
        for (credential, fields) in selected_credentials.iter().zip(&selected_fields) {
            self.ensure_matched(credential)?;
            self.ensure_requested_fields(credential, fields)?;
        }

        let selected_credentials: Vec<Arc<PresentableCredential>> = selected_credentials
            .iter()
            .zip(selected_fields)
            .map(|(sc, sf)| {
                Arc::new(PresentableCredential {
                    inner: sc.inner.clone(),
                    selected_fields: Some(sf),
                    credential_query_id: sc.credential_query_id.clone(),
                })
            })
            .collect();

        let mut vp_token_map: HashMap<String, Vec<VpTokenItem>> = HashMap::new();

        for cred in &selected_credentials {
            // Each credential's presentation is signed with its own key.
            let mut options =
                self.presentation_options(cred.resolve_key_id(&self.key_id), response_options);
            options.require_holder_binding = self
                .dcql_query
                .requires_holder_binding(&cred.credential_query_id)
                .map_err(|e| PermissionRequestError::CredentialPresentation(e.to_string()))?;
            options.query_has_claims = self
                .dcql_query
                .credential_query(&cred.credential_query_id)
                .is_some_and(|query| query.claims().is_some());

            let token_item = cred.as_vp_token(&options).await?;
            vp_token_map
                .entry(cred.credential_query_id.clone())
                .or_default()
                .push(token_item);
        }

        Ok((selected_credentials, vp_token_map))
    }

    /// Format credential query IDs into a human-readable display name.
    fn format_display_name(query_ids: &[String]) -> String {
        if query_ids.is_empty() {
            return "Credential".to_string();
        }

        // Join multiple IDs with " or "
        query_ids
            .iter()
            .map(|id| {
                // Convert camelCase/snake_case to Title Case
                let mut result = String::new();
                let mut prev_was_lower = false;
                for (i, c) in id.chars().enumerate() {
                    if c == '_' {
                        result.push(' ');
                        prev_was_lower = false;
                    } else if c.is_uppercase() && prev_was_lower {
                        result.push(' ');
                        result.push(c);
                        prev_was_lower = false;
                    } else if i == 0 {
                        result.push(c.to_ascii_uppercase());
                        prev_was_lower = c.is_lowercase();
                    } else {
                        result.push(c);
                        prev_was_lower = c.is_lowercase();
                    }
                }
                result
            })
            .collect::<Vec<_>>()
            .join(" or ")
    }
}

/// Why returning presentations for the `selected` credential queries does
/// not satisfy the DCQL query (OID4VP 1.0 §6.4.2), or `None` when it does.
///
/// Without `credential_sets`, every credential query is requested. With
/// them, every required Credential Set Query must have an option whose
/// credential queries are all returned, and each returned query must
/// belong to such a satisfied option. A partial `vp_token` is never sent:
/// the wallet "MUST NOT return any Credential(s)" when it cannot deliver
/// all non-optional ones.
pub(crate) fn credential_selection_error(
    dcql_query: &DcqlQuery,
    selected: &HashSet<&str>,
) -> Option<String> {
    if let Some(unknown) = selected
        .iter()
        .find(|id| dcql_query.credential_query(id).is_none())
    {
        return Some(format!("unknown credential query {unknown}"));
    }

    let Some(credential_sets) = dcql_query.credential_sets() else {
        return dcql_query
            .credentials()
            .iter()
            .find(|query| !selected.contains(query.id()))
            .map(|query| format!("credential query {} is required", query.id()));
    };

    let mut covered: HashSet<&str> = HashSet::new();
    for (index, credential_set) in credential_sets.iter().enumerate() {
        let mut satisfied = false;
        for option in credential_set.options().iter() {
            if option.iter().all(|id| selected.contains(id.as_str())) {
                satisfied = true;
                covered.extend(option.iter().map(String::as_str));
            }
        }

        if credential_set.is_required() && !satisfied {
            return Some(format!(
                "required credential set {index} is not satisfied by any of its options"
            ));
        }
    }

    selected
        .iter()
        .find(|id| !covered.contains(**id))
        .map(|id| {
            format!("credential query {id} does not complete an option of any credential set")
        })
}

/// Response options used to provide configurable interface
/// for handling variations in the processing of the verifiable presentation
/// payloads.
#[derive(Debug, Clone, Default, uniffi::Record)]
pub struct ResponseOptions {
    /// Boolean option of whether to use `array_or_value` serialization options
    /// for the verifiable presentation.
    ///
    /// This is provided as an option to force serializing a single verifiable
    /// credential as a member of an array, versus as a singular option, per
    /// implementation.
    pub force_array_serialization: bool,
}

/// This struct is used to represent the response to a permission request.
///
/// Use the [PermissionResponse::new] method to create a new instance of the PermissionResponse.
///
/// The Requested Fields are created by calling the [PermissionRequest::requested_fields] method, and then
/// explicitly setting the permission to true or false, based on the holder's decision.
#[derive(Debug, Clone, uniffi::Object)]
pub struct PermissionResponse {
    // TODO: provide an optional internal mapping of `JsonPointer`s
    // for selective disclosure that are selected as part of the requested fields.
    pub selected_credentials: Vec<Arc<PresentableCredential>>,
    pub dcql_query: DcqlQuery,
    pub authorization_request: AuthorizationRequestObject,
    pub vp_token: VpToken,
    pub options: ResponseOptions,
}

#[uniffi::export]
impl PermissionResponse {
    /// Return the selected credentials for the permission response.
    pub fn selected_credentials(&self) -> Vec<Arc<PresentableCredential>> {
        self.selected_credentials.clone()
    }

    /// Return the signed (prepared) vp token as a JSON-encoded utf-8 string.
    ///
    /// This is helpful for debugging purposes, and is not intended to be used
    /// for submitting the response to the verifier.
    pub fn vp_token(&self) -> Result<String, OID4VPError> {
        serde_json::to_string(&self.vp_token).map_err(|e| OID4VPError::Token(format!("{e:?}")))
    }
}

impl PermissionResponse {
    /// Return the authorization response object.
    ///
    /// The response contains only `vp_token` and optional `state`.
    /// The `vp_token` is a HashMap mapping credential query IDs to arrays of presentations.
    ///
    /// For `direct_post.jwt` response mode, the response is encrypted as a JWE
    /// per OID4VP 1.0 spec §8.3.
    pub fn authorization_response(&self) -> Result<AuthorizationResponse, OID4VPError> {
        let state = self
            .authorization_request
            .state()
            .transpose()
            .map_err(|e| OID4VPError::ResponseSubmission(format!("{e:?}")))?;

        let response_mode = self.authorization_request.response_mode();

        // For DirectPostJwt response mode, build encrypted JWE per OID4VP 1.0 §8.3
        if matches!(response_mode, ResponseMode::DirectPostJwt) {
            return openid4vp::core::jwe::build_encrypted_response(
                &self.authorization_request,
                &self.vp_token,
                state.as_ref(),
            )
            .map_err(|e| OID4VPError::ResponseSubmission(format!("{e:?}")));
        }

        // Default: return unencoded response
        let response = match state {
            Some(s) => UnencodedAuthorizationResponse::with_state(self.vp_token.clone(), s),
            None => UnencodedAuthorizationResponse::new(self.vp_token.clone()),
        };

        Ok(AuthorizationResponse::Unencoded(response))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn query(value: serde_json::Value) -> DcqlQuery {
        serde_json::from_value(value).expect("invalid DCQL query")
    }

    fn credentials(ids: &[&str]) -> serde_json::Value {
        ids.iter()
            .map(|id| json!({ "id": id, "format": "dc+sd-jwt" }))
            .collect()
    }

    fn ids<'a>(ids: &[&'a str]) -> HashSet<&'a str> {
        ids.iter().copied().collect()
    }

    #[test]
    fn without_credential_sets_every_query_is_required() {
        let query = query(json!({ "credentials": credentials(&["pid", "address"]) }));

        assert!(credential_selection_error(&query, &ids(&["pid", "address"])).is_none());
        assert!(credential_selection_error(&query, &ids(&["pid"])).is_some());
        assert!(credential_selection_error(&query, &ids(&["pid", "address", "x"])).is_some());
    }

    #[test]
    fn and_options_need_every_query() {
        // §6.4.2 example: a PID, or an mDL and a photo card together.
        let query = query(json!({
            "credentials": credentials(&["pid", "mdl", "photo_card"]),
            "credential_sets": [{ "options": [["pid"], ["mdl", "photo_card"]] }]
        }));

        assert!(credential_selection_error(&query, &ids(&["pid"])).is_none());
        assert!(credential_selection_error(&query, &ids(&["mdl", "photo_card"])).is_none());
        assert!(credential_selection_error(&query, &ids(&["mdl"])).is_some());
        // A query outside the satisfied option is not returned.
        assert!(credential_selection_error(&query, &ids(&["pid", "mdl"])).is_some());
    }

    #[test]
    fn optional_sets_may_be_left_out_but_not_half_returned() {
        let query = query(json!({
            "credentials": credentials(&["pid", "loyalty", "member"]),
            "credential_sets": [
                { "options": [["pid"]] },
                { "required": false, "options": [["loyalty", "member"]] }
            ]
        }));

        assert!(credential_selection_error(&query, &ids(&["pid"])).is_none());
        assert!(credential_selection_error(&query, &ids(&["pid", "loyalty", "member"])).is_none());
        assert!(credential_selection_error(&query, &ids(&["pid", "loyalty"])).is_some());
        assert!(credential_selection_error(&query, &ids(&["loyalty", "member"])).is_some());
    }

    #[test]
    fn requested_field_paths_keep_null_components() {
        let path: Vec<DcqlCredentialClaimsQueryPath> =
            serde_json::from_value(json!(["nationalities", null])).unwrap();
        let field = RequestedField::from_dcql_claim_path("pid".into(), &path, vec![]);

        assert_eq!(
            field.path(),
            format!("{},*", URL_SAFE.encode("nationalities"))
        );
        assert_eq!(field.name().as_deref(), Some("nationalities"));
    }
}
