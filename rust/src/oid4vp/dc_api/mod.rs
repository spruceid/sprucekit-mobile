mod annex_c;
mod build_response;
mod ios;
mod prepare_response;
mod requested_values;

use std::{fmt, sync::Arc};

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use build_response::Responder;
use openid4vp::{
    core::{
        authorization_request::{
            parameters::{ClientId, ExpectedOrigins, ResponseMode},
            verification::{verifier::P256Verifier, x509_san, RequestVerifier},
            AuthorizationRequest, AuthorizationRequestObject, RequestIndirection,
        },
        dcql_query::DcqlQuery,
        iso_18013_7::DcApiHandover,
        metadata::WalletMetadata,
        object::ParsingErrorContext,
    },
    wallet::Wallet,
};
use prepare_response::vp_token;
use requested_values::find_match;
use serde_json::json;
use x509_cert::Certificate;

use crate::http_client::HttpClient;
use crate::oid4vp::verifier_trust::{self, VerifierAuthentication};
use crate::{credential::mdoc::Mdoc, crypto::KeyStore};

use super::iso_18013_7::{
    prepare_response::{prepare_response, DeviceSignedValues},
    requested_values::{FieldId180137, RequestMatch180137},
};

#[derive(uniffi::Object)]
pub struct InProgressRequestDcApi {
    dcql_credential_id: String,
    mdoc: Arc<Mdoc>,
    origin: String,
    responder: Responder,
    request_object: AuthorizationRequestObject,
    request_match: RequestMatch180137,
    verifier_authentication: VerifierAuthentication,
}

struct WalletActivity {
    http_client: HttpClient,
    origin: String,
    wallet_metadata: WalletMetadata,
    /// Trust anchors for the `x5c` chain of `x509_san_dns` and `x509_hash`
    /// requests (OID4VP 1.0 §5.9.3). `None` and empty both trust no
    /// certificate.
    trusted_verifier_roots: Option<Vec<Certificate>>,
}

impl Wallet for WalletActivity {
    type HttpClient = HttpClient;

    fn http_client(&self) -> &Self::HttpClient {
        &self.http_client
    }

    fn metadata(&self) -> &WalletMetadata {
        &self.wallet_metadata
    }
}

impl WalletActivity {
    fn check_expected_origins(&self, request: &AuthorizationRequestObject) -> Result<()> {
        let expected_origins: ExpectedOrigins = request.get().parsing_error()?;
        // This occurs if the request has been forwarded by an attacker, or if the verifier is misconfigured.
        if !expected_origins.0.contains(&self.origin) {
            bail!("expected origin not found in request");
        }
        Ok(())
    }
}

#[async_trait]
impl RequestVerifier for WalletActivity {
    async fn x509_san_dns(
        &self,
        decoded_request: &AuthorizationRequestObject,
        request_jwt: Option<String>,
    ) -> Result<()> {
        let request_jwt = verifier_trust::signed_request_jwt("x509_san_dns", request_jwt)?;
        // The calling origin must be in `expected_origins`. The response goes
        // there and the consent screen shows it, so a certificate that does
        // not chain to the trusted verifier roots is accepted as
        // unauthenticated, also when it names another host.
        self.check_expected_origins(decoded_request)?;
        let trust = verifier_trust::accept_unanchored(x509_san::validate::<P256Verifier>(
            self.metadata(),
            decoded_request,
            request_jwt,
            self.trusted_verifier_roots.as_deref(),
            None,
        ))?;
        verifier_trust::record_x509_trust(trust);
        Ok(())
    }

    async fn x509_hash(
        &self,
        decoded_request: &AuthorizationRequestObject,
        request_jwt: Option<String>,
    ) -> Result<()> {
        log::debug!("Verifying x509_hash request.");
        let request_jwt = verifier_trust::signed_request_jwt("x509_hash", request_jwt)?;
        self.check_expected_origins(decoded_request)?;
        // A chain that leads to no trusted verifier root is accepted as
        // unauthenticated.
        let trust = verifier_trust::validate_x509_hash(
            self.metadata(),
            decoded_request,
            request_jwt,
            self.trusted_verifier_roots.as_deref(),
        )?;
        verifier_trust::record_x509_trust(trust);
        Ok(())
    }

    async fn preregistered(
        &self,
        decoded_request: &AuthorizationRequestObject,
        request_jwt: Option<String>,
    ) -> Result<()> {
        // A signed request needs a Client Identifier Prefix that says how to
        // verify its signature, and its `expected_origins` checked (OID4VP
        // 1.0 Appendix A.2). The DC API has no pre-registered verifiers.
        if request_jwt.is_some() {
            bail!("signed DC API requests need a supported Client Identifier Prefix")
        }

        // Unsigned DC API request: no request signature and no client_id to verify.
        // Trust in the Verifier comes from the platform-supplied browser origin, which
        // is bound into the response transcript via the DC API handover (see `respond`).
        // Restrict to DC API response modes so a pre-registered client cannot bypass
        // signature verification over a non-DC-API transport.
        match decoded_request.response_mode() {
            ResponseMode::DcApi | ResponseMode::DcApiJwt => Ok(()),
            mode => bail!("unsigned requests are only accepted over the DC API, not {mode:?}"),
        }
    }
}

/// Handle a DC API request.
///
/// Supports OpenID4VP v1.0 using DCQL for mDL only.
///
/// `trusted_verifier_roots` are the PEM CA certificates that `x509_san_dns`
/// and `x509_hash` requests are checked against (OID4VP 1.0 §5.9.3). With `None` or
/// an empty list, no certificate is trusted. An X.509 request must be signed,
/// with a valid `x5c` chain ([`VerifierAuthentication::X509TrustedChain`]
/// lists the checks), with or without trusted roots. A valid chain that does
/// not lead to a root is accepted and reported as
/// [`VerifierAuthentication::X509Unverified`]: warn the user, name the
/// verifier by the calling `origin`, and let them decide. A refused verifier
/// is [`DcApiError::UntrustedVerifier`]. A certificate that does not parse
/// fails the call with [`DcApiError::InvalidTrustedVerifierRoots`].
#[uniffi::export(async_runtime = "tokio", default(trusted_verifier_roots = None))]
pub async fn handle_dc_api_request(
    dcql_credential_id: String,
    mdoc: Arc<Mdoc>,
    origin: String,
    request_json: String,
    trusted_verifier_roots: Option<Vec<String>>,
) -> Result<InProgressRequestDcApi, DcApiError> {
    let trusted_verifier_roots =
        verifier_trust::parse_trusted_verifier_roots(trusted_verifier_roots.as_deref())
            .map_err(|e| DcApiError::InvalidTrustedVerifierRoots(format!("{e:#}")))?;
    let wallet_activity = WalletActivity {
        http_client: HttpClient::shared(),
        origin: origin.clone(),
        wallet_metadata: default_metadata(),
        trusted_verifier_roots,
    };

    let request: AuthorizationRequest = serde_json::from_str(&request_json)
        .context(request_json)
        .context("failed to parse the request")
        .map_err(DcApiError::invalid_request)?;
    let request = ignore_unsigned_client_id(request);

    let (request_object, x509_trust) =
        verifier_trust::with_x509_trust(request.clone().validate(&wallet_activity)).await;
    let request_object = request_object
        .context("the request is could not be verified")
        .map_err(DcApiError::request_validation)?;
    let verifier_authentication = VerifierAuthentication::authenticated(
        request_object
            .client_id_scheme()
            .map(|scheme| scheme.0.as_str()),
        x509_trust,
    );

    let responder = Responder::new(&request_object)
        .context("could not build a responder for the request")
        .map_err(DcApiError::invalid_request)?;

    let query: DcqlQuery = request_object
        .get()
        .parsing_error()
        .map_err(DcApiError::invalid_request)?;

    let credential_query = query
        .credentials()
        .iter()
        .find(|c| c.id() == dcql_credential_id)
        .context("requested credential not found")
        .map_err(DcApiError::invalid_request)?;

    let request_match = find_match(credential_query, &mdoc)
        .context("the selected credential does not match the request")
        .map_err(DcApiError::invalid_request)?;

    Ok(InProgressRequestDcApi {
        dcql_credential_id,
        mdoc,
        origin,
        responder,
        request_object,
        request_match,
        verifier_authentication,
    })
}

/// "The Wallet MUST ignore any client_id parameter that is present in an
/// unsigned request" (OID4VP 1.0 Appendix A.2). Dropping it makes the request
/// one without a Client Identifier, trusted through the calling origin, and
/// keeps a prefix that needs a signature (`x509_san_dns:…`) from refusing it.
fn ignore_unsigned_client_id(mut request: AuthorizationRequest) -> AuthorizationRequest {
    if let RequestIndirection::Direct(object) = &mut request.request_indirection {
        if object.remove::<ClientId>().is_some() || request.client_id.is_some() {
            log::debug!("ignoring the client_id of an unsigned DC API request");
        }
        request.client_id = None;
    }
    request
}

#[uniffi::export]
impl InProgressRequestDcApi {
    pub fn get_match(&self) -> RequestMatch180137 {
        self.request_match.clone()
    }

    pub fn get_origin(&self) -> String {
        self.origin.clone()
    }

    /// How the verifier was authenticated. Only
    /// [`VerifierAuthentication::X509TrustedChain`] means an X.509
    /// `client_id` was checked against the trusted verifier roots.
    pub fn verifier_authentication(&self) -> VerifierAuthentication {
        self.verifier_authentication
    }

    /// Generate a response for the request.
    ///
    /// The response is either a JWE or a serialized JSON Object.
    ///
    /// `device_signed` is a CBOR map of namespace to element identifier to value.
    /// Requested elements the credential does not hold are returned from it in
    /// DeviceSigned.
    #[uniffi::method(default(device_signed = None))]
    pub async fn respond(
        &self,
        keystore: Arc<dyn KeyStore>,
        approved_fields: Vec<FieldId180137>,
        device_signed: Option<Vec<u8>>,
    ) -> Result<String, DcApiError> {
        let device_signed: DeviceSignedValues = device_signed
            .map(|bytes| isomdl::cbor::from_slice(&bytes))
            .transpose()
            .context("failed to decode the device-signed values")
            .map_err(DcApiError::internal_error)?
            .unwrap_or_default();

        // Per OID4VP v1.0 §B.2.6.2, the DC API Handover uses [origin, nonce, jwkThumbprint].
        // jwkThumbprint is the SHA-256 thumbprint of the verifier's encryption key,
        // or null if the response is not encrypted.
        let jwk_thumbprint = self.responder.jwk_thumbprint();
        let handover = DcApiHandover::new(
            &self.origin,
            self.request_object.nonce(),
            jwk_thumbprint.as_ref().map(|t| t.as_slice()),
        )
        .context("failed to create a DC API handover")
        .map_err(DcApiError::internal_error)?;

        let device_response = prepare_response(
            keystore,
            &self.mdoc,
            approved_fields,
            &self.request_match.missing_fields,
            &device_signed,
            self.request_match.field_map.clone(),
            handover,
        )
        .context("failed to prepare the device response")
        .map_err(DcApiError::internal_error)?;

        let vp_token = vp_token(self.dcql_credential_id.clone(), device_response)
            .context("failed to create a VP token")
            .map_err(DcApiError::internal_error)?;

        self.responder
            .response(vp_token)
            .context("failed to create a response")
            .map_err(DcApiError::internal_error)
    }
}

#[derive(Debug, uniffi::Error)]
pub enum DcApiError {
    InvalidRequest(String),
    InternalError(String),
    /// The request uses an X.509 Client Identifier Prefix and its verifier is
    /// refused: the request is not signed or its `x5c` chain is not valid. A
    /// valid chain that leads to no trusted verifier root is not an error.
    UntrustedVerifier(String),
    /// A trusted verifier root passed by the caller is not a PEM certificate.
    InvalidTrustedVerifierRoots(String),
}

impl DcApiError {
    fn invalid_request<E: fmt::Display>(error: E) -> Self {
        Self::InvalidRequest(format!("{error:#}"))
    }

    /// A request that failed validation: [`DcApiError::UntrustedVerifier`]
    /// when the verifier is refused as untrusted.
    fn request_validation(error: anyhow::Error) -> Self {
        if verifier_trust::is_untrusted_verifier(&error) {
            Self::UntrustedVerifier(format!("{error:#}"))
        } else {
            Self::invalid_request(error)
        }
    }

    fn internal_error<E: fmt::Display>(error: E) -> Self {
        Self::InternalError(format!("{error:#}"))
    }

    fn inner(&self) -> &str {
        match self {
            DcApiError::InvalidRequest(s) => s,
            DcApiError::InternalError(s) => s,
            DcApiError::UntrustedVerifier(s) => s,
            DcApiError::InvalidTrustedVerifierRoots(s) => s,
        }
    }

    fn name(&self) -> &str {
        match self {
            DcApiError::InvalidRequest(_) => "InvalidRequest",
            DcApiError::InternalError(_) => "InternalError",
            DcApiError::UntrustedVerifier(_) => "UntrustedVerifier",
            DcApiError::InvalidTrustedVerifierRoots(_) => "InvalidTrustedVerifierRoots",
        }
    }
}

impl fmt::Display for DcApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.name(), self.inner())
    }
}

fn default_metadata() -> WalletMetadata {
    let metadata_json = json!({
        "issuer": "https://self-issued.me/v2",
        "authorization_endpoint": "mdoc-openid4vp://",
        "response_types_supported": [
            "vp_token"
        ],
        "vp_formats_supported": {
            "mso_mdoc": {}
        },
        "client_id_prefixes_supported": [
            "x509_san_dns",
            "x509_hash"
        ],
        "authorization_encryption_alg_values_supported": [
            "ECDH-ES"
        ],
        "authorization_encryption_enc_values_supported": [
            "A128GCM",
            "A256GCM"
        ],
        // Missing from the default wallet metadata in the specification, but necessary to support signed authorization requests.
        "request_object_signing_alg_values_supported": ["ES256"]
    });

    // Unwrap safety: unit tested.
    serde_json::from_value(metadata_json).unwrap()
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::crypto::{KeyAlias, RustTestKeyManager};

    const VERIFIER_ORIGIN: &str = "https://verifier.example";

    async fn test_mdl() -> Arc<Mdoc> {
        let key_manager = Arc::new(RustTestKeyManager::default());
        let alias = KeyAlias("dc_api".to_string());
        key_manager
            .generate_p256_signing_key(alias.clone())
            .await
            .unwrap();
        Arc::new(crate::mdl::util::generate_test_mdl(key_manager, alias).unwrap())
    }

    fn request_claims() -> serde_json::Value {
        json!({
            "response_type": "vp_token",
            "response_mode": "dc_api",
            "nonce": "n",
            "dcql_query": { "credentials": [{
                "id": "mdl",
                "format": "mso_mdoc",
                "meta": { "doctype_value": "org.iso.18013.5.1.mDL" },
                "claims": [{ "path": ["org.iso.18013.5.1", "given_name"] }]
            }] }
        })
    }

    async fn handle_request(
        request: serde_json::Value,
    ) -> Result<InProgressRequestDcApi, DcApiError> {
        handle_dc_api_request(
            "mdl".into(),
            test_mdl().await,
            VERIFIER_ORIGIN.into(),
            request.to_string(),
            None,
        )
        .await
    }

    #[tokio::test]
    async fn unsigned_requests_ignore_the_client_id() {
        // OID4VP 1.0 Appendix A.2: the Wallet MUST ignore any `client_id`
        // in an unsigned request. A prefixed one must not route the request
        // to a prefix that needs a signature.
        let mut request = request_claims();
        request["client_id"] = json!("x509_san_dns:verifier.example");
        let in_progress = handle_request(request)
            .await
            .expect("an unsigned request with a client_id was refused");
        assert!(in_progress.request_object.client_id().is_none());

        // Control: without a `client_id`.
        handle_request(request_claims())
            .await
            .expect("an unsigned request was refused");
    }

    #[tokio::test]
    async fn signed_requests_need_a_client_identifier_prefix() {
        // A signed request without a prefix names no way to verify its
        // signature or its `expected_origins`.
        use base64::prelude::{Engine as _, BASE64_URL_SAFE_NO_PAD};

        let header = BASE64_URL_SAFE_NO_PAD
            .encode(json!({ "alg": "ES256", "typ": "oauth-authz-req+jwt" }).to_string());
        let mut claims = request_claims();
        claims["client_id"] = json!("verifier.example");
        claims["expected_origins"] = json!([VERIFIER_ORIGIN]);
        let claims = BASE64_URL_SAFE_NO_PAD.encode(claims.to_string());

        let Err(error) =
            handle_request(json!({ "request": format!("{header}.{claims}.c2ln") })).await
        else {
            panic!("a signed request without a prefix was accepted unverified");
        };
        assert!(
            format!("{error:?}").contains("need a supported Client Identifier Prefix"),
            "{error:?}"
        );
    }

    use crate::oid4vp::test_x509::{signed_request, TestCert, TestPki};

    /// The calling origin, not the certificates' host (`bank.example`).
    const ORIGIN: &str = "https://caller.example";

    fn x509_request_claims(client_id: &str) -> serde_json::Value {
        json!({
            "client_id": client_id,
            "response_type": "vp_token",
            "response_mode": "dc_api",
            "nonce": "n",
            "expected_origins": [ORIGIN],
            "dcql_query": serde_json::from_str::<serde_json::Value>(include_str!(
                "../../../tests/examples/18013_7_dcql_query.json"
            ))
            .unwrap()
        })
    }

    async fn test_mdoc() -> Arc<Mdoc> {
        let keystore = Arc::new(RustTestKeyManager::default());
        let key_alias = KeyAlias("test-mdl".into());
        keystore
            .generate_p256_signing_key(key_alias.clone())
            .await
            .unwrap();
        Arc::new(crate::mdl::util::generate_test_mdl(keystore, key_alias).unwrap())
    }

    async fn handle(
        client_id: &str,
        x5c: &[&TestCert],
        trusted_verifier_roots: Option<Vec<String>>,
    ) -> Result<InProgressRequestDcApi, DcApiError> {
        let jwt = signed_request(&x509_request_claims(client_id), x5c);
        handle_dc_api_request(
            "mDL".into(),
            test_mdoc().await,
            ORIGIN.into(),
            json!({ "request": jwt }).to_string(),
            trusted_verifier_roots,
        )
        .await
    }

    /// Over the DC API the response goes back to the calling origin, so the
    /// request is accepted also when that is not the certificate's host. Only
    /// a chain to a configured root flags it trusted.
    #[tokio::test]
    async fn x509_requests_report_verifier_authentication() {
        let pki = TestPki::new("bank.example");
        let trusted = Some(vec![pki.root.pem()]);

        for client_id in [
            "x509_san_dns:bank.example".to_string(),
            format!("x509_hash:{}", pki.leaf.x509_hash()),
        ] {
            let in_progress = handle(&client_id, &[&pki.leaf], trusted.clone())
                .await
                .expect("a request with a trusted chain was refused");
            assert_eq!(
                in_progress.verifier_authentication(),
                VerifierAuthentication::X509TrustedChain
            );

            for roots in [None, Some(vec![pki.other_root.pem()]), Some(vec![])] {
                let in_progress = handle(&client_id, &[&pki.leaf], roots)
                    .await
                    .expect("a request with an unknown root was refused");
                assert_eq!(
                    in_progress.verifier_authentication(),
                    VerifierAuthentication::X509Unverified
                );
            }
        }

        // A self-signed certificate with a matching SAN / hash is unverified.
        for client_id in [
            "x509_san_dns:bank.example".to_string(),
            format!("x509_hash:{}", pki.self_signed_leaf.x509_hash()),
        ] {
            let in_progress = handle(&client_id, &[&pki.self_signed_leaf], trusted.clone())
                .await
                .expect("a self-signed verifier certificate was refused");
            assert_eq!(
                in_progress.verifier_authentication(),
                VerifierAuthentication::X509Unverified
            );
        }

        // A certificate that does not match the client_id is refused.
        for client_id in [
            "x509_san_dns:other.example".to_string(),
            format!("x509_hash:{}", pki.leaf.x509_hash()),
        ] {
            handle(&client_id, &[&pki.self_signed_leaf], None)
                .await
                .err()
                .expect("a certificate that does not match the client_id was accepted");
        }
    }

    /// Without a trusted chain, the calling origin is all that names the
    /// verifier: it must be in the signed `expected_origins`.
    #[tokio::test]
    async fn x509_requests_replayed_or_tampered_are_refused() {
        use crate::oid4vp::holder::tests::tamper_signature;

        let pki = TestPki::new("bank.example");
        for client_id in [
            "x509_san_dns:bank.example".to_string(),
            format!("x509_hash:{}", pki.leaf.x509_hash()),
        ] {
            let jwt = signed_request(&x509_request_claims(&client_id), &[&pki.leaf]);
            for roots in [None, Some(vec![pki.root.pem()])] {
                for (origin, jwt, reason) in [
                    (
                        "https://attacker.example",
                        jwt.clone(),
                        "expected origin not found",
                    ),
                    (ORIGIN, tamper_signature(&jwt), "signature"),
                ] {
                    let err = handle_dc_api_request(
                        "mDL".into(),
                        test_mdoc().await,
                        origin.into(),
                        json!({ "request": jwt }).to_string(),
                        roots.clone(),
                    )
                    .await
                    .err()
                    .expect("a replayed or tampered request was accepted");
                    assert!(format!("{err}").contains(reason), "{err}");
                }
            }
        }
    }

    #[tokio::test]
    async fn invalid_trusted_verifier_roots_fail_the_request() {
        let pki = TestPki::new("bank.example");
        for roots in [vec!["not a certificate".to_string()], vec![String::new()]] {
            let err = handle("x509_san_dns:bank.example", &[&pki.leaf], Some(roots))
                .await
                .err()
                .expect("an invalid trusted verifier root was accepted");
            assert!(
                matches!(err, DcApiError::InvalidTrustedVerifierRoots(_)),
                "{err}"
            );
        }
    }

    #[test]
    fn default_metadata() {
        let metadata = super::default_metadata();
        assert_eq!(
            metadata.authorization_endpoint().0.as_str(),
            "mdoc-openid4vp://"
        );
    }
}
