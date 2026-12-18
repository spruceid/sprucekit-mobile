//! CLI test wallet for the 18013-7 Annex B OpenID4VP profile.

pub mod build_response;
pub mod facade;
pub mod prepare_response;
pub mod requested_values;

use core::fmt;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use build_response::build_response;
use openid4vp::{
    core::{
        authorization_request::{
            parameters::ResponseMode,
            verification::{verifier::P256Verifier, x509::X509Trust, x509_hash, RequestVerifier},
            AuthorizationRequestObject,
        },
        dcql_query::DcqlQuery,
        metadata::WalletMetadata,
        object::ParsingErrorContext,
    },
    wallet::Wallet as OpenID4VPWallet,
};
use prepare_response::{handover_from_request, prepare_response};
use requested_values::{parse_request, FieldId180137, RequestMatch180137};
use serde_json::json;
use url::Url;
use uuid::Uuid;
use x509_cert::Certificate;

use crate::http_client::HttpClient;
use crate::https::{require_https, require_https_request_uri};
use crate::oid4vp::verifier_trust::{self, VerifierAuthentication};
use crate::{credential::mdoc::Mdoc, crypto::KeyStore};

/// Handler for OpenID4VP requests according to the profile in ISO/IEC 18013-7 Annex B.
///
/// Notably this supports requests which use the URI scheme `mdoc-openid4vp://`.
#[derive(uniffi::Object, Clone)]
pub struct OID4VP180137 {
    credentials: Vec<Arc<Mdoc>>,
    http_client: HttpClient,
    keystore: Arc<dyn KeyStore>,
    metadata: WalletMetadata,
    /// Trust anchors for the `x5c` chain of `x509_san_dns` and `x509_hash`
    /// requests (OID4VP 1.0 §5.9.3). `None` and empty both trust no
    /// certificate.
    trusted_verifier_roots: Option<Vec<Certificate>>,
}

#[derive(uniffi::Object)]
pub struct InProgressRequest180137 {
    pub request: AuthorizationRequestObject,
    pub dcql_query: DcqlQuery,
    pub request_matches: Vec<Arc<RequestMatch180137>>,
    pub handler: OID4VP180137,
    pub(crate) verifier_authentication: VerifierAuthentication,
}

#[derive(Debug, uniffi::Record)]
pub struct ApprovedResponse180137 {
    pub credential_id: Uuid,
    pub approved_fields: Vec<FieldId180137>,
}

#[derive(Debug, uniffi::Error)]
pub enum OID4VP180137Error {
    Initialization(String),
    InvalidRequest(String),
    ResponseProcessing(String),
    /// The request uses an X.509 Client Identifier Prefix and its verifier is
    /// not trusted: the request is not signed, its `x5c` chain is not valid,
    /// or the chain does not lead to a trusted verifier root and the response
    /// goes to a host the certificate does not name.
    UntrustedVerifier(String),
}

impl fmt::Display for OID4VP180137Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}",
            match self {
                OID4VP180137Error::Initialization(s) => s,
                OID4VP180137Error::InvalidRequest(s) => s,
                OID4VP180137Error::ResponseProcessing(s) => s,
                OID4VP180137Error::UntrustedVerifier(s) => s,
            }
        )
    }
}

impl OID4VP180137Error {
    fn invalid_request(error: anyhow::Error) -> Self {
        if verifier_trust::is_untrusted_verifier(&error) {
            Self::UntrustedVerifier(format!("{error:#}"))
        } else {
            Self::InvalidRequest(format!("{error:#}"))
        }
    }

    fn response_processing(error: anyhow::Error) -> Self {
        Self::ResponseProcessing(format!("{error:#}"))
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl OID4VP180137 {
    /// `trusted_verifier_roots` are the PEM CA certificates that
    /// `x509_san_dns` and `x509_hash` requests must chain to (OID4VP 1.0
    /// §5.9.3). With `None` or an empty list, no certificate is trusted.
    /// An X.509 request must be a signed Request Object whose `x5c` chain is
    /// valid ([`VerifierAuthentication::X509TrustedChain`] lists the
    /// checks), with or without trusted roots. An `x509_san_dns` request must also send its
    /// response to the host its certificate names, whether or not the chain is
    /// trusted. A valid chain that does not lead to a trusted root is accepted
    /// only for `x509_san_dns`, and reported as
    /// [`VerifierAuthentication::X509Unverified`]; an `x509_hash` request is
    /// refused without a trusted chain. A refused verifier is
    /// [`OID4VP180137Error::UntrustedVerifier`].
    /// A certificate that does not parse fails construction with
    /// [`OID4VP180137Error::Initialization`].
    #[uniffi::constructor(default(trusted_verifier_roots = None))]
    pub fn new(
        credentials: Vec<Arc<Mdoc>>,
        keystore: Arc<dyn KeyStore>,
        trusted_verifier_roots: Option<Vec<String>>,
    ) -> Result<Self, OID4VP180137Error> {
        let trusted_verifier_roots =
            verifier_trust::parse_trusted_verifier_roots(trusted_verifier_roots.as_deref())
                .map_err(|e| OID4VP180137Error::Initialization(format!("{e:#}")))?;
        Ok(Self {
            credentials,
            keystore,
            http_client: HttpClient::shared(),
            metadata: default_metadata(),
            trusted_verifier_roots,
        })
    }

    pub async fn process_request(
        &self,
        url: Url,
    ) -> Result<InProgressRequest180137, OID4VP180137Error> {
        self.process_request_inner(url)
            .await
            .map_err(OID4VP180137Error::invalid_request)
    }
}

impl OID4VP180137 {
    async fn process_request_inner(&self, url: Url) -> Result<InProgressRequest180137> {
        require_https_request_uri(&url)?;

        let (request, x509_trust) =
            verifier_trust::with_x509_trust(self.validate_request(url)).await;
        let request = request.context("failed to validate the request")?;
        let verifier_authentication = VerifierAuthentication::authenticated(
            request.client_id_scheme().map(|scheme| scheme.0.as_str()),
            x509_trust,
        );

        if request.response_mode() != &ResponseMode::DirectPostJwt {
            bail!("cannot respond to {} with a JWE", request.response_mode())
        }

        require_https(request.return_uri(), "response_uri")?;

        let dcql_query: DcqlQuery = request
            .get()
            .parsing_error()
            .context("failed to get DCQL query from request")?;

        let request_matches =
            parse_request(&dcql_query, self.credentials.iter().map(|c| c.as_ref()));

        Ok(InProgressRequest180137 {
            request,
            dcql_query,
            request_matches,
            handler: self.clone(),
            verifier_authentication,
        })
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl InProgressRequest180137 {
    pub async fn respond(
        &self,
        approved_response: ApprovedResponse180137,
    ) -> Result<Option<Url>, OID4VP180137Error> {
        self.respond_inner(approved_response)
            .await
            .map_err(OID4VP180137Error::response_processing)
    }

    /// Returns the verifier name requesting authorization.
    /// This value is derived from the `client_id` of the processed
    /// authorization request object.
    pub fn requested_by(&self) -> Option<String> {
        self.request.client_id().map(|id| id.0.clone())
    }

    /// How the verifier was authenticated. Only
    /// [`VerifierAuthentication::X509TrustedChain`] means an X.509
    /// `client_id` was checked against the trusted verifier roots.
    pub fn verifier_authentication(&self) -> VerifierAuthentication {
        self.verifier_authentication
    }

    pub fn matches(&self) -> Vec<Arc<RequestMatch180137>> {
        self.request_matches.clone()
    }
}

impl InProgressRequest180137 {
    async fn respond_inner(
        &self,
        approved_response: ApprovedResponse180137,
    ) -> Result<Option<Url>> {
        let credential = self
            .handler
            .credentials
            .iter()
            .find(|credential| credential.id() == approved_response.credential_id)
            .context("selected credential not found")?;

        let approved_fields = approved_response.approved_fields;
        let request_match = self
            .request_matches
            .iter()
            .find(|request_match| request_match.credential_id == approved_response.credential_id)
            .context("selected credential not found")?;

        request_match.requested_fields.iter()
            .filter(|field| field.required)
            .filter(|field| !approved_fields.contains(&field.id))
            .for_each(|field| log::warn!("required field '{}' was not approved, this may result in an error from the verifier", field.displayable_name));

        let field_map = request_match.field_map.clone();

        prepare_response::ensure_mdoc_algs_accepted(&self.request, credential)?;

        let jwk_thumbprint: Option<[u8; 32]> =
            prepare_response::response_encryption_jwk_thumbprint(&self.request);

        let handover = handover_from_request(&self.request, jwk_thumbprint.as_ref())
            .context("failed to generate handover")?;
        let device_response = prepare_response(
            self.handler.keystore.clone(),
            credential,
            approved_fields,
            &request_match.missing_fields,
            &Default::default(),
            field_map,
            handover,
        )?;

        let response = build_response(&self.request, &self.dcql_query, device_response)?;

        self.handler
            .submit_response(self.request.clone(), response)
            .await
    }
}

impl OpenID4VPWallet for OID4VP180137 {
    type HttpClient = HttpClient;

    fn metadata(&self) -> &WalletMetadata {
        &self.metadata
    }

    fn http_client(&self) -> &Self::HttpClient {
        &self.http_client
    }
}

#[async_trait]
impl RequestVerifier for OID4VP180137 {
    async fn x509_san_dns(
        &self,
        decoded_request: &AuthorizationRequestObject,
        request_jwt: Option<String>,
    ) -> Result<()> {
        let request_jwt = verifier_trust::signed_request_jwt("x509_san_dns", request_jwt)?;
        // OID4VP 1.0 §5.9.3: with no trusted client_id list, `response_uri`
        // must be on the SAN's host. A chain to the trusted verifier roots
        // authenticates the verifier; otherwise it is unauthenticated.
        let trust = openid4vp::core::authorization_request::verification::x509_san::validate::<
            P256Verifier,
        >(
            &self.metadata,
            decoded_request,
            request_jwt,
            self.trusted_verifier_roots.as_deref(),
            None,
        )?;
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
        // Not checking the origin like it's done for DC API as this is a redirect.
        // OID4VP 1.0 §5.9.3: the chain must lead to the trusted verifier
        // roots. A hash names no host to fall back on.
        x509_hash::validate::<P256Verifier>(
            self.metadata(),
            decoded_request,
            request_jwt,
            self.trusted_verifier_roots.as_deref(),
        )?;
        verifier_trust::record_x509_trust(X509Trust::TrustedChain);
        Ok(())
    }
}

pub(super) fn default_metadata() -> WalletMetadata {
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
    use crate::crypto::RustTestKeyManager;
    use crate::oid4vp::test_x509::{assert_untrusted_chain, signed_request, TestCert, TestPki};

    #[test]
    fn default_metadata() {
        super::default_metadata();
    }

    fn handler(
        trusted_verifier_roots: Option<Vec<String>>,
    ) -> Result<OID4VP180137, OID4VP180137Error> {
        OID4VP180137::new(
            vec![],
            Arc::new(RustTestKeyManager::default()),
            trusted_verifier_roots,
        )
    }

    fn x509_request_claims(client_id: &str) -> serde_json::Value {
        let jwk: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/examples/jwk.json")).unwrap();
        let mut jwk = jwk.as_object().unwrap().clone();
        jwk.insert("alg".into(), json!("ECDH-ES"));
        jwk.insert("use".into(), json!("enc"));
        json!({
            "client_id": client_id,
            // Not the certificates' host: only a trusted chain authenticates.
            "response_uri": "https://response.example/post",
            "response_type": "vp_token",
            "response_mode": "direct_post.jwt",
            "nonce": "n",
            "client_metadata": {
                "jwks": { "keys": [jwk] },
                "vp_formats_supported": { "mso_mdoc": {} },
                "encrypted_response_enc_values_supported": ["A256GCM"]
            },
            "dcql_query": { "credentials": [{ "id": "q", "format": "mso_mdoc" }] }
        })
    }

    fn x509_request(client_id: &str, x5c: &[&TestCert]) -> Url {
        let jwt = signed_request(&x509_request_claims(client_id), x5c);
        let query =
            serde_urlencoded::to_string([("client_id", client_id), ("request", &jwt)]).unwrap();
        format!("mdoc-openid4vp://?{query}").parse().unwrap()
    }

    /// X.509 requests whose response goes to another host than the
    /// certificate names need a chain to a configured root, and are then
    /// flagged trusted. An `x509_san_dns` one must also send its response to
    /// the certificate's host (OID4VP 1.0 §5.9.3, no trusted `client_id`
    /// list).
    #[tokio::test]
    async fn x509_requests_report_verifier_authentication() {
        let pki = TestPki::new("bank.example");
        let trusted = Some(vec![pki.root.pem()]);

        for client_id in [
            "x509_san_dns:bank.example".to_string(),
            format!("x509_hash:{}", pki.leaf.x509_hash()),
        ] {
            let request = x509_request(&client_id, &[&pki.leaf]);
            let err = handler(None)
                .unwrap()
                .process_request(request.clone())
                .await
                .err()
                .expect("an untrusted x509 request was accepted");
            assert!(format!("{err}").contains("not trusted"), "{err}");

            let trusted_request = if client_id.starts_with("x509_san_dns:") {
                let err = handler(trusted.clone())
                    .unwrap()
                    .process_request(request.clone())
                    .await
                    .err()
                    .expect("a trusted x509_san_dns request posting elsewhere was accepted");
                assert!(
                    format!("{err}").contains("does not match client_id"),
                    "{err}"
                );
                let mut claims = x509_request_claims(&client_id);
                claims["response_uri"] = json!("https://bank.example/post");
                let jwt = signed_request(&claims, &[&pki.leaf]);
                let query = serde_urlencoded::to_string([
                    ("client_id", client_id.as_str()),
                    ("request", &jwt),
                ])
                .unwrap();
                format!("mdoc-openid4vp://?{query}").parse().unwrap()
            } else {
                request.clone()
            };
            let in_progress = handler(trusted.clone())
                .unwrap()
                .process_request(trusted_request)
                .await
                .expect("a request with a trusted chain was refused");
            assert_eq!(
                in_progress.verifier_authentication(),
                VerifierAuthentication::X509TrustedChain
            );

            for roots in [vec![pki.other_root.pem()], vec![]] {
                handler(Some(roots))
                    .unwrap()
                    .process_request(request.clone())
                    .await
                    .err()
                    .expect("a request with an untrusted chain was accepted");
            }
        }

        // A self-signed certificate with a matching SAN / hash is not trusted.
        let handler = handler(trusted).unwrap();
        for client_id in [
            "x509_san_dns:bank.example".to_string(),
            format!("x509_hash:{}", pki.self_signed_leaf.x509_hash()),
        ] {
            let claims = x509_request_claims(&client_id);
            let request: AuthorizationRequestObject =
                serde_json::from_value(claims.clone()).unwrap();
            let jwt = Some(signed_request(&claims, &[&pki.self_signed_leaf]));
            let err = if client_id.starts_with("x509_hash") {
                handler.x509_hash(&request, jwt).await
            } else {
                handler.x509_san_dns(&request, jwt).await
            }
            .expect_err("a self-signed verifier certificate was accepted");
            assert_untrusted_chain(&err);
        }
    }

    #[test]
    fn invalid_trusted_verifier_roots_fail_construction() {
        for roots in [vec!["not a certificate".to_string()], vec![String::new()]] {
            let err = handler(Some(roots))
                .err()
                .expect("an invalid trusted verifier root was accepted");
            assert!(
                matches!(err, OID4VP180137Error::Initialization(_)),
                "unexpected error: {err}"
            );
        }
    }
}
