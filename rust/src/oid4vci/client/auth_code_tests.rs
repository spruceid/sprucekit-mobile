//! Authorization-code flow against mock issuers and authorization servers.
//!
//! Each test drives `Oid4vciFacadeClient` the way the Flutter plugin and the
//! Showcase apps do, and plays the browser step itself: it follows the
//! authorization URL to the mock authorization server and takes the callback
//! URL from the `Location` header.
//!
//! The mock authorization server checks PKCE, `client_id` and `redirect_uri`,
//! and refuses a `resource` (RFC 8707) that names a credential issuer it does
//! not serve, with `invalid_target`.

// The tests go through the compatibility facade because the Flutter plugin
// uses it.
#![allow(deprecated)]

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use oid4vci::client::ClientError;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use wiremock::{
    matchers::{method, path},
    Mock, MockServer, Request, Respond, ResponseTemplate,
};

use crate::oid4vci::{
    AsyncHttpClient, CredentialOrConfigurationId, CredentialResponse, HttpClientError, HttpRequest,
    HttpResponse, Oid4vciError, Oid4vciFacadeClient, Oid4vciFacadeCredentialToken,
    Oid4vciFacadeCredentialTokenState, Oid4vciFacadeWaitingForAuthorizationCode, Oid4vciVersion,
};

/// Hands the callback URL to the SDK unchanged, as wallets must.
async fn finish_authorization(
    waiting: &Oid4vciFacadeWaitingForAuthorizationCode,
    h: Arc<dyn AsyncHttpClient>,
    callback: &str,
) -> Result<Oid4vciFacadeCredentialToken, Oid4vciError> {
    waiting
        .proceed_with_callback_url(h, callback.to_owned())
        .await
}

const CLIENT_ID: &str = "did:jwk:wallet-under-test";
const WALLET_REDIRECT: &str = "wallet-test://callback";
const CONFIGURATION_ID: &str = "PID";
const CREDENTIAL: &str = "credential-payload";

/// What a mock authorization server knows about the codes it issued.
#[derive(Default)]
struct AsState {
    /// Code → (client_id, redirect_uri, code_challenge).
    codes: HashMap<String, (String, String, String)>,
    tokens: HashSet<String>,
    counter: u32,
}

#[derive(Clone)]
struct AuthorizationServer {
    issuer: String,
    /// Credential issuers this server accepts as `resource`.
    resources: Vec<String>,
    /// Whether the authorization response carries `iss` (RFC 9207).
    send_iss: bool,
    state: Arc<Mutex<AsState>>,
}

impl AuthorizationServer {
    fn resource_allowed(&self, resource: Option<&String>) -> bool {
        resource.is_none_or(|r| self.resources.iter().any(|x| x == r))
    }
}

struct Authorize(AuthorizationServer);

impl Respond for Authorize {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let q: HashMap<String, String> = request.url.query_pairs().into_owned().collect();
        let redirect_uri = q.get("redirect_uri").cloned().unwrap_or_default();
        let mut callback = url::Url::parse(&redirect_uri).expect("redirect_uri");
        {
            let mut pairs = callback.query_pairs_mut();
            if !self.0.resource_allowed(q.get("resource")) {
                pairs.append_pair("error", "invalid_target");
            } else {
                let mut st = self.0.state.lock().unwrap();
                st.counter += 1;
                let code = format!("code-{}", st.counter);
                st.codes.insert(
                    code.clone(),
                    (
                        q.get("client_id").cloned().unwrap_or_default(),
                        redirect_uri.clone(),
                        q.get("code_challenge").cloned().unwrap_or_default(),
                    ),
                );
                pairs.append_pair("code", &code);
            }
            if let Some(state) = q.get("state") {
                pairs.append_pair("state", state);
            }
            if self.0.send_iss {
                pairs.append_pair("iss", &self.0.issuer);
            }
        }
        ResponseTemplate::new(302).insert_header("Location", callback.as_str())
    }
}

struct Token(AuthorizationServer);

impl Respond for Token {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let f: HashMap<String, String> = url::form_urlencoded::parse(&request.body)
            .into_owned()
            .collect();
        let error = |e: &str| ResponseTemplate::new(400).set_body_json(json!({ "error": e }));
        if !self.0.resource_allowed(f.get("resource")) {
            return error("invalid_target");
        }
        let mut st = self.0.state.lock().unwrap();
        let Some((client_id, redirect_uri, challenge)) =
            f.get("code").and_then(|c| st.codes.remove(c))
        else {
            return error("invalid_grant");
        };
        let verifier = f.get("code_verifier").cloned().unwrap_or_default();
        let s256 = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        if f.get("client_id") != Some(&client_id)
            || f.get("redirect_uri") != Some(&redirect_uri)
            || s256 != challenge
        {
            return error("invalid_grant");
        }
        st.counter += 1;
        let token = format!("token-{}", st.counter);
        st.tokens.insert(token.clone());
        ResponseTemplate::new(200)
            .set_body_json(json!({ "access_token": token, "token_type": "Bearer" }))
    }
}

struct Credential(AuthorizationServer);

impl Respond for Credential {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let bearer = request
            .headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or_default();
        if self.0.state.lock().unwrap().tokens.contains(bearer) {
            ResponseTemplate::new(200)
                .set_body_json(json!({ "credentials": [{ "credential": CREDENTIAL }] }))
        } else {
            ResponseTemplate::new(401).set_body_json(json!({ "error": "invalid_token" }))
        }
    }
}

fn issuer_metadata(issuer: &str, authorization_servers: Option<&str>) -> Value {
    let mut m = json!({
        "credential_issuer": issuer,
        "credential_endpoint": format!("{issuer}/credential"),
        "display": [{ "name": "Test Issuer" }],
        "credential_configurations_supported": {
            CONFIGURATION_ID: { "format": "dc+sd-jwt", "scope": "pid", "vct": "urn:poc:pid" }
        }
    });
    if let Some(a) = authorization_servers {
        m["authorization_servers"] = json!([a]);
    }
    m
}

async fn serve_json(server: &MockServer, p: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(p))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

/// Mounts an authorization server on `server`. `advertise_iss` sets
/// `authorization_response_iss_parameter_supported` in its metadata.
async fn mount_authorization_server(
    server: &MockServer,
    resources: Vec<String>,
    send_iss: bool,
    advertise_iss: bool,
) -> AuthorizationServer {
    mount_authorization_server_with_token_host(server, server, resources, send_iss, advertise_iss)
        .await
}

/// Like [`mount_authorization_server`], with the token endpoint on
/// `token_host`, which may be another origin (RFC 8414 allows it).
async fn mount_authorization_server_with_token_host(
    server: &MockServer,
    token_host: &MockServer,
    resources: Vec<String>,
    send_iss: bool,
    advertise_iss: bool,
) -> AuthorizationServer {
    let issuer = server.uri();
    let mut metadata = json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{}/token", token_host.uri()),
    });
    if advertise_iss {
        metadata["authorization_response_iss_parameter_supported"] = json!(true);
    }
    serve_json(server, "/.well-known/oauth-authorization-server", metadata).await;
    let as_ = AuthorizationServer {
        issuer,
        resources,
        send_iss,
        state: Default::default(),
    };
    Mock::given(method("GET"))
        .and(path("/authorize"))
        .respond_with(Authorize(as_.clone()))
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/token"))
        .respond_with(Token(as_.clone()))
        .mount(token_host)
        .await;
    as_
}

/// Mounts a credential issuer on `server` whose credential endpoint accepts
/// the tokens of `as_`.
async fn mount_issuer(server: &MockServer, as_: &AuthorizationServer, separate_as: bool) {
    let issuer = server.uri();
    let a = separate_as.then_some(as_.issuer.as_str());
    serve_json(
        server,
        "/.well-known/openid-credential-issuer",
        issuer_metadata(&issuer, a),
    )
    .await;
    Mock::given(method("POST"))
        .and(path("/credential"))
        .respond_with(Credential(as_.clone()))
        .mount(server)
        .await;
}

/// Answers every POST to `/token` and `/credential` on `server` with
/// `invalid_grant`, so the tests can count the requests it gets.
async fn refuse_token_and_credential_requests(server: &MockServer) {
    for p in ["/token", "/credential"] {
        Mock::given(method("POST"))
            .and(path(p))
            .respond_with(
                ResponseTemplate::new(400).set_body_json(json!({ "error": "invalid_grant" })),
            )
            .mount(server)
            .await;
    }
}

/// Mounts on `server` a credential issuer that uses `other_as` for the
/// authorization request only: its authorization-server metadata has its own
/// `issuer` and token endpoint. With `list_other_as`, its issuer metadata
/// lists `other_as` under `authorization_servers` instead.
async fn mount_issuer_using_other_as(server: &MockServer, other_as: &str, list_other_as: bool) {
    let issuer = server.uri();
    serve_json(
        server,
        "/.well-known/openid-credential-issuer",
        issuer_metadata(&issuer, list_other_as.then_some(other_as)),
    )
    .await;
    serve_json(
        server,
        "/.well-known/oauth-authorization-server",
        json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{other_as}/authorize"),
            "token_endpoint": format!("{issuer}/token"),
        }),
    )
    .await;
    refuse_token_and_credential_requests(server).await;
}

/// Redirects to the `/authorize` of another server with the same query.
struct RedirectToAuthorize(String);

impl Respond for RedirectToAuthorize {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let query = request.url.query().unwrap_or_default();
        ResponseTemplate::new(302)
            .insert_header("Location", format!("{}/authorize?{query}", self.0))
    }
}

/// Mounts on `server` a credential issuer whose authorization-server metadata
/// has every endpoint on its own origin, and whose `/authorize` redirects to
/// `other_as`.
async fn mount_issuer_redirecting_to_other_as(server: &MockServer, other_as: &str) {
    let issuer = server.uri();
    serve_json(
        server,
        "/.well-known/openid-credential-issuer",
        issuer_metadata(&issuer, None),
    )
    .await;
    serve_json(
        server,
        "/.well-known/oauth-authorization-server",
        json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{issuer}/authorize"),
            "token_endpoint": format!("{issuer}/token"),
        }),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/authorize"))
        .respond_with(RedirectToAuthorize(other_as.to_owned()))
        .mount(server)
        .await;
    refuse_token_and_credential_requests(server).await;
}

/// Wallet HTTP client: reqwest without redirects.
struct Http(reqwest::Client);

#[async_trait]
impl AsyncHttpClient for Http {
    async fn http_client(&self, r: HttpRequest) -> Result<HttpResponse, HttpClientError> {
        let other = |e: reqwest::Error| HttpClientError::Other {
            error: e.to_string(),
        };
        let mut b = self
            .0
            .request(r.method.parse().unwrap(), &r.url)
            .body(r.body);
        for (k, v) in &r.headers {
            b = b.header(k, v);
        }
        let res = b.send().await.map_err(other)?;
        let status_code = res.status().as_u16();
        let headers = res
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_owned()))
            .collect();
        let body = res.bytes().await.map_err(other)?.to_vec();
        Ok(HttpResponse {
            status_code,
            headers,
            body,
        })
    }
}

fn http() -> (Arc<dyn AsyncHttpClient>, reqwest::Client) {
    let rc = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    (Arc::new(Http(rc.clone())), rc)
}

fn offer_url(issuer: &str) -> String {
    let offer = json!({
        "credential_issuer": issuer,
        "credential_configuration_ids": [CONFIGURATION_ID],
        "grants": { "authorization_code": {} }
    });
    format!(
        "openid-credential-offer://?credential_offer={}",
        urlencoding::encode(&offer.to_string())
    )
}

fn strict_client() -> Oid4vciFacadeClient {
    Oid4vciFacadeClient::new(CLIENT_ID.into(), vec![Oid4vciVersion::V1])
}

/// Client that accepts a missing `iss` from `issuers`.
fn client_allowing_missing_iss(issuers: &[String]) -> Oid4vciFacadeClient {
    Oid4vciFacadeClient::new_allowing_missing_iss(
        CLIENT_ID.into(),
        vec![Oid4vciVersion::V1],
        issuers.to_vec(),
    )
}

/// Resolves and accepts the offer, then asks for the authorization URL.
async fn start(
    client: &Oid4vciFacadeClient,
    issuer: &str,
) -> Result<
    (
        Arc<dyn AsyncHttpClient>,
        reqwest::Client,
        Oid4vciFacadeWaitingForAuthorizationCode,
    ),
    Oid4vciError,
> {
    let (h, rc) = http();
    let offer = Arc::new(
        client
            .resolve_offer_url(h.clone(), &offer_url(issuer))
            .await?,
    );
    let state = client.accept_offer(h.clone(), offer).await?;
    let Oid4vciFacadeCredentialTokenState::RequiresAuthorizationCode(ac) = state else {
        panic!("expected the authorization-code state");
    };
    let waiting = ac.proceed(h.clone(), WALLET_REDIRECT.into()).await?;
    Ok((h, rc, waiting))
}

/// The browser step: follow redirects from the authorization URL until one
/// leaves for the wallet's redirect URI, and return that callback URL.
async fn browser(rc: &reqwest::Client, authorization_url: &str) -> String {
    let mut url = authorization_url.to_owned();
    for _ in 0..5 {
        let res = rc.get(&url).send().await.unwrap();
        assert_eq!(
            res.status().as_u16(),
            302,
            "authorization endpoint redirect"
        );
        url = res.headers()["location"].to_str().unwrap().to_owned();
        if url.starts_with(WALLET_REDIRECT) {
            return url;
        }
    }
    panic!("no callback after 5 redirects");
}

async fn exchange(
    h: Arc<dyn AsyncHttpClient>,
    token: Oid4vciFacadeCredentialToken,
) -> Result<Vec<u8>, Oid4vciError> {
    let id = CredentialOrConfigurationId::Configuration(CONFIGURATION_ID.into());
    match token.exchange_credential(h, id, None).await? {
        CredentialResponse::Immediate(r) => Ok(r.credentials[0].payload.clone()),
        CredentialResponse::Deferred(_) => panic!("deferred"),
    }
}

/// Logs every request `server` received, so the run output shows what went
/// out.
async fn dump(name: &str, server: &MockServer) -> Vec<Request> {
    let requests = server
        .received_requests()
        .await
        .expect("request recording is on");
    for r in &requests {
        let body = String::from_utf8_lossy(&r.body);
        let auth = r
            .headers
            .get("authorization")
            .map(|v| format!(" authorization={}", v.to_str().unwrap_or_default()))
            .unwrap_or_default();
        println!(
            "[{name}] {} {}{}{}{}",
            r.method,
            r.url.path(),
            r.url.query().map(|q| format!("?{q}")).unwrap_or_default(),
            if body.is_empty() {
                String::new()
            } else {
                format!(" body={body}")
            },
            auth
        );
    }
    requests
}

fn posts_to(requests: &[Request], p: &str) -> usize {
    requests
        .iter()
        .filter(|r| r.method.as_str() == "POST" && r.url.path() == p)
        .count()
}

fn query_param(requests: &[Request], p: &str, name: &str) -> Option<String> {
    requests
        .iter()
        .find(|r| r.url.path() == p)
        .and_then(|r| r.url.query_pairs().find(|(k, _)| k == name))
        .map(|(_, v)| v.into_owned())
}

fn form_param(requests: &[Request], p: &str, name: &str) -> Option<String> {
    requests
        .iter()
        .find(|r| r.url.path() == p)
        .and_then(|r| url::form_urlencoded::parse(&r.body).find(|(k, _)| k == name))
        .map(|(_, v)| v.into_owned())
}

/// Runs the whole flow against `issuer`, with an optional rewrite of the
/// callback URL. Returns the credential payload or the error.
async fn run_flow(
    issuer: &str,
    rewrite: impl FnOnce(String) -> String,
) -> Result<Vec<u8>, Oid4vciError> {
    run_flow_with(&strict_client(), issuer, rewrite).await
}

async fn run_flow_with(
    client: &Oid4vciFacadeClient,
    issuer: &str,
    rewrite: impl FnOnce(String) -> String,
) -> Result<Vec<u8>, Oid4vciError> {
    let (h, rc, waiting) = start(client, issuer).await?;
    let callback = rewrite(browser(&rc, &waiting.redirect_url()).await);
    println!("[browser] callback: {callback}");
    let token = finish_authorization(&waiting, h.clone(), &callback).await?;
    exchange(h, token).await
}

fn set_query(callback: &str, f: impl FnOnce(&mut Vec<(String, String)>)) -> String {
    let mut url = url::Url::parse(callback).unwrap();
    let mut pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    f(&mut pairs);
    url.query_pairs_mut().clear().extend_pairs(pairs);
    url.into()
}

// -------------------------------------------------------- completed issuance

#[tokio::test]
async fn colocated_issuer_completes() {
    let server = MockServer::start().await;
    let as_ = mount_authorization_server(&server, vec![server.uri()], true, true).await;
    mount_issuer(&server, &as_, false).await;

    let result = run_flow(&server.uri(), |c| c).await;
    let reqs = dump("server", &server).await;
    println!("[wallet] result: {result:?}");
    assert_eq!(result.expect("issuance"), CREDENTIAL.as_bytes());
    assert_eq!(posts_to(&reqs, "/token"), 1);
}

#[tokio::test]
async fn issuer_with_separate_authorization_server_completes() {
    let issuer = MockServer::start().await;
    let auth = MockServer::start().await;
    let as_ = mount_authorization_server(&auth, vec![issuer.uri()], true, true).await;
    mount_issuer(&issuer, &as_, true).await;

    let result = run_flow(&issuer.uri(), |c| c).await;
    dump("issuer", &issuer).await;
    let reqs = dump("as", &auth).await;
    println!("[wallet] result: {result:?}");
    println!(
        "[wallet] resource sent: authorize={:?} token={:?}",
        query_param(&reqs, "/authorize", "resource"),
        form_param(&reqs, "/token", "resource")
    );
    assert_eq!(result.expect("issuance"), CREDENTIAL.as_bytes());
}

/// An authorization server whose token endpoint is on another host, as RFC
/// 8414 allows. With `iss` required (the default), its endpoints may be on any
/// host, so issuance completes.
#[tokio::test]
async fn authorization_server_with_token_endpoint_on_another_host_completes() {
    let issuer = MockServer::start().await;
    let auth = MockServer::start().await;
    let api = MockServer::start().await;
    let as_ =
        mount_authorization_server_with_token_host(&auth, &api, vec![issuer.uri()], true, false)
            .await;
    mount_issuer(&issuer, &as_, true).await;

    let result = run_flow(&issuer.uri(), |c| c).await;
    dump("issuer", &issuer).await;
    dump("as", &auth).await;
    let api_reqs = dump("as-api", &api).await;
    println!("[wallet] result: {result:?}");
    assert_eq!(result.expect("issuance"), CREDENTIAL.as_bytes());
    assert_eq!(posts_to(&api_reqs, "/token"), 1);
}

// ------------------------------------------------------- issuer and resource

/// The authorization response comes from a server whose `iss` is not the
/// `issuer` of the discovered metadata, so it is refused before the token
/// request (RFC 9207).
#[tokio::test]
async fn response_from_another_authorization_server_is_refused() {
    let other = MockServer::start().await;
    let issuer = MockServer::start().await;
    let as_ = mount_authorization_server(&other, vec![other.uri()], true, true).await;
    mount_issuer(&other, &as_, false).await;
    mount_issuer_using_other_as(&issuer, &other.uri(), false).await;

    let result = run_flow(&issuer.uri(), |c| c).await;
    dump("other", &other).await;
    let reqs = dump("issuer", &issuer).await;
    println!("[wallet] result: {result:?}");
    assert!(
        matches!(&result, Err(Oid4vciError::Client(ClientError::IssuerMismatch { found: Some(iss), .. }))
            if *iss == other.uri()),
        "{result:?}"
    );
    assert_eq!(
        posts_to(&reqs, "/token"),
        0,
        "token request sent for another server's response"
    );
}

/// The same for a server that does not send `iss`, reached through a redirect
/// from the discovered authorization endpoint.
#[tokio::test]
async fn response_without_iss_from_another_authorization_server_is_refused() {
    let other = MockServer::start().await;
    let issuer = MockServer::start().await;
    let as_ = mount_authorization_server(&other, vec![other.uri()], false, false).await;
    mount_issuer(&other, &as_, false).await;
    mount_issuer_redirecting_to_other_as(&issuer, &other.uri()).await;

    let result = run_flow(&issuer.uri(), |c| c).await;
    dump("other", &other).await;
    let reqs = dump("issuer", &issuer).await;
    println!("[wallet] result: {result:?}");
    assert!(
        matches!(
            &result,
            Err(Oid4vciError::Client(ClientError::IssuerMismatch {
                found: None,
                ..
            }))
        ),
        "{result:?}"
    );
    assert_eq!(
        posts_to(&reqs, "/token"),
        0,
        "token request sent for a response without iss"
    );
}

/// `resource` (RFC 8707) names the credential issuer, so an authorization
/// server that does not serve that issuer refuses the request and no access
/// token is sent to its credential endpoint.
#[tokio::test]
async fn authorization_server_refuses_an_issuer_it_does_not_serve() {
    let other = MockServer::start().await;
    let issuer = MockServer::start().await;
    let as_ = mount_authorization_server(&other, vec![other.uri()], true, true).await;
    mount_issuer(&other, &as_, false).await;
    mount_issuer_using_other_as(&issuer, &other.uri(), true).await;

    let result = run_flow(&issuer.uri(), |c| c).await;
    let other_reqs = dump("other", &other).await;
    let reqs = dump("issuer", &issuer).await;
    println!("[wallet] result: {result:?}");
    println!(
        "[wallet] resource sent: authorize={:?} token={:?}",
        query_param(&other_reqs, "/authorize", "resource"),
        form_param(&other_reqs, "/token", "resource")
    );
    assert!(
        matches!(&result, Err(Oid4vciError::Client(ClientError::AuthorizationDenied { error, .. }))
            if error == "invalid_target"),
        "{result:?}"
    );
    assert_eq!(
        query_param(&other_reqs, "/authorize", "resource").as_deref(),
        Some(issuer.uri().as_str()),
        "the authorization request names the credential issuer as `resource`"
    );
    assert_eq!(
        posts_to(&reqs, "/credential"),
        0,
        "credential request sent to an issuer the server does not serve"
    );
}

/// With a separate authorization server, both requests name the credential
/// issuer as `resource`.
#[tokio::test]
async fn separate_authorization_server_receives_resource() {
    let issuer = MockServer::start().await;
    let auth = MockServer::start().await;
    let as_ = mount_authorization_server(&auth, vec![issuer.uri()], true, true).await;
    mount_issuer(&issuer, &as_, true).await;

    let result = run_flow(&issuer.uri(), |c| c).await;
    let reqs = dump("as", &auth).await;
    println!("[wallet] result: {result:?}");
    assert!(result.is_ok());
    assert_eq!(
        query_param(&reqs, "/authorize", "resource").as_deref(),
        Some(issuer.uri().as_str())
    );
    assert_eq!(
        form_param(&reqs, "/token", "resource").as_deref(),
        Some(issuer.uri().as_str())
    );
}

// ------------------------------------------------------------------- state

async fn run_with_callback(
    rewrite: impl FnOnce(String) -> String,
    advertise_iss: bool,
) -> (Result<Vec<u8>, Oid4vciError>, usize) {
    let server = MockServer::start().await;
    let as_ = mount_authorization_server(&server, vec![server.uri()], true, advertise_iss).await;
    mount_issuer(&server, &as_, false).await;
    let result = run_flow(&server.uri(), rewrite).await;
    let reqs = dump("server", &server).await;
    println!("[wallet] result: {result:?}");
    (result, posts_to(&reqs, "/token"))
}

#[tokio::test]
async fn callback_with_wrong_state_is_refused() {
    let (result, token_posts) = run_with_callback(
        |c| {
            set_query(&c, |q| {
                q.iter_mut()
                    .filter(|(k, _)| k == "state")
                    .for_each(|(_, v)| *v = "another-state".into())
            })
        },
        true,
    )
    .await;
    assert!(
        matches!(
            &result,
            Err(Oid4vciError::Client(ClientError::StateMismatch))
        ),
        "{result:?}"
    );
    assert_eq!(token_posts, 0, "token request sent despite a wrong state");
}

#[tokio::test]
async fn callback_without_state_is_refused() {
    let (result, token_posts) =
        run_with_callback(|c| set_query(&c, |q| q.retain(|(k, _)| k != "state")), true).await;
    assert!(
        matches!(
            &result,
            Err(Oid4vciError::Client(ClientError::StateMismatch))
        ),
        "{result:?}"
    );
    assert_eq!(token_posts, 0, "token request sent without a state");
}

#[tokio::test]
async fn callback_with_wrong_iss_is_refused() {
    let (result, token_posts) = run_with_callback(
        |c| {
            set_query(&c, |q| {
                q.iter_mut()
                    .filter(|(k, _)| k == "iss")
                    .for_each(|(_, v)| *v = "https://other.example".into())
            })
        },
        true,
    )
    .await;
    assert!(
        matches!(
            &result,
            Err(Oid4vciError::Client(ClientError::IssuerMismatch {
                found: Some(_),
                ..
            }))
        ),
        "{result:?}"
    );
    assert_eq!(token_posts, 0, "token request sent despite a wrong iss");
}

#[tokio::test]
async fn callback_without_iss_is_refused_when_advertised() {
    let (result, token_posts) =
        run_with_callback(|c| set_query(&c, |q| q.retain(|(k, _)| k != "iss")), true).await;
    assert!(
        matches!(
            &result,
            Err(Oid4vciError::Client(ClientError::IssuerMismatch {
                found: None,
                ..
            }))
        ),
        "{result:?}"
    );
    assert_eq!(
        token_posts, 0,
        "token request sent without the advertised iss"
    );
}

/// Without `iss`, the wallet can't tell which authorization server issued
/// the code, so a missing `iss` is refused even when the server doesn't
/// advertise RFC 9207.
#[tokio::test]
async fn callback_without_iss_is_refused_when_not_advertised() {
    let server = MockServer::start().await;
    let as_ = mount_authorization_server(&server, vec![server.uri()], false, false).await;
    mount_issuer(&server, &as_, false).await;
    let result = run_flow(&server.uri(), |c| c).await;
    let reqs = dump("server", &server).await;
    println!("[wallet] result: {result:?}");
    assert!(
        matches!(
            &result,
            Err(Oid4vciError::Client(ClientError::IssuerMismatch {
                found: None,
                ..
            }))
        ),
        "{result:?}"
    );
    assert_eq!(
        posts_to(&reqs, "/token"),
        0,
        "token request sent without iss"
    );
}

/// A refused callback consumes the flow: retrying with another callback
/// sends nothing.
#[tokio::test]
async fn refused_callback_consumes_the_flow() {
    let server = MockServer::start().await;
    let as_ = mount_authorization_server(&server, vec![server.uri()], true, true).await;
    mount_issuer(&server, &as_, false).await;

    let (h, rc, waiting) = start(&strict_client(), &server.uri()).await.expect("start");
    let callback = browser(&rc, &waiting.redirect_url()).await;
    let altered = set_query(&callback, |q| {
        q.iter_mut()
            .filter(|(k, _)| k == "state")
            .for_each(|(_, v)| *v = "another-state".into())
    });
    let first = finish_authorization(&waiting, h.clone(), &altered).await;
    let second = finish_authorization(&waiting, h, &callback).await;
    let reqs = dump("server", &server).await;
    let (first, second) = (first.err(), second.err());
    println!("[wallet] first: {first:?}, second: {second:?}");
    assert!(matches!(
        first,
        Some(Oid4vciError::Client(ClientError::StateMismatch))
    ));
    assert!(matches!(second, Some(Oid4vciError::AlreadyProceeded)));
    assert_eq!(posts_to(&reqs, "/token"), 0, "token request sent");
}

#[tokio::test]
async fn callback_with_error_is_refused() {
    let (result, token_posts) = run_with_callback(
        |c| {
            set_query(&c, |q| {
                q.retain(|(k, _)| k != "code");
                q.push(("error".into(), "access_denied".into()));
            })
        },
        true,
    )
    .await;
    assert!(
        matches!(&result, Err(Oid4vciError::Client(ClientError::AuthorizationDenied { error, .. }))
            if error == "access_denied"),
        "{result:?}"
    );
    assert_eq!(token_posts, 0, "token request sent for an error response");
}

// -------------------------------------------------- issuers without `iss`

/// An issuer that is its own authorization server.
async fn mount_colocated_issuer(send_iss: bool, advertise_iss: bool) -> MockServer {
    let server = MockServer::start().await;
    let as_ =
        mount_authorization_server(&server, vec![server.uri()], send_iss, advertise_iss).await;
    mount_issuer(&server, &as_, false).await;
    server
}

#[tokio::test]
async fn listed_issuer_completes_without_iss() {
    let server = mount_colocated_issuer(false, false).await;

    let client = client_allowing_missing_iss(&[server.uri()]);
    let result = run_flow_with(&client, &server.uri(), |c| c).await;
    println!("[wallet] result: {result:?}");
    assert_eq!(result.expect("issuance"), CREDENTIAL.as_bytes());
}

/// The list names the credential issuer, not its authorization server.
#[tokio::test]
async fn listed_issuer_with_separate_authorization_server_completes_without_iss() {
    let issuer = MockServer::start().await;
    let auth = MockServer::start().await;
    let as_ = mount_authorization_server(&auth, vec![issuer.uri()], false, false).await;
    mount_issuer(&issuer, &as_, true).await;

    let client = client_allowing_missing_iss(&[auth.uri()]);
    let result = run_flow_with(&client, &issuer.uri(), |c| c).await;
    assert!(
        matches!(
            &result,
            Err(Oid4vciError::Client(ClientError::IssuerMismatch {
                found: None,
                ..
            }))
        ),
        "{result:?}"
    );

    let client = client_allowing_missing_iss(&[issuer.uri()]);
    let result = run_flow_with(&client, &issuer.uri(), |c| c).await;
    assert_eq!(result.expect("issuance"), CREDENTIAL.as_bytes());
}

#[tokio::test]
async fn unlisted_issuer_without_iss_is_refused_while_another_is_listed() {
    let listed = mount_colocated_issuer(false, false).await;
    let unlisted = mount_colocated_issuer(false, false).await;

    let client = client_allowing_missing_iss(&[listed.uri()]);
    let result = run_flow_with(&client, &unlisted.uri(), |c| c).await;
    let reqs = dump("unlisted", &unlisted).await;
    assert!(
        matches!(
            &result,
            Err(Oid4vciError::Client(ClientError::IssuerMismatch {
                found: None,
                ..
            }))
        ),
        "{result:?}"
    );
    assert_eq!(posts_to(&reqs, "/token"), 0, "token request sent");

    // The same client still completes with the listed issuer.
    let result = run_flow_with(&client, &listed.uri(), |c| c).await;
    assert_eq!(result.expect("issuance"), CREDENTIAL.as_bytes());
}

/// Listing an issuer covers flows started from its offers only: a response from
/// its authorization server to another issuer's flow still needs `iss`.
#[tokio::test]
async fn listed_issuer_response_to_another_issuer_flow_is_refused() {
    let listed = mount_colocated_issuer(false, false).await;
    let issuer = MockServer::start().await;
    mount_issuer_redirecting_to_other_as(&issuer, &listed.uri()).await;

    let client = client_allowing_missing_iss(&[listed.uri()]);
    let result = run_flow_with(&client, &issuer.uri(), |c| c).await;
    let reqs = dump("issuer", &issuer).await;
    let listed_reqs = dump("listed", &listed).await;
    assert!(
        matches!(
            &result,
            Err(Oid4vciError::Client(ClientError::IssuerMismatch {
                found: None,
                ..
            }))
        ),
        "{result:?}"
    );
    assert_eq!(posts_to(&reqs, "/token"), 0, "token request sent");
    assert_eq!(posts_to(&listed_reqs, "/token"), 0, "token request sent");
}

/// Issuers are compared as exact strings.
#[tokio::test]
async fn similar_issuer_identifier_is_not_listed() {
    let server = mount_colocated_issuer(false, false).await;

    let client = client_allowing_missing_iss(&[format!("{}/", server.uri())]);
    let result = run_flow_with(&client, &server.uri(), |c| c).await;
    assert!(
        matches!(
            &result,
            Err(Oid4vciError::Client(ClientError::IssuerMismatch {
                found: None,
                ..
            }))
        ),
        "{result:?}"
    );
}

#[tokio::test]
async fn listed_issuer_with_wrong_state_or_iss_is_refused() {
    let server = mount_colocated_issuer(false, false).await;
    let client = client_allowing_missing_iss(&[server.uri()]);

    let wrong_iss = run_flow_with(&client, &server.uri(), |c| {
        set_query(&c, |q| {
            q.push(("iss".into(), "https://other.example".into()))
        })
    })
    .await;
    let wrong_state = run_flow_with(&client, &server.uri(), |c| {
        set_query(&c, |q| {
            q.iter_mut()
                .filter(|(k, _)| k == "state")
                .for_each(|(_, v)| *v = "another-state".into())
        })
    })
    .await;
    let reqs = dump("server", &server).await;
    assert!(
        matches!(
            &wrong_iss,
            Err(Oid4vciError::Client(ClientError::IssuerMismatch {
                found: Some(_),
                ..
            }))
        ),
        "{wrong_iss:?}"
    );
    assert!(
        matches!(
            &wrong_state,
            Err(Oid4vciError::Client(ClientError::StateMismatch))
        ),
        "{wrong_state:?}"
    );
    assert_eq!(posts_to(&reqs, "/token"), 0, "token request sent");
}

#[tokio::test]
async fn listed_issuer_that_advertises_iss_must_send_it() {
    let server = mount_colocated_issuer(false, true).await;

    let client = client_allowing_missing_iss(&[server.uri()]);
    let result = run_flow_with(&client, &server.uri(), |c| c).await;
    let reqs = dump("server", &server).await;
    assert!(
        matches!(
            &result,
            Err(Oid4vciError::Client(ClientError::IssuerMismatch {
                found: None,
                ..
            }))
        ),
        "{result:?}"
    );
    assert_eq!(posts_to(&reqs, "/token"), 0, "token request sent");
}

/// Without `iss`, the authorization server's endpoints must be on the origin
/// of its `issuer`: the offer is refused before the user is sent anywhere.
#[tokio::test]
async fn listed_issuer_with_token_endpoint_on_another_host_is_refused() {
    let server = MockServer::start().await;
    let api = MockServer::start().await;
    let as_ =
        mount_authorization_server_with_token_host(&server, &api, vec![server.uri()], false, false)
            .await;
    mount_issuer(&server, &as_, false).await;

    let client = client_allowing_missing_iss(&[server.uri()]);
    let result = start(&client, &server.uri()).await.map(|_| ());
    assert!(
        matches!(
            &result,
            Err(Oid4vciError::Client(ClientError::EndpointOriginMismatch { endpoint, .. }))
                if endpoint.starts_with(&api.uri())
        ),
        "{result:?}"
    );
}
