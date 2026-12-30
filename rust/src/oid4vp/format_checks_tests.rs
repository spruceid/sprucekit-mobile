//! End-to-end checks of the format-specific rules of OID4VP 1.0 Appendix B
//! for the v1 holder: the verifier's `vp_formats_supported` restrictions and
//! the VCDM2 SD-JWT presentation.

use std::sync::Arc;

use openid4vp::core::response::parameters::VpTokenItem;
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
        permission_request::RequestedField,
        presentation::{CredentialPresentation, PresentationOptions},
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
        None,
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

// ---- mso_mdoc: issuerauth_alg_values and deviceauth_alg_values (Appendix B.2.2) ----

/// Which test mDL `present_mdl_issued_by` presents.
#[derive(Clone, Copy)]
enum MdlIssuer {
    /// IssuerAuth ES256 (COSE -7) with a P-256 key.
    P256,
    /// IssuerAuth ES384 (COSE -35) with a P-384 key.
    P384,
}

async fn present_mdl(mso_mdoc_formats: Json) -> Result<Json, OID4VPError> {
    present_mdl_issued_by(MdlIssuer::P256, mso_mdoc_formats).await
}

/// Present a test mDL. Its DeviceAuth is always ES256 (COSE -7) with a
/// P-256 device key.
async fn present_mdl_issued_by(
    issuer: MdlIssuer,
    mso_mdoc_formats: Json,
) -> Result<Json, OID4VPError> {
    let key_manager = Arc::new(RustTestKeyManager::default());
    let alias = KeyAlias("format_checks".to_string());
    key_manager
        .generate_p256_signing_key(alias.clone())
        .await
        .unwrap();
    let mdoc = match issuer {
        MdlIssuer::P256 => crate::mdl::util::generate_test_mdl(key_manager.clone(), alias).unwrap(),
        MdlIssuer::P384 => {
            crate::mdl::util::generate_test_mdl_p384_issuer(key_manager.clone(), alias).unwrap()
        }
    };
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

#[tokio::test]
async fn mdoc_algs_match_the_fully_specified_id_for_the_curve() {
    // ES256 (-7) with a P-256 key is ESP256 (-9), for both signatures.
    present_mdl(json!({
        "issuerauth_alg_values": [-9],
        "deviceauth_alg_values": [-9]
    }))
    .await
    .expect("-9 is ES256 on P-256");

    // ESP384 (-51) names P-384, not the P-256 keys of this mDL.
    assert_refused(
        present_mdl(json!({ "issuerauth_alg_values": [-51] })).await,
        "issuerauth_alg_values",
    );
    assert_refused(
        present_mdl(json!({ "deviceauth_alg_values": [-51] })).await,
        "deviceauth_alg_values",
    );
}

#[tokio::test]
async fn p384_issuer_auth_matches_es384_and_esp384() {
    present_mdl_issued_by(MdlIssuer::P384, json!({ "issuerauth_alg_values": [-35] }))
        .await
        .expect("-35 is the IssuerAuth alg");
    present_mdl_issued_by(MdlIssuer::P384, json!({ "issuerauth_alg_values": [-51] }))
        .await
        .expect("-51 is ES384 on P-384");
    assert_refused(
        present_mdl_issued_by(MdlIssuer::P384, json!({ "issuerauth_alg_values": [-9] })).await,
        "issuerauth_alg_values",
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

/// A VCDM2 SD-JWT whose `identity` array elements are selectively disclosable.
async fn badge_sd_jwt() -> Arc<VCDM2SdJwt> {
    use ssi::claims::{sd_jwt::SdAlg, vc_jose_cose::SdJwtVc};

    let claims: SdJwtVc = serde_json::from_value(json!({
        "@context": ["https://www.w3.org/ns/credentials/v2"],
        "type": ["VerifiableCredential", "OpenBadgeCredential"],
        "issuer": "https://issuer.example",
        "name": "TeamMembership",
        "credentialSubject": {
            "identity": [
                { "identityHash": "Arthur Dent" },
                { "identityHash": "arthur@example.com" }
            ]
        }
    }))
    .unwrap();
    let pointers = [
        "/name",
        "/credentialSubject/identity/0",
        "/credentialSubject/identity/1",
    ]
    .map(|pointer| ssi::JsonPointerBuf::new(pointer.to_owned()).unwrap());
    let sd_jwt = claims
        .conceal_and_sign(SdAlg::Sha256, &pointers, &JWK::generate_p256())
        .await
        .unwrap();
    VCDM2SdJwt::new_from_compact_sd_jwt(sd_jwt.to_string()).unwrap()
}

#[tokio::test]
async fn vcdm2_sd_jwt_null_path_component_discloses_every_element() {
    let query = json!({
        "id": "q",
        "format": "vcdm2_sd_jwt",
        "meta": { "type_values": [["VerifiableCredential", "OpenBadgeCredential"]] },
        "require_cryptographic_holder_binding": false,
        "claims": [{ "path": ["credentialSubject", "identity", null, "identityHash"] }]
    });
    let vp = present(
        ParsedCredential::new_sd_jwt(badge_sd_jwt().await),
        request(query, None),
        None,
    )
    .await
    .expect("a claims path with a null component is presented");
    let (claims, _) = disclosed(&vp);

    assert_eq!(
        claims["credentialSubject"]["identity"],
        json!([
            { "identityHash": "Arthur Dent" },
            { "identityHash": "arthur@example.com" }
        ])
    );
    assert!(claims.get("name").is_none(), "`name` was not requested");
}

/// Present `credential` with one selected field, a DCQL claims path, without
/// matching it to the request first.
async fn present_claims_path(
    credential: Arc<VCDM2SdJwt>,
    path: Json,
) -> Result<VpTokenItem, OID4VPError> {
    let request = serde_json::from_value(request(
        json!({ "id": "q", "format": "vcdm2_sd_jwt" }),
        None,
    ))
    .unwrap();
    let response_options = ResponseOptions::default();
    let options = PresentationOptions {
        request: &request,
        signer: Arc::new(Box::new(KeySigner {
            jwk: JWK::generate_p256(),
        })),
        key_id: String::new(),
        context_map: None,
        response_options: &response_options,
        keystore: None,
        require_holder_binding: false,
        query_has_claims: true,
    };
    let path: Vec<_> = serde_json::from_value(path).unwrap();
    let field = RequestedField::from_dcql_claim_path("q".into(), &path, vec![]);
    credential
        .as_vp_token_item(&options, Some(vec![field.path()]))
        .await
}

/// Presenting without a requested claim would hide that it is missing
/// (OID4VP 1.0 §6.4.1).
#[tokio::test]
async fn vcdm2_sd_jwt_selected_field_naming_no_claim_is_refused() {
    let error = present_claims_path(
        badge_sd_jwt().await,
        json!(["credentialSubject", "birthDate"]),
    )
    .await
    .expect_err("the credential has no `birthDate`");
    assert!(
        error.to_string().contains("names no claim"),
        "unexpected error: {error}"
    );
}

/// A VCDM2 SD-JWT whose `credentialSubject` is an array of one selectively
/// disclosable element.
async fn subject_array_sd_jwt() -> Arc<VCDM2SdJwt> {
    use ssi::claims::{
        jwt::JWTClaims,
        sd_jwt::{ConcealJwtClaims, SdAlg},
    };

    let claims: JWTClaims = serde_json::from_value(json!({
        "@context": ["https://www.w3.org/ns/credentials/v2"],
        "type": ["VerifiableCredential"],
        "issuer": "https://issuer.example",
        "credentialSubject": [{ "name": "Arthur Dent" }]
    }))
    .unwrap();
    let subject = ssi::JsonPointerBuf::new("/credentialSubject/0".to_owned()).unwrap();
    let sd_jwt = claims
        .conceal_and_sign(SdAlg::Sha256, &[subject], &JWK::generate_p256())
        .await
        .unwrap();
    VCDM2SdJwt::new_from_compact_sd_jwt(sd_jwt.to_string()).unwrap()
}

async fn present_subject_array(path: Json) -> Result<Json, OID4VPError> {
    let query = json!({
        "id": "q",
        "format": "vcdm2_sd_jwt",
        "meta": { "type_values": [["VerifiableCredential"]] },
        "require_cryptographic_holder_binding": false,
        "claims": [{ "path": path }]
    });
    present(
        ParsedCredential::new_sd_jwt(subject_array_sd_jwt().await),
        request(query, None),
        None,
    )
    .await
}

/// Matching and presenting both resolve claims paths on the SD-JWT's payload,
/// where a `credentialSubject` array of one needs its index. The parsed
/// credential serializes it as an object.
#[tokio::test]
async fn vcdm2_sd_jwt_claims_paths_follow_the_payload() {
    let vp = present_subject_array(json!(["credentialSubject", 0, "name"]))
        .await
        .expect("the path names a claim of the payload");
    let (claims, _) = disclosed(&vp);
    assert_eq!(
        claims["credentialSubject"],
        json!([{ "name": "Arthur Dent" }])
    );
}

/// A string path component on an array is an error (OID4VP 1.0 §7.1), so the
/// credential isn't offered.
#[tokio::test]
async fn vcdm2_sd_jwt_claims_path_without_the_array_index_does_not_match() {
    let credential = ParsedCredential::new_sd_jwt(subject_array_sd_jwt().await);
    let satisfies = |path: Json| {
        let query = serde_json::from_value(json!({
            "id": "q",
            "format": "vcdm2_sd_jwt",
            "claims": [{ "path": path }]
        }))
        .unwrap();
        credential.satisfies_dcql_query(&query)
    };

    assert!(satisfies(json!(["credentialSubject", 0, "name"])));
    assert!(satisfies(json!(["credentialSubject", null, "name"])));
    assert!(!satisfies(json!(["credentialSubject", "name"])));
}

/// The wallet metadata states the algorithms the wallet presents with, for
/// every format it presents (OID4VP 1.0 §10, Appendix B.2.2): DeviceAuth is
/// ES256 on a P-256 key, so both -7 and its fully specified id -9.
#[test]
fn wallet_metadata_lists_the_mdoc_deviceauth_algorithm() {
    let metadata = serde_json::to_value(Holder::metadata().unwrap()).unwrap();
    assert_eq!(
        metadata["vp_formats_supported"]["mso_mdoc"],
        json!({ "deviceauth_alg_values": [-7, -9] })
    );
}
