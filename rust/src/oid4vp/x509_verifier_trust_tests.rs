//! End-to-end tests of X.509 verifier trust (OID4VP 1.0 §5.9.3). A request
//! signed with a certificate that does not chain to a trusted root is accepted
//! only when the response goes back to the host the certificate names
//! (`response_uri` host, or every `expected_origins` host over the DC API), and
//! the verifier is then reported as unauthenticated. Otherwise it is refused
//! before anything is sent.
//! Outside the DC API, an `x509_san_dns` response must go to the host
//! the certificate names even when the chain is trusted, since the SDK keeps
//! no list of trusted `client_id`s. Each entry point is covered: the
//! `openid4vp://` facade, the ISO 18013-7 handler and facade
//! (`mdoc-openid4vp://`, v1 and draft 18), and the DC API.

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
    let verifier = Verifier::start(response_host, |base| {
        signed_request(
            &ldp_claims(&client_id(cert), &format!("{base}/collect")),
            &[cert],
        )
    })
    .await;
    let url = format!(
        "openid4vp://?client_id={}&request_uri={}",
        urlencoding::encode(&client_id(cert)),
        verifier.request_uri()
    );
    let holder = oid4vp_holder(roots).await;
    let accepted = async {
        let session = holder
            .start_with_supported_versions(url, vec![])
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
        Ok::<_, String>((label, authentication))
    }
    .await;
    Outcome {
        accepted,
        posts: verifier.posts().await,
    }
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
    let verifier = Verifier::start(response_host, |base| {
        let response_uri = format!("{base}/collect");
        let claims = match entry {
            MdocEntry::FacadeDraft18 => mdoc_draft18_claims(&client_id(cert), &response_uri),
            _ => mdoc_v1_claims(&client_id(cert), &response_uri),
        };
        signed_request(&claims, &[cert])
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
    let (mdl, keystore) = test_mdl().await;
    let accepted = async {
        match entry {
            MdocEntry::Handler => {
                let handler = OID4VP180137::new(vec![mdl], keystore, roots).unwrap();
                let request = handler
                    .process_request(url.parse().unwrap())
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
                    .process_request(url)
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
    .await;
    Outcome {
        accepted,
        posts: verifier.posts().await,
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
    let claims = json!({
        "client_id": client_id(cert),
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
        json!({ "request": signed_request(&claims, &[cert]) }).to_string(),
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
async fn oid4vp_self_signed_certificate_with_foreign_response_uri_is_refused() {
    let _dev = allow_mock_verifier_http().await;
    let cert = TestCert::self_signed_leaf(VERIFIER_NAME);
    let mut cases = Cases::default();
    for (scheme, client_id) in [
        ("x509_san_dns", &san_dns as &dyn Fn(&TestCert) -> String),
        ("x509_hash", &hash),
    ] {
        for roots in roots_without_the_issuer() {
            let case = format!("openid4vp:// {scheme}, {}", roots_label(&roots));
            cases.refused(
                &case,
                run_oid4vp(roots, "127.0.0.1", client_id, &cert).await,
            );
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
async fn mdoc_self_signed_certificate_with_foreign_response_uri_is_refused() {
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
                cases.refused(
                    &case,
                    run_mdoc(entry, roots, "127.0.0.1", client_id, &cert).await,
                );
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

#[tokio::test]
async fn dc_api_self_signed_certificate_from_a_foreign_origin_is_refused() {
    let cert = TestCert::self_signed_leaf(VERIFIER_NAME);
    let mut cases = Cases::default();
    for (scheme, client_id) in [
        ("x509_san_dns", &san_dns as &dyn Fn(&TestCert) -> String),
        ("x509_hash", &hash),
    ] {
        for roots in roots_without_the_issuer() {
            let case = format!("dc_api {scheme}, {}", roots_label(&roots));
            let outcome = run_dc_api(roots, "https://other.example", client_id, &cert).await;
            cases.refused(&case, outcome);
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
