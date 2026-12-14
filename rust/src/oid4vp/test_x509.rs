//! Test certificates and signed Request Objects for the X.509 Client
//! Identifier Prefixes (`x509_san_dns`, `x509_hash`).

use std::{str::FromStr, time::Duration};

use base64::prelude::*;
use p256::ecdsa::{signature::Signer, DerSignature, Signature, SigningKey};
use serde_json::{json, Value as Json};
use sha2::{Digest, Sha256};
use ssi::crypto::rand;
use x509_cert::{
    builder::{Builder, CertificateBuilder, Profile},
    der::{asn1::Ia5String, Encode, EncodePem},
    ext::pkix::{name::GeneralName, SubjectAltName},
    name::Name,
    serial_number::SerialNumber,
    spki::SubjectPublicKeyInfoOwned,
    time::Validity,
    Certificate,
};

/// A certificate with its signing key.
pub struct TestCert {
    pub cert: Certificate,
    pub key: SigningKey,
}

impl TestCert {
    /// A self-signed CA certificate.
    pub fn root(common_name: &str) -> Self {
        let key = SigningKey::random(&mut rand::thread_rng());
        let builder = CertificateBuilder::new(
            Profile::Root,
            SerialNumber::from(1u32),
            validity(),
            name(common_name),
            spki(&key),
            &key,
        )
        .unwrap();
        let cert = builder.build::<DerSignature>().unwrap();
        Self { cert, key }
    }

    /// A verifier certificate for `dns_name`, issued by `self`.
    pub fn issue_leaf(&self, dns_name: &str) -> Self {
        let key = SigningKey::random(&mut rand::thread_rng());
        Self::leaf(dns_name, &self.cert.tbs_certificate.subject, key, &self.key)
    }

    /// A self-signed (non-CA) verifier certificate for `dns_name`.
    pub fn self_signed_leaf(dns_name: &str) -> Self {
        let key = SigningKey::random(&mut rand::thread_rng());
        Self::leaf(dns_name, &name(dns_name), key.clone(), &key)
    }

    fn leaf(dns_name: &str, issuer: &Name, key: SigningKey, issuer_key: &SigningKey) -> Self {
        let mut builder = CertificateBuilder::new(
            Profile::Leaf {
                issuer: issuer.clone(),
                enable_key_agreement: false,
                enable_key_encipherment: false,
                include_subject_key_identifier: true,
            },
            SerialNumber::from(2u32),
            validity(),
            name(dns_name),
            spki(&key),
            issuer_key,
        )
        .unwrap();
        builder
            .add_extension(&SubjectAltName(vec![GeneralName::DnsName(
                Ia5String::new(dns_name).unwrap(),
            )]))
            .unwrap();
        let cert = builder.build::<DerSignature>().unwrap();
        Self { cert, key }
    }

    pub fn der(&self) -> Vec<u8> {
        self.cert.to_der().unwrap()
    }

    pub fn pem(&self) -> String {
        self.cert
            .to_pem(x509_cert::der::pem::LineEnding::LF)
            .unwrap()
    }

    /// The `x509_hash` Client Identifier of this certificate.
    pub fn x509_hash(&self) -> String {
        BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(self.der()))
    }
}

fn validity() -> Validity {
    Validity::from_now(Duration::from_secs(60 * 60 * 24)).unwrap()
}

fn name(common_name: &str) -> Name {
    Name::from_str(&format!("CN={common_name}")).unwrap()
}

fn spki(key: &SigningKey) -> SubjectPublicKeyInfoOwned {
    SubjectPublicKeyInfoOwned::from_key(*key.verifying_key()).unwrap()
}

/// A Request Object JWT with `claims`, signed by `x5c[0]`'s key, carrying
/// `x5c` in its header.
pub fn signed_request(claims: &Json, x5c: &[&TestCert]) -> String {
    let header = json!({
        "alg": "ES256",
        "typ": "oauth-authz-req+jwt",
        "x5c": x5c.iter().map(|c| BASE64_STANDARD.encode(c.der())).collect::<Vec<_>>(),
    });
    let signing_input = format!(
        "{}.{}",
        BASE64_URL_SAFE_NO_PAD.encode(header.to_string()),
        BASE64_URL_SAFE_NO_PAD.encode(claims.to_string()),
    );
    let signature: Signature = x5c[0].key.sign(signing_input.as_bytes());
    format!(
        "{signing_input}.{}",
        BASE64_URL_SAFE_NO_PAD.encode(signature.to_bytes())
    )
}

/// Assert that `err` is the `openid4vp` crate refusing an `x5c` chain that
/// does not lead to a configured trust root.
pub fn assert_untrusted_chain(err: &anyhow::Error) {
    let message = format!("{err:#}");
    assert!(
        message.contains("no trusted root is a valid issuer")
            || message.contains("self-signed root is not in the trusted roots"),
        "{message}"
    );
}

/// A CA to trust with a verifier certificate for `dns_name` below it, another
/// CA with a certificate for the same name, and a self-signed certificate for
/// the same name.
pub struct TestPki {
    pub root: TestCert,
    pub leaf: TestCert,
    pub other_root: TestCert,
    pub other_leaf: TestCert,
    pub self_signed_leaf: TestCert,
}

impl TestPki {
    pub fn new(dns_name: &str) -> Self {
        let root = TestCert::root("Trusted Verifier CA");
        let leaf = root.issue_leaf(dns_name);
        // Same subject name as the trusted CA, different key.
        let other_root = TestCert::root("Trusted Verifier CA");
        let other_leaf = other_root.issue_leaf(dns_name);
        Self {
            root,
            leaf,
            other_root,
            other_leaf,
            self_signed_leaf: TestCert::self_signed_leaf(dns_name),
        }
    }
}
