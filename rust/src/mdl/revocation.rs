//! CRL fetching for mdoc revocation checks.
//!
//! The caching, expiry and stale-on-error logic is `isomdl`'s [`CachingRevocationFetcher`]. This
//! module only supplies the transport: [`NativeHttp`] sends `isomdl`'s CRL requests through the
//! SDK's shared [`HttpClient`], so they obey the app's proxy settings and trust store.

use std::{sync::LazyLock, time::Duration};

use async_trait::async_trait;
use isomdl::definitions::x509::revocation::{
    CachingRevocationFetcher, HttpClient as CrlHttpClient, HttpMethod, HttpRequest, HttpResponse,
};

use crate::http_client::{HttpClient, HttpClientError};

const FETCH_TIMEOUT: Duration = Duration::from_secs(5);

/// The process-wide CRL fetcher. One instance, so every reader session shares the cache.
///
/// Note that `isomdl` caches any CRL that parses, before its signature is checked. A CRL that
/// fails validation is still rejected for every check that uses it (and reported as a revocation
/// warning), but it is not refetched until its `nextUpdate`, for at most 24 hours.
pub(crate) static CRL_FETCHER: LazyLock<CachingRevocationFetcher<NativeHttp>> =
    LazyLock::new(|| CachingRevocationFetcher::new(NativeHttp::default()));

/// `isomdl`'s CRL transport, over the SDK's shared HTTP client, with a timeout.
///
/// The timeout matters because `handle_response` blocks its caller on the fetch.
#[derive(Clone)]
pub(crate) struct NativeHttp {
    timeout: Duration,
}

impl Default for NativeHttp {
    fn default() -> Self {
        Self {
            timeout: FETCH_TIMEOUT,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum CrlHttpError {
    #[error("timed out after {0:?}")]
    Timeout(Duration),
    #[error("unable to build the request: {0}")]
    Request(#[from] http::Error),
    #[error(transparent)]
    Http(#[from] HttpClientError),
}

#[async_trait]
impl CrlHttpClient for NativeHttp {
    type Error = CrlHttpError;

    async fn request(&self, request: HttpRequest) -> Result<HttpResponse, Self::Error> {
        let builder = http::Request::builder().uri(&request.url);
        let request = match request.method {
            // `isomdl` does the caching; a cached copy from an intermediary could be one
            // `isomdl` has already decided to refresh.
            HttpMethod::Get => builder
                .method(http::Method::GET)
                .header(http::header::CACHE_CONTROL, "no-cache, no-store")
                .body(Vec::new())?,
            HttpMethod::Post { body, content_type } => builder
                .method(http::Method::POST)
                .header(http::header::CONTENT_TYPE, content_type)
                .body(body)?,
        };
        let response = tokio::time::timeout(self.timeout, HttpClient::shared().send(request))
            .await
            .map_err(|_| CrlHttpError::Timeout(self.timeout))??;
        Ok(HttpResponse {
            status: response.status().as_u16(),
            body: response.into_body(),
        })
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
    /// [`CRL_FETCHER`](super::CRL_FETCHER) is process-wide and caches by URL, and wiremock reuses
    /// its mock servers (and so their ports) across tests. With a shared path, one test would be
    /// served another test's cached CRL and never reach its own mock.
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
    use isomdl::definitions::x509::revocation::{CrlError, RevocationFetcher};
    use wiremock::{
        matchers::{method, path},
        Mock, MockServer, ResponseTemplate,
    };
    use x509_cert::{crl::CertificateList, der::Decode};

    use super::{test_crl, *};
    use crate::https::test_support::DevHttp;

    fn iaca() -> (x509_cert::Certificate, p256::ecdsa::SigningKey) {
        crate::mdl::util::test_iaca().expect("bundled test IACA loads")
    }

    /// A fetcher with its own cache, so tests do not share one.
    fn fetcher() -> CachingRevocationFetcher<NativeHttp> {
        CachingRevocationFetcher::new(NativeHttp::default())
    }

    fn with_timeout(timeout: Duration) -> CachingRevocationFetcher<NativeHttp> {
        CachingRevocationFetcher::new(NativeHttp { timeout })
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

    /// Serves `first` for the first request only, and `then` for every request after it.
    async fn serve_then(
        server: &MockServer,
        crl_path: &str,
        first: ResponseTemplate,
        then: ResponseTemplate,
    ) {
        // Mocks are tried in the order they were mounted.
        Mock::given(method("GET"))
            .and(path(crl_path))
            .respond_with(first)
            .up_to_n_times(1)
            .expect(1)
            .mount(server)
            .await;
        serve(server, crl_path, then, 1).await;
    }

    #[tokio::test]
    async fn a_fresh_crl_is_fetched_once_and_then_served_from_the_cache() {
        let (iaca, key) = iaca();
        // wiremock serves plain http, which the SDK refuses unless dev http is on.
        let _dev_http = DevHttp::set(true).await;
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

        let fetcher = fetcher();
        fetcher.fetch_crl(&url).await.expect("first fetch succeeds");
        fetcher
            .fetch_crl(&url)
            .await
            .expect("second fetch is a cache hit");
    }

    #[tokio::test]
    async fn an_expired_crl_is_fetched_again() {
        let (iaca, key) = iaca();
        // wiremock serves plain http, which the SDK refuses unless dev http is on.
        let _dev_http = DevHttp::set(true).await;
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

        let fetcher = fetcher();
        fetcher.fetch_crl(&url).await.unwrap();
        fetcher.fetch_crl(&url).await.unwrap();
    }

    #[tokio::test]
    async fn the_request_goes_out_with_no_cache() {
        let (iaca, key) = iaca();
        // wiremock serves plain http, which the SDK refuses unless dev http is on.
        let _dev_http = DevHttp::set(true).await;
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        Mock::given(method("GET"))
            .and(path(crl_path.as_str()))
            .and(wiremock::matchers::headers(
                "cache-control",
                vec!["no-cache", "no-store"],
            ))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(test_crl::build(
                &iaca,
                &key,
                &[],
                3600,
            )))
            .expect(1)
            .mount(&server)
            .await;
        let url = format!("{}{crl_path}", server.uri());

        fetcher().fetch_crl(&url).await.unwrap();
    }

    #[tokio::test]
    async fn a_server_error_is_a_fetch_error_naming_the_url() {
        // wiremock serves plain http, which the SDK refuses unless dev http is on.
        let _dev_http = DevHttp::set(true).await;
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        serve(&server, &crl_path, ResponseTemplate::new(500), 1).await;
        let url = format!("{}{crl_path}", server.uri());

        let error = fetcher().fetch_crl(&url).await.unwrap_err();
        assert!(matches!(error, CrlError::Fetch { url: failed, .. } if failed == url));
    }

    #[tokio::test]
    async fn a_body_that_is_not_a_crl_is_a_parse_error() {
        // wiremock serves plain http, which the SDK refuses unless dev http is on.
        let _dev_http = DevHttp::set(true).await;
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

        let error = fetcher().fetch_crl(&url).await.unwrap_err();
        assert!(matches!(error, CrlError::Parse(_)));
    }

    #[tokio::test]
    async fn a_slow_server_times_out() {
        // wiremock serves plain http, which the SDK refuses unless dev http is on.
        let _dev_http = DevHttp::set(true).await;
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        let slow = ResponseTemplate::new(200).set_delay(Duration::from_secs(2));
        serve(&server, &crl_path, slow, 1).await;
        let url = format!("{}{crl_path}", server.uri());

        let error = with_timeout(Duration::from_millis(100))
            .fetch_crl(&url)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error}");
    }

    /// `isomdl`'s stale-on-error policy, first half: when the refresh of an expired CRL fails,
    /// the expired CRL is returned in place of the fetch error, for up to an hour after it was
    /// fetched. `isomdl` then refuses to rely on it, which `mdl::holder` tests end to end.
    #[tokio::test]
    async fn a_failed_refresh_within_the_stale_window_returns_the_expired_crl() {
        let (iaca, key) = iaca();
        // wiremock serves plain http, which the SDK refuses unless dev http is on.
        let _dev_http = DevHttp::set(true).await;
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        let expired = test_crl::build(&iaca, &key, &[], -60);
        serve_then(
            &server,
            &crl_path,
            ResponseTemplate::new(200).set_body_bytes(expired.clone()),
            ResponseTemplate::new(500),
        )
        .await;
        let url = format!("{}{crl_path}", server.uri());

        let fetcher = fetcher();
        fetcher.fetch_crl(&url).await.unwrap();
        let crl = fetcher
            .fetch_crl(&url)
            .await
            .expect("the stale CRL stands in for the failed fetch");

        assert_eq!(crl, CertificateList::from_der(&expired).unwrap());
    }

    /// Second half: past the window, the fetch error is reported.
    #[tokio::test]
    async fn a_failed_refresh_past_the_stale_window_is_a_fetch_error() {
        let (iaca, key) = iaca();
        // wiremock serves plain http, which the SDK refuses unless dev http is on.
        let _dev_http = DevHttp::set(true).await;
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        serve_then(
            &server,
            &crl_path,
            ResponseTemplate::new(200).set_body_bytes(test_crl::build(&iaca, &key, &[], -60)),
            ResponseTemplate::new(500),
        )
        .await;
        let url = format!("{}{crl_path}", server.uri());

        // A zero stale window: every cached CRL is already past it.
        let fetcher =
            CachingRevocationFetcher::with_config(NativeHttp::default(), 100, Duration::ZERO);
        fetcher.fetch_crl(&url).await.unwrap();
        let error = fetcher.fetch_crl(&url).await.unwrap_err();

        assert!(matches!(error, CrlError::Fetch { url: failed, .. } if failed == url));
    }

    /// A timeout is a failed refresh like any other.
    #[tokio::test]
    async fn a_refresh_that_times_out_within_the_stale_window_returns_the_expired_crl() {
        let (iaca, key) = iaca();
        // wiremock serves plain http, which the SDK refuses unless dev http is on.
        let _dev_http = DevHttp::set(true).await;
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        let expired = test_crl::build(&iaca, &key, &[], -60);
        serve_then(
            &server,
            &crl_path,
            ResponseTemplate::new(200).set_body_bytes(expired.clone()),
            ResponseTemplate::new(200).set_delay(Duration::from_secs(2)),
        )
        .await;
        let url = format!("{}{crl_path}", server.uri());

        let fetcher = with_timeout(Duration::from_millis(100));
        fetcher.fetch_crl(&url).await.unwrap();
        let crl = fetcher.fetch_crl(&url).await.unwrap();

        assert_eq!(crl, CertificateList::from_der(&expired).unwrap());
    }
}
