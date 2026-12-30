//! Request validation and Authorization Error Responses of the OID4VP 1.0
//! holder.
//!
//! - A request passed as an object goes through client authentication
//!   (§5.9.3), like one passed in a URL.
//! - Once a request passes client authentication, the holder checks it (§5.1,
//!   §8.3, §8.4) and answers a refused request with an Authorization Error
//!   Response (§8.5) at its `response_uri`, carrying `error` and `state`.
//! - Nothing is sent for a request whose client authentication fails, for the
//!   DC API response modes, or to a `response_uri` that is not https.
//! - Nothing is sent for a request without a matching credential until the
//!   user declines it (`deny_unmatched_request`).
//!
//! - The ISO 18013-7 Annex B and DC API entry points accept only the Response
//!   Modes of their transport, and the Annex B facade binds `redirect_uri`
//!   requests to their `response_uri`.
//!
//! Every verifier that gets a response is a wiremock server on loopback, reached as plain http
//! while [`DevHttp`] is held.

#![allow(deprecated)]

use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use ssi::JWK;
use url::Url;
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

use crate::{
    credential::ParsedCredential,
    crypto::{KeyAlias, RustTestKeyManager},
    https::test_support::DevHttp,
    oid4vp::{
        dc_api::handle_dc_api_request,
        dynamic_credential::{
            DcqlCredentialQueryJson, DynamicCredentialError, DynamicCredentialOffer,
            DynamicCredentialProvider, IssuedCredential, PresentationBinding,
        },
        error::OID4VPError,
        facade::{Oid4vpFacadeError, Oid4vpHolder, Oid4vpPresentationSigner},
        holder::{tests::KeySigner, AuthRequest, Holder},
        iso_18013_7::{
            facade::{Oid4vp180137CompatibilityMode, Oid4vp180137Facade},
            OID4VP180137,
        },
        permission_request::{PermissionRequest, PermissionRequestError},
        presentation::PresentationSigner,
        test_x509::{signed_request, TestCert, TestPki},
        verifier_trust::VerifierAuthentication,
        Oid4vpVersion,
    },
};
use openid4vp::core::authorization_request::AuthorizationRequestObject;
use ssi::{claims::data_integrity::CryptosuiteString, crypto::Algorithm};

const IDENTITY_VCT: &str = "https://credentials.example/identity";
const STATE: &str = "state-validation";

// ---------------------------------------------------------------------------
// Verifier, holder and request fixtures
// ---------------------------------------------------------------------------

/// A verifier that answers every POST to `/response` with `status`, after
/// `delay`.
async fn verifier_with(status: u16, delay: Duration) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/response"))
        .respond_with(
            ResponseTemplate::new(status)
                .set_body_json(json!({}))
                .set_delay(delay),
        )
        .mount(&server)
        .await;
    server
}

async fn verifier() -> MockServer {
    verifier_with(200, Duration::ZERO).await
}

fn response_uri(server: &MockServer) -> String {
    format!("{}/response", server.uri())
}

/// A `redirect_uri` request bound to `server` (its Client Identifier is its
/// `response_uri`), asking for the identity SD-JWT VC, with `extra` merged in.
/// A `null` in `extra` removes the parameter.
fn bound_request(server: &MockServer, extra: Value) -> Value {
    let response_uri = response_uri(server);
    let mut request = json!({
        "client_id": format!("redirect_uri:{response_uri}"),
        "response_uri": response_uri,
        "response_type": "vp_token",
        "response_mode": "direct_post",
        "state": STATE,
        "nonce": "nonce-validation",
        "dcql_query": {
            "credentials": [{
                "id": "identity",
                "format": "dc+sd-jwt",
                "meta": { "vct_values": [IDENTITY_VCT] },
                "claims": [{ "path": ["given_name"] }]
            }]
        }
    });
    merge(&mut request, extra);
    request
}

fn merge(request: &mut Value, extra: Value) {
    let object = request.as_object_mut().unwrap();
    for (key, value) in extra.as_object().unwrap() {
        if value.is_null() {
            object.remove(key);
        } else {
            object.insert(key.clone(), value.clone());
        }
    }
}

/// An SD-JWT VC with a selectively disclosable `given_name` and a `cnf`.
async fn identity_credential() -> Arc<ParsedCredential> {
    use ssi::claims::{jwt::JWTClaims, sd_jwt::ConcealJwtClaims, sd_jwt::SdAlg};

    let claims: JWTClaims = serde_json::from_value(json!({
        "iss": "https://issuer.example",
        "vct": IDENTITY_VCT,
        "given_name": "Arthur",
        "cnf": { "jwk": JWK::generate_p256().to_public() }
    }))
    .unwrap();
    let sd_jwt = claims
        .conceal_and_sign(
            SdAlg::Sha256,
            &[ssi::JsonPointerBuf::new("/given_name".to_owned()).unwrap()],
            &JWK::generate_p256(),
        )
        .await
        .unwrap();
    ParsedCredential::new_dc_sd_jwt(
        crate::credential::ietf_sd_jwt_vc::IetfSdJwtVc::new_from_compact_sd_jwt(sd_jwt.to_string())
            .unwrap(),
    )
}

async fn holder_with(
    credentials: Vec<Arc<ParsedCredential>>,
    providers: Vec<Arc<dyn DynamicCredentialProvider>>,
) -> Arc<Holder> {
    Holder::new_with_credentials_and_providers(
        credentials,
        vec![],
        Box::new(KeySigner {
            jwk: JWK::generate_p256(),
        }),
        String::new(),
        None,
        None,
        providers,
        None,
    )
    .await
    .expect("failed to construct holder")
}

/// A holder with the identity credential.
async fn identity_holder() -> Arc<Holder> {
    holder_with(vec![identity_credential().await], vec![]).await
}

/// A holder without credentials.
async fn empty_holder() -> Arc<Holder> {
    holder_with(vec![], vec![]).await
}

async fn submit(
    holder: &Arc<Holder>,
    request: Value,
) -> Result<Arc<PermissionRequest>, OID4VPError> {
    let request: AuthorizationRequestObject =
        serde_json::from_value(request).expect("failed to parse request");
    holder
        .authorization_request(AuthRequest::Request(Box::new(request)))
        .await
}

async fn refused(holder: &Arc<Holder>, request: Value) -> OID4VPError {
    match submit(holder, request).await {
        Ok(_) => panic!("the request was accepted"),
        Err(err) => err,
    }
}

/// The form-encoded bodies POSTed to `server`.
async fn posted(server: &MockServer) -> Vec<HashMap<String, String>> {
    server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .map(|request| serde_urlencoded::from_bytes(&request.body).unwrap())
        .collect()
}

/// RFC 6749 §4.1.2.1: `error_description` is limited to
/// `%x20-21 / %x23-5B / %x5D-7E`.
fn is_error_description_char(c: char) -> bool {
    matches!(c, '\x20'..='\x21' | '\x23'..='\x5B' | '\x5D'..='\x7E')
}

/// Asserts that `server` got exactly one Authorization Error Response (§8.5)
/// with `error`, the request's `state`, and no `vp_token`. A description, if
/// any, is limited to the characters RFC 6749 allows.
async fn assert_error_posted(server: &MockServer, error: &str, with_description: bool) {
    let bodies = posted(server).await;
    assert_eq!(bodies.len(), 1, "expected one POST, got {bodies:?}");
    let body = &bodies[0];
    assert_eq!(
        body.get("error").map(String::as_str),
        Some(error),
        "{body:?}"
    );
    assert_eq!(
        body.get("state").map(String::as_str),
        Some(STATE),
        "{body:?}"
    );
    assert!(!body.contains_key("vp_token"), "{body:?}");
    for key in body.keys() {
        assert!(
            ["error", "error_description", "state"].contains(&key.as_str()),
            "unexpected parameter {key} in {body:?}"
        );
    }
    match body.get("error_description") {
        Some(description) => {
            assert!(with_description, "unexpected description in {body:?}");
            assert!(
                !description.is_empty() && description.chars().all(is_error_description_char),
                "invalid error_description {description:?}"
            );
        }
        None => assert!(!with_description, "no description in {body:?}"),
    }
}

async fn assert_nothing_posted(server: &MockServer) {
    let bodies = posted(server).await;
    assert!(bodies.is_empty(), "expected no POST, got {bodies:?}");
}

fn assert_request_validation(err: &OID4VPError) {
    assert!(
        matches!(err, OID4VPError::RequestValidation(_)),
        "expected RequestValidation, got {err:?}"
    );
}

fn assert_no_credentials_found(err: &OID4VPError) {
    assert!(
        matches!(
            err,
            OID4VPError::PermissionRequest(PermissionRequestError::NoCredentialsFound)
        ),
        "expected NoCredentialsFound, got {err:?}"
    );
}

fn assert_dcql_query_resolution(err: &OID4VPError) {
    assert!(
        matches!(err, OID4VPError::DcqlQueryResolution(_)),
        "expected DcqlQueryResolution, got {err:?}"
    );
}

/// A dynamic credential provider that offers for every query and counts how
/// often it is asked.
#[derive(Debug, Default)]
struct CountingProvider {
    asked: AtomicUsize,
}

#[async_trait::async_trait]
impl DynamicCredentialProvider for CountingProvider {
    async fn offers(&self, query: DcqlCredentialQueryJson) -> Vec<DynamicCredentialOffer> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let query = query.parse().expect("valid DCQL credential query JSON");
        vec![DynamicCredentialOffer {
            offer_id: format!("offer-{}", query.id()),
            credential_query_id: query.id().to_string(),
            title: "Minted credential".to_string(),
        }]
    }

    async fn issue(
        &self,
        _offer_id: String,
        _binding: PresentationBinding,
    ) -> Result<IssuedCredential, DynamicCredentialError> {
        Err(DynamicCredentialError::IssuanceFailed("not used".into()))
    }
}

/// A dynamic credential provider that offers nothing and counts how often it
/// is asked.
#[derive(Debug, Default)]
struct SilentProvider {
    asked: AtomicUsize,
}

#[async_trait::async_trait]
impl DynamicCredentialProvider for SilentProvider {
    async fn offers(&self, _query: DcqlCredentialQueryJson) -> Vec<DynamicCredentialOffer> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        vec![]
    }

    async fn issue(
        &self,
        _offer_id: String,
        _binding: PresentationBinding,
    ) -> Result<IssuedCredential, DynamicCredentialError> {
        Err(DynamicCredentialError::IssuanceFailed("not used".into()))
    }
}

// ---------------------------------------------------------------------------
// Error responses after client authentication (§8.5)
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// No matching credential: nothing is sent until the user declines
// ---------------------------------------------------------------------------

/// Whether the wallet holds a credential is not disclosed on its own: a
/// request without a match is returned as `NoCredentialsFound` and nothing is
/// sent.
#[tokio::test]
async fn no_matching_credential_sends_nothing() {
    let _dev = DevHttp::set(true).await;
    let server = verifier().await;

    let err = refused(&empty_holder().await, bound_request(&server, json!({}))).await;
    assert_no_credentials_found(&err);
    assert_nothing_posted(&server).await;
}

/// The holder presents mdocs (Appendix B.2) whether or not its metadata lists
/// `mso_mdoc`, so an mdoc query without a match is a no-match like any other.
#[tokio::test]
async fn an_mdoc_query_without_a_match_sends_nothing() {
    let _dev = DevHttp::set(true).await;
    let server = verifier().await;
    let request = bound_request(
        &server,
        json!({
            "dcql_query": {
                "credentials": [{
                    "id": "mdl",
                    "format": "mso_mdoc",
                    "meta": { "doctype_value": "org.iso.18013.5.1.mDL" }
                }]
            }
        }),
    );

    let err = refused(&identity_holder().await, request).await;
    assert_no_credentials_found(&err);
    assert_nothing_posted(&server).await;
}

/// A query in each format a stored credential can match is a no-match, not
/// `vp_formats_not_supported`, when the holder has no such credential.
#[tokio::test]
async fn a_query_in_each_presentable_format_without_a_match_sends_nothing() {
    let _dev = DevHttp::set(true).await;
    let holder = empty_holder().await;
    for format in [
        "dc+sd-jwt",
        "mso_mdoc",
        "jwt_vc_json",
        "ldp_vc",
        "vcdm2_sd_jwt",
    ] {
        let server = verifier().await;
        let request = bound_request(
            &server,
            json!({
                "dcql_query": { "credentials": [{ "id": "q", "format": format }] }
            }),
        );

        let err = refused(&holder, request).await;
        assert_no_credentials_found(&err);
        assert_nothing_posted(&server).await;
    }
}

/// With a provider registered, the formats it can mint for are unknown, so a
/// query in a format the metadata does not list is searched like any other.
/// Without a match or an offer, nothing is sent.
#[tokio::test]
async fn a_provider_without_offers_for_an_unlisted_format_sends_nothing() {
    let _dev = DevHttp::set(true).await;
    let server = verifier().await;
    let request = bound_request(
        &server,
        json!({
            "dcql_query": { "credentials": [{ "id": "legacy", "format": "vc+sd-jwt" }] }
        }),
    );
    let provider = Arc::new(SilentProvider::default());

    let err = refused(&holder_with(vec![], vec![provider.clone()]).await, request).await;
    assert_no_credentials_found(&err);
    assert_eq!(provider.asked.load(Ordering::SeqCst), 1);
    assert_nothing_posted(&server).await;
}

/// A required query without a match refuses the whole request (§6.4.2), and
/// nothing is sent.
#[tokio::test]
async fn an_unsatisfiable_required_query_sends_nothing() {
    let _dev = DevHttp::set(true).await;
    let server = verifier().await;
    let request = bound_request(
        &server,
        json!({
            "dcql_query": {
                "credentials": [
                    {
                        "id": "identity",
                        "format": "dc+sd-jwt",
                        "meta": { "vct_values": [IDENTITY_VCT] }
                    },
                    {
                        "id": "other",
                        "format": "dc+sd-jwt",
                        "meta": { "vct_values": ["https://credentials.example/other"] }
                    }
                ]
            }
        }),
    );

    let err = refused(&identity_holder().await, request).await;
    assert_no_credentials_found(&err);
    assert_nothing_posted(&server).await;
}

/// §8.5: `vp_formats_not_supported` when no credential query is in a format
/// the wallet presents. It is decided from the request alone, so the answer
/// and the returned error are the same whatever the wallet holds.
#[tokio::test]
async fn no_query_in_a_supported_format_is_answered_with_vp_formats_not_supported() {
    let _dev = DevHttp::set(true).await;
    for holder in [empty_holder().await, identity_holder().await] {
        let server = verifier().await;
        let request = bound_request(
            &server,
            json!({
                "dcql_query": {
                    "credentials": [{
                        "id": "legacy",
                        "format": "vc+sd-jwt",
                        "meta": { "vct_values": [IDENTITY_VCT] }
                    }]
                }
            }),
        );

        let err = refused(&holder, request).await;
        assert_request_validation(&err);
        assert_error_posted(&server, "vp_formats_not_supported", true).await;
    }
}

/// Dynamic offers count as matches, also for a format the metadata does not
/// list.
#[tokio::test]
async fn a_dynamic_offer_satisfies_a_query_in_any_format() {
    let _dev = DevHttp::set(true).await;
    let server = verifier().await;
    let request = bound_request(
        &server,
        json!({
            "dcql_query": {
                "credentials": [{ "id": "legacy", "format": "vc+sd-jwt" }]
            }
        }),
    );
    let provider = Arc::new(CountingProvider::default());

    let permission_request = submit(&holder_with(vec![], vec![provider.clone()]).await, request)
        .await
        .expect("a dynamic offer was not counted as a match");
    assert_eq!(permission_request.dynamic_offers().len(), 1);
    assert_nothing_posted(&server).await;
}

/// "Only the `vp_token` Response Type is supported": anything else is
/// `unsupported_response_type`.
#[tokio::test]
async fn other_response_types_are_answered_with_unsupported_response_type() {
    let _dev = DevHttp::set(true).await;
    for response_type in ["vp_token id_token", "code"] {
        let server = verifier().await;
        let request = bound_request(&server, json!({ "response_type": response_type }));

        let err = refused(&identity_holder().await, request).await;
        assert_request_validation(&err);
        assert_error_posted(&server, "unsupported_response_type", true).await;
    }
}

/// §5.1: "Either a dcql_query or a scope parameter representing a DCQL Query
/// MUST be present in the Authorization Request, but not both."
#[tokio::test]
async fn dcql_query_and_scope_together_are_answered_with_invalid_request() {
    let _dev = DevHttp::set(true).await;
    let server = verifier().await;
    let request = bound_request(&server, json!({ "scope": "com.example.identity" }));

    let err = refused(&identity_holder().await, request).await;
    assert_request_validation(&err);
    assert_error_posted(&server, "invalid_request", true).await;
}

/// The holder supports no `scope` values (§5.5), so a request with only a
/// `scope` is `invalid_scope`.
#[tokio::test]
async fn a_scope_without_dcql_query_is_answered_with_invalid_scope() {
    let _dev = DevHttp::set(true).await;
    let server = verifier().await;
    let request = bound_request(
        &server,
        json!({ "scope": "com.example.identity", "dcql_query": null }),
    );

    let err = refused(&identity_holder().await, request).await;
    assert_request_validation(&err);
    assert_error_posted(&server, "invalid_scope", true).await;
}

#[tokio::test]
async fn a_request_without_dcql_query_is_answered_with_invalid_request() {
    let _dev = DevHttp::set(true).await;
    let server = verifier().await;
    let request = bound_request(&server, json!({ "dcql_query": null }));

    let err = refused(&identity_holder().await, request).await;
    assert_dcql_query_resolution(&err);
    assert_error_posted(&server, "invalid_request", true).await;
}

#[tokio::test]
async fn an_invalid_dcql_query_is_answered_with_invalid_request() {
    let _dev = DevHttp::set(true).await;
    for dcql_query in [json!({ "credentials": "identity" }), json!("not an object")] {
        let server = verifier().await;
        let request = bound_request(&server, json!({ "dcql_query": dcql_query }));

        let err = refused(&identity_holder().await, request).await;
        assert_dcql_query_resolution(&err);
        assert_error_posted(&server, "invalid_request", true).await;
    }
}

/// §8.4: "If the Wallet does not support transaction_data parameter, it MUST
/// return an error upon receiving a request that includes it." Any shape of
/// the parameter counts.
#[tokio::test]
async fn transaction_data_is_answered_with_invalid_transaction_data() {
    let _dev = DevHttp::set(true).await;
    for transaction_data in [
        json!(["eyJ0eXBlIjoicGF5bWVudCJ9"]),
        json!("eyJ0eXBlIjoicGF5bWVudCJ9"),
        json!([]),
        json!({}),
    ] {
        let server = verifier().await;
        let request = bound_request(&server, json!({ "transaction_data": transaction_data }));

        let err = refused(&identity_holder().await, request).await;
        assert_request_validation(&err);
        assert_error_posted(&server, "invalid_transaction_data", true).await;
    }
}

/// The request is checked before any dynamic credential provider is asked
/// for offers.
#[tokio::test]
async fn an_invalid_request_is_refused_before_providers_are_asked() {
    let _dev = DevHttp::set(true).await;
    let server = verifier().await;
    let request = bound_request(&server, json!({ "transaction_data": ["eyJ9"] }));
    let provider = Arc::new(CountingProvider::default());

    let err = refused(&holder_with(vec![], vec![provider.clone()]).await, request).await;
    assert_request_validation(&err);
    assert_eq!(provider.asked.load(Ordering::SeqCst), 0);
    assert_error_posted(&server, "invalid_transaction_data", true).await;
}

// ---------------------------------------------------------------------------
// direct_post.jwt: the response must be encryptable before consent (§8.3)
// ---------------------------------------------------------------------------

/// A P-256 public JWK for `ECDH-ES`, with `use: enc`.
fn encryption_jwk() -> Value {
    let mut jwk = serde_json::to_value(JWK::generate_p256().to_public()).unwrap();
    jwk["alg"] = json!("ECDH-ES");
    jwk["use"] = json!("enc");
    jwk["kid"] = json!("response-key");
    jwk
}

/// A `direct_post.jwt` request with `jwk` as its only key, and `enc` as its
/// only `encrypted_response_enc_values_supported`, when given.
fn encrypted_request(server: &MockServer, jwk: Value, enc: Option<&str>) -> Value {
    let mut client_metadata = json!({ "jwks": { "keys": [jwk] } });
    if let Some(enc) = enc {
        client_metadata["encrypted_response_enc_values_supported"] = json!([enc]);
    }
    bound_request(
        server,
        json!({ "response_mode": "direct_post.jwt", "client_metadata": client_metadata }),
    )
}

/// The `enc` values RFC 7518 §5.1 defines.
const RFC7518_ENC_VALUES: &[&str] = &[
    "A128CBC-HS256",
    "A192CBC-HS384",
    "A256CBC-HS512",
    "A128GCM",
    "A192GCM",
    "A256GCM",
];

/// The `enc` values the JWE builder can encrypt with: the patched josekit
/// registers only these content encryptions.
const BUILDABLE_ENC_VALUES: &[&str] = &["A128GCM", "A256GCM"];

/// Builds a JWE with each RFC 7518 `enc` value through the `openid4vp`
/// builder the holder uses for `direct_post.jwt`, to see which ones josekit
/// supports.
#[test]
fn the_jwe_builder_encrypts_with_a128gcm_and_a256gcm_only() {
    let buildable: Vec<&str> = RFC7518_ENC_VALUES
        .iter()
        .copied()
        .filter(|enc| {
            openid4vp::core::jwe::JweBuilder::new()
                .payload(json!({ "vp_token": {} }))
                .recipient_key_json(&encryption_jwk())
                .unwrap()
                .alg("ECDH-ES")
                .enc(*enc)
                .build()
                .is_ok()
        })
        .collect();
    assert_eq!(buildable, BUILDABLE_ENC_VALUES);
}

#[tokio::test]
async fn an_encryptable_direct_post_jwt_request_is_accepted() {
    let _dev = DevHttp::set(true).await;
    let holder = identity_holder().await;
    for enc in [None, Some("A128GCM"), Some("A256GCM")] {
        let server = verifier().await;
        submit(&holder, encrypted_request(&server, encryption_jwk(), enc))
            .await
            .unwrap_or_else(|e| panic!("refused with enc {enc:?}: {e}"));
        assert_nothing_posted(&server).await;
    }
}

/// An `enc` the JWE builder cannot use is refused before consent with
/// `invalid_request`.
#[tokio::test]
async fn an_unsupported_enc_is_answered_with_invalid_request() {
    let _dev = DevHttp::set(true).await;
    let holder = identity_holder().await;
    for enc in RFC7518_ENC_VALUES
        .iter()
        .filter(|enc| !BUILDABLE_ENC_VALUES.contains(enc))
        .chain(&["XC20P"])
    {
        let server = verifier().await;
        let err = refused(
            &holder,
            encrypted_request(&server, encryption_jwk(), Some(enc)),
        )
        .await;
        assert_request_validation(&err);
        assert_error_posted(&server, "invalid_request", true).await;
    }
}

/// A key the JWE builder cannot encrypt to is refused before consent with
/// `invalid_request`. Each key still has the `use` and `alg` the `openid4vp`
/// crate requires during client authentication.
#[tokio::test]
async fn an_unusable_encryption_key_is_answered_with_invalid_request() {
    let _dev = DevHttp::set(true).await;
    let holder = identity_holder().await;

    let mut rsa = encryption_jwk();
    rsa["alg"] = json!("RSA-OAEP-256");
    let mut p384 = encryption_jwk();
    p384["crv"] = json!("P-384");
    let mut off_curve = encryption_jwk();
    off_curve["y"] = off_curve["x"].clone();

    for jwk in [rsa, p384, off_curve] {
        let server = verifier().await;
        let err = refused(&holder, encrypted_request(&server, jwk.clone(), None)).await;
        assert_request_validation(&err);
        assert_error_posted(&server, "invalid_request", true).await;
    }
}

// ---------------------------------------------------------------------------
// When nothing is sent
// ---------------------------------------------------------------------------

/// A request whose client authentication fails gets no error response: its
/// `response_uri` is not bound to its Client Identifier.
#[tokio::test]
async fn an_unbound_redirect_uri_request_gets_no_error_response() {
    let _dev = DevHttp::set(true).await;
    let server = verifier().await;
    let request = bound_request(
        &server,
        json!({
            "client_id": "redirect_uri:https://verifier.example/response",
            "transaction_data": ["eyJ9"]
        }),
    );

    let err = refused(&identity_holder().await, request).await;
    assert_request_validation(&err);
    assert_nothing_posted(&server).await;
}

/// §8.5 lists an unsupported Client Identifier Prefix under
/// `invalid_request`, but such a request names no verifier its
/// `response_uri` is bound to, so nothing is sent. The same holds for a
/// Client Identifier without a prefix (pre-registered, §5.9.2), which the
/// holder does not support.
#[tokio::test]
async fn an_unsupported_client_identifier_prefix_gets_no_error_response() {
    let _dev = DevHttp::set(true).await;
    let holder = identity_holder().await;
    for client_id in [
        "openid_federation:https://verifier.example",
        "verifier_attestation:verifier.example",
        "web-origin:https://verifier.example",
        "origin:https://verifier.example",
        "verifier.example",
    ] {
        // As an object.
        let server = verifier().await;
        let request = bound_request(&server, json!({ "client_id": client_id }));
        let err = refused(&holder, request.clone()).await;
        assert_request_validation(&err);
        assert_nothing_posted(&server).await;

        // As plain URL parameters.
        let params: Vec<(String, String)> = request
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| {
                let value = match value {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                (key.clone(), value)
            })
            .collect();
        let url = Url::parse_with_params("openid4vp://", &params).unwrap();
        let err = match holder.authorization_request(AuthRequest::Url(url)).await {
            Ok(_) => panic!("{client_id} was accepted"),
            Err(err) => err,
        };
        assert_request_validation(&err);
        assert_nothing_posted(&server).await;
    }
}

/// The DC API response modes have no `response_uri` (the crate puts a
/// placeholder in `return_uri()`), and the holder refuses them before
/// checking the request, so no error response is sent. The request also
/// carries `transaction_data`: had it been checked, the error would be
/// `RequestValidation`.
#[tokio::test]
async fn dc_api_requests_get_no_error_response() {
    let holder = identity_holder().await;
    for response_mode in ["dc_api", "dc_api.jwt"] {
        let request = json!({
            "client_id": "redirect_uri:https://example.com",
            "response_type": "vp_token",
            "response_mode": response_mode,
            "state": STATE,
            "nonce": "n",
            "transaction_data": ["eyJ9"],
            "client_metadata": { "jwks": { "keys": [encryption_jwk()] } },
            "dcql_query": {
                "credentials": [{ "id": "q", "format": "jwt_vc_json" }]
            }
        });
        let err = refused(&holder, request).await;
        assert!(
            matches!(err, OID4VPError::UnsupportedResponseMode(_)),
            "{response_mode}: {err:?}"
        );
    }
}

/// An http `response_uri` is refused before anything is sent to it.
#[tokio::test]
async fn an_http_response_uri_gets_no_error_response() {
    // Holding the lock with dev http off: the loopback verifier is refused
    // like any other http URL.
    let _dev = DevHttp::set(false).await;
    let server = verifier().await;
    let request = bound_request(&server, json!({ "transaction_data": ["eyJ9"] }));

    let err = refused(&identity_holder().await, request).await;
    let OID4VPError::RequestValidation(message) = &err else {
        panic!("expected RequestValidation, got {err:?}");
    };
    assert!(message.contains("https is required"), "{message}");
    assert_nothing_posted(&server).await;
}

// ---------------------------------------------------------------------------
// Sending is best effort
// ---------------------------------------------------------------------------

/// A verifier that rejects the error response does not change the cause the
/// holder returns.
#[tokio::test]
async fn a_failing_verifier_does_not_replace_the_cause() {
    let _dev = DevHttp::set(true).await;
    let server = verifier_with(500, Duration::ZERO).await;
    let request = bound_request(&server, json!({ "transaction_data": ["eyJ9"] }));

    let err = refused(&identity_holder().await, request).await;
    assert_request_validation(&err);
    assert_error_posted(&server, "invalid_transaction_data", true).await;
}

/// A verifier that does not answer delays the refusal by at most the holder's
/// 10 second bound, and the cause is returned.
#[tokio::test]
async fn a_slow_verifier_does_not_hold_the_refusal() {
    let _dev = DevHttp::set(true).await;
    let server = verifier_with(200, Duration::from_secs(60)).await;

    let request = bound_request(&server, json!({ "transaction_data": ["eyJ9"] }));

    let start = Instant::now();
    let err = refused(&identity_holder().await, request).await;
    let elapsed = start.elapsed();
    assert_request_validation(&err);
    assert!(elapsed < Duration::from_secs(20), "took {elapsed:?}");
    assert_error_posted(&server, "invalid_transaction_data", true).await;
}

// ---------------------------------------------------------------------------
// Request Objects passed by value (§5.9.3)
// ---------------------------------------------------------------------------

/// A bound `redirect_uri` request is accepted, plain, and nothing is sent.
#[tokio::test]
async fn a_bound_redirect_uri_object_is_accepted() {
    let _dev = DevHttp::set(true).await;
    let server = verifier().await;

    let permission_request = submit(&identity_holder().await, bound_request(&server, json!({})))
        .await
        .expect("a bound redirect_uri request was refused");
    assert_eq!(permission_request.credentials().len(), 1);
    assert_eq!(
        permission_request.verifier_authentication(),
        VerifierAuthentication::NotX509
    );
    assert_nothing_posted(&server).await;
}

/// `decentralized_identifier` requests must be signed (§5.9.3), and an object
/// carries no signature.
#[tokio::test]
async fn a_decentralized_identifier_object_is_refused() {
    let _dev = DevHttp::set(true).await;
    let server = verifier().await;
    let request = bound_request(
        &server,
        json!({ "client_id": "decentralized_identifier:did:web:verifier.example" }),
    );

    let err = refused(&identity_holder().await, request).await;
    assert_request_validation(&err);
    assert_nothing_posted(&server).await;
}

/// X.509 prefixes need a signed Request Object (§5.9.3), and an object carries
/// no signature: it is refused without an error response, also when its
/// response goes to the host it names.
#[tokio::test]
async fn x509_objects_are_refused_without_an_error_response() {
    let _dev = DevHttp::set(true).await;
    let holder = identity_holder().await;
    let leaf = TestCert::self_signed_leaf("localhost");
    for client_id in [
        "x509_san_dns:localhost".to_string(),
        "x509_san_dns:verifier.example".to_string(),
        format!("x509_hash:{}", leaf.x509_hash()),
    ] {
        let server = verifier().await;
        // `localhost`: a DNS name for the loopback verifier.
        let response_uri = response_uri(&server).replace("127.0.0.1", "localhost");
        let request = bound_request(
            &server,
            json!({
                "client_id": client_id,
                "response_uri": response_uri,
                "transaction_data": ["eyJ9"],
            }),
        );
        let err = refused(&holder, request).await;
        assert!(
            matches!(err, OID4VPError::UntrustedVerifier(_)),
            "expected UntrustedVerifier, got {err:?}"
        );
        assert_nothing_posted(&server).await;
    }
}

// ---------------------------------------------------------------------------
// Declining and metadata
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Declining a request without a match, on the user's action
// ---------------------------------------------------------------------------

const DECLINED_REDIRECT: &str = "https://verifier.example/declined";

/// A verifier that answers the decline with a `redirect_uri`.
async fn declining_verifier() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/response"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "redirect_uri": DECLINED_REDIRECT })),
        )
        .mount(&server)
        .await;
    server
}

/// Asserts that `server` got exactly the bytes `deny_permission` sends:
/// `access_denied` and the `state`, form-encoded.
async fn assert_declined(server: &MockServer) {
    let received = server.received_requests().await.unwrap();
    assert_eq!(received.len(), 1, "expected one POST");
    assert_eq!(
        String::from_utf8(received[0].body.clone()).unwrap(),
        format!("error=access_denied&state={STATE}")
    );
    let header = |name: &str| received[0].headers.get(name).unwrap().to_str().unwrap();
    assert_eq!(header("content-type"), "application/x-www-form-urlencoded");
    assert_eq!(header("prefer"), "OID4VP-1.0.0");
}

fn assert_request_not_found(result: Result<Option<Url>, OID4VPError>) {
    assert!(
        matches!(result, Err(OID4VPError::AuthorizationRequestNotFound)),
        "expected AuthorizationRequestNotFound, got {result:?}"
    );
}

/// The user's decline sends `access_denied` once, with the bytes of
/// `deny_permission`, and returns the verifier's `redirect_uri`.
#[tokio::test]
async fn deny_unmatched_request_sends_access_denied_once() {
    let _dev = DevHttp::set(true).await;
    let server = declining_verifier().await;
    let holder = empty_holder().await;

    let err = refused(&holder, bound_request(&server, json!({}))).await;
    assert_no_credentials_found(&err);
    assert_nothing_posted(&server).await;

    let redirect = holder.deny_unmatched_request().await.unwrap();
    assert_eq!(redirect, Some(Url::parse(DECLINED_REDIRECT).unwrap()));
    assert_declined(&server).await;

    assert_request_not_found(holder.deny_unmatched_request().await);
    assert_eq!(posted(&server).await.len(), 1);
}

#[tokio::test]
async fn deny_unmatched_request_needs_a_request_without_a_match() {
    let _dev = DevHttp::set(true).await;

    // Before any request.
    assert_request_not_found(empty_holder().await.deny_unmatched_request().await);

    // After an accepted request.
    let server = verifier().await;
    let holder = identity_holder().await;
    submit(&holder, bound_request(&server, json!({})))
        .await
        .expect("the request was refused");
    assert_request_not_found(holder.deny_unmatched_request().await);
    assert_nothing_posted(&server).await;

    // After a request refused for another reason.
    let server = verifier().await;
    let holder = empty_holder().await;
    let request = bound_request(&server, json!({ "transaction_data": ["eyJ9"] }));
    assert_request_validation(&refused(&holder, request).await);
    assert_request_not_found(holder.deny_unmatched_request().await);
    assert_error_posted(&server, "invalid_transaction_data", true).await;
}

/// Each request replaces the one kept: a decline goes to the latest request
/// without a match, and to none once a later request had a different outcome.
#[tokio::test]
async fn deny_unmatched_request_applies_to_the_latest_request_only() {
    let _dev = DevHttp::set(true).await;
    let holder = empty_holder().await;

    // A later request refused for another reason.
    let first = verifier().await;
    assert_no_credentials_found(&refused(&holder, bound_request(&first, json!({}))).await);
    let later = verifier().await;
    let request = bound_request(&later, json!({ "transaction_data": ["eyJ9"] }));
    assert_request_validation(&refused(&holder, request).await);
    assert_request_not_found(holder.deny_unmatched_request().await);
    assert_nothing_posted(&first).await;

    // A later request that fails client authentication.
    let first = verifier().await;
    assert_no_credentials_found(&refused(&holder, bound_request(&first, json!({}))).await);
    let unbound = bound_request(
        &first,
        json!({ "client_id": "redirect_uri:https://verifier.example/response" }),
    );
    assert_request_validation(&refused(&holder, unbound).await);
    assert_request_not_found(holder.deny_unmatched_request().await);
    assert_nothing_posted(&first).await;

    // A later request without a match.
    let first = verifier().await;
    assert_no_credentials_found(&refused(&holder, bound_request(&first, json!({}))).await);
    let later = declining_verifier().await;
    assert_no_credentials_found(&refused(&holder, bound_request(&later, json!({}))).await);
    holder.deny_unmatched_request().await.unwrap();
    assert_nothing_posted(&first).await;
    assert_declined(&later).await;
}

/// The facade's presentation signer, over the holder tests' [`KeySigner`].
#[derive(Debug)]
struct FacadeSigner(KeySigner);

#[async_trait::async_trait]
impl Oid4vpPresentationSigner for FacadeSigner {
    async fn sign(&self, key_id: String, payload: Vec<u8>) -> Result<Vec<u8>, Oid4vpFacadeError> {
        PresentationSigner::sign(&self.0, key_id, payload)
            .await
            .map_err(|e| Oid4vpFacadeError::RequestParsing(e.to_string()))
    }
    fn algorithm(&self) -> Algorithm {
        PresentationSigner::algorithm(&self.0)
    }
    async fn verification_method(&self, key_id: String) -> String {
        PresentationSigner::verification_method(&self.0, key_id).await
    }
    fn did(&self, key_id: String) -> String {
        PresentationSigner::did(&self.0, key_id)
    }
    fn cryptosuite(&self) -> CryptosuiteString {
        PresentationSigner::cryptosuite(&self.0)
    }
    fn jwk(&self, key_id: String) -> String {
        PresentationSigner::jwk(&self.0, key_id)
    }
}

async fn facade_holder(credentials: Vec<Arc<ParsedCredential>>) -> Arc<Oid4vpHolder> {
    Oid4vpHolder::new_with_credentials(
        credentials,
        vec![],
        Box::new(FacadeSigner(KeySigner {
            jwk: JWK::generate_p256(),
        })),
        String::new(),
        None,
        None,
        None,
    )
    .await
    .expect("failed to construct facade holder")
}

async fn facade_start(
    holder: &Oid4vpHolder,
    request: Value,
    version: Oid4vpVersion,
) -> Result<(), Oid4vpFacadeError> {
    holder
        .start_with_supported_versions(request.to_string(), vec![version])
        .await
        .map(|_| ())
}

fn assert_facade_no_credentials_found(result: Result<(), Oid4vpFacadeError>) {
    assert!(
        matches!(
            result,
            Err(Oid4vpFacadeError::V1(OID4VPError::PermissionRequest(
                PermissionRequestError::NoCredentialsFound
            )))
        ),
        "expected NoCredentialsFound, got {result:?}"
    );
}

fn assert_facade_request_not_found(result: Result<Option<Url>, Oid4vpFacadeError>) {
    assert!(
        matches!(
            result,
            Err(Oid4vpFacadeError::V1(
                OID4VPError::AuthorizationRequestNotFound
            ))
        ),
        "expected AuthorizationRequestNotFound, got {result:?}"
    );
}

/// The facade keeps the v1 request without a match of its last `start*` call
/// for the user's decline, as the holder does.
#[tokio::test]
async fn the_facade_declines_an_unmatched_request_on_the_users_action() {
    let _dev = DevHttp::set(true).await;

    // Before any request.
    let holder = facade_holder(vec![]).await;
    assert_facade_request_not_found(holder.deny_unmatched_request().await);

    // Nothing is sent until the user declines, then once.
    let server = declining_verifier().await;
    assert_facade_no_credentials_found(
        facade_start(
            &holder,
            bound_request(&server, json!({})),
            Oid4vpVersion::V1,
        )
        .await,
    );
    assert_nothing_posted(&server).await;
    let redirect = holder.deny_unmatched_request().await.unwrap();
    assert_eq!(redirect, Some(Url::parse(DECLINED_REDIRECT).unwrap()));
    assert_declined(&server).await;
    assert_facade_request_not_found(holder.deny_unmatched_request().await);

    // A later request with a different outcome clears it.
    let first = verifier().await;
    assert_facade_no_credentials_found(
        facade_start(&holder, bound_request(&first, json!({})), Oid4vpVersion::V1).await,
    );
    let later = verifier().await;
    let request = bound_request(&later, json!({ "transaction_data": ["eyJ9"] }));
    assert!(facade_start(&holder, request, Oid4vpVersion::V1)
        .await
        .is_err());
    assert_facade_request_not_found(holder.deny_unmatched_request().await);
    assert_nothing_posted(&first).await;
    assert_error_posted(&later, "invalid_transaction_data", true).await;

    // After an accepted request.
    let holder = facade_holder(vec![identity_credential().await]).await;
    let server = verifier().await;
    facade_start(
        &holder,
        bound_request(&server, json!({})),
        Oid4vpVersion::V1,
    )
    .await
    .expect("the request was refused");
    assert_facade_request_not_found(holder.deny_unmatched_request().await);
    assert_nothing_posted(&server).await;
}

/// A provider that offers nothing and holds back its first answer until
/// `release` is notified, so that a later request can overtake the first one.
#[derive(Debug, Default)]
struct HeldProvider {
    asked: AtomicUsize,
    reached: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl DynamicCredentialProvider for HeldProvider {
    async fn offers(&self, _query: DcqlCredentialQueryJson) -> Vec<DynamicCredentialOffer> {
        if self.asked.fetch_add(1, Ordering::SeqCst) == 0 {
            self.reached.notify_one();
            self.release.notified().await;
        }
        vec![]
    }

    async fn issue(
        &self,
        _offer_id: String,
        _binding: PresentationBinding,
    ) -> Result<IssuedCredential, DynamicCredentialError> {
        Err(DynamicCredentialError::IssuanceFailed("not used".into()))
    }
}

/// When requests overlap, the latest call decides what can be declined,
/// whichever finishes last.
#[tokio::test]
async fn an_overtaken_request_is_not_kept_for_the_decline() {
    let _dev = DevHttp::set(true).await;

    // The later request has no match either: the decline is for that one.
    let provider = Arc::new(HeldProvider::default());
    let holder = holder_with(vec![], vec![provider.clone()]).await;
    let (first, later) = (verifier().await, declining_verifier().await);
    let (first_err, ()) = tokio::join!(refused(&holder, bound_request(&first, json!({}))), async {
        provider.reached.notified().await;
        let err = refused(&holder, bound_request(&later, json!({}))).await;
        assert_no_credentials_found(&err);
        provider.release.notify_one();
    });
    assert_no_credentials_found(&first_err);
    holder.deny_unmatched_request().await.unwrap();
    assert_declined(&later).await;
    assert_nothing_posted(&first).await;

    // The later request was accepted: there is nothing to decline.
    let provider = Arc::new(HeldProvider::default());
    let holder = holder_with(vec![identity_credential().await], vec![provider.clone()]).await;
    let (first, later) = (verifier().await, verifier().await);
    let unmatched = json!({
        "dcql_query": { "credentials": [{ "id": "mdl", "format": "mso_mdoc" }] }
    });
    let (first_err, ()) = tokio::join!(refused(&holder, bound_request(&first, unmatched)), async {
        provider.reached.notified().await;
        submit(&holder, bound_request(&later, json!({})))
            .await
            .expect("the later request was refused");
        provider.release.notify_one();
    });
    assert_no_credentials_found(&first_err);
    assert_request_not_found(holder.deny_unmatched_request().await);
    assert_nothing_posted(&first).await;
    assert_nothing_posted(&later).await;
}

/// A verifier that answers the first POST with 500 and the next with 200.
async fn recovering_verifier() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    server
}

/// A decline that could not be sent can be tried again.
#[tokio::test]
async fn a_failed_decline_can_be_tried_again() {
    let _dev = DevHttp::set(true).await;

    let server = recovering_verifier().await;
    let holder = empty_holder().await;
    assert_no_credentials_found(&refused(&holder, bound_request(&server, json!({}))).await);
    let err = holder.deny_unmatched_request().await.unwrap_err();
    assert!(matches!(err, OID4VPError::ResponseSubmission(_)), "{err:?}");
    holder.deny_unmatched_request().await.unwrap();
    assert_request_not_found(holder.deny_unmatched_request().await);
    assert_eq!(posted(&server).await.len(), 2);

    let server = recovering_verifier().await;
    let holder = facade_holder(vec![]).await;
    let request = bound_request(&server, json!({}));
    assert_facade_no_credentials_found(facade_start(&holder, request, Oid4vpVersion::V1).await);
    let err = holder.deny_unmatched_request().await.unwrap_err();
    assert!(
        matches!(
            err,
            Oid4vpFacadeError::V1(OID4VPError::ResponseSubmission(_))
        ),
        "{err:?}"
    );
    holder.deny_unmatched_request().await.unwrap();
    assert_facade_request_not_found(holder.deny_unmatched_request().await);
    assert_eq!(posted(&server).await.len(), 2);
}

/// The facade, like the holder, keeps the latest call's request only.
#[tokio::test]
async fn the_facade_does_not_keep_an_overtaken_request() {
    let _dev = DevHttp::set(true).await;
    let provider = Arc::new(HeldProvider::default());
    let holder = Oid4vpHolder::new_with_credentials_and_providers(
        vec![],
        vec![],
        Box::new(FacadeSigner(KeySigner {
            jwk: JWK::generate_p256(),
        })),
        String::new(),
        None,
        None,
        vec![provider.clone()],
        None,
    )
    .await
    .unwrap();
    let (first, later) = (verifier().await, declining_verifier().await);
    let (first_result, ()) = tokio::join!(
        facade_start(&holder, bound_request(&first, json!({})), Oid4vpVersion::V1),
        async {
            provider.reached.notified().await;
            assert_facade_no_credentials_found(
                facade_start(&holder, bound_request(&later, json!({})), Oid4vpVersion::V1).await,
            );
            provider.release.notify_one();
        }
    );
    assert_facade_no_credentials_found(first_result);
    holder.deny_unmatched_request().await.unwrap();
    assert_declined(&later).await;
    assert_nothing_posted(&first).await;
}

/// Draft 18 requests are out of scope: nothing is kept for them.
#[tokio::test]
async fn the_facade_keeps_no_draft18_request() {
    let _dev = DevHttp::set(true).await;
    let server = verifier().await;
    let response_uri = response_uri(&server);
    let request = json!({
        "client_id": response_uri,
        "client_id_scheme": "redirect_uri",
        "response_uri": response_uri,
        "response_type": "vp_token",
        "response_mode": "direct_post",
        "state": STATE,
        "nonce": "nonce-validation",
        "client_metadata": {
            "vp_formats": { "ldp_vp": { "proof_type": ["ecdsa-rdfc-2019"] } }
        },
        "presentation_definition": {
            "id": "pd",
            "input_descriptors": [{
                "id": "alumni",
                "format": { "ldp_vc": { "proof_type": ["DataIntegrityProof"] } },
                "constraints": {
                    "fields": [{ "path": ["$.credentialSubject.alumniOf.name"] }]
                }
            }]
        }
    });
    let holder = facade_holder(vec![]).await;

    let err = facade_start(&holder, request, Oid4vpVersion::Draft18)
        .await
        .expect_err("a draft 18 request without a match was accepted");
    assert!(matches!(err, Oid4vpFacadeError::Draft18(_)), "{err:?}");
    assert_facade_request_not_found(holder.deny_unmatched_request().await);
    assert_nothing_posted(&server).await;
}

/// `deny_permission` sends `access_denied` and the `state`, form-encoded, and
/// nothing else.
#[tokio::test]
async fn deny_permission_sends_access_denied_and_state_only() {
    let _dev = DevHttp::set(true).await;
    let server = verifier().await;
    let holder = identity_holder().await;
    let permission_request = submit(&holder, bound_request(&server, json!({})))
        .await
        .unwrap();

    holder.deny_permission(permission_request).await.unwrap();

    let received = server.received_requests().await.unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(
        String::from_utf8(received[0].body.clone()).unwrap(),
        format!("error=access_denied&state={STATE}")
    );
    let header = |name: &str| received[0].headers.get(name).unwrap().to_str().unwrap();
    assert_eq!(header("content-type"), "application/x-www-form-urlencoded");
    assert_eq!(header("prefer"), "OID4VP-1.0.0");
}

/// The wallet metadata lists exactly the Client Identifier Prefixes the holder
/// accepts (§10).
#[test]
fn metadata_lists_the_accepted_client_identifier_prefixes() {
    let metadata = serde_json::to_value(Holder::metadata().unwrap()).unwrap();
    assert_eq!(
        metadata["client_id_prefixes_supported"],
        json!([
            "decentralized_identifier",
            "redirect_uri",
            "x509_san_dns",
            "x509_hash"
        ])
    );
}

// ---------------------------------------------------------------------------
// ISO 18013-7 Annex B and DC API entry points
// ---------------------------------------------------------------------------

/// An mdoc request for the Annex B facade, as an OID4VP 1.0 or draft 18
/// object, whose `redirect_uri` Client Identifier is `client_uri`.
fn annex_b_request(draft18: bool, client_uri: &str, extra: Value) -> Value {
    let mut request = json!({
        "client_id": format!("redirect_uri:{client_uri}"),
        "response_uri": client_uri,
        "response_type": "vp_token",
        "response_mode": "direct_post.jwt",
        "nonce": "nonce-validation"
    });
    merge(
        &mut request,
        if draft18 {
            json!({
                "client_metadata": {
                    "jwks": { "keys": [encryption_jwk()] },
                    "vp_formats": { "mso_mdoc": {} },
                    "authorization_encrypted_response_alg": "ECDH-ES",
                    "authorization_encrypted_response_enc": "A256GCM"
                },
                "presentation_definition": { "id": "pd", "input_descriptors": [] }
            })
        } else {
            json!({
                "client_metadata": {
                    "jwks": { "keys": [encryption_jwk()] },
                    "vp_formats_supported": { "mso_mdoc": {} },
                    "encrypted_response_enc_values_supported": ["A256GCM"]
                },
                "dcql_query": {
                    "credentials": [{
                        "id": "mdl",
                        "format": "mso_mdoc",
                        "meta": { "doctype_value": "org.iso.18013.5.1.mDL" }
                    }]
                }
            })
        },
    );
    merge(&mut request, extra);
    request
}

/// The facade modes that process an OID4VP 1.0 (`false`) or draft 18 (`true`)
/// request.
const ANNEX_B_MODES: [(bool, Oid4vp180137CompatibilityMode); 4] = [
    (false, Oid4vp180137CompatibilityMode::Auto),
    (false, Oid4vp180137CompatibilityMode::V1),
    (true, Oid4vp180137CompatibilityMode::Auto),
    (true, Oid4vp180137CompatibilityMode::Draft18),
];

async fn annex_b(request: Value, mode: Oid4vp180137CompatibilityMode) -> Result<(), String> {
    Oid4vp180137Facade::new(vec![], Arc::new(RustTestKeyManager::default()), None)
        .unwrap()
        .process_request_with_compatibility_mode(request.to_string(), mode)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// The Annex B facade binds the `response_uri` of a `redirect_uri` request to
/// its Client Identifier, as the holder does (OID4VP 1.0 §5.9.3, draft 18
/// §5.7).
#[tokio::test]
async fn annex_b_redirect_uri_requests_are_bound_to_the_response_uri() {
    let client_uri = "https://verifier.example/response";
    for (draft18, mode) in ANNEX_B_MODES {
        annex_b(annex_b_request(draft18, client_uri, json!({})), mode)
            .await
            .unwrap_or_else(|e| panic!("a bound request was refused in {mode:?}: {e}"));

        let err = annex_b(
            annex_b_request(
                draft18,
                client_uri,
                json!({ "response_uri": "https://other.example/response" }),
            ),
            mode,
        )
        .await
        .expect_err("an unbound request was accepted");
        assert!(err.contains("does not match"), "{mode:?}: {err}");
    }
}

/// A DC API Response Mode is refused outside the DC API. The crate stands in
/// `https://example.com/` for the missing `response_uri`, so a request with
/// that Client Identifier gets as far as the Response Mode check.
#[tokio::test]
async fn annex_b_refuses_dc_api_response_modes() {
    for response_mode in ["dc_api", "dc_api.jwt"] {
        for (draft18, mode) in ANNEX_B_MODES {
            let request = annex_b_request(
                draft18,
                "https://example.com",
                json!({ "response_mode": response_mode, "response_uri": null }),
            );
            let err = annex_b(request, mode)
                .await
                .expect_err("a DC API response mode was accepted");
            assert!(
                err.contains(&format!("cannot respond to {response_mode} with a JWE")),
                "{mode:?}: {err}"
            );
        }

        // The Annex B handler accepts signed requests only.
        let pki = TestPki::new("verifier.example");
        let client_id = format!("x509_hash:{}", pki.leaf.x509_hash());
        let claims = annex_b_request(
            false,
            "https://example.com",
            json!({
                "client_id": client_id,
                "response_mode": response_mode,
                "response_uri": null
            }),
        );
        let url = Url::parse_with_params(
            "mdoc-openid4vp://",
            [
                ("client_id", client_id.as_str()),
                ("request", &signed_request(&claims, &[&pki.leaf])),
            ],
        )
        .unwrap();
        let handler = OID4VP180137::new(
            vec![],
            Arc::new(RustTestKeyManager::default()),
            Some(vec![pki.root.pem()]),
        )
        .unwrap();
        let Err(err) = handler.process_request(url).await else {
            panic!("a DC API response mode was accepted");
        };
        assert!(
            err.to_string()
                .contains(&format!("cannot respond to {response_mode} with a JWE")),
            "{err}"
        );
    }
}

/// The DC API accepts only its own Response Modes (OID4VP 1.0 Appendix A.2),
/// for signed and for unsigned requests.
#[tokio::test]
async fn the_dc_api_refuses_direct_post_response_modes() {
    const ORIGIN: &str = "https://verifier.example";
    let pki = TestPki::new("verifier.example");
    let keystore = Arc::new(RustTestKeyManager::default());
    let key_alias = KeyAlias("mdl".into());
    keystore
        .generate_p256_signing_key(key_alias.clone())
        .await
        .unwrap();
    let mdoc = Arc::new(crate::mdl::util::generate_test_mdl(keystore, key_alias).unwrap());

    for response_mode in ["direct_post", "direct_post.jwt"] {
        let claims = annex_b_request(
            false,
            "https://verifier.example/response",
            json!({
                "client_id": "x509_san_dns:verifier.example",
                "response_mode": response_mode,
                "expected_origins": [ORIGIN]
            }),
        );
        let mut unsigned = claims.clone();
        merge(&mut unsigned, json!({ "client_id": null }));
        let signed = json!({ "request": signed_request(&claims, &[&pki.leaf]) });

        for (request, expected) in [
            (signed, "missing the 'client_id' parameter"),
            (unsigned, "only accepted over the DC API"),
        ] {
            let Err(err) = handle_dc_api_request(
                "mdl".into(),
                mdoc.clone(),
                ORIGIN.into(),
                request.to_string(),
                Some(vec![pki.root.pem()]),
            )
            .await
            else {
                panic!("{response_mode} was accepted over the DC API");
            };
            assert!(err.to_string().contains(expected), "{err}");
        }
    }
}
