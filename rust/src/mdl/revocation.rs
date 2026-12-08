use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::{Duration, Instant, SystemTime},
};

use async_trait::async_trait;
use isomdl::definitions::x509::{
    revocation::{validate_crl, CrlError, RevocationFetcher},
    validation::ValidationOptions,
};
use x509_cert::{crl::CertificateList, der::Decode, Certificate};

use crate::http_client::HttpClient;

const FETCH_TIMEOUT: Duration = Duration::from_secs(5);
/// How long after it was fetched an expired CRL may still be returned when a refetch fails.
const MAX_STALE_AGE: Duration = Duration::from_secs(3600);

/// The most CRLs the cache holds. A reader normally sees a handful of issuers, each with one
/// CRL; the bound is for a long-running reader that meets many distinct or rotating
/// distribution-point URLs, which would otherwise keep every CRL for the life of the process.
const MAX_CACHED_CRLS: usize = 64;

struct Cached {
    crl: CertificateList,
    fetched_at: Instant,
    last_used: Instant,
}

impl Cached {
    /// Before `nextUpdate`: served without a fetch.
    fn is_fresh(&self) -> bool {
        self.crl
            .tbs_cert_list
            .next_update
            .is_some_and(|next| SystemTime::now() < next.to_system_time())
    }

    /// Fresh, or recent enough to stand in when a refetch fails. An entry that is neither will
    /// never be returned again.
    fn is_usable(&self) -> bool {
        self.is_fresh() || self.fetched_at.elapsed() < MAX_STALE_AGE
    }
}

/// CRLs by distribution-point URL, bounded two ways: entries that can no longer be returned are
/// dropped on every access, whichever URL the access is for, and at most [`MAX_CACHED_CRLS`]
/// entries are kept, the least recently used going first.
#[derive(Default)]
struct CrlCache {
    entries: HashMap<String, Cached>,
}

impl CrlCache {
    fn get(&mut self, url: &str, allow_stale: bool) -> Option<CertificateList> {
        self.remove_unusable();
        let entry = self.entries.get_mut(url)?;
        if !(allow_stale || entry.is_fresh()) {
            return None;
        }
        entry.last_used = Instant::now();
        Some(entry.crl.clone())
    }

    fn insert(&mut self, url: &str, crl: CertificateList) {
        self.remove_unusable();
        if !self.entries.contains_key(url) {
            while self.entries.len() >= MAX_CACHED_CRLS {
                let Some(least_recently_used) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, entry)| entry.last_used)
                    .map(|(url, _)| url.clone())
                else {
                    break;
                };
                self.entries.remove(&least_recently_used);
            }
        }
        let now = Instant::now();
        self.entries.insert(
            url.to_string(),
            Cached {
                crl,
                fetched_at: now,
                last_used: now,
            },
        );
    }

    fn remove_unusable(&mut self) {
        self.entries.retain(|_, entry| entry.is_usable());
    }
}

static CACHE: LazyLock<Mutex<CrlCache>> = LazyLock::new(Default::default);

/// Fetches CRLs for `isomdl`, with a process-wide cache keyed by URL.
///
/// `isomdl` validates a CRL only after this fetcher has returned it, so the fetcher sees every
/// CRL before anyone has checked who signed it. A cached entry is reused until its `nextUpdate`,
/// which is only worth trusting on a CRL that is authentic: an endpoint that once served a
/// parseable CRL with a bad signature and a far-future `nextUpdate` would otherwise never be
/// asked again, and every later check would be answered with the bad CRL. So a CRL is cached
/// only if it passes `isomdl`'s own [`validate_crl`] against one of `signers`. A CRL that does
/// not is still returned, so `isomdl` reports why it was rejected, but the next check fetches
/// again.
pub(crate) struct CrlFetcher {
    pub(crate) timeout: Duration,
    /// The certificates trusted to sign CRLs. In ISO/IEC 18013-5 the IACA signs the CRL for
    /// the certificates it issues, so these are the reader's IACA trust anchors.
    signers: Arc<[Certificate]>,
}

impl CrlFetcher {
    pub(crate) fn new(signers: Arc<[Certificate]>) -> Self {
        Self {
            timeout: FETCH_TIMEOUT,
            signers,
        }
    }

    /// Whether `crl` is a currently valid CRL signed by one of the trusted signers.
    fn is_authentic(&self, crl: &CertificateList) -> bool {
        let options = ValidationOptions::default();
        self.signers
            .iter()
            .any(|signer| validate_crl(crl, signer, &options).is_ok())
    }

    async fn fetch(&self, url: &str) -> Result<CertificateList, CrlError> {
        let fetch_error = |source: Box<dyn std::error::Error + Send + Sync>| CrlError::Fetch {
            url: url.to_string(),
            source,
        };
        let request = http::Request::get(url)
            .header(http::header::CACHE_CONTROL, "no-cache, no-store")
            .body(Vec::new())
            .map_err(|e| fetch_error(Box::new(e)))?;
        let response = tokio::time::timeout(self.timeout, HttpClient::shared().send(request))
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
        CACHE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(url, allow_stale)
    }
}

#[async_trait]
impl RevocationFetcher for CrlFetcher {
    async fn fetch_crl(&self, url: &str) -> Result<CertificateList, CrlError> {
        if let Some(crl) = Self::cached(url, false).filter(|crl| self.is_authentic(crl)) {
            return Ok(crl);
        }
        match Self::fetch(&self, url).await {
            Ok(crl) => {
                if self.is_authentic(&crl) {
                    CACHE
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .insert(url, crl.clone());
                }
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
    use std::{
        sync::PoisonError,
        time::{Duration, Instant, SystemTime},
    };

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

    /// Puts the DER CRL `crl` in the cache for `url`, as if it had been fetched `age` ago.
    ///
    /// With an expired CRL this is the state of a reader whose cached CRL has passed its
    /// `nextUpdate` since it was fetched. The fetcher cannot be driven there: it caches a CRL
    /// only while that CRL is valid, and a test cannot wait for one to expire.
    pub(crate) fn seed_cache(url: &str, crl: &[u8], age: Duration) {
        let crl = CertificateList::from_der(crl).expect("a DER CRL");
        let fetched_at = Instant::now()
            .checked_sub(age)
            .expect("the monotonic clock goes back far enough");
        let mut cache = super::CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        cache.insert(url, crl);
        if let Some(entry) = cache.entries.get_mut(url) {
            entry.fetched_at = fetched_at;
        }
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

    /// A fetcher whose only trusted CRL signer is the bundled test IACA.
    fn trusting_iaca() -> CrlFetcher {
        CrlFetcher::new(Arc::from([iaca().0]))
    }

    /// A CRL that names the test IACA as its issuer but is signed with some other key, and
    /// claims to be good for a year.
    fn forged_crl() -> Vec<u8> {
        let impostor = p256::ecdsa::SigningKey::random(&mut ssi::crypto::rand::thread_rng());
        test_crl::build(&iaca().0, &impostor, &[], 365 * 24 * 3600)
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

        let fetcher = trusting_iaca();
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

        let fetcher = trusting_iaca();
        fetcher.fetch_crl(&url).await.unwrap();
        fetcher.fetch_crl(&url).await.unwrap();
    }

    #[tokio::test]
    async fn a_server_error_is_a_fetch_error_naming_the_url() {
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        serve(&server, &crl_path, ResponseTemplate::new(500), 1).await;
        let url = format!("{}{crl_path}", server.uri());

        let error = trusting_iaca().fetch_crl(&url).await.unwrap_err();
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

        let error = trusting_iaca().fetch_crl(&url).await.unwrap_err();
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
            ..trusting_iaca()
        };
        let error = fetcher.fetch_crl(&url).await.unwrap_err();
        assert!(error.to_string().contains("timed out"));
    }

    /// A CRL nobody has authenticated must not be reused: its `nextUpdate` is just a claim, and
    /// trusting it would stop the fetcher from ever asking the endpoint again.
    #[tokio::test]
    async fn a_crl_with_a_bad_signature_is_fetched_again_every_time() {
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        let forged = ResponseTemplate::new(200).set_body_bytes(forged_crl());
        serve(&server, &crl_path, forged, 2).await;
        let url = format!("{}{crl_path}", server.uri());

        let fetcher = trusting_iaca();
        // Still returned, so that isomdl can report why it rejects it.
        fetcher.fetch_crl(&url).await.expect("first fetch succeeds");
        fetcher
            .fetch_crl(&url)
            .await
            .expect("second fetch succeeds");
    }

    /// Once the endpoint serves the real CRL again, the very next check gets it.
    #[tokio::test]
    async fn a_corrected_crl_replaces_a_forged_one_on_the_next_fetch() {
        let (iaca, key) = iaca();
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        let genuine = test_crl::build(&iaca, &key, &[], 3600);
        // Mocks are tried in the order they were mounted: the forged CRL answers the first
        // request only, the genuine one every request after it.
        Mock::given(method("GET"))
            .and(path(crl_path.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(forged_crl()))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        serve(
            &server,
            &crl_path,
            ResponseTemplate::new(200).set_body_bytes(genuine.clone()),
            1,
        )
        .await;
        let url = format!("{}{crl_path}", server.uri());
        let genuine = CertificateList::from_der(&genuine).unwrap();

        let fetcher = trusting_iaca();
        let first = fetcher.fetch_crl(&url).await.unwrap();
        assert_ne!(
            first, genuine,
            "the endpoint starts out serving the forgery"
        );
        let second = fetcher.fetch_crl(&url).await.unwrap();
        assert_eq!(second, genuine, "the forgery was not cached");
        // `expect(1)` on the genuine mock: this one is a cache hit.
        let third = fetcher.fetch_crl(&url).await.unwrap();
        assert_eq!(third, genuine);
    }

    /// With no trusted signer nothing can be authenticated, so nothing is cached.
    #[tokio::test]
    async fn a_fetcher_with_no_trusted_signers_caches_nothing() {
        let (iaca, key) = iaca();
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        let crl = test_crl::build(&iaca, &key, &[], 3600);
        serve(
            &server,
            &crl_path,
            ResponseTemplate::new(200).set_body_bytes(crl),
            2,
        )
        .await;
        let url = format!("{}{crl_path}", server.uri());

        let fetcher = CrlFetcher::new(Arc::from([]));
        fetcher.fetch_crl(&url).await.unwrap();
        fetcher.fetch_crl(&url).await.unwrap();
    }

    fn crl(next_update_in: i64) -> CertificateList {
        let (iaca, key) = iaca();
        CertificateList::from_der(&test_crl::build(&iaca, &key, &[], next_update_in)).unwrap()
    }

    /// Makes the entry for `url` look as if it was fetched `age` ago.
    fn backdate(cache: &mut CrlCache, url: &str, age: Duration) {
        let fetched_at = Instant::now()
            .checked_sub(age)
            .expect("the monotonic clock goes back far enough");
        cache.entries.get_mut(url).unwrap().fetched_at = fetched_at;
    }

    #[test]
    fn the_cache_holds_at_most_its_capacity_and_drops_the_least_recently_used() {
        let mut cache = CrlCache::default();
        let crl = crl(3600);
        for i in 0..MAX_CACHED_CRLS {
            cache.insert(&format!("https://issuer.example/{i}.crl"), crl.clone());
            // `Instant` is not guaranteed to advance between two calls.
            std::thread::sleep(Duration::from_millis(1));
        }
        // Using the oldest entry makes the second-oldest the one to go.
        assert!(cache.get("https://issuer.example/0.crl", false).is_some());

        cache.insert("https://issuer.example/new.crl", crl);

        assert_eq!(cache.entries.len(), MAX_CACHED_CRLS);
        assert!(cache.entries.contains_key("https://issuer.example/0.crl"));
        assert!(!cache.entries.contains_key("https://issuer.example/1.crl"));
        assert!(cache.entries.contains_key("https://issuer.example/new.crl"));
    }

    #[test]
    fn replacing_an_entry_at_capacity_evicts_nothing() {
        let mut cache = CrlCache::default();
        let crl = crl(3600);
        for i in 0..MAX_CACHED_CRLS {
            cache.insert(&format!("https://issuer.example/{i}.crl"), crl.clone());
        }

        cache.insert("https://issuer.example/0.crl", crl);

        assert_eq!(cache.entries.len(), MAX_CACHED_CRLS);
    }

    /// An entry past `nextUpdate` and past the stale window can never be returned again. It must
    /// go even if its own URL is never asked for again, so any access sweeps the whole cache.
    #[test]
    fn an_unusable_entry_is_removed_by_an_access_to_another_url() {
        let mut cache = CrlCache::default();
        cache.insert("https://issuer.example/abandoned.crl", crl(-60));
        cache.insert("https://issuer.example/expired-recently.crl", crl(-60));
        cache.insert("https://issuer.example/fresh-but-old.crl", crl(3600));
        let too_old = MAX_STALE_AGE + Duration::from_secs(1);
        backdate(&mut cache, "https://issuer.example/abandoned.crl", too_old);
        backdate(
            &mut cache,
            "https://issuer.example/fresh-but-old.crl",
            too_old,
        );

        assert!(cache
            .get("https://issuer.example/other.crl", false)
            .is_none());

        assert!(!cache
            .entries
            .contains_key("https://issuer.example/abandoned.crl"));
        // Still within the stale window: kept for when a refetch fails.
        assert!(cache
            .entries
            .contains_key("https://issuer.example/expired-recently.crl"));
        // Before `nextUpdate`, however long ago it was fetched: still served.
        assert!(cache
            .entries
            .contains_key("https://issuer.example/fresh-but-old.crl"));
    }

    #[test]
    fn an_expired_entry_is_returned_only_when_stale_is_allowed() {
        let mut cache = CrlCache::default();
        cache.insert("https://issuer.example/expired.crl", crl(-60));

        assert!(cache
            .get("https://issuer.example/expired.crl", false)
            .is_none());
        assert!(cache
            .get("https://issuer.example/expired.crl", true)
            .is_some());
    }

    /// The stale-on-error policy, first half: when the refresh of an expired CRL fails, the
    /// expired CRL is handed to isomdl in place of the fetch error, for up to an hour after it
    /// was fetched.
    #[tokio::test]
    async fn a_failed_refresh_within_the_stale_window_returns_the_expired_crl() {
        let (iaca, key) = iaca();
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        // One request: the expired entry is not served without trying to refresh it first.
        serve(&server, &crl_path, ResponseTemplate::new(500), 1).await;
        let url = format!("{}{crl_path}", server.uri());
        let expired = test_crl::build(&iaca, &key, &[], -60);
        test_crl::seed_cache(&url, &expired, MAX_STALE_AGE / 2);

        let crl = trusting_iaca()
            .fetch_crl(&url)
            .await
            .expect("the stale CRL stands in for the failed fetch");

        assert_eq!(crl, CertificateList::from_der(&expired).unwrap());
    }

    /// Second half: past the window the expired CRL is gone and the fetch error is reported.
    #[tokio::test]
    async fn a_failed_refresh_past_the_stale_window_is_a_fetch_error() {
        let (iaca, key) = iaca();
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        serve(&server, &crl_path, ResponseTemplate::new(500), 1).await;
        let url = format!("{}{crl_path}", server.uri());
        let expired = test_crl::build(&iaca, &key, &[], -60);
        test_crl::seed_cache(&url, &expired, MAX_STALE_AGE + Duration::from_secs(1));

        let error = trusting_iaca().fetch_crl(&url).await.unwrap_err();

        assert!(matches!(error, CrlError::Fetch { url: failed, .. } if failed == url));
    }

    /// A timeout is a failed refresh like any other.
    #[tokio::test]
    async fn a_refresh_that_times_out_within_the_stale_window_returns_the_expired_crl() {
        let (iaca, key) = iaca();
        let server = MockServer::start().await;
        let crl_path = test_crl::unique_path();
        let slow = ResponseTemplate::new(200).set_delay(Duration::from_secs(2));
        serve(&server, &crl_path, slow, 1).await;
        let url = format!("{}{crl_path}", server.uri());
        let expired = test_crl::build(&iaca, &key, &[], -60);
        test_crl::seed_cache(&url, &expired, MAX_STALE_AGE / 2);

        let fetcher = CrlFetcher {
            timeout: Duration::from_millis(100),
            ..trusting_iaca()
        };
        let crl = fetcher.fetch_crl(&url).await.unwrap();

        assert_eq!(crl, CertificateList::from_der(&expired).unwrap());
    }
}
