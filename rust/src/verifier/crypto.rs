use signature::Verifier;
use uniffi::deps::anyhow::{anyhow, Context};
use x509_cert::der::{asn1, referenced::OwnedToRef, Decode, Encode};

#[uniffi::export(with_foreign)]
pub trait Crypto: Send + Sync {
    fn p256_verify(
        &self,
        certificate_der: Vec<u8>,
        payload: Vec<u8>,
        signature: Vec<u8>,
    ) -> VerificationResult;
}

impl Crypto for Box<dyn Crypto> {
    fn p256_verify(
        &self,
        certificate_der: Vec<u8>,
        payload: Vec<u8>,
        signature: Vec<u8>,
    ) -> VerificationResult {
        Crypto::p256_verify(self.as_ref(), certificate_der, payload, signature)
    }
}

#[derive(uniffi::Object)]
pub struct DefaultVerifier;

impl Default for DefaultVerifier {
    fn default() -> Self {
        Self
    }
}

#[uniffi::export]
impl DefaultVerifier {
    #[uniffi::constructor]
    pub fn new() -> Self {
        Self
    }
}

impl Crypto for DefaultVerifier {
    fn p256_verify(
        &self,
        certificate_der: Vec<u8>,
        payload: Vec<u8>,
        signature: Vec<u8>,
    ) -> VerificationResult {
        let certificate = match x509_cert::Certificate::from_der(&certificate_der) {
            Ok(cert) => cert,
            Err(e) => {
                return VerificationResult::Failure {
                    cause: e.to_string(),
                }
            }
        };

        let spki = certificate
            .tbs_certificate
            .subject_public_key_info
            .owned_to_ref();

        let pk: p256::PublicKey = match spki.try_into() {
            Ok(public_key) => public_key,
            Err(e) => {
                return VerificationResult::Failure {
                    cause: e.to_string(),
                }
            }
        };

        let verifier: p256::ecdsa::VerifyingKey = pk.into();

        let signature = match p256::ecdsa::DerSignature::from_bytes(&signature) {
            Ok(sig) => sig,
            Err(e) => {
                return VerificationResult::Failure {
                    cause: e.to_string(),
                }
            }
        };

        match verifier.verify(&payload, &signature) {
            Ok(()) => VerificationResult::Success,
            Err(e) => VerificationResult::Failure {
                cause: e.to_string(),
            },
        }
    }
}

#[derive(Debug, uniffi::Enum)]
pub enum VerificationResult {
    Success,
    Failure { cause: String },
}

impl VerificationResult {
    pub fn into_result(self) -> Result<(), String> {
        match self {
            VerificationResult::Success => Ok(()),
            VerificationResult::Failure { cause } => Err(cause),
        }
    }
}

/// A verifier for CoseSign objects with ECDSA + P-256 signatures.
pub struct CoseP256Verifier<'a> {
    pub crypto: &'a dyn Crypto,
    pub certificate_der: Vec<u8>,
}

/// A CoseSign ECDSA + P-256 signature.
pub struct CoseP256Signature {
    r: [u8; 32],
    s: [u8; 32],
}

impl TryFrom<&[u8]> for CoseP256Signature {
    type Error = signature::Error;

    fn try_from(value: &[u8]) -> Result<Self, Self::Error> {
        let (r, s) = value.split_at(32);
        Ok(Self {
            r: r.try_into().map_err(|e| {
                Self::Error::from_source(anyhow!("failed to parse 'r' parameter from slice: {e}"))
            })?,
            s: s.try_into().map_err(|e| {
                Self::Error::from_source(anyhow!("failed to parse 's' parameter from slice: {e}"))
            })?,
        })
    }
}

impl cose_rs::algorithm::SignatureAlgorithm for CoseP256Verifier<'_> {
    fn algorithm(&self) -> cose_rs::algorithm::Algorithm {
        cose_rs::algorithm::Algorithm::ES256
    }
}

impl signature::Verifier<CoseP256Signature> for CoseP256Verifier<'_> {
    fn verify(&self, msg: &[u8], signature: &CoseP256Signature) -> Result<(), signature::Error> {
        // Construct DER signature.
        let mut seq: asn1::SequenceOf<asn1::Uint, 2> = asn1::SequenceOf::new();
        seq.add(
            asn1::Uint::new(&signature.r)
                .context("unable to construct integer from signature parameter 'r'")
                .map_err(signature::Error::from_source)?,
        )
        .context("unable to add signature parameter 'r' to the sequence")
        .map_err(signature::Error::from_source)?;
        seq.add(
            asn1::Uint::new(&signature.s)
                .context("unable to construct integer from signature parameter 's'")
                .map_err(signature::Error::from_source)?,
        )
        .context("unable to add signature parameter 's' to the sequence")
        .map_err(signature::Error::from_source)?;

        let der_signature = seq
            .to_der()
            .context("unable to encode DER sequence")
            .map_err(signature::Error::from_source)?;

        self.crypto
            .p256_verify(self.certificate_der.clone(), msg.to_vec(), der_signature)
            .into_result()
            .map_err(signature::Error::from_source)
    }
}

/// Verify an ECDSA + P-384 signature against the public key in an X.509 certificate.
///
/// This mirrors `DefaultVerifier::p256_verify` for the P-384 curve. P-384 signature
/// verification over a public certificate is pure Rust, so it does not route through the
/// foreign `Crypto` trait (which only declares `p256_verify`). `verify_with_certs` always
/// uses `DefaultVerifier`, so both curves use the same default verifier in practice.
pub(crate) fn default_p384_verify(
    certificate_der: Vec<u8>,
    payload: Vec<u8>,
    signature: Vec<u8>,
) -> VerificationResult {
    let certificate = match x509_cert::Certificate::from_der(&certificate_der) {
        Ok(cert) => cert,
        Err(e) => {
            return VerificationResult::Failure {
                cause: e.to_string(),
            }
        }
    };

    let spki = certificate
        .tbs_certificate
        .subject_public_key_info
        .owned_to_ref();

    let pk: p384::PublicKey = match spki.try_into() {
        Ok(public_key) => public_key,
        Err(e) => {
            return VerificationResult::Failure {
                cause: e.to_string(),
            }
        }
    };

    let verifier: p384::ecdsa::VerifyingKey = pk.into();

    let signature = match p384::ecdsa::DerSignature::from_bytes(&signature) {
        Ok(sig) => sig,
        Err(e) => {
            return VerificationResult::Failure {
                cause: e.to_string(),
            }
        }
    };

    match verifier.verify(&payload, &signature) {
        Ok(()) => VerificationResult::Success,
        Err(e) => VerificationResult::Failure {
            cause: e.to_string(),
        },
    }
}

/// A verifier for CoseSign objects with ECDSA + P-384 signatures.
pub struct CoseP384Verifier {
    pub certificate_der: Vec<u8>,
}

/// A CoseSign ECDSA + P-384 signature.
pub struct CoseP384Signature {
    r: [u8; 48],
    s: [u8; 48],
}

impl TryFrom<&[u8]> for CoseP384Signature {
    type Error = signature::Error;

    fn try_from(value: &[u8]) -> Result<Self, Self::Error> {
        if value.len() != 96 {
            return Err(Self::Error::from_source(anyhow!(
                "expected a 96-byte P-384 signature, found {} bytes",
                value.len()
            )));
        }
        let (r, s) = value.split_at(48);
        Ok(Self {
            r: r.try_into().map_err(|e| {
                Self::Error::from_source(anyhow!("failed to parse 'r' parameter from slice: {e}"))
            })?,
            s: s.try_into().map_err(|e| {
                Self::Error::from_source(anyhow!("failed to parse 's' parameter from slice: {e}"))
            })?,
        })
    }
}

impl cose_rs::algorithm::SignatureAlgorithm for CoseP384Verifier {
    fn algorithm(&self) -> cose_rs::algorithm::Algorithm {
        cose_rs::algorithm::Algorithm::ES384
    }
}

impl signature::Verifier<CoseP384Signature> for CoseP384Verifier {
    fn verify(&self, msg: &[u8], signature: &CoseP384Signature) -> Result<(), signature::Error> {
        // Construct DER signature.
        let mut seq: asn1::SequenceOf<asn1::Uint, 2> = asn1::SequenceOf::new();
        seq.add(
            asn1::Uint::new(&signature.r)
                .context("unable to construct integer from signature parameter 'r'")
                .map_err(signature::Error::from_source)?,
        )
        .context("unable to add signature parameter 'r' to the sequence")
        .map_err(signature::Error::from_source)?;
        seq.add(
            asn1::Uint::new(&signature.s)
                .context("unable to construct integer from signature parameter 's'")
                .map_err(signature::Error::from_source)?,
        )
        .context("unable to add signature parameter 's' to the sequence")
        .map_err(signature::Error::from_source)?;

        let der_signature = seq
            .to_der()
            .context("unable to encode DER sequence")
            .map_err(signature::Error::from_source)?;

        default_p384_verify(self.certificate_der.clone(), msg.to_vec(), der_signature)
            .into_result()
            .map_err(signature::Error::from_source)
    }
}
