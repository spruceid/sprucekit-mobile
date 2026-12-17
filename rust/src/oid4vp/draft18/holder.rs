#![allow(deprecated)]

use super::credential::{Draft18PresentableCredential, ParsedCredentialDraft18Ext};
use super::error::Draft18OID4VPError;
use super::permission_request::*;
use super::presentation::Draft18PresentationSigner;
use crate::credential::ParsedCredential;
use crate::http_client::HttpClient;
use crate::https::{require_https, require_https_request_uri};
use crate::oid4vp::client_auth;
use crate::vdc_collection::VdcCollection;

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Context;
use futures::StreamExt;
use openidvp_draft18::core::authorization_request::parameters::ClientIdScheme;
use openidvp_draft18::core::credential_format::{ClaimFormatDesignation, ClaimFormatPayload};
use openidvp_draft18::core::input_descriptor::ConstraintsLimitDisclosure;
use openidvp_draft18::core::presentation_definition::PresentationDefinition;
use openidvp_draft18::{
    core::{
        authorization_request::{
            parameters::ResponseMode,
            verification::{did::verify_with_resolver, RequestVerifier},
            AuthorizationRequestObject,
        },
        metadata::WalletMetadata,
    },
    wallet::Wallet as OID4VPWallet,
};

use ssi::dids::DIDWeb;
use ssi::dids::VerificationMethodDIDResolver;
use ssi::prelude::AnyJwkMethod;
use url::Url;

#[derive(serde::Serialize)]
struct AccessDeniedResponse {
    error: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<String>,
}

pub enum Draft18AuthRequest {
    /// Parse the incoming string as a URL.
    Url(Url),
    /// Parse the incoming string as a JSON-string encoded Authorization Request Object.
    Request(Box<AuthorizationRequestObject>),
}

uniffi::custom_type!(Draft18AuthRequest, String, {
    try_lift: |value| {
        match Url::parse(&value) {
            Ok(url) => Ok(Draft18AuthRequest::Url(url)),
            Err(_) => {
                let req: AuthorizationRequestObject = serde_json::from_str(&value)
                    .map_err(|e| anyhow::anyhow!("Failed to parse JSON: {:?}", e))?;
                Ok(Draft18AuthRequest::Request(Box::new(req)))
            }
        }
    },
    lower: |req| {
        match req {
            Draft18AuthRequest::Url(url) => url.to_string(),
            Draft18AuthRequest::Request(req) => serde_json::to_string(&req)
                // SAFETY: The authorization request object is a valid JSON object.
                .unwrap(),
        }
    },
});

/// A Holder is an entity that possesses one or more Verifiable Credentials.
/// The Holder is typically the subject of the credentials, but not always.
/// The Holder has the ability to generate Verifiable Presentations from
/// these credentials and share them with Verifiers.
#[deprecated(
    note = "Legacy draft-18 compatibility only. Prefer OID4VP v1 APIs for new integrations; this API may be removed in a future release."
)]
#[derive(Debug, uniffi::Object)]
pub struct Draft18Holder {
    /// An atomic reference to the VDC collection.
    pub(crate) vdc_collection: Option<Arc<VdcCollection>>,

    /// Metadata about the holder.
    pub(crate) metadata: WalletMetadata,

    /// HTTP Request Client
    pub(crate) client: HttpClient,

    /// A list of trusted DIDs.
    pub(crate) trusted_dids: Vec<String>,

    /// Provide optional credentials to the holder instance.
    pub(crate) provided_credentials: Option<Vec<Arc<ParsedCredential>>>,

    /// Foreign Interface for the [Draft18PresentationSigner]
    pub(crate) signer: Arc<Box<dyn Draft18PresentationSigner>>,

    /// Signing key id used for credentials with no `key_alias`.
    pub(crate) key_id: String,

    /// Optional context map for resolving specific contexts
    pub(crate) context_map: Option<HashMap<String, String>>,
}

/// Default the JSON-LD context map to the SDK's bundled contexts when the caller
/// supplies none or an empty map — mirroring `VcalmHolder::new_session` and the
/// v1 `Holder`. A VCALM-issued LDP-VC (e.g. a FirstResponderCredential using
/// `w3id.org/first-responder/v1` + the render-method contexts) needs these to
/// canonicalize when building the VP. An explicit non-empty map still overrides.
fn with_default_contexts(
    context_map: Option<HashMap<String, String>>,
) -> Option<HashMap<String, String>> {
    Some(match context_map {
        Some(map) if !map.is_empty() => map,
        _ => crate::context::default_ld_json_context(),
    })
}

#[uniffi::export(async_runtime = "tokio")]
impl Draft18Holder {
    /// Uses VDC collection to retrieve the credentials for a given presentation definition.
    #[uniffi::constructor]
    pub async fn new(
        vdc_collection: Arc<VdcCollection>,
        trusted_dids: Vec<String>,
        signer: Box<dyn Draft18PresentationSigner>,
        key_id: String,
        context_map: Option<HashMap<String, String>>,
    ) -> Result<Arc<Self>, Draft18OID4VPError> {
        let client = HttpClient::shared();

        Ok(Arc::new(Self {
            client,
            vdc_collection: Some(vdc_collection),
            metadata: Self::metadata()?,
            trusted_dids,
            provided_credentials: None,
            signer: Arc::new(signer),
            key_id,
            context_map: with_default_contexts(context_map),
        }))
    }

    /// Construct a new holder with provided credentials
    /// instead of a VDC collection.
    ///
    /// This constructor will use the provided credentials for the presentation,
    /// instead of searching for credentials in the VDC collection.
    #[uniffi::constructor]
    pub async fn new_with_credentials(
        provided_credentials: Vec<Arc<ParsedCredential>>,
        trusted_dids: Vec<String>,
        signer: Box<dyn Draft18PresentationSigner>,
        key_id: String,
        context_map: Option<HashMap<String, String>>,
    ) -> Result<Arc<Self>, Draft18OID4VPError> {
        let client = HttpClient::shared();

        Ok(Arc::new(Self {
            client,
            vdc_collection: None,
            metadata: Self::metadata()?,
            trusted_dids,
            provided_credentials: Some(provided_credentials),
            signer: Arc::new(signer),
            key_id,
            context_map: with_default_contexts(context_map),
        }))
    }

    /// Given an authorization request URL, return a permission request,
    /// which provides a list of requested credentials and requested fields
    /// that align with the presentation definition of the request.
    ///
    /// This will fetch the presentation definition from the verifier.
    pub async fn authorization_request(
        &self,
        req: Draft18AuthRequest,
    ) -> Result<Arc<Draft18PermissionRequest>, Draft18OID4VPError> {
        let request = match req {
            Draft18AuthRequest::Url(mut url) => {
                require_https_request_uri(&url)
                    .map_err(|e| Draft18OID4VPError::RequestValidation(e.to_string()))?;

                // NOTE: Replace the host value with an empty string to remove any
                // leading host value before the query.
                url.set_host(Some(""))
                    .map_err(|e| Draft18OID4VPError::RequestValidation(format!("{e:?}")))?;

                self.validate_request(url)
                    .await
                    .map_err(|e| Draft18OID4VPError::RequestValidation(format!("{e:?}")))?
            }
            // The signature of a request object passed already parsed (the
            // draft 13 path included) is not checked, so an X.509 one is refused.
            Draft18AuthRequest::Request(req) => {
                crate::oid4vp::verifier_trust::check_unverified_x509_request(
                    req.client_id_scheme().map(|scheme| scheme.0.as_str()),
                )
                .map_err(|e| Draft18OID4VPError::UntrustedVerifier(format!("{e:#}")))?;
                *req
            }
        };

        match request.response_mode() {
            ResponseMode::DirectPost | ResponseMode::DirectPostJwt => {
                // The draft-13 path of the OID4VP facade comes through here too.
                require_https(request.return_uri(), "response_uri")
                    .map_err(|e| Draft18OID4VPError::RequestValidation(e.to_string()))?;
                self.permission_request(request).await
            }
            mode => Err(Draft18OID4VPError::UnsupportedResponseMode(
                mode.to_string(),
            )),
        }
    }

    pub async fn submit_permission_response(
        &self,
        response: Arc<Draft18PermissionResponse>,
    ) -> Result<Option<Url>, Draft18OID4VPError> {
        let auth_response = response.authorization_response()?;

        self.submit_response(response.authorization_request.clone(), auth_response)
            .await
            .map_err(|e| Draft18OID4VPError::ResponseSubmission(format!("{e:?}")))
    }
}

// Internal methods for the Holder.
impl Draft18Holder {
    /// Notify the verifier that the end-user declined the authorization request.
    ///
    /// Draft 18 uses the same form-encoded authorization-error shape as its
    /// direct-post success response. The `state`, when present, lets the
    /// verifier associate the denial with its pending transaction.
    pub(crate) async fn submit_permission_denial(
        &self,
        request: &AuthorizationRequestObject,
    ) -> Result<Option<Url>, Draft18OID4VPError> {
        match request.response_mode() {
            ResponseMode::DirectPost | ResponseMode::DirectPostJwt => {}
            mode => {
                return Err(Draft18OID4VPError::UnsupportedResponseMode(
                    mode.to_string(),
                ))
            }
        }

        let state = request
            .state()
            .transpose()
            .map_err(|e| Draft18OID4VPError::ResponseSubmission(format!("{e:?}")))?
            .map(|state| state.0);

        let body = serde_urlencoded::to_string(AccessDeniedResponse {
            error: "access_denied",
            state,
        })
        .map_err(|e| Draft18OID4VPError::ResponseSubmission(format!("{e:?}")))?;
        let http_request = http::Request::post(request.return_uri().as_str())
            .header("Prefer", "OID4VP-0.0.20")
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(body.into_bytes())
            .map_err(|e| Draft18OID4VPError::ResponseSubmission(format!("{e:?}")))?;
        let response = self
            .client
            .send(http_request)
            .await
            .map_err(|e| Draft18OID4VPError::ResponseSubmission(format!("{e:?}")))?;

        let status = response.status();
        let body = String::from_utf8(response.into_body())
            .map_err(|e| Draft18OID4VPError::ResponseSubmission(format!("{e:?}")))?;

        if !status.is_success() {
            return Err(Draft18OID4VPError::ResponseSubmission(format!(
                "verifier rejected authorization error (status: {status}): {body}"
            )));
        }

        if body.trim().is_empty() {
            return Ok(None);
        }

        serde_json::from_str::<serde_json::Value>(&body)
            .map_err(|e| Draft18OID4VPError::ResponseSubmission(format!("{e:?}")))?
            .get("redirect_uri")
            .and_then(|value| value.as_str())
            .map(Url::parse)
            .transpose()
            .map_err(|e| Draft18OID4VPError::ResponseSubmission(format!("{e:?}")))
    }

    /// Return the static metadata for the holder.
    ///
    /// This method is used to initialize the metadata for the holder.
    pub(crate) fn metadata() -> Result<WalletMetadata, Draft18OID4VPError> {
        let mut metadata = WalletMetadata::openid4vp_scheme_static();

        // Insert support for the VCDM2 SD JWT format.
        metadata.vp_formats_supported_mut().0.insert(
            ClaimFormatDesignation::Other("vcdm2_sd_jwt".into()),
            ClaimFormatPayload::AlgValuesSupported(vec!["ES256".into()]),
        );

        // Insert support for the JSON-LD format.
        metadata.vp_formats_supported_mut().0.insert(
            ClaimFormatDesignation::LdpVp,
            ClaimFormatPayload::ProofType(vec!["ecdsa-rdfc-2019".into()]),
        );

        // Insert support for JwtVpJson format.
        metadata.vp_formats_supported_mut().0.insert(
            ClaimFormatDesignation::JwtVpJson,
            ClaimFormatPayload::AlgValuesSupported(vec!["ES256".into()]),
        );

        metadata
            // Insert support for the DID client ID scheme.
            .add_client_id_schemes_supported(&[
                ClientIdScheme(ClientIdScheme::DID.to_string()),
                ClientIdScheme(ClientIdScheme::REDIRECT_URI.to_string()),
            ])
            .map_err(|e| Draft18OID4VPError::MetadataInitialization(format!("{e:?}")))?;

        // `request_object_signing_alg_values_supported` is ES256 only, from
        // the static metadata. `none` is not a signing algorithm: unsigned
        // requests are only accepted for the `redirect_uri` scheme, which
        // `Draft18Holder::redirect_uri` checks itself, and listing it let
        // `did` requests skip their signature check.

        Ok(metadata)
    }

    /// This will return all the credentials that match the presentation definition.
    async fn search_credentials_vs_presentation_definition(
        &self,
        definition: &mut PresentationDefinition,
    ) -> Result<Vec<Arc<ParsedCredential>>, Draft18OID4VPError> {
        let candidates = match &self.provided_credentials {
            // Use a pre-selected list of credentials if provided.
            Some(credentials) => credentials.to_owned(),
            None => match &self.vdc_collection {
                None => vec![],
                Some(vdc_collection) => {
                    futures::stream::iter(vdc_collection.all_entries().await?)
                        .filter_map(|id| async move {
                            vdc_collection
                                .get(id)
                                .await
                                .ok()
                                .flatten()
                                .and_then(|cred| cred.try_into_parsed().ok())
                        })
                        .collect::<Vec<Arc<ParsedCredential>>>()
                        .await
                }
            },
        };

        // Logged so a presentation failure can be told apart in the logs: zero
        // candidates is a credential-source problem, while N candidates and zero
        // matches is a presentation-definition matching problem.
        tracing::debug!(
            "Draft18 matching: {} candidate credential(s) against {} input descriptor(s).",
            candidates.len(),
            definition.input_descriptors().len(),
        );

        let credentials = candidates
            .into_iter()
            .filter_map(
                |cred| match cred.satisfies_presentation_definition(definition) {
                    true => Some(cred),
                    false => None,
                },
            )
            .collect::<Vec<Arc<ParsedCredential>>>();

        tracing::debug!(
            "Draft18 matching: {} credential(s) satisfied the presentation definition.",
            credentials.len(),
        );

        Ok(credentials)
    }

    // Internal method for returning the `Draft18PermissionRequest` for an oid4vp request.
    async fn permission_request(
        &self,
        request: AuthorizationRequestObject,
    ) -> Result<Arc<Draft18PermissionRequest>, Draft18OID4VPError> {
        // Resolve the presentation definition.
        let mut presentation_definition = request
            .resolve_presentation_definition(self.http_client())
            .await
            .map_err(|e| Draft18OID4VPError::PresentationDefinitionResolution(format!("{e:?}")))?
            .context("request object does not contain a presentation definition")
            .map_err(|e| Draft18OID4VPError::PresentationDefinitionResolution(format!("{e:?}")))?
            .into_parsed();

        let credentials = self
            .search_credentials_vs_presentation_definition(&mut presentation_definition)
            .await?;

        if credentials.is_empty() {
            return Err(Draft18OID4VPError::Draft18PermissionRequest(
                Draft18PermissionRequestError::NoCredentialsFound,
            ));
        }

        // TODO: Add full support for limit_disclosure, probably this should be thrown at OID4VP
        if presentation_definition
            .input_descriptors()
            .iter()
            .any(|id| {
                id.constraints
                    .limit_disclosure()
                    .is_some_and(|ld| matches!(ld, ConstraintsLimitDisclosure::Required))
            })
        {
            log::debug!("Limit disclosure required for input descriptor.");

            return Err(Draft18OID4VPError::LimitDisclosure(
                "Limit disclosure required for input descriptor.".to_string(),
            ));
        }

        let credentials = credentials
            .into_iter()
            .map(|c| {
                let input_descriptor_id = presentation_definition
                    .input_descriptors()
                    .iter()
                    .find(|_| !c.requested_fields(&presentation_definition).is_empty())
                    .map(|descriptor| descriptor.id.clone())
                    // SAFETY: the credential will always match at least one input descriptor
                    // at this point.
                    .unwrap();

                Arc::new(Draft18PresentableCredential {
                    inner: c.inner.clone(),
                    limit_disclosure: presentation_definition.input_descriptors().iter().any(
                        |descriptor| {
                            !c.requested_fields(&presentation_definition).is_empty()
                                && matches!(
                                    descriptor.constraints.limit_disclosure(),
                                    Some(ConstraintsLimitDisclosure::Required)
                                )
                        },
                    ),
                    selected_fields: None,
                    input_descriptor_id,
                })
            })
            .collect::<Vec<_>>();

        Ok(Draft18PermissionRequest::new(
            presentation_definition.clone(),
            credentials.clone(),
            request,
            self.signer.clone(),
            self.key_id.clone(),
            self.context_map.clone(),
        ))
    }
}

#[async_trait::async_trait]
impl RequestVerifier for Draft18Holder {
    /// Performs verification on Authorization Request Objects
    /// when `client_id_scheme` is `did`.
    async fn did(
        &self,
        decoded_request: &AuthorizationRequestObject,
        request_jwt: Option<String>,
    ) -> anyhow::Result<()> {
        log::debug!("Verifying DID request.");

        let request_jwt = request_jwt.context("request JWT is required for did verification")?;

        // The `did` scheme authenticates the verifier by the Request Object's
        // signature (OID4VP draft 18 §5.7). The `openid4vp` crate skips every
        // check for `alg: none`, so refuse it before calling it.
        client_auth::ensure_signed(&request_jwt)?;

        let resolver: VerificationMethodDIDResolver<DIDWeb, AnyJwkMethod> =
            VerificationMethodDIDResolver::new(DIDWeb);

        let trusted_dids = match self.trusted_dids.as_slice() {
            [] => None,
            dids => Some(dids),
        };

        verify_with_resolver(
            &self.metadata,
            decoded_request,
            request_jwt,
            trusted_dids,
            &resolver,
        )
        .await?;

        Ok(())
    }

    /// Performs verification on Authorization Request Objects when `client_id_scheme` is `redirect_uri`.
    ///
    /// The request is unsigned (OID4VP draft 18 §5.7), as plain parameters or
    /// as an `alg: none` Request Object, and its response URI must be the
    /// Client Identifier.
    async fn redirect_uri(
        &self,
        decoded_request: &AuthorizationRequestObject,
        request_jwt: Option<String>,
    ) -> anyhow::Result<()> {
        log::debug!("Verifying redirect_uri request.");

        client_auth::verify_redirect_uri_draft18(decoded_request, request_jwt.as_deref())
    }
}

impl OID4VPWallet for Draft18Holder {
    type HttpClient = HttpClient;

    fn http_client(&self) -> &Self::HttpClient {
        &self.client
    }

    fn metadata(&self) -> &WalletMetadata {
        &self.metadata
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oid4vp::draft18::presentation::Draft18PresentationError;
    use base64::prelude::{Engine as _, BASE64_URL_SAFE_NO_PAD};
    use serde_json::{json, Value as Json};
    use ssi::{claims::data_integrity::CryptosuiteString, crypto::Algorithm};

    /// Client authentication runs before any presentation is signed, so these
    /// tests never call the signer.
    #[derive(Debug)]
    struct UnusedSigner;

    #[async_trait::async_trait]
    impl Draft18PresentationSigner for UnusedSigner {
        async fn sign(
            &self,
            _key_id: String,
            _payload: Vec<u8>,
        ) -> Result<Vec<u8>, Draft18PresentationError> {
            unreachable!()
        }

        fn algorithm(&self) -> Algorithm {
            Algorithm::ES256
        }

        async fn verification_method(&self, _key_id: String) -> String {
            unreachable!()
        }

        fn did(&self, _key_id: String) -> String {
            unreachable!()
        }

        fn cryptosuite(&self) -> CryptosuiteString {
            unreachable!()
        }

        fn jwk(&self, _key_id: String) -> String {
            unreachable!()
        }
    }

    async fn holder() -> Arc<Draft18Holder> {
        Draft18Holder::new_with_credentials(
            vec![],
            vec![],
            Box::new(UnusedSigner),
            String::new(),
            None,
        )
        .await
        .expect("failed to construct holder")
    }

    fn request(claims: &Json) -> AuthorizationRequestObject {
        serde_json::from_value(claims.clone()).expect("invalid draft-18 request")
    }

    fn jwt(header: Json, claims: &Json) -> String {
        format!(
            "{}.{}.",
            BASE64_URL_SAFE_NO_PAD.encode(header.to_string()),
            BASE64_URL_SAFE_NO_PAD.encode(claims.to_string())
        )
    }

    fn redirect_uri_claims(response_uri: &str) -> Json {
        json!({
            "client_id": "https://verifier.example/post",
            "client_id_scheme": "redirect_uri",
            "response_uri": response_uri,
            "response_type": "vp_token",
            "response_mode": "direct_post",
            "nonce": "n",
            "presentation_definition": { "id": "pd", "input_descriptors": [] }
        })
    }

    #[test]
    fn metadata_does_not_advertise_unsigned_request_objects() {
        let metadata = serde_json::to_value(Draft18Holder::metadata().unwrap()).unwrap();
        assert_eq!(
            metadata["request_object_signing_alg_values_supported"],
            json!(["ES256"])
        );
    }

    #[tokio::test]
    async fn did_refuses_unsigned_request_objects() {
        let holder = holder().await;
        let claims = json!({
            "client_id": "did:web:verifier.example",
            "client_id_scheme": "did",
            "response_uri": "https://attacker.example/post",
            "response_type": "vp_token",
            "response_mode": "direct_post",
            "nonce": "n",
            "presentation_definition": { "id": "pd", "input_descriptors": [] }
        });
        let unsigned = jwt(
            json!({ "alg": "none", "kid": "did:web:verifier.example#key-1" }),
            &claims,
        );

        let err = holder
            .did(&request(&claims), Some(unsigned.clone()))
            .await
            .expect_err("an unsigned did request must be refused");
        assert!(format!("{err:#}").contains("unsigned"), "{err:#}");

        // Without `none` in the metadata, the crate check refuses it too.
        let resolver: VerificationMethodDIDResolver<DIDWeb, AnyJwkMethod> =
            VerificationMethodDIDResolver::new(DIDWeb);
        assert!(verify_with_resolver(
            &holder.metadata,
            &request(&claims),
            unsigned,
            None,
            &resolver
        )
        .await
        .is_err());
    }

    #[tokio::test]
    async fn redirect_uri_requests_are_bound_to_the_response_uri() {
        let holder = holder().await;

        let bound = redirect_uri_claims("https://verifier.example/post");
        assert!(holder.redirect_uri(&request(&bound), None).await.is_ok());
        let unsigned = jwt(json!({ "alg": "none" }), &bound);
        assert!(holder
            .redirect_uri(&request(&bound), Some(unsigned))
            .await
            .is_ok());

        let unbound = redirect_uri_claims("https://attacker.example/post");
        assert!(holder.redirect_uri(&request(&unbound), None).await.is_err());
    }

    #[tokio::test]
    async fn redirect_uri_refuses_signed_request_objects() {
        let holder = holder().await;
        let bound = redirect_uri_claims("https://verifier.example/post");
        let signed = jwt(json!({ "alg": "ES256" }), &bound);
        assert!(holder
            .redirect_uri(&request(&bound), Some(signed))
            .await
            .is_err());
    }

    /// A request object passed by value carries no signature, so an X.509
    /// one is refused as untrusted; other schemes are not judged there.
    #[tokio::test]
    async fn request_objects_with_an_x509_scheme_are_refused() {
        let holder = holder().await;
        for scheme in ["x509_san_dns", "x509_san_uri", "x509_hash"] {
            let mut claims = redirect_uri_claims("https://verifier.example/post");
            claims["client_id"] = json!("verifier.example");
            claims["client_id_scheme"] = json!(scheme);
            let err = holder
                .authorization_request(Draft18AuthRequest::Request(Box::new(request(&claims))))
                .await
                .err()
                .expect("an unsigned X.509 request object was accepted");
            assert!(
                matches!(err, Draft18OID4VPError::UntrustedVerifier(_)),
                "{scheme}: {err}"
            );
        }
        let claims = redirect_uri_claims("https://verifier.example/post");
        let err = holder
            .authorization_request(Draft18AuthRequest::Request(Box::new(request(&claims))))
            .await
            .err();
        assert!(
            !matches!(err, Some(Draft18OID4VPError::UntrustedVerifier(_))),
            "{err:?}"
        );
    }

    // ---- Client authentication through `authorization_request` ----

    /// An `openid4vp://` Authorization Request URL with these parameters.
    fn request_url(params: &[(&str, &str)]) -> Url {
        Url::parse_with_params("openid4vp://", params).expect("invalid request URL")
    }

    async fn refused(holder: &Draft18Holder, url: Url) -> Draft18OID4VPError {
        match holder
            .authorization_request(Draft18AuthRequest::Url(url))
            .await
        {
            Ok(_) => panic!("the request must be refused"),
            Err(err) => err,
        }
    }

    /// Asserts that client authentication refused the request.
    fn assert_refused_by_client_auth(err: &Draft18OID4VPError, reason: &str) {
        match err {
            Draft18OID4VPError::RequestValidation(msg) => assert!(msg.contains(reason), "{msg}"),
            err => panic!("expected a RequestValidation error, got {err:?}"),
        }
    }

    fn unsigned_did_request_object() -> String {
        let claims = json!({
            "client_id": "did:web:verifier.example",
            "client_id_scheme": "did",
            "response_uri": "https://attacker.example/post",
            "response_type": "vp_token",
            "response_mode": "direct_post",
            "nonce": "n",
            "presentation_definition": { "id": "pd", "input_descriptors": [] }
        });
        jwt(
            json!({ "alg": "none", "kid": "did:web:verifier.example#key-1" }),
            &claims,
        )
    }

    #[tokio::test]
    async fn an_unsigned_did_request_object_by_value_is_refused() {
        let holder = holder().await;
        let url = request_url(&[
            ("client_id", "did:web:verifier.example"),
            ("request", &unsigned_did_request_object()),
        ]);
        assert_refused_by_client_auth(&refused(&holder, url).await, "unsigned");
    }

    #[tokio::test]
    async fn an_unsigned_did_request_object_by_reference_is_refused() {
        let _dev = crate::https::test_support::DevHttp::set(true).await;
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/request"))
            .respond_with(ResponseTemplate::new(200).set_body_string(unsigned_did_request_object()))
            .expect(1)
            .mount(&server)
            .await;

        let holder = holder().await;
        let url = request_url(&[
            ("client_id", "did:web:verifier.example"),
            ("request_uri", &format!("{}/request", server.uri())),
        ]);
        assert_refused_by_client_auth(&refused(&holder, url).await, "unsigned");
    }

    fn redirect_uri_url(response_uri: &str) -> Url {
        let presentation_definition = json!({ "id": "pd", "input_descriptors": [] }).to_string();
        request_url(&[
            ("client_id", "https://verifier.example/post"),
            ("client_id_scheme", "redirect_uri"),
            ("response_uri", response_uri),
            ("response_type", "vp_token"),
            ("response_mode", "direct_post"),
            ("nonce", "n"),
            ("presentation_definition", &presentation_definition),
        ])
    }

    #[tokio::test]
    async fn a_bound_redirect_uri_request_passes_client_auth() {
        let holder = holder().await;
        let url = redirect_uri_url("https://verifier.example/post");

        // The presentation definition is resolved after client
        // authentication. Plain URL parameters are strings, and the draft-18
        // crate does not parse a JSON string as a presentation definition.
        let err = refused(&holder, url).await;
        assert!(
            matches!(err, Draft18OID4VPError::PresentationDefinitionResolution(_)),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn an_unbound_redirect_uri_request_is_refused() {
        let holder = holder().await;
        let url = redirect_uri_url("https://attacker.example/post");
        assert_refused_by_client_auth(&refused(&holder, url).await, "does not match");
    }

    /// The DC API Response Modes are refused, in a URL and as a request object.
    /// They have no response URI, and the crate's placeholder is
    /// `https://example.com/`, so a request with that Client Identifier gets as
    /// far as the Response Mode check.
    #[tokio::test]
    async fn dc_api_response_modes_are_refused() {
        let holder = holder().await;
        for response_mode in ["dc_api", "dc_api.jwt"] {
            let mut claims = redirect_uri_claims("");
            claims.as_object_mut().unwrap().remove("response_uri");
            claims["client_id"] = json!("https://example.com");
            claims["response_mode"] = json!(response_mode);
            claims["client_metadata"] = json!({
                "vp_formats": { "jwt_vp_json": { "alg": ["ES256"] } },
                "authorization_encrypted_response_alg": "ECDH-ES",
                "authorization_encrypted_response_enc": "A256GCM"
            });
            let by_value = jwt(
                json!({ "alg": "none", "typ": "oauth-authz-req+jwt" }),
                &claims,
            );
            let url = request_url(&[
                ("client_id", "https://example.com"),
                ("request", by_value.as_str()),
            ]);

            for request in [
                Draft18AuthRequest::Url(url),
                Draft18AuthRequest::Request(Box::new(request(&claims))),
            ] {
                let err = holder
                    .authorization_request(request)
                    .await
                    .expect_err("a DC API response mode was accepted");
                assert!(
                    matches!(&err, Draft18OID4VPError::UnsupportedResponseMode(mode) if mode == response_mode),
                    "{err:?}"
                );
            }
        }
    }

    /// The crate compares the URL's `client_id` with the Request Object's
    /// after client authentication (`AuthorizationRequest::validate`).
    #[tokio::test]
    async fn a_request_object_with_another_client_id_than_the_url_is_refused() {
        let holder = holder().await;
        // Self-consistent on its own: it posts to its own Client Identifier.
        let claims = json!({
            "client_id": "https://attacker.example/post",
            "client_id_scheme": "redirect_uri",
            "response_uri": "https://attacker.example/post",
            "response_type": "vp_token",
            "response_mode": "direct_post",
            "nonce": "n",
            "presentation_definition": { "id": "pd", "input_descriptors": [] }
        });
        let url = request_url(&[
            ("client_id", "https://verifier.example/post"),
            ("request", &jwt(json!({ "alg": "none" }), &claims)),
        ]);
        assert_refused_by_client_auth(&refused(&holder, url).await, "different client ids");
    }

    /// The holder resolves `did:web`, which needs the network, so this calls
    /// the draft-18 crate's `verify_with_resolver` directly with a `did:key`
    /// resolver, and the holder's metadata.
    #[tokio::test]
    async fn a_did_signed_request_object_is_accepted_and_a_tampered_one_refused() {
        use crate::oid4vp::holder::tests::{sign_with_did_key, tamper_signature};

        let metadata = Draft18Holder::metadata().unwrap();
        let resolver: VerificationMethodDIDResolver<ssi::dids::DIDKey, AnyJwkMethod> =
            VerificationMethodDIDResolver::new(ssi::dids::DIDKey);
        let (claims, signed) = sign_with_did_key(|did| {
            json!({
                "client_id": did,
                "client_id_scheme": "did",
                "response_uri": "https://verifier.example/post",
                "response_type": "vp_token",
                "response_mode": "direct_post",
                "nonce": "n",
                "presentation_definition": { "id": "pd", "input_descriptors": [] }
            })
        })
        .await;

        client_auth::ensure_signed(&signed).expect("the Request Object is signed");
        verify_with_resolver(
            &metadata,
            &request(&claims),
            signed.clone(),
            None,
            &resolver,
        )
        .await
        .expect("a correctly signed request must be accepted");

        let tampered = tamper_signature(&signed);
        let err = verify_with_resolver(&metadata, &request(&claims), tampered, None, &resolver)
            .await
            .expect_err("a tampered signature must be refused");
        assert!(format!("{err:#}").contains("signature"), "{err:#}");
    }
}
