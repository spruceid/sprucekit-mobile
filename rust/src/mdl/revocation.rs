use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime},
};

use async_trait::async_trait;
use isomdl::definitions::x509::revocation::{CrlError, RevocationFetcher};
use x509_cert::{crl::CertificateList, der::Decode};

use crate::http_client::HttpClient;

const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
/// How long an expired CRL is kept when a refetch fails.
const MAX_STALE_AGE: Duration = Duration::from_secs(3600);

struct Cached {
    crl: CertificateList,
    fetched_at: Instant,
}

static CACHE: LazyLock<Mutex<HashMap<String, Cached>>> = LazyLock::new(Default::default);

pub(crate) struct CrlFetcher {
    pub(crate) timeout: Duration,
}

impl Default for CrlFetcher {
    fn default() -> Self {
        Self {
            timeout: FETCH_TIMEOUT,
        }
    }
}

impl CrlFetcher {
    async fn fetch(&self, url: &str) -> Result<CertificateList, CrlError> {
        let fetch_error = |source: Box<dyn std::error::Error + Send + Sync>| CrlError::Fetch {
            url: url.to_string(),
            source,
        };
        let response = tokio::time::timeout(self.timeout, HttpClient::shared().get(url))
            .await
            .map_err(|_| fetch_error("timed out".into()))?
            .map_err(|e| fetch_error(Box::new(e)))?;
        if response.status() != http::StatusCode::OK {
            return Err(fetch_error(
                format!("HTTP status {}", response.status()).into(),
            ));
        }
        CertificateList::from_der(response.body()).map_err(CrlError::Parse)
    }

    fn cached(url: &str, allow_stale: bool) -> Option<CertificateList> {
        let cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        let entry = cache.get(url)?;
        let fresh = entry
            .crl
            .tbs_cert_list
            .next_update
            .is_some_and(|next| SystemTime::now() < next.to_system_time());
        (fresh || (allow_stale && entry.fetched_at.elapsed() < MAX_STALE_AGE))
            .then(|| entry.crl.clone())
    }
}

#[async_trait]
impl RevocationFetcher for CrlFetcher {
    async fn fetch_crl(&self, url: &str) -> Result<CertificateList, CrlError> {
        if let Some(crl) = Self::cached(url, false) {
            return Ok(crl);
        }
        match Self::fetch(&self, url).await {
            Ok(crl) => {
                CACHE.lock().unwrap_or_else(PoisonError::into_inner).insert(
                    url.to_string(),
                    Cached {
                        crl: crl.clone(),
                        fetched_at: Instant::now(),
                    },
                );
                Ok(crl)
            }
            // isomdl still rejects a CRL past `nextUpdate`, so a stale hit turns into a
            // revocation warning there instead of passing as a clean check.
            Err(e) => Self::cached(url, true).ok_or(e),
        }
    }
}

#[cfg(test)]
pub(crate) mod test_crl {
    use std::time::{Duration, SystemTime};

    use p256::ecdsa::{signature::Signer, Signature, SigningKey};
    use x509_cert::{
        crl::{CertificateList, RevokedCert, TbsCertList},
        der::{
            asn1::{ObjectIdentifier, OctetString},
            oid::AssociatedOid,
            Decode, Encode,
        },
        ext::{
            pkix::{AuthorityKeyIdentifier, CrlNumber, SubjectKeyIdentifier},
            Extension,
        },
        serial_number::SerialNumber,
        spki::{AlgorithmIdentifierOwned, SignatureBitStringEncoding},
        time::Time,
        Certificate, Version,
    };

    const ECDSA_WITH_SHA_256: ObjectIdentifier =
        ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.2");

    /// A URL path that no other test uses.
    ///
    /// The CRL cache is process-wide and keyed by URL, and wiremock reuses its mock servers (and
    /// so their ports) across tests. With a shared path, one test would be served another test's
    /// cached CRL and never reach its own mock.
    pub(crate) fn unique_path() -> String {
        format!("/{}.crl", uuid::Uuid::new_v4())
    }

    /// A DER CRL issued by `iaca`, signed by `key`, revoking `revoked`.
    /// `next_update` is relative to now; pass a negative offset for an expired CRL.
    pub(crate) fn build(
        iaca: &Certificate,
        key: &SigningKey,
        revoked: &[SerialNumber],
        next_update_in: i64,
    ) -> Vec<u8> {
        let now = SystemTime::now();
        let this_update = Time::try_from(now - Duration::from_secs(7200)).unwrap();
        let next_update = if next_update_in >= 0 {
            now + Duration::from_secs(next_update_in as u64)
        } else {
            now - Duration::from_secs(next_update_in.unsigned_abs())
        };

        let ski = iaca
            .tbs_certificate
            .extensions
            .iter()
            .flatten()
            .find(|ext| ext.extn_id == SubjectKeyIdentifier::OID)
            .expect("IACA has a subject key identifier");
        let ski = SubjectKeyIdentifier::from_der(ski.extn_value.as_bytes()).unwrap();
        let aki = AuthorityKeyIdentifier {
            key_identifier: Some(ski.0),
            ..Default::default()
        };
        let extension = |extn_id, der: Vec<u8>| Extension {
            extn_id,
            critical: false,
            extn_value: OctetString::new(der).unwrap(),
        };

        let algorithm = AlgorithmIdentifierOwned {
            oid: ECDSA_WITH_SHA_256,
            parameters: None,
        };
        let tbs = TbsCertList {
            version: Version::V2,
            signature: algorithm.clone(),
            issuer: iaca.tbs_certificate.subject.clone(),
            this_update,
            next_update: Some(Time::try_from(next_update).unwrap()),
            // The profile forbids an empty list: absent when nothing is revoked.
            revoked_certificates: (!revoked.is_empty()).then(|| {
                revoked
                    .iter()
                    .map(|serial| RevokedCert {
                        serial_number: serial.clone(),
                        revocation_date: this_update,
                        crl_entry_extensions: None,
                    })
                    .collect()
            }),
            crl_extensions: Some(vec![
                extension(AuthorityKeyIdentifier::OID, aki.to_der().unwrap()),
                extension(CrlNumber::OID, 1u64.to_der().unwrap()),
            ]),
        };

        let signature: Signature = key.sign(&tbs.to_der().unwrap());
        CertificateList {
            tbs_cert_list: tbs,
            signature_algorithm: algorithm,
            signature: signature.to_der().to_bitstring().unwrap(),
        }
        .to_der()
        .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };

    use super::{test_crl, *};

    fn iaca() -> (x509_cert::Certificate, p256::ecdsa::SigningKey) {
        crate::mdl::util::test_iaca().expect("bundled test IACA loads")
    }

    async fn serve(
        server: &MockServer,
        crl_path: &str,
        response: ResponseTemplate,
        expected_requests: u64,
    ) {
        Mock::given(method("GET"))
            .and(path(crl_path))
            .respond_with(response)
            .expect(expected_requests)
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn a_fresh_crl_is_fetched_once_and_then_served_from_the_cache() {
        let (iaca, key) = iaca();
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        let crl = test_crl::build(&iaca, &key, &[], 3600);
        // `expect(1)` fails the test when the server is dropped if a second request arrived.
        serve(
            &server,
            &crl_path,
            ResponseTemplate::new(200).set_body_bytes(crl),
            1,
        )
        .await;
        let url = format!("{}{crl_path}", server.uri());

        let fetcher = CrlFetcher::default();
        fetcher.fetch_crl(&url).await.expect("first fetch succeeds");
        fetcher
            .fetch_crl(&url)
            .await
            .expect("second fetch is a cache hit");
    }

    #[tokio::test]
    async fn an_expired_crl_is_fetched_again() {
        let (iaca, key) = iaca();
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        let crl = test_crl::build(&iaca, &key, &[], -60);
        serve(
            &server,
            &crl_path,
            ResponseTemplate::new(200).set_body_bytes(crl),
            2,
        )
        .await;
        let url = format!("{}{crl_path}", server.uri());

        let fetcher = CrlFetcher::default();
        fetcher.fetch_crl(&url).await.unwrap();
        fetcher.fetch_crl(&url).await.unwrap();
    }

    #[tokio::test]
    async fn a_server_error_is_a_fetch_error_naming_the_url() {
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        serve(&server, &crl_path, ResponseTemplate::new(500), 1).await;
        let url = format!("{}{crl_path}", server.uri());

        let error = CrlFetcher::default().fetch_crl(&url).await.unwrap_err();
        assert!(matches!(error, CrlError::Fetch { url: failed, .. } if failed == url));
    }

    #[tokio::test]
    async fn a_body_that_is_not_a_crl_is_a_parse_error() {
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        serve(
            &server,
            &crl_path,
            ResponseTemplate::new(200).set_body_string("<html>"),
            1,
        )
        .await;
        let url = format!("{}{crl_path}", server.uri());

        let error = CrlFetcher::default().fetch_crl(&url).await.unwrap_err();
        assert!(matches!(error, CrlError::Parse(_)));
    }

    #[tokio::test]
    async fn a_slow_server_times_out() {
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        let slow = ResponseTemplate::new(200).set_delay(Duration::from_secs(2));
        serve(&server, &crl_path, slow, 1).await;
        let url = format!("{}{crl_path}", server.uri());

        let fetcher = CrlFetcher {
            timeout: Duration::from_millis(100),
        };
        let error = fetcher.fetch_crl(&url).await.unwrap_err();
        assert!(error.to_string().contains("timed out"));
    }
}
