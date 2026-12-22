// use super::request_signer::RequestSignerError;

use crate::credential::CredentialEncodingError;

use super::{permission_request::PermissionRequestError, presentation::PresentationError};

/// The [OID4VPError] enum represents the errors that can occur
/// when using the oid4vp foreign library.
#[derive(thiserror::Error, Debug, uniffi::Error)]
pub enum OID4VPError {
    #[error("An unexpected foreign callback error occurred: {0}")]
    UnexpectedUniFFICallbackError(String),
    #[error("Failed to validate the OID4VP Request: {0}")]
    RequestValidation(String),
    #[error("Failed to resolve the DCQL query: {0}")]
    DcqlQueryResolution(String),
    #[error("Failed to create verifiable presentation token: {0}")]
    Token(String),
    #[error("Unsupported Response Mode for OID4VP Request: {0}")]
    UnsupportedResponseMode(String),
    #[error("Failed to submit OID4VP response: {0}")]
    ResponseSubmission(String),
    #[error("Credential callback error: {0}")]
    CredentialCallback(String),
    #[error("Failed to create presentation submission: {0}")]
    PresentationSubmissionCreation(String),
    #[error("Failed to parse DID url: {0}")]
    InvalidDIDUrl(String),
    #[error("Failed to generate DID key URL: {0}")]
    DIDKeyGenerateUrl(String),
    #[error("Failed to parse JSON syntax: {0}")]
    JsonSyntaxParse(String),
    #[error(transparent)]
    VdcCollection(#[from] crate::vdc_collection::VdcCollectionError),
    #[error("HTTP Client Initialization Error: {0}")]
    HttpClientInitialization(String),
    #[error("Signing algorithm not found: {0}")]
    SigningAlgorithmNotFound(String),
    #[error("Unsupported Client ID Scheme: {0}")]
    InvalidClientIdScheme(String),
    #[error("Invalid Descriptor Not Found")]
    InputDescriptorNotFound,
    #[error("Failed to parse credential into verifiable presentation token: {0}")]
    VpTokenParse(String),
    #[error("Failed to create verifiable presentation token: {0}")]
    VpTokenCreate(String),
    #[error("JWK Parse Error: {0}")]
    JwkParse(String),
    #[error("VDC collection is not initialized")]
    VdcCollectionNotInitialized,
    #[error("Failed to find a current authorization request for permission response")]
    AuthorizationRequestNotFound,
    #[error("Request signer not found")]
    RequestSignerNotFound,
    #[error("Failed to initialize metadata: {0}")]
    MetadataInitialization(String),
    #[error("Invalid trusted verifier roots: {0}")]
    InvalidTrustedVerifierRoots(String),
    /// The request uses an X.509 Client Identifier Prefix and its verifier is
    /// refused: the request is not signed, its `x5c` chain is not valid, or an
    /// `x509_san_dns` chain does not lead to a trusted verifier root and the
    /// response goes to a host the certificate does not name.
    #[error("The verifier is not trusted: {0}")]
    UntrustedVerifier(String),
    #[error(transparent)]
    PermissionRequest(#[from] PermissionRequestError),
    #[error(transparent)]
    Presentation(#[from] PresentationError),
    #[error(transparent)]
    CredentialEncoding(#[from] CredentialEncodingError),
    #[error("Failed to parse JsonPath: {0}")]
    JsonPathParse(String),
    #[error("Failed to resolve JsonPath: {0}")]
    JsonPathResolve(String),
    #[error("Unable to convert JsonPath: {0} to JsonPointer")]
    JsonPathToPointer(String),
    #[error("Empty Credential Subject. Failed to convert `Object` to `NonEmptyObject`: {0}")]
    EmptyCredentialSubject(String),
    #[error("Invalid fields selected for selective disclosure")]
    SelectiveDisclosureInvalidFields,
    #[error("Selected fields cannot be empty")]
    SelectiveDisclosureEmptySelection,
    #[error("Failed to initialize metadata: {0}")]
    Debug(String),
}

impl OID4VPError {
    /// A request that failed validation: [`OID4VPError::UntrustedVerifier`]
    /// when the verifier is refused as untrusted, otherwise
    /// [`OID4VPError::RequestValidation`].
    pub(crate) fn request_validation(error: anyhow::Error) -> Self {
        if super::verifier_trust::is_untrusted_verifier(&error) {
            Self::UntrustedVerifier(format!("{error:#}"))
        } else {
            Self::RequestValidation(format!("{error:?}"))
        }
    }
}

// Handle unexpected errors when calling a foreign callback
impl From<uniffi::UnexpectedUniFFICallbackError> for OID4VPError {
    fn from(value: uniffi::UnexpectedUniFFICallbackError) -> Self {
        OID4VPError::UnexpectedUniFFICallbackError(value.reason)
    }
}
