use cose_rs::algorithm::{Algorithm, SignatureAlgorithm};
use p256::{
    elliptic_curve::{pkcs8::AssociatedOid, ALGORITHM_OID},
    NistP256,
};
use p384::NistP384;
use signature::Verifier;
use x509_cert::{
    der::{referenced::OwnedToRef, Decode},
    Certificate,
};

#[uniffi::export(with_foreign)]
pub trait Crypto: Send + Sync {
    fn p256_verify(
        &self,
        certificate_der: Vec<u8>,
        payload: Vec<u8>,
        signature: Vec<u8>,
    ) -> VerificationResult;

    fn p384_verify(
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

    fn p384_verify(
        &self,
        certificate_der: Vec<u8>,
        payload: Vec<u8>,
        signature: Vec<u8>,
    ) -> VerificationResult {
        Crypto::p384_verify(self.as_ref(), certificate_der, payload, signature)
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
        verify_p256(&certificate_der, &payload, &signature).into()
    }

    fn p384_verify(
        &self,
        certificate_der: Vec<u8>,
        payload: Vec<u8>,
        signature: Vec<u8>,
    ) -> VerificationResult {
        verify_p384(&certificate_der, &payload, &signature).into()
    }
}

fn verify_p256(certificate_der: &[u8], payload: &[u8], signature: &[u8]) -> Result<(), String> {
    let certificate = Certificate::from_der(certificate_der).map_err(|e| e.to_string())?;
    let spki = certificate
        .tbs_certificate
        .subject_public_key_info
        .owned_to_ref();
    let key = p256::ecdsa::VerifyingKey::try_from(spki).map_err(|e| e.to_string())?;
    let signature = p256::ecdsa::DerSignature::from_bytes(signature).map_err(|e| e.to_string())?;
    key.verify(payload, &signature).map_err(|e| e.to_string())
}

fn verify_p384(certificate_der: &[u8], payload: &[u8], signature: &[u8]) -> Result<(), String> {
    let certificate = Certificate::from_der(certificate_der).map_err(|e| e.to_string())?;
    let spki = certificate
        .tbs_certificate
        .subject_public_key_info
        .owned_to_ref();
    let key = p384::ecdsa::VerifyingKey::try_from(spki).map_err(|e| e.to_string())?;
    let signature = p384::ecdsa::DerSignature::from_bytes(signature).map_err(|e| e.to_string())?;
    key.verify(payload, &signature).map_err(|e| e.to_string())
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

impl From<Result<(), String>> for VerificationResult {
    fn from(result: Result<(), String>) -> Self {
        match result {
            Ok(()) => VerificationResult::Success,
            Err(cause) => VerificationResult::Failure { cause },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EcCurve {
    P256,
    P384,
}

impl EcCurve {
    pub fn of(certificate: &Certificate) -> Result<Self, String> {
        let spki = certificate
            .tbs_certificate
            .subject_public_key_info
            .owned_to_ref();

        match spki.algorithm.oid {
            ALGORITHM_OID => match spki.algorithm.parameters_oid() {
                Ok(NistP256::OID) => Ok(EcCurve::P256),
                Ok(NistP384::OID) => Ok(EcCurve::P384),
                Ok(curve) => Err(format!("unsupported EC curve: {curve}")),
                Err(e) => Err(format!("EC key has no named curve: {e}")),
            },
            other => Err(format!("unsupported public key algorithm: {other}")),
        }
    }

    pub fn verify(
        self,
        crypto: &dyn Crypto,
        certificate_der: Vec<u8>,
        payload: Vec<u8>,
        signature_der: Vec<u8>,
    ) -> VerificationResult {
        match self {
            EcCurve::P256 => crypto.p256_verify(certificate_der, payload, signature_der),
            EcCurve::P384 => crypto.p384_verify(certificate_der, payload, signature_der),
        }
    }
}

pub struct CoseEcdsaVerifier<'a> {
    pub crypto: &'a dyn Crypto,
    pub curve: EcCurve,
    pub certificate_der: Vec<u8>,
}

pub struct CoseEcdsaSignature(Vec<u8>);

impl TryFrom<&[u8]> for CoseEcdsaSignature {
    type Error = signature::Error;

    fn try_from(value: &[u8]) -> Result<Self, Self::Error> {
        Ok(Self(value.to_vec()))
    }
}

impl SignatureAlgorithm for CoseEcdsaVerifier<'_> {
    fn algorithm(&self) -> Algorithm {
        match self.curve {
            EcCurve::P256 => Algorithm::ES256,
            EcCurve::P384 => Algorithm::ES384,
        }
    }
}

impl Verifier<CoseEcdsaSignature> for CoseEcdsaVerifier<'_> {
    fn verify(&self, msg: &[u8], signature: &CoseEcdsaSignature) -> Result<(), signature::Error> {
        let signature_der = match self.curve {
            EcCurve::P256 => p256::ecdsa::Signature::from_slice(&signature.0)?
                .to_der()
                .as_bytes()
                .to_vec(),
            EcCurve::P384 => p384::ecdsa::Signature::from_slice(&signature.0)?
                .to_der()
                .as_bytes()
                .to_vec(),
        };
        self.curve
            .verify(
                self.crypto,
                self.certificate_der.clone(),
                msg.to_vec(),
                signature_der,
            )
            .into_result()
            .map_err(signature::Error::from_source)
    }
}
