use std::sync::Arc;

use oid4vci::{client::Oid4vciClient as _, oauth2::ClientId, CredentialOffer, StandardProfile};

use crate::oid4vci::Oid4vciHttpClient;

use super::{
    AsyncHttpClient, CredentialOrConfigurationId, CredentialResponse, Oid4vciError, Proofs,
};

#[cfg(test)]
mod auth_code_tests;
mod offer;
mod state;
mod token;

pub use offer::*;
pub use state::*;
pub use token::*;

/// OID4VCI v1 client.
///
/// This is the preferred API for new OID4VCI integrations. The compatibility
/// facade exists only for legacy issuer support and may be removed in a future
/// release.
#[derive(uniffi::Object)]
pub struct Oid4vciClient {
    inner: FlowClient,
    /// Credential issuer identifiers whose authorization response may come
    /// without `iss`.
    missing_iss_allowed: Vec<String>,
}

/// The oid4vci-rs client of one issuance flow. oid4vci-rs keeps a clone of it
/// in the flow's states, so `require_iss` holds from the offer to the callback.
#[derive(Clone)]
pub(crate) struct FlowClient {
    client_id: ClientId,
    require_iss: bool,
}

impl oid4vci::client::Oid4vciClient for FlowClient {
    type Profile = StandardProfile;

    fn client_id(&self) -> &ClientId {
        &self.client_id
    }

    fn require_authorization_response_iss(&self) -> bool {
        self.require_iss
    }
}

#[uniffi::export]
impl Oid4vciClient {
    /// Client that requires `iss` (RFC 9207) in every authorization response.
    #[uniffi::constructor]
    pub fn new(client_id: String) -> Self {
        Self::new_allowing_missing_iss(client_id, Vec::new())
    }

    /// Client that accepts an authorization response without `iss` (RFC 9207)
    /// from the listed credential issuers. Every other issuer is handled as
    /// with [`Oid4vciClient::new`].
    ///
    /// `credential_issuers` are credential issuer identifiers, compared as
    /// exact strings with [`ResolvedCredentialOffer::credential_issuer`].
    ///
    /// List an issuer only when you trust it and know that its authorization
    /// server does not send `iss`. For that issuer, the SDK can no longer
    /// confirm from the response which authorization server issued the code,
    /// and relies on the issuer's metadata instead. These checks still apply:
    ///
    /// - `state` must match, and an `iss` that is present must name the
    ///   authorization server;
    /// - `iss` stays required when the authorization server metadata sets
    ///   `authorization_response_iss_parameter_supported`;
    /// - otherwise, the authorization server's endpoints must be on the origin
    ///   of its `issuer`, or `accept_offer` fails.
    #[uniffi::constructor]
    pub fn new_allowing_missing_iss(client_id: String, credential_issuers: Vec<String>) -> Self {
        Self {
            inner: FlowClient {
                client_id: ClientId::new(client_id),
                require_iss: true,
            },
            missing_iss_allowed: credential_issuers,
        }
    }

    /// Process the given credential offer.
    pub async fn resolve_offer_url(
        &self,
        http_client: Arc<dyn AsyncHttpClient>,
        credential_offer_url: &str,
    ) -> Result<ResolvedCredentialOffer, Oid4vciError> {
        let credential_offer: CredentialOffer = credential_offer_url.parse()?;

        self.inner
            .resolve_offer_async(&Oid4vciHttpClient(http_client), credential_offer)
            .await
            .map(Into::into)
            .map_err(Into::into)
    }

    /// Process the given credential offer.
    pub async fn accept_offer(
        &self,
        http_client: Arc<dyn AsyncHttpClient>,
        credential_offer: Arc<ResolvedCredentialOffer>,
    ) -> Result<CredentialTokenState, Oid4vciError> {
        let client = FlowClient {
            require_iss: !self
                .missing_iss_allowed
                .contains(&credential_offer.credential_issuer()),
            ..self.inner.clone()
        };

        client
            .accept_offer_async(&Oid4vciHttpClient(http_client), credential_offer.0.clone())
            .await
            .map(Into::into)
            .map_err(Into::into)
    }

    /// Exchange a Credential Token against one or more Credentials.
    pub async fn exchange_credential(
        &self,
        http_client: Arc<dyn AsyncHttpClient>,
        token: &CredentialToken,
        credential: CredentialOrConfigurationId,
        proofs: Option<Proofs>,
    ) -> Result<CredentialResponse, Oid4vciError> {
        let credential = credential.into();
        let format = token
            .0
            .credential_format(&credential)
            .ok_or(Oid4vciError::UndefinedCredential)?;

        CredentialResponse::new(
            &format,
            self.inner
                .exchange_credential_async(
                    &Oid4vciHttpClient(http_client),
                    &token.0,
                    credential,
                    proofs.map(Into::into),
                )
                .await?,
        )
    }
}
