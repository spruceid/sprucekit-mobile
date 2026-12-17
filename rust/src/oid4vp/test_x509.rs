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
    der::{
        asn1::{BitString, Ia5String, ObjectIdentifier, UtcTime},
        DateTime, Encode, EncodePem,
    },
    ext::pkix::{
        constraints::name::GeneralSubtree, name::GeneralName, BasicConstraints, ExtendedKeyUsage,
        NameConstraints, SubjectAltName,
    },
    name::Name,
    serial_number::SerialNumber,
    spki::SubjectPublicKeyInfoOwned,
    time::{Time, Validity},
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
        self.issue_leaf_with(dns_name, validity(), None)
    }

    /// A verifier certificate for `dns_name`, issued by `self`, that expired
    /// in 2021.
    pub fn issue_expired_leaf(&self, dns_name: &str) -> Self {
        let validity = Validity {
            not_before: utc(2020),
            not_after: utc(2021),
        };
        self.issue_leaf_with(dns_name, validity, None)
    }

    /// A verifier certificate for `dns_name`, issued by `self`, whose
    /// extendedKeyUsage (marked critical) holds only `purpose`.
    pub fn issue_leaf_with_extended_key_usage(
        &self,
        dns_name: &str,
        purpose: ObjectIdentifier,
    ) -> Self {
        self.issue_leaf_with(dns_name, validity(), Some(purpose))
    }

    fn issue_leaf_with(
        &self,
        dns_name: &str,
        validity: Validity,
        extended_key_usage: Option<ObjectIdentifier>,
    ) -> Self {
        let key = SigningKey::random(&mut rand::thread_rng());
        let mut builder = CertificateBuilder::new(
            Profile::Leaf {
                issuer: self.cert.tbs_certificate.subject.clone(),
                enable_key_agreement: false,
                enable_key_encipherment: false,
                include_subject_key_identifier: true,
            },
            SerialNumber::from(2u32),
            validity,
            name(dns_name),
            spki(&key),
            &self.key,
        )
        .unwrap();
        builder.add_extension(&dns_san(dns_name)).unwrap();
        if let Some(purpose) = extended_key_usage {
            // Critical, since it does not hold anyExtendedKeyUsage.
            builder
                .add_extension(&ExtendedKeyUsage(vec![purpose]))
                .unwrap();
        }
        let cert = builder.build::<DerSignature>().unwrap();
        Self { cert, key }
    }

    /// An intermediate CA issued by `self`.
    pub fn issue_intermediate(&self, common_name: &str) -> Self {
        self.issue_ca(common_name, None)
    }

    /// An intermediate CA issued by `self` whose name constraints permit only
    /// the DNS name `permitted` and its subdomains.
    pub fn issue_constrained_ca(&self, common_name: &str, permitted: &str) -> Self {
        self.issue_ca(common_name, Some(permitted))
    }

    fn issue_ca(&self, common_name: &str, permitted: Option<&str>) -> Self {
        let key = SigningKey::random(&mut rand::thread_rng());
        let mut builder = CertificateBuilder::new(
            Profile::SubCA {
                issuer: self.cert.tbs_certificate.subject.clone(),
                path_len_constraint: None,
            },
            SerialNumber::from(3u32),
            validity(),
            name(common_name),
            spki(&key),
            &self.key,
        )
        .unwrap();
        if let Some(permitted) = permitted {
            builder
                .add_extension(&NameConstraints {
                    permitted_subtrees: Some(vec![GeneralSubtree {
                        base: GeneralName::DnsName(Ia5String::new(permitted).unwrap()),
                        minimum: 0,
                        maximum: None,
                    }]),
                    excluded_subtrees: None,
                })
                .unwrap();
        }
        let cert = builder.build::<DerSignature>().unwrap();
        Self { cert, key }
    }

    /// A self-signed (non-CA) verifier certificate for `dns_name`.
    pub fn self_signed_leaf(dns_name: &str) -> Self {
        let key = SigningKey::random(&mut rand::thread_rng());
        let signer = key.clone();
        let builder = CertificateBuilder::new(
            Profile::Leaf {
                issuer: name(dns_name),
                enable_key_agreement: false,
                enable_key_encipherment: false,
                include_subject_key_identifier: true,
            },
            SerialNumber::from(2u32),
            validity(),
            name(dns_name),
            spki(&key),
            &signer,
        )
        .unwrap();
        Self::build_with_san(builder, dns_name, key)
    }

    /// A self-signed certificate for `dns_name` marked as a CA (critical
    /// basicConstraints, `cA` true) with no keyUsage, as `openssl req -x509`
    /// makes by default, used directly to sign requests.
    pub fn self_signed_ca_leaf(dns_name: &str) -> Self {
        let key = SigningKey::random(&mut rand::thread_rng());
        let signer = key.clone();
        let mut builder = CertificateBuilder::new(
            Profile::Manual { issuer: None },
            SerialNumber::from(4u32),
            validity(),
            name(dns_name),
            spki(&key),
            &signer,
        )
        .unwrap();
        builder
            .add_extension(&BasicConstraints {
                ca: true,
                path_len_constraint: None,
            })
            .unwrap();
        Self::build_with_san(builder, dns_name, key)
    }

    fn build_with_san(
        mut builder: CertificateBuilder<'_, SigningKey>,
        dns_name: &str,
        key: SigningKey,
    ) -> Self {
        builder.add_extension(&dns_san(dns_name)).unwrap();
        let cert = builder.build::<DerSignature>().unwrap();
        Self { cert, key }
    }

    /// This certificate with one bit of its issuer's signature flipped. The
    /// DER stays valid.
    pub fn with_corrupted_signature(&self) -> Self {
        let mut cert = self.cert.clone();
        let mut bytes = cert.signature.raw_bytes().to_vec();
        *bytes.last_mut().unwrap() ^= 0x01;
        cert.signature = BitString::from_bytes(&bytes).unwrap();
        Self {
            cert,
            key: self.key.clone(),
        }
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

/// 1 January of `year`, 00:00 UTC.
fn utc(year: u16) -> Time {
    Time::UtcTime(UtcTime::from_date_time(DateTime::new(year, 1, 1, 0, 0, 0).unwrap()).unwrap())
}

fn dns_san(dns_name: &str) -> SubjectAltName {
    SubjectAltName(vec![GeneralName::DnsName(
        Ia5String::new(dns_name).unwrap(),
    )])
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
