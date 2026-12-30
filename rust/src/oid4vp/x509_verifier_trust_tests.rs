//! End-to-end tests of X.509 verifier trust (OID4VP 1.0 §5.9.3). A request
//! signed with a certificate that does not chain to a trusted root is accepted,
//! and the verifier is then reported as unauthenticated. The exception is an
//! `x509_san_dns` request outside the DC API whose response does not go to the
//! host the certificate names: it is refused before anything is sent.
//! Outside the DC API, an `x509_san_dns` response must go to the host
//! the certificate names even when the chain is trusted, since the SDK keeps
//! no list of trusted `client_id`s. Each entry point is covered: the
//! `openid4vp://` facade, the ISO 18013-7 handler and facade
//! (`mdoc-openid4vp://`, v1 and draft 18), and the DC API.
//!
//! A chain that is not sound (expired, a bad signature, outside its issuer's
//! name constraints) is refused whatever the host and the roots, and so is an
//! unsigned request with an X.509 prefix. The last test covers the same entry
//! points for a request with `redirect_uri` next to `response_uri`.

#![allow(deprecated)]

use std::sync::Arc;

use p256::ecdsa::Signature;
use serde_json::{json, Value};
use ssi::{
    claims::{data_integrity::CryptosuiteString, jws::JwsSigner},
    crypto::Algorithm,
    JWK,
};
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, ResponseTemplate,
};

use crate::{
    context::default_ld_json_context,
    credential::{json_vc::JsonVc, mdoc::Mdoc, ParsedCredential},
    crypto::{KeyAlias, KeyStore, RustTestKeyManager},
    did::DidMethod,
    https::test_support::DevHttp,
    oid4vp::{
        dc_api::handle_dc_api_request,
        facade::{
            Oid4vpFacadeError, Oid4vpHolder, Oid4vpPresentationSigner, Oid4vpResponseOptions,
        },
        iso_18013_7::{facade::Oid4vp180137Facade, ApprovedResponse180137, OID4VP180137},
        test_x509::{signed_request, TestCert, TestPki},
        verifier_trust::VerifierAuthentication,
    },
    tests::load_jwk,
};

/// The name in the verifier certificates.
const VERIFIER_NAME: &str = "bank.example";

// ---------------------------------------------------------------------------
// Mock verifier: serves the Request Object and records what is POSTed.
// ---------------------------------------------------------------------------

struct Verifier {
    server: MockServer,
}

impl Verifier {
    /// A verifier serving `jwt(base)` at `/request.jwt`, where `base` is its
    /// own URL on `host` (`127.0.0.1` or `localhost`), and accepting POSTs.
    async fn start(host: &str, jwt: impl Fn(&str) -> String) -> Self {
        // Not `MockServer::start()`: pooled servers hand a port to the next
        // test while the shared HTTP client may still hold a keep-alive
        // connection to it, which then fails the request fetch.
        let server = MockServer::builder().start().await;
        let base = server.uri().replace("127.0.0.1", host);
        Mock::given(method("GET"))
            .and(path("/request.jwt"))
            .respond_with(ResponseTemplate::new(200).set_body_string(jwt(&base)))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
            .mount(&server)
            .await;
        Self { server }
    }

    fn request_uri(&self) -> String {
        urlencoding::encode(&format!("{}/request.jwt", self.server.uri())).into_owned()
    }

    async fn posts(&self) -> usize {
        self.server
            .received_requests()
            .await
            .unwrap_or_default()
            .iter()
            .filter(|r| r.method.as_str() == "POST")
            .count()
    }
}

/// What happened to a request, end to end.
#[derive(Debug)]
struct Outcome {
    /// `Err` when the wallet refused the request; `Ok` holds what the consent
    /// screen would name and how the verifier was authenticated.
    accepted: Result<(String, VerifierAuthentication), String>,
    /// POSTs the verifier received.
    posts: usize,
}

/// Runs every case of a test, prints one line per case, and fails at the end
/// listing the cases that went wrong, so one run shows the whole table.
#[derive(Default)]
struct Cases(Vec<String>);

impl Cases {
    /// The request must be refused as untrusted, with nothing sent.
    fn refused(&mut self, case: &str, outcome: Outcome) {
        self.refused_for(case, outcome, "not trusted");
    }

    /// The request must be refused with an error containing `reason`, with
    /// nothing sent.
    fn refused_for(&mut self, case: &str, outcome: Outcome, reason: &str) {
        let ok = matches!(&outcome.accepted, Err(e) if e.contains(reason)) && outcome.posts == 0;
        self.record(
            case,
            ok,
            &format!("refused ({reason}), nothing sent"),
            &outcome,
        );
    }

    /// The request must be accepted, with `expected` authentication, and the
    /// response must reach the verifier (`posts` is 0 for the DC API, which
    /// returns the response to the platform).
    fn accepted(
        &mut self,
        case: &str,
        outcome: Outcome,
        expected: VerifierAuthentication,
        posts: usize,
    ) {
        let ok =
            matches!(&outcome.accepted, Ok((_, a)) if *a == expected) && outcome.posts == posts;
        self.record(case, ok, &format!("accepted as {expected:?}"), &outcome);
    }

    /// An unsigned DC API request: refused as untrusted while its
    /// `client_id` is read, or accepted on the calling origin alone once an
    /// unsigned request's `client_id` is ignored (OID4VP 1.0 Appendix A). It
    /// is never reported as an X.509 verifier.
    fn not_x509_authenticated(&mut self, case: &str, outcome: Outcome) {
        let ok = match &outcome.accepted {
            Err(e) => e.contains(UNTRUSTED_VERIFIER),
            Ok((_, authentication)) => *authentication == VerifierAuthentication::NotX509,
        } && outcome.posts == 0;
        self.record(
            case,
            ok,
            "refused (UntrustedVerifier) or accepted as NotX509",
            &outcome,
        );
    }

    fn record(&mut self, case: &str, ok: bool, expected: &str, outcome: &Outcome) {
        let got = match &outcome.accepted {
            Ok((label, authentication)) => format!(
                "accepted, consent label {label:?}, {authentication:?}, {} POST(s) to the verifier",
                outcome.posts
            ),
            Err(error) => format!(
                "refused ({}), {} POST(s)",
                error.replace('\n', " "),
                outcome.posts
            ),
        };
        let verdict = if ok { "PASS" } else { "FAIL" };
        println!("[case] {verdict} {case}: expected {expected}; got {got}");
        if !ok {
            self.0
                .push(format!("{case}: expected {expected}; got {got}"));
        }
    }

    #[track_caller]
    fn finish(self) {
        assert!(self.0.is_empty(), "failed cases:\n{}", self.0.join("\n"));
    }
}

fn roots_label(roots: &Option<Vec<String>>) -> &'static str {
    if roots.is_some() {
        "roots configured"
    } else {
        "no roots"
    }
}

// ---------------------------------------------------------------------------
// `openid4vp://`: the `Oid4vpHolder` facade over the v1 Holder.
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct PresentationSigner(JWK);

#[async_trait::async_trait]
impl Oid4vpPresentationSigner for PresentationSigner {
    async fn sign(&self, _: String, payload: Vec<u8>) -> Result<Vec<u8>, Oid4vpFacadeError> {
        let signature = self.0.sign_bytes(&payload).await.unwrap();
        Ok(Signature::from_slice(&signature)
            .unwrap()
            .to_der()
            .as_bytes()
            .to_vec())
    }
    fn algorithm(&self) -> Algorithm {
        Algorithm::ES256
    }
    async fn verification_method(&self, _: String) -> String {
        DidMethod::Key
            .vm_from_jwk(&self.jwk(String::new()))
            .await
            .unwrap()
            .id
            .to_string()
    }
    fn did(&self, _: String) -> String {
        DidMethod::Key
            .did_from_jwk(&self.jwk(String::new()))
            .unwrap()
            .to_string()
    }
    fn cryptosuite(&self) -> CryptosuiteString {
        CryptosuiteString::new("ecdsa-rdfc-2019".into()).unwrap()
    }
    fn jwk(&self, _: String) -> String {
        serde_json::to_string(&self.0.to_public()).unwrap()
    }
}

async fn oid4vp_holder(roots: Option<Vec<String>>) -> Arc<Oid4vpHolder> {
    let vc =
        JsonVc::new_from_json(include_str!("../../tests/examples/alumni_vc.json").into()).unwrap();
    Oid4vpHolder::new_with_credentials(
        vec![ParsedCredential::new_ldp_vc(vc)],
        vec![],
        Box::new(PresentationSigner(load_jwk())),
        String::new(),
        Some(default_ld_json_context()),
        None,
        roots,
    )
    .await
    .unwrap()
}

fn ldp_claims(client_id: &str, response_uri: &str) -> Value {
    json!({
        "client_id": client_id,
        "response_uri": response_uri,
        "response_type": "vp_token",
        "response_mode": "direct_post",
        "nonce": "test-nonce",
        "client_metadata": {
            "vp_formats_supported": { "ldp_vc": { "proof_type_values": ["ecdsa-rdfc-2019"] } }
        },
        "dcql_query": { "credentials": [{
            "id": "a",
            "format": "ldp_vc",
            "claims": [{ "path": ["credentialSubject", "alumniOf", "name"] }]
        }]}
    })
}

/// Run a request through the `openid4vp://` facade and, if it is accepted,
/// approve every field and submit, as the app would.
async fn run_oid4vp(
    roots: Option<Vec<String>>,
    response_host: &str,
    client_id: impl Fn(&TestCert) -> String,
    cert: &TestCert,
) -> Outcome {
    run_oid4vp_chain(roots, response_host, client_id, &[cert]).await
}

/// [`run_oid4vp`] with the `x5c` chain `x5c` (leaf first).
async fn run_oid4vp_chain(
    roots: Option<Vec<String>>,
    response_host: &str,
    client_id: impl Fn(&TestCert) -> String,
    x5c: &[&TestCert],
) -> Outcome {
    let verifier = Verifier::start(response_host, |base| {
        signed_request(
            &ldp_claims(&client_id(x5c[0]), &format!("{base}/collect")),
            x5c,
        )
    })
    .await;
    let url = format!(
        "openid4vp://?client_id={}&request_uri={}",
        urlencoding::encode(&client_id(x5c[0])),
        verifier.request_uri()
    );
    let accepted = present_oid4vp(roots, url).await;
    Outcome {
        accepted,
        posts: verifier.posts().await,
    }
}

/// Start `request` (a URL or a JSON request object) in the `openid4vp://`
/// facade and, if it is accepted, approve every field and submit.
async fn present_oid4vp(
    roots: Option<Vec<String>>,
    request: String,
) -> Result<(String, VerifierAuthentication), String> {
    let holder = oid4vp_holder(roots).await;
    let session = holder
        .start_with_supported_versions(request, vec![])
        .await
        .map_err(|e| format!("{e:?}"))?;
    let label = session.domain().or(session.client_id()).unwrap_or_default();
    let authentication = session.verifier_authentication();
    let requirement = session.requirements().pop().unwrap();
    let fields = session
        .requested_fields(requirement.credentials.first().unwrap())
        .unwrap();
    let response = session
        .create_permission_response(
            requirement.credentials.clone(),
            vec![fields.iter().map(|f| f.path.clone()).collect()],
            Oid4vpResponseOptions::default(),
        )
        .await
        .map_err(|e| format!("{e:?}"))?;
    // A verifier on 127.0.0.1 accepts the POST; whether the wallet then
    // follows a redirect is not what is under test.
    let _ = session.submit_permission_response(response).await;
    Ok((label, authentication))
}

// ---------------------------------------------------------------------------
// `mdoc-openid4vp://`: the ISO 18013-7 handler and facade.
// ---------------------------------------------------------------------------

async fn test_mdl() -> (Arc<Mdoc>, Arc<dyn KeyStore>) {
    let keystore = Arc::new(RustTestKeyManager::default());
    let alias = KeyAlias("test-mdl".into());
    keystore
        .generate_p256_signing_key(alias.clone())
        .await
        .unwrap();
    let mdl = Arc::new(crate::mdl::util::generate_test_mdl(keystore.clone(), alias).unwrap());
    (mdl, keystore)
}

fn encryption_jwk() -> Value {
    let mut jwk: Value =
        serde_json::from_str(include_str!("../../tests/examples/jwk.json")).unwrap();
    jwk["alg"] = json!("ECDH-ES");
    jwk["use"] = json!("enc");
    jwk
}

fn mdoc_dcql_query() -> Value {
    serde_json::from_str(include_str!("../../tests/examples/18013_7_dcql_query.json")).unwrap()
}

fn mdoc_v1_claims(client_id: &str, response_uri: &str) -> Value {
    json!({
        "client_id": client_id,
        "response_uri": response_uri,
        "response_type": "vp_token",
        "response_mode": "direct_post.jwt",
        "nonce": "test-nonce",
        "client_metadata": {
            "jwks": { "keys": [encryption_jwk()] },
            "vp_formats_supported": { "mso_mdoc": {} },
            "encrypted_response_enc_values_supported": ["A128GCM"]
        },
        "dcql_query": mdoc_dcql_query()
    })
}

/// A draft 18 `x509_san_dns` request for `dns_name`.
fn mdoc_draft18_claims(dns_name: &str, response_uri: &str) -> Value {
    json!({
        "client_id": dns_name,
        "client_id_scheme": "x509_san_dns",
        "presentation_definition": {
            "id": "mdl",
            "input_descriptors": [{
                "id": "org.iso.18013.5.1.mDL",
                "format": { "mso_mdoc": { "alg": ["ES256"] } },
                "constraints": {
                    "fields": [
                        { "path": ["$['org.iso.18013.5.1']['family_name']"] },
                        { "path": ["$['org.iso.18013.5.1']['given_name']"] }
                    ],
                    "limit_disclosure": "required"
                }
            }]
        },
        "response_uri": response_uri,
        "response_type": "vp_token",
        "response_mode": "direct_post.jwt",
        "nonce": "test-nonce",
        "client_metadata": {
            "jwks": { "keys": [encryption_jwk()] },
            "vp_formats": { "mso_mdoc": {} },
            "authorization_encrypted_response_alg": "ECDH-ES",
            "authorization_encrypted_response_enc": "A256GCM"
        }
    })
}

#[derive(Debug, Clone, Copy)]
enum MdocEntry {
    /// `OID4VP180137::process_request` (v1).
    Handler,
    /// `Oid4vp180137Facade::process_request` with a v1 request.
    FacadeV1,
    /// `Oid4vp180137Facade::process_request` with a draft 18 request.
    FacadeDraft18,
}

/// Run a request through an ISO 18013-7 entry point and, if it is accepted,
/// approve every field and respond, as the app would.
async fn run_mdoc(
    entry: MdocEntry,
    roots: Option<Vec<String>>,
    response_host: &str,
    client_id: impl Fn(&TestCert) -> String,
    cert: &TestCert,
) -> Outcome {
    run_mdoc_chain(entry, roots, response_host, client_id, &[cert]).await
}

/// [`run_mdoc`] with the `x5c` chain `x5c` (leaf first).
async fn run_mdoc_chain(
    entry: MdocEntry,
    roots: Option<Vec<String>>,
    response_host: &str,
    client_id: impl Fn(&TestCert) -> String,
    x5c: &[&TestCert],
) -> Outcome {
    let cert = x5c[0];
    let verifier = Verifier::start(response_host, |base| {
        let response_uri = format!("{base}/collect");
        let claims = match entry {
            MdocEntry::FacadeDraft18 => mdoc_draft18_claims(&client_id(cert), &response_uri),
            _ => mdoc_v1_claims(&client_id(cert), &response_uri),
        };
        signed_request(&claims, x5c)
    })
    .await;
    let url = match entry {
        MdocEntry::FacadeDraft18 => format!(
            "mdoc-openid4vp://?client_id={}&client_id_scheme=x509_san_dns&request_uri={}",
            urlencoding::encode(&client_id(cert)),
            verifier.request_uri()
        ),
        _ => format!(
            "mdoc-openid4vp://?client_id={}&request_uri={}",
            urlencoding::encode(&client_id(cert)),
            verifier.request_uri()
        ),
    };
    let accepted = present_mdoc(entry, roots, url).await;
    Outcome {
        accepted,
        posts: verifier.posts().await,
    }
}

/// Start `request` in an ISO 18013-7 entry point (the handler takes URLs
/// only) and, if it is accepted, approve every field and respond.
async fn present_mdoc(
    entry: MdocEntry,
    roots: Option<Vec<String>>,
    request: String,
) -> Result<(String, VerifierAuthentication), String> {
    let (mdl, keystore) = test_mdl().await;
    match entry {
        MdocEntry::Handler => {
            let handler = OID4VP180137::new(vec![mdl], keystore, roots).unwrap();
            let request = handler
                .process_request(request.parse().unwrap())
                .await
                .map_err(|e| format!("{e:?}"))?;
            let label = request.requested_by().unwrap_or_default();
            let authentication = request.verifier_authentication();
            let matched = request.matches().pop().unwrap();
            if let Err(e) = request
                .respond(ApprovedResponse180137 {
                    credential_id: matched.credential_id,
                    approved_fields: matched
                        .requested_fields
                        .iter()
                        .map(|f| f.id.clone())
                        .collect(),
                })
                .await
            {
                println!("[respond] {entry:?}: {e:?}");
            }
            Ok((label, authentication))
        }
        MdocEntry::FacadeV1 | MdocEntry::FacadeDraft18 => {
            let facade = Oid4vp180137Facade::new(vec![mdl], keystore, roots).unwrap();
            let session = facade
                .process_request(request)
                .await
                .map_err(|e| format!("{e:?}"))?;
            let label = session.requested_by().unwrap_or_default();
            let authentication = session.verifier_authentication();
            let matched = session.matches().pop().unwrap();
            if let Err(e) = session
                .respond(ApprovedResponse180137 {
                    credential_id: matched.credential_id,
                    approved_fields: matched
                        .requested_fields
                        .iter()
                        .map(|f| f.id.clone())
                        .collect(),
                })
                .await
            {
                println!("[respond] {entry:?}: {e:?}");
            }
            Ok((label, authentication))
        }
    }
}

// ---------------------------------------------------------------------------
// DC API: no `response_uri`; the response goes back to the calling origin.
// ---------------------------------------------------------------------------

async fn run_dc_api(
    roots: Option<Vec<String>>,
    origin: &str,
    client_id: impl Fn(&TestCert) -> String,
    cert: &TestCert,
) -> Outcome {
    run_dc_api_chain(roots, origin, client_id, &[cert]).await
}

/// [`run_dc_api`] with the `x5c` chain `x5c` (leaf first).
async fn run_dc_api_chain(
    roots: Option<Vec<String>>,
    origin: &str,
    client_id: impl Fn(&TestCert) -> String,
    x5c: &[&TestCert],
) -> Outcome {
    let claims = json!({
        "client_id": client_id(x5c[0]),
        "response_type": "vp_token",
        "response_mode": "dc_api",
        "nonce": "test-nonce",
        "expected_origins": [origin],
        "dcql_query": mdoc_dcql_query()
    });
    let (mdl, _) = test_mdl().await;
    let accepted = handle_dc_api_request(
        "mDL".into(),
        mdl,
        origin.into(),
        json!({ "request": signed_request(&claims, x5c) }).to_string(),
        roots,
    )
    .await
    .map(|request| (request.get_origin(), request.verifier_authentication()))
    .map_err(|e| format!("{e:?}"));
    Outcome { accepted, posts: 0 }
}

fn san_dns(_: &TestCert) -> String {
    format!("x509_san_dns:{VERIFIER_NAME}")
}

fn hash(cert: &TestCert) -> String {
    format!("x509_hash:{}", cert.x509_hash())
}

fn trusted_root(pki: &TestPki) -> Option<Vec<String>> {
    Some(vec![pki.root.pem()])
}

// ---------------------------------------------------------------------------
// Certificates that are not trusted, with the response going to another host.
// ---------------------------------------------------------------------------

/// Both with no roots and with a root configured that the certificate does
/// not chain to.
fn roots_without_the_issuer() -> [Option<Vec<String>>; 2] {
    [None, trusted_root(&TestPki::new(VERIFIER_NAME))]
}

/// The mock verifier serves plain http on a loopback address, which the SDK
/// accepts only with dev http allowed. Hold the guard for the whole test.
async fn allow_mock_verifier_http() -> DevHttp {
    DevHttp::set(true).await
}

#[tokio::test]
async fn oid4vp_self_signed_certificate_with_foreign_response_uri() {
    let _dev = allow_mock_verifier_http().await;
    let cert = TestCert::self_signed_leaf(VERIFIER_NAME);
    let mut cases = Cases::default();
    for (scheme, client_id) in [
        ("x509_san_dns", &san_dns as &dyn Fn(&TestCert) -> String),
        ("x509_hash", &hash),
    ] {
        for roots in roots_without_the_issuer() {
            let case = format!("openid4vp:// {scheme}, {}", roots_label(&roots));
            let outcome = run_oid4vp(roots, "127.0.0.1", client_id, &cert).await;
            if scheme == "x509_hash" {
                cases.accepted(&case, outcome, VerifierAuthentication::X509Unverified, 1);
            } else {
                cases.refused(&case, outcome);
            }
        }
    }
    cases.finish();
}

/// A request object passed by value as JSON carries no certificate at all:
/// an X.509 `client_id` in it is held to the same fallback.
#[tokio::test]
async fn oid4vp_unsigned_json_request_with_an_x509_client_id_is_refused() {
    let _dev = allow_mock_verifier_http().await;
    let cert = TestCert::self_signed_leaf(VERIFIER_NAME);
    let mut cases = Cases::default();
    for (scheme, client_id) in [
        ("x509_san_dns", &san_dns as &dyn Fn(&TestCert) -> String),
        ("x509_hash", &hash),
    ] {
        let verifier = Verifier::start("127.0.0.1", |_| String::new()).await;
        let claims = ldp_claims(
            &client_id(&cert),
            &format!("{}/collect", verifier.server.uri()),
        );
        let accepted = oid4vp_holder(None)
            .await
            .start_with_supported_versions(claims.to_string(), vec![])
            .await
            .map(|session| {
                (
                    session.client_id().unwrap_or_default(),
                    session.verifier_authentication(),
                )
            })
            .map_err(|e| format!("{e:?}"));
        let outcome = Outcome {
            accepted,
            posts: verifier.posts().await,
        };
        cases.refused(&format!("openid4vp:// JSON {scheme}, no roots"), outcome);
    }
    cases.finish();
}

#[tokio::test]
async fn mdoc_self_signed_certificate_with_foreign_response_uri() {
    let _dev = allow_mock_verifier_http().await;
    let cert = TestCert::self_signed_leaf(VERIFIER_NAME);
    let mut cases = Cases::default();
    for entry in [MdocEntry::Handler, MdocEntry::FacadeV1] {
        for (scheme, client_id) in [
            ("x509_san_dns", &san_dns as &dyn Fn(&TestCert) -> String),
            ("x509_hash", &hash),
        ] {
            for roots in roots_without_the_issuer() {
                let case = format!(
                    "mdoc-openid4vp:// {entry:?} {scheme}, {}",
                    roots_label(&roots)
                );
                let outcome = run_mdoc(entry, roots, "127.0.0.1", client_id, &cert).await;
                if scheme == "x509_hash" {
                    cases.accepted(&case, outcome, VerifierAuthentication::X509Unverified, 1);
                } else {
                    cases.refused(&case, outcome);
                }
            }
        }
    }
    for roots in roots_without_the_issuer() {
        let case = format!(
            "mdoc-openid4vp:// FacadeDraft18 x509_san_dns, {}",
            roots_label(&roots)
        );
        let outcome = run_mdoc(
            MdocEntry::FacadeDraft18,
            roots,
            "127.0.0.1",
            |_| VERIFIER_NAME.to_string(),
            &cert,
        )
        .await;
        cases.refused(&case, outcome);
    }
    cases.finish();
}

/// The response goes to the calling origin, which the consent screen shows, so
/// the user decides whatever host the certificate names.
#[tokio::test]
async fn dc_api_self_signed_certificate_from_a_foreign_origin_is_unverified() {
    let cert = TestCert::self_signed_leaf(VERIFIER_NAME);
    let mut cases = Cases::default();
    for (scheme, client_id) in [
        ("x509_san_dns", &san_dns as &dyn Fn(&TestCert) -> String),
        ("x509_hash", &hash),
    ] {
        for roots in roots_without_the_issuer() {
            let case = format!("dc_api {scheme}, {}", roots_label(&roots));
            let outcome = run_dc_api(roots, "https://other.example", client_id, &cert).await;
            cases.accepted(&case, outcome, VerifierAuthentication::X509Unverified, 0);
        }
    }
    cases.finish();
}

/// §5.9.3 with no trusted `client_id` list: even a certificate that chains to
/// a configured root must send its `x509_san_dns` response to the host it
/// names. (Over the DC API the response goes to the calling origin, and a
/// trusted chain is enough: see `trusted_chain_is_accepted_and_authenticated`.)
#[tokio::test]
async fn trusted_chain_with_foreign_response_uri_is_refused() {
    let _dev = allow_mock_verifier_http().await;
    let pki = TestPki::new(VERIFIER_NAME);
    let reason = "does not match client_id";
    let mut cases = Cases::default();
    let case = "openid4vp:// x509_san_dns, trusted chain";
    let outcome = run_oid4vp(trusted_root(&pki), "127.0.0.1", san_dns, &pki.leaf).await;
    cases.refused_for(case, outcome, reason);
    for entry in [MdocEntry::Handler, MdocEntry::FacadeV1] {
        let case = format!("mdoc-openid4vp:// {entry:?} x509_san_dns, trusted chain");
        let outcome = run_mdoc(entry, trusted_root(&pki), "127.0.0.1", san_dns, &pki.leaf).await;
        cases.refused_for(&case, outcome, reason);
    }
    let outcome = run_mdoc(
        MdocEntry::FacadeDraft18,
        trusted_root(&pki),
        "127.0.0.1",
        |_| VERIFIER_NAME.to_string(),
        &pki.leaf,
    )
    .await;
    cases.refused_for(
        "mdoc-openid4vp:// FacadeDraft18 x509_san_dns, trusted chain",
        outcome,
        reason,
    );
    cases.finish();
}

// ---------------------------------------------------------------------------
// Accepted requests.
// ---------------------------------------------------------------------------

/// A chain to a configured root authenticates the verifier. An `x509_san_dns`
/// response goes to the host the certificate names; an `x509_hash` one, or
/// one over the DC API, may go anywhere.
#[tokio::test]
async fn trusted_chain_is_accepted_and_authenticated() {
    let _dev = allow_mock_verifier_http().await;
    let pki = TestPki::new(VERIFIER_NAME);
    let local_pki = TestPki::new("localhost");
    let leaf_hash = |_: &TestCert| hash(&pki.leaf);
    let localhost = |_: &TestCert| "x509_san_dns:localhost".to_string();
    let trusted = VerifierAuthentication::X509TrustedChain;
    let mut cases = Cases::default();

    for (scheme, pki, host, client_id) in [
        (
            "x509_san_dns",
            &local_pki,
            "localhost",
            &localhost as &dyn Fn(&TestCert) -> String,
        ),
        ("x509_hash", &pki, "127.0.0.1", &leaf_hash),
    ] {
        let case = format!("openid4vp:// {scheme}");
        let outcome = run_oid4vp(trusted_root(pki), host, client_id, &pki.leaf).await;
        cases.accepted(&case, outcome, trusted, 1);
        for entry in [MdocEntry::Handler, MdocEntry::FacadeV1] {
            let case = format!("mdoc-openid4vp:// {entry:?} {scheme}");
            let outcome = run_mdoc(entry, trusted_root(pki), host, client_id, &pki.leaf).await;
            cases.accepted(&case, outcome, trusted, 1);
        }
    }
    for (scheme, client_id) in [
        ("x509_san_dns", &san_dns as &dyn Fn(&TestCert) -> String),
        ("x509_hash", &leaf_hash),
    ] {
        let case = format!("dc_api {scheme}");
        let outcome = run_dc_api(
            trusted_root(&pki),
            "https://other.example",
            client_id,
            &pki.leaf,
        )
        .await;
        cases.accepted(&case, outcome, trusted, 0);
    }
    let outcome = run_mdoc(
        MdocEntry::FacadeDraft18,
        trusted_root(&local_pki),
        "localhost",
        |_| "localhost".to_string(),
        &local_pki.leaf,
    )
    .await;
    cases.accepted(
        "mdoc-openid4vp:// FacadeDraft18 x509_san_dns",
        outcome,
        trusted,
        1,
    );
    cases.finish();
}

/// §5.9.3 fallback: a certificate that is not trusted, whose SAN is the host
/// the response goes to, is accepted and reported as unauthenticated, with or
/// without configured roots.
#[tokio::test]
async fn untrusted_certificate_naming_the_response_host_is_accepted_unauthenticated() {
    let _dev = allow_mock_verifier_http().await;
    let unverified = VerifierAuthentication::X509Unverified;
    let pki = TestPki::new("localhost");
    let localhost = |_: &TestCert| "x509_san_dns:localhost".to_string();
    let mut cases = Cases::default();

    for (kind, cert) in [
        ("self-signed", &pki.self_signed_leaf),
        ("untrusted CA", &pki.other_leaf),
    ] {
        for roots in [None, trusted_root(&pki)] {
            let case = format!("openid4vp:// {kind}, {}", roots_label(&roots));
            let outcome = run_oid4vp(roots.clone(), "localhost", localhost, cert).await;
            cases.accepted(&case, outcome, unverified, 1);
            for entry in [MdocEntry::Handler, MdocEntry::FacadeV1] {
                let case = format!(
                    "mdoc-openid4vp:// {entry:?} {kind}, {}",
                    roots_label(&roots)
                );
                let outcome = run_mdoc(entry, roots.clone(), "localhost", localhost, cert).await;
                cases.accepted(&case, outcome, unverified, 1);
            }
            let case = format!(
                "mdoc-openid4vp:// FacadeDraft18 {kind}, {}",
                roots_label(&roots)
            );
            let outcome = run_mdoc(
                MdocEntry::FacadeDraft18,
                roots.clone(),
                "localhost",
                |_| "localhost".to_string(),
                cert,
            )
            .await;
            cases.accepted(&case, outcome, unverified, 1);
        }
    }

    let pki = TestPki::new("verifier.example");
    let verifier = |_: &TestCert| "x509_san_dns:verifier.example".to_string();
    for roots in [None, trusted_root(&pki)] {
        let case = format!("dc_api self-signed, {}", roots_label(&roots));
        let outcome = run_dc_api(
            roots,
            "https://verifier.example",
            verifier,
            &pki.self_signed_leaf,
        )
        .await;
        cases.accepted(&case, outcome, unverified, 0);
    }
    cases.finish();
}

// ---------------------------------------------------------------------------
// Chains that are not sound: refused whatever the host and the roots.
// ---------------------------------------------------------------------------

/// The Debug text of the typed error every entry point returns for a refused
/// X.509 verifier.
const UNTRUSTED_VERIFIER: &str = "UntrustedVerifier(";

/// The host the responses go to, which every certificate below names, so the
/// host rule alone would accept the request.
const LOCAL_NAME: &str = "localhost";

fn local_san_dns(_: &TestCert) -> String {
    format!("x509_san_dns:{LOCAL_NAME}")
}

fn local_draft18(_: &TestCert) -> String {
    LOCAL_NAME.to_string()
}

/// No roots, and the root that issued the chain.
fn no_roots_and_the_issuer(pki: &TestPki) -> [Option<Vec<String>>; 2] {
    [None, trusted_root(pki)]
}

/// Run `x5c` (leaf first) through every entry point and expect it refused
/// with the typed error and nothing sent, with and without roots.
async fn expect_refused_everywhere(
    cases: &mut Cases,
    kind: &str,
    pki: &TestPki,
    x5c: &[&TestCert],
) {
    let leaf_hash = |_: &TestCert| hash(x5c[0]);
    for roots in no_roots_and_the_issuer(pki) {
        let label = roots_label(&roots);
        for (scheme, client_id) in [
            (
                "x509_san_dns",
                &local_san_dns as &dyn Fn(&TestCert) -> String,
            ),
            ("x509_hash", &leaf_hash),
        ] {
            let case = format!("openid4vp:// {kind} {scheme}, {label}");
            let outcome = run_oid4vp_chain(roots.clone(), LOCAL_NAME, client_id, x5c).await;
            cases.refused_for(&case, outcome, UNTRUSTED_VERIFIER);
            for entry in [MdocEntry::Handler, MdocEntry::FacadeV1] {
                let case = format!("mdoc-openid4vp:// {entry:?} {kind} {scheme}, {label}");
                let outcome =
                    run_mdoc_chain(entry, roots.clone(), LOCAL_NAME, client_id, x5c).await;
                cases.refused_for(&case, outcome, UNTRUSTED_VERIFIER);
            }
            let case = format!("dc_api {kind} {scheme}, {label}");
            let outcome =
                run_dc_api_chain(roots.clone(), "https://localhost", client_id, x5c).await;
            cases.refused_for(&case, outcome, UNTRUSTED_VERIFIER);
        }
        let case = format!("mdoc-openid4vp:// FacadeDraft18 {kind} x509_san_dns, {label}");
        let outcome = run_mdoc_chain(
            MdocEntry::FacadeDraft18,
            roots.clone(),
            LOCAL_NAME,
            local_draft18,
            x5c,
        )
        .await;
        cases.refused_for(&case, outcome, UNTRUSTED_VERIFIER);
    }
}

#[tokio::test]
async fn expired_certificate_is_refused() {
    let _dev = allow_mock_verifier_http().await;
    let pki = TestPki::new(LOCAL_NAME);
    let leaf = pki.root.issue_expired_leaf(LOCAL_NAME);
    let mut cases = Cases::default();
    expect_refused_everywhere(&mut cases, "expired", &pki, &[&leaf]).await;
    cases.finish();
}

/// The issuer is in `x5c`, so its signature can be checked with or without
/// roots.
#[tokio::test]
async fn certificate_with_a_corrupted_signature_is_refused() {
    let _dev = allow_mock_verifier_http().await;
    let pki = TestPki::new(LOCAL_NAME);
    let intermediate = pki.root.issue_intermediate("Verifier Intermediate CA");
    let leaf = intermediate
        .issue_leaf(LOCAL_NAME)
        .with_corrupted_signature();
    let mut cases = Cases::default();
    expect_refused_everywhere(
        &mut cases,
        "corrupted signature",
        &pki,
        &[&leaf, &intermediate],
    )
    .await;
    cases.finish();
}

/// An intermediate CA under the trusted root, constrained to `bank.example`,
/// issues a certificate for another name.
#[tokio::test]
async fn certificate_outside_the_name_constraints_is_refused() {
    let _dev = allow_mock_verifier_http().await;
    let pki = TestPki::new(LOCAL_NAME);
    let intermediate = pki
        .root
        .issue_constrained_ca("Constrained Verifier CA", VERIFIER_NAME);
    let leaf = intermediate.issue_leaf(LOCAL_NAME);
    let mut cases = Cases::default();
    expect_refused_everywhere(
        &mut cases,
        "outside name constraints",
        &pki,
        &[&leaf, &intermediate],
    )
    .await;
    cases.finish();
}

/// The same constrained intermediate accepts a name it permits.
#[tokio::test]
async fn certificate_inside_the_name_constraints_is_trusted() {
    let _dev = allow_mock_verifier_http().await;
    let pki = TestPki::new(LOCAL_NAME);
    let intermediate = pki
        .root
        .issue_constrained_ca("Constrained Verifier CA", LOCAL_NAME);
    let leaf = intermediate.issue_leaf(LOCAL_NAME);
    let x5c = [&leaf, &intermediate];
    let mut cases = Cases::default();
    let trusted = VerifierAuthentication::X509TrustedChain;
    let outcome = run_oid4vp_chain(trusted_root(&pki), LOCAL_NAME, local_san_dns, &x5c).await;
    cases.accepted("openid4vp:// inside name constraints", outcome, trusted, 1);
    for entry in [MdocEntry::Handler, MdocEntry::FacadeV1] {
        let case = format!("mdoc-openid4vp:// {entry:?} inside name constraints");
        let outcome =
            run_mdoc_chain(entry, trusted_root(&pki), LOCAL_NAME, local_san_dns, &x5c).await;
        cases.accepted(&case, outcome, trusted, 1);
    }
    cases.finish();
}

// ---------------------------------------------------------------------------
// Certificate shapes that SpruceID's own verifiers use.
// ---------------------------------------------------------------------------

/// One self-signed certificate marked as a CA, with no keyUsage, signing the
/// requests itself: accepted on its own host, as unauthenticated.
#[tokio::test]
async fn self_signed_ca_certificate_on_its_own_host_is_accepted_unauthenticated() {
    let _dev = allow_mock_verifier_http().await;
    let cert = TestCert::self_signed_ca_leaf(LOCAL_NAME);
    let unverified = VerifierAuthentication::X509Unverified;
    let unrelated = TestPki::new(LOCAL_NAME);
    let mut cases = Cases::default();
    for roots in [None, trusted_root(&unrelated)] {
        let label = roots_label(&roots);
        let outcome = run_oid4vp_chain(roots.clone(), LOCAL_NAME, local_san_dns, &[&cert]).await;
        cases.accepted(&format!("openid4vp://, {label}"), outcome, unverified, 1);
        for entry in [MdocEntry::Handler, MdocEntry::FacadeV1] {
            let outcome =
                run_mdoc_chain(entry, roots.clone(), LOCAL_NAME, local_san_dns, &[&cert]).await;
            let case = format!("mdoc-openid4vp:// {entry:?}, {label}");
            cases.accepted(&case, outcome, unverified, 1);
        }
        let outcome = run_mdoc_chain(
            MdocEntry::FacadeDraft18,
            roots.clone(),
            LOCAL_NAME,
            local_draft18,
            &[&cert],
        )
        .await;
        let case = format!("mdoc-openid4vp:// FacadeDraft18, {label}");
        cases.accepted(&case, outcome, unverified, 1);
        let outcome =
            run_dc_api_chain(roots.clone(), "https://localhost", local_san_dns, &[&cert]).await;
        cases.accepted(&format!("dc_api, {label}"), outcome, unverified, 0);
    }
    cases.finish();
}

/// An mDL document signer certificate (critical extendedKeyUsage
/// 1.0.18013.5.1.2) used for `x509_hash`: trusted under its configured root,
/// unverified without roots.
#[tokio::test]
async fn x509_hash_with_a_critical_extended_key_usage() {
    let _dev = allow_mock_verifier_http().await;
    let pki = TestPki::new(LOCAL_NAME);
    let document_signer = "1.0.18013.5.1.2".parse().unwrap();
    let leaf = pki
        .root
        .issue_leaf_with_extended_key_usage(LOCAL_NAME, document_signer);
    let leaf_hash = |_: &TestCert| hash(&leaf);
    let mut cases = Cases::default();
    for roots in no_roots_and_the_issuer(&pki) {
        let label = roots_label(&roots);
        let expected = match roots {
            Some(_) => VerifierAuthentication::X509TrustedChain,
            None => VerifierAuthentication::X509Unverified,
        };
        let outcome = run_oid4vp_chain(roots.clone(), LOCAL_NAME, leaf_hash, &[&leaf]).await;
        let case = format!("openid4vp://, {label}");
        cases.accepted(&case, outcome, expected, 1);
        for entry in [MdocEntry::Handler, MdocEntry::FacadeV1] {
            let outcome =
                run_mdoc_chain(entry, roots.clone(), LOCAL_NAME, leaf_hash, &[&leaf]).await;
            let case = format!("mdoc-openid4vp:// {entry:?}, {label}");
            cases.accepted(&case, outcome, expected, 1);
        }
        let outcome =
            run_dc_api_chain(roots.clone(), "https://other.example", leaf_hash, &[&leaf]).await;
        let case = format!("dc_api, {label}");
        cases.accepted(&case, outcome, expected, 0);
    }
    cases.finish();
}

// ---------------------------------------------------------------------------
// Unsigned requests: no certificate, so an X.509 prefix is refused.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
enum UnsignedEntry {
    /// `Oid4vpHolder` with a JSON request object (v1 or draft 18).
    Oid4vpJson,
    /// `Oid4vp180137Facade::process_request` with a JSON request object.
    MdocFacadeJson,
    /// `handle_dc_api_request` with an unsigned request.
    DcApi,
}

/// Run an unsigned request through `entry` and, if it is accepted, respond
/// as the app would.
async fn run_unsigned(
    entry: UnsignedEntry,
    roots: Option<Vec<String>>,
    claims: impl Fn(&str) -> Value,
) -> Outcome {
    let verifier = Verifier::start(LOCAL_NAME, |_| String::new()).await;
    let base = verifier.server.uri().replace("127.0.0.1", LOCAL_NAME);
    let claims = claims(&format!("{base}/collect"));
    let accepted = match entry {
        UnsignedEntry::Oid4vpJson => present_oid4vp(roots, claims.to_string()).await,
        UnsignedEntry::MdocFacadeJson => {
            present_mdoc(MdocEntry::FacadeV1, roots, claims.to_string()).await
        }
        UnsignedEntry::DcApi => {
            let mut claims = claims;
            let object = claims.as_object_mut().unwrap();
            object.remove("response_uri");
            object.insert("response_mode".into(), json!("dc_api"));
            object.insert("expected_origins".into(), json!(["https://localhost"]));
            let (mdl, _) = test_mdl().await;
            handle_dc_api_request(
                "mDL".into(),
                mdl,
                "https://localhost".into(),
                claims.to_string(),
                roots,
            )
            .await
            .map(|request| (request.get_origin(), request.verifier_authentication()))
            .map_err(|e| format!("{e:?}"))
        }
    };
    Outcome {
        accepted,
        posts: verifier.posts().await,
    }
}

#[tokio::test]
async fn unsigned_request_with_an_x509_client_id_is_refused() {
    let _dev = allow_mock_verifier_http().await;
    let pki = TestPki::new(LOCAL_NAME);
    let mut cases = Cases::default();
    for roots in no_roots_and_the_issuer(&pki) {
        let label = roots_label(&roots);
        for client_id in [
            format!("x509_san_dns:{LOCAL_NAME}"),
            format!("x509_hash:{}", pki.leaf.x509_hash()),
        ] {
            for (entry, claims) in [
                (
                    UnsignedEntry::Oid4vpJson,
                    &ldp_claims as &dyn Fn(&str, &str) -> Value,
                ),
                (UnsignedEntry::MdocFacadeJson, &mdoc_v1_claims),
                (UnsignedEntry::DcApi, &mdoc_v1_claims),
            ] {
                let case = format!("{entry:?} {client_id}, {label}");
                let outcome =
                    run_unsigned(entry, roots.clone(), |uri| claims(&client_id, uri)).await;
                match entry {
                    UnsignedEntry::DcApi => cases.not_x509_authenticated(&case, outcome),
                    _ => cases.refused_for(&case, outcome, UNTRUSTED_VERIFIER),
                }
            }
        }
        // Draft 18: the prefix travels in `client_id_scheme`.
        for scheme in ["x509_san_dns", "x509_san_uri"] {
            let draft18 = |uri: &str| {
                let mut claims = mdoc_draft18_claims(LOCAL_NAME, uri);
                claims["client_id_scheme"] = json!(scheme);
                claims
            };
            let case = format!("MdocFacadeJson draft 18 {scheme}, {label}");
            let outcome = run_unsigned(UnsignedEntry::MdocFacadeJson, roots.clone(), draft18).await;
            cases.refused_for(&case, outcome, UNTRUSTED_VERIFIER);
            let ldp_draft18 = |uri: &str| {
                let mut claims = ldp_draft18_claims(LOCAL_NAME, uri);
                claims["client_id_scheme"] = json!(scheme);
                claims
            };
            let case = format!("Oid4vpJson draft 18 {scheme}, {label}");
            let outcome = run_unsigned(UnsignedEntry::Oid4vpJson, roots.clone(), ldp_draft18).await;
            cases.refused_for(&case, outcome, UNTRUSTED_VERIFIER);
        }
    }
    cases.finish();
}

/// Without a signature, only a `redirect_uri` request can be checked against
/// its Client Identifier. One without a prefix is refused.
#[tokio::test]
async fn unsigned_request_is_accepted_only_with_the_redirect_uri_prefix() {
    let _dev = allow_mock_verifier_http().await;
    let not_x509 = VerifierAuthentication::NotX509;
    let mut cases = Cases::default();
    let redirect_uri = |uri: &str| ldp_claims(&format!("redirect_uri:{uri}"), uri);
    let outcome = run_unsigned(UnsignedEntry::Oid4vpJson, None, redirect_uri).await;
    cases.accepted("Oid4vpJson redirect_uri", outcome, not_x509, 1);
    let no_prefix = |uri: &str| ldp_claims("verifier.example", uri);
    let outcome = run_unsigned(UnsignedEntry::Oid4vpJson, None, no_prefix).await;
    cases.refused_for(
        "Oid4vpJson without a prefix",
        outcome,
        "'pre-registered' client verification not implemented",
    );
    cases.finish();
}

/// A draft 18 request object for the alumni credential, by value.
fn ldp_draft18_claims(client_id: &str, response_uri: &str) -> Value {
    json!({
        "client_id": client_id,
        "client_id_scheme": "x509_san_dns",
        "response_uri": response_uri,
        "response_type": "vp_token",
        "response_mode": "direct_post",
        "nonce": "test-nonce",
        "client_metadata": {
            "vp_formats": { "ldp_vc": { "proof_type": ["ecdsa-rdfc-2019"] } }
        },
        "presentation_definition": {
            "id": "alumni",
            "input_descriptors": [{
                "id": "alumni",
                "constraints": { "fields": [{ "path": ["$.credentialSubject.alumniOf.name"] }] }
            }]
        }
    })
}

// ---------------------------------------------------------------------------
// `redirect_uri` next to `response_uri` (OID4VP 1.0 §8.2).
// ---------------------------------------------------------------------------

/// The request parses, and every entry point refuses it before anything is
/// sent.
#[tokio::test]
async fn redirect_uri_with_response_uri_is_refused() {
    let _dev = allow_mock_verifier_http().await;
    let reason = "'redirect_uri' must not be present";
    let pki = TestPki::new(LOCAL_NAME);
    let with_redirect_uri = |mut claims: Value, uri: &str| {
        claims["redirect_uri"] = json!(uri);
        claims
    };
    let mut cases = Cases::default();

    // Signed, with a trusted chain.
    for entry in [None, Some(MdocEntry::Handler), Some(MdocEntry::FacadeV1)] {
        let verifier = Verifier::start(LOCAL_NAME, |base| {
            let uri = format!("{base}/collect");
            let claims = match entry {
                None => ldp_claims(&local_san_dns(&pki.leaf), &uri),
                Some(_) => mdoc_v1_claims(&local_san_dns(&pki.leaf), &uri),
            };
            signed_request(&with_redirect_uri(claims, &uri), &[&pki.leaf])
        })
        .await;
        let client_id = urlencoding::encode(&local_san_dns(&pki.leaf)).into_owned();
        let accepted = match entry {
            None => {
                let url = format!(
                    "openid4vp://?client_id={client_id}&request_uri={}",
                    verifier.request_uri()
                );
                present_oid4vp(trusted_root(&pki), url).await
            }
            Some(entry) => {
                let url = format!(
                    "mdoc-openid4vp://?client_id={client_id}&request_uri={}",
                    verifier.request_uri()
                );
                present_mdoc(entry, trusted_root(&pki), url).await
            }
        };
        let outcome = Outcome {
            accepted,
            posts: verifier.posts().await,
        };
        cases.refused_for(&format!("signed {entry:?}"), outcome, reason);
    }

    // Unsigned request objects.
    let redirect_uri =
        |uri: &str| with_redirect_uri(ldp_claims(&format!("redirect_uri:{uri}"), uri), uri);
    let outcome = run_unsigned(UnsignedEntry::Oid4vpJson, None, redirect_uri).await;
    cases.refused_for("Oid4vpJson redirect_uri", outcome, reason);
    let mdoc_redirect_uri =
        |uri: &str| with_redirect_uri(mdoc_v1_claims(&format!("redirect_uri:{uri}"), uri), uri);
    let outcome = run_unsigned(UnsignedEntry::MdocFacadeJson, None, mdoc_redirect_uri).await;
    cases.refused_for("MdocFacadeJson redirect_uri", outcome, reason);
    cases.finish();
}
