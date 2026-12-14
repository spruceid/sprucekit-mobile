//! End-to-end checks of the format-specific rules of OID4VP 1.0 Appendix B
//! for the v1 holder: the verifier's `vp_formats_supported` restrictions and
//! the VCDM2 SD-JWT presentation.

use std::sync::Arc;

use serde_json::{json, Value as Json};
use ssi::{claims::jwt::AnyClaims, claims::sd_jwt::SdJwtBuf, JWK};

use crate::{
    context::default_ld_json_context,
    credential::{
        ietf_sd_jwt_vc::IetfSdJwtVc, json_vc::JsonVc, jwt_vc::JwtVc, vcdm2_sd_jwt::VCDM2SdJwt,
        ParsedCredential,
    },
    crypto::{KeyAlias, KeyStore, RustTestKeyManager},
    oid4vp::{
        error::OID4VPError,
        holder::{tests::KeySigner, AuthRequest, Holder},
        ResponseOptions,
    },
};

/// An unsigned v1 request for one credential query, with the verifier's
/// `vp_formats_supported` when given.
fn request(credential_query: Json, vp_formats_supported: Option<Json>) -> Json {
    let mut request = json!({
        "client_id": "redirect_uri:https://verifier.example/post",
        "response_uri": "https://verifier.example/post",
        "response_type": "vp_token",
        "response_mode": "direct_post",
        "state": "state",
        "nonce": "nonce-format-checks",
        "dcql_query": { "credentials": [credential_query] }
    });
    if let Some(vp_formats_supported) = vp_formats_supported {
        request["client_metadata"] = json!({ "vp_formats_supported": vp_formats_supported });
    }
    request
}

/// Present the only matching credential with every requested field
/// selected, and return its `vp_token` item.
async fn present(
    credential: Arc<ParsedCredential>,
    request: Json,
    keystore: Option<Arc<dyn KeyStore>>,
) -> Result<Json, OID4VPError> {
    let request = serde_json::from_value(request).expect("failed to parse request");

    let holder = Holder::new_with_credentials(
        vec![credential],
        vec![],
        Box::new(KeySigner {
            jwk: JWK::generate_p256(),
        }),
        String::new(),
        Some(default_ld_json_context()),
        keystore,
    )
    .await
    .expect("failed to construct holder");

    let permission_request = holder
        .authorization_request(AuthRequest::Request(Box::new(request)))
        .await?;
    let credentials = permission_request.credentials();
    let fields = credentials
        .iter()
        .map(|credential| {
            permission_request
                .requested_fields(credential)
                .iter()
                .map(|field| field.path())
                .collect()
        })
        .collect();

    let response = permission_request
        .create_permission_response(credentials, fields, ResponseOptions::default())
        .await?;
    let vp_token: Json = serde_json::from_str(&response.vp_token().unwrap()).unwrap();
    Ok(vp_token["q"][0].clone())
}

fn assert_refused(result: Result<Json, OID4VPError>, expected: &str) {
    let error = result
        .expect_err("the presentation was not refused")
        .to_string();
    assert!(error.contains(expected), "unexpected error: {error}");
}

// ---- ldp_vc: proof types and cryptosuites (Appendix B.1.3.2.3) ----

async fn present_alumni(ldp_vc_formats: Json) -> Result<Json, OID4VPError> {
    let alumni = JsonVc::new_from_json(include_str!("../../tests/examples/alumni_vc.json").into())
        .expect("failed to parse alumni credential");
    let query = json!({
        "id": "q",
        "format": "ldp_vc",
        "meta": { "type_values": [["VerifiableCredential", "AlumniCredential"]] },
        "claims": [{ "path": ["credentialSubject", "alumniOf", "name"] }]
    });
    present(
        ParsedCredential::new_ldp_vc(alumni),
        request(query, Some(json!({ "ldp_vc": ldp_vc_formats }))),
        None,
    )
    .await
}

/// The wallet signs its VP with `ecdsa-rdfc-2019`, a Data Integrity suite.
#[tokio::test]
async fn ldp_vc_spec_shaped_metadata_accepts_the_wallet_suite() {
    let vp = present_alumni(json!({
        "proof_type_values": ["DataIntegrityProof"],
        "cryptosuite_values": ["ecdsa-rdfc-2019"]
    }))
    .await
    .expect("both lists name the wallet's proof type and cryptosuite");
    assert_eq!(vp["proof"]["cryptosuite"], "ecdsa-rdfc-2019");

    present_alumni(json!({ "proof_type_values": ["DataIntegrityProof"] }))
        .await
        .expect("any Data Integrity suite is accepted without cryptosuite_values");
}

#[tokio::test]
async fn ldp_vc_metadata_without_the_wallet_suite_is_refused() {
    assert_refused(
        present_alumni(json!({
            "proof_type_values": ["DataIntegrityProof"],
            "cryptosuite_values": ["eddsa-rdfc-2022"]
        }))
        .await,
        "Cryptographic Suite not supported",
    );
}

// ---- jwt_vc_json: alg_values (Appendix B.1.3.1.3) ----

async fn present_jwt_vc(alg_values: Json) -> Result<Json, OID4VPError> {
    // The fixture is signed with ES256.
    let vc = JwtVc::new_from_compact_jws(include_str!("../../tests/examples/mdl.jwt").into())
        .expect("failed to parse JWT VC");
    let query = json!({
        "id": "q",
        "format": "jwt_vc_json",
        "meta": {
            "type_values": [["VerifiableCredential", "Iso18013DriversLicenseCredential"]]
        },
        "require_cryptographic_holder_binding": false
    });
    present(
        ParsedCredential::new_jwt_vc_json(vc),
        request(
            query,
            Some(json!({ "jwt_vc_json": { "alg_values": alg_values } })),
        ),
        None,
    )
    .await
}

#[tokio::test]
async fn jwt_vc_alg_must_be_in_alg_values() {
    present_jwt_vc(json!(["ES256"]))
        .await
        .expect("ES256 is listed");
    assert_refused(
        present_jwt_vc(json!(["EdDSA"])).await,
        "not in the verifier's alg_values",
    );
}

// ---- dc+sd-jwt: sd-jwt_alg_values and kb-jwt_alg_values (Appendix B.3.4) ----

/// An ES256 SD-JWT VC with a selectively disclosable `given_name` and a
/// `cnf` key.
async fn identity_sd_jwt_vc() -> Arc<ParsedCredential> {
    use ssi::claims::{jwt::JWTClaims, sd_jwt::ConcealJwtClaims, sd_jwt::SdAlg};

    let claims: JWTClaims = serde_json::from_value(json!({
        "iss": "https://issuer.example",
        "vct": "https://credentials.example/identity",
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
        IetfSdJwtVc::new_from_compact_sd_jwt(sd_jwt.to_string()).unwrap(),
    )
}

async fn present_identity(dc_sd_jwt_formats: Json) -> Result<Json, OID4VPError> {
    let query = json!({
        "id": "q",
        "format": "dc+sd-jwt",
        "meta": { "vct_values": ["https://credentials.example/identity"] },
        "claims": [{ "path": ["given_name"] }]
    });
    present(
        identity_sd_jwt_vc().await,
        request(query, Some(json!({ "dc+sd-jwt": dc_sd_jwt_formats }))),
        None,
    )
    .await
}

#[tokio::test]
async fn dc_sd_jwt_algs_must_be_listed() {
    present_identity(json!({
        "sd-jwt_alg_values": ["ES256"],
        "kb-jwt_alg_values": ["ES256"]
    }))
    .await
    .expect("ES256 is listed for both");

    assert_refused(
        present_identity(json!({ "sd-jwt_alg_values": ["EdDSA"] })).await,
        "not in the verifier's sd-jwt_alg_values",
    );
    assert_refused(
        present_identity(json!({ "kb-jwt_alg_values": ["EdDSA"] })).await,
        "not in the verifier's kb-jwt_alg_values",
    );
}

// ---- mso_mdoc: issuerauth_alg_values and deviceauth_alg_values (Appendix B.2.4) ----

async fn present_mdl(mso_mdoc_formats: Json) -> Result<Json, OID4VPError> {
    let key_manager = Arc::new(RustTestKeyManager::default());
    let alias = KeyAlias("format_checks".to_string());
    key_manager
        .generate_p256_signing_key(alias.clone())
        .await
        .unwrap();
    // IssuerAuth and DeviceAuth are both ES256 (COSE -7).
    let mdoc = crate::mdl::util::generate_test_mdl(key_manager.clone(), alias).unwrap();
    let query = json!({
        "id": "q",
        "format": "mso_mdoc",
        "meta": { "doctype_value": "org.iso.18013.5.1.mDL" },
        "claims": [{ "path": ["org.iso.18013.5.1", "given_name"] }]
    });
    present(
        ParsedCredential::new_mso_mdoc(Arc::new(mdoc)),
        request(query, Some(json!({ "mso_mdoc": mso_mdoc_formats }))),
        Some(key_manager),
    )
    .await
}

#[tokio::test]
async fn mdoc_algs_must_be_listed() {
    present_mdl(json!({
        "issuerauth_alg_values": [-7],
        "deviceauth_alg_values": [-7]
    }))
    .await
    .expect("ES256 is listed for both");

    assert_refused(
        present_mdl(json!({ "issuerauth_alg_values": [-35] })).await,
        "issuerauth_alg_values",
    );
    assert_refused(
        present_mdl(json!({ "deviceauth_alg_values": [-35] })).await,
        "deviceauth_alg_values",
    );
}

// ---- VCDM2 SD-JWT: DCQL claims paths and Key Binding (Appendix B.3.6) ----

async fn present_vcdm2(require_holder_binding: bool) -> Result<Json, OID4VPError> {
    let sd_jwt = crate::credential::vcdm2_sd_jwt::generate_test_mdl_sd_jwt().await;
    let credential = VCDM2SdJwt::new_from_compact_sd_jwt(sd_jwt.to_string()).unwrap();
    let query = json!({
        "id": "q",
        "format": "vcdm2_sd_jwt",
        "meta": {
            "type_values": [["VerifiableCredential", "Iso18013DriversLicenseCredential"]]
        },
        "require_cryptographic_holder_binding": require_holder_binding,
        "claims": [{ "path": ["credentialSubject", "driversLicense", "given_name"] }]
    });
    present(
        ParsedCredential::new_sd_jwt(credential),
        request(query, None),
        None,
    )
    .await
}

/// The disclosed claims of a presented SD-JWT, and its KB-JWT payload.
fn disclosed(vp: &Json) -> (Json, Option<Json>) {
    use base64::prelude::{Engine as _, BASE64_URL_SAFE_NO_PAD};

    let compact = vp.as_str().expect("an SD-JWT is a string");
    let sd_jwt = SdJwtBuf::new(compact.to_owned()).expect("invalid SD-JWT");
    let claims = serde_json::to_value(
        sd_jwt
            .decode_reveal::<AnyClaims>()
            .expect("invalid SD-JWT")
            .claims(),
    )
    .unwrap();

    let kb_jwt = compact.rsplit('~').next().filter(|kb| !kb.is_empty());
    let kb_payload = kb_jwt.map(|kb| {
        let payload = kb.split('.').nth(1).expect("KB-JWT has no payload");
        serde_json::from_slice(&BASE64_URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap()
    });
    (claims, kb_payload)
}

fn sd_hash(presented: &str) -> String {
    use base64::prelude::{Engine as _, BASE64_URL_SAFE_NO_PAD};
    use sha2::Digest as _;

    BASE64_URL_SAFE_NO_PAD.encode(sha2::Sha256::digest(presented.as_bytes()))
}

#[tokio::test]
async fn vcdm2_sd_jwt_discloses_the_claims_path_and_binds_to_the_request() {
    let vp = present_vcdm2(true)
        .await
        .expect("a DCQL claims path is presented");
    let (claims, kb) = disclosed(&vp);

    let license = &claims["credentialSubject"]["driversLicense"];
    assert_eq!(license["given_name"], "IRVINGTEST");
    assert!(license.get("family_name").is_none());
    assert!(license.get("portrait").is_none());

    let kb = kb.expect("Holder Binding is required, so a KB-JWT is attached");
    assert_eq!(kb["aud"], "redirect_uri:https://verifier.example/post");
    assert_eq!(kb["nonce"], "nonce-format-checks");
    // `sd_hash` covers the presented SD-JWT: the Issuer-signed JWT and the
    // retained disclosures, up to the last `~`.
    let compact = vp.as_str().unwrap();
    let presented = &compact[..=compact.rfind('~').unwrap()];
    assert_eq!(kb["sd_hash"], sd_hash(presented));
}

#[tokio::test]
async fn vcdm2_sd_jwt_without_holder_binding_has_no_kb_jwt() {
    let vp = present_vcdm2(false)
        .await
        .expect("a DCQL claims path is presented");
    let (claims, kb) = disclosed(&vp);

    assert_eq!(
        claims["credentialSubject"]["driversLicense"]["given_name"],
        "IRVINGTEST"
    );
    assert!(kb.is_none(), "the credential has no `cnf`: {kb:?}");
}

/// The wallet metadata states the algorithms the wallet presents with, for
/// every format it presents (OID4VP 1.0 §10, Appendix B.2.4).
#[test]
fn wallet_metadata_lists_the_mdoc_deviceauth_algorithm() {
    let metadata = serde_json::to_value(Holder::metadata().unwrap()).unwrap();
    assert_eq!(
        metadata["vp_formats_supported"]["mso_mdoc"],
        json!({ "deviceauth_alg_values": [-7] })
    );
}
