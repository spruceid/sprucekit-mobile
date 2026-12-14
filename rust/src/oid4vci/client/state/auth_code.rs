use std::sync::Arc;

use oid4vci::oauth2::{url::Url, RedirectUrl};
use tokio::sync::RwLock;

use crate::oid4vci::{
    client::FlowClient, AsyncHttpClient, CredentialToken, Oid4vciError, Oid4vciHttpClient,
};

#[derive(uniffi::Object)]
pub struct AuthorizationCodeRequired {
    inner: RwLock<Option<oid4vci::client::AuthorizationCodeRequired<FlowClient>>>,
}

#[uniffi::export]
impl AuthorizationCodeRequired {
    pub async fn proceed(
        &self,
        http_client: Arc<dyn AsyncHttpClient>,
        redirect_url: String,
    ) -> Result<WaitingForAuthorizationCode, Oid4vciError> {
        let state = self
            .inner
            .write()
            .await
            .take()
            .ok_or(Oid4vciError::AlreadyProceeded)?;

        state
            .proceed_async(
                &Oid4vciHttpClient(http_client),
                RedirectUrl::new(redirect_url)?,
            )
            .await
            .map(Into::into)
            .map_err(Into::into)
    }
}

impl From<oid4vci::client::AuthorizationCodeRequired<FlowClient>> for AuthorizationCodeRequired {
    fn from(value: oid4vci::client::AuthorizationCodeRequired<FlowClient>) -> Self {
        Self {
            inner: RwLock::new(Some(value)),
        }
    }
}

#[derive(uniffi::Object)]
pub struct WaitingForAuthorizationCode {
    redirect_url: String,
    inner: RwLock<Option<oid4vci::client::WaitingForAuthorizationCode<FlowClient>>>,
}

#[uniffi::export]
impl WaitingForAuthorizationCode {
    /// URL where the user agent needs to be redirected.
    pub fn redirect_url(&self) -> String {
        self.redirect_url.clone()
    }

    /// Proceed with the credential issuance from the authorization response.
    ///
    /// `callback_url` is the full URL the authorization server redirected the
    /// user agent to, query included: pass it unchanged, not just its `code`.
    /// Before the token request, the response is refused when its `state` is
    /// missing or does not match this flow's, when its `iss` (RFC 9207) is
    /// missing or does not name the authorization server, or when it is an
    /// error response. A missing `iss` fails with
    /// `Oid4vciError::MissingIssuer`, and is accepted only for the issuers
    /// given to `Oid4vciClient::new_allowing_missing_iss`.
    ///
    /// This state is consumed by the call, whatever the outcome.
    pub async fn proceed_with_callback_url(
        &self,
        http_client: Arc<dyn AsyncHttpClient>,
        callback_url: String,
    ) -> Result<CredentialToken, Oid4vciError> {
        let state = self
            .inner
            .write()
            .await
            .take()
            .ok_or(Oid4vciError::AlreadyProceeded)?;
        let callback_url = Url::parse(&callback_url).map_err(|_| Oid4vciError::InvalidUri)?;

        state
            .proceed_async(&Oid4vciHttpClient(http_client), &callback_url)
            .await
            .map(Into::into)
            .map_err(Into::into)
    }
}

impl From<oid4vci::client::WaitingForAuthorizationCode<FlowClient>>
    for WaitingForAuthorizationCode
{
    fn from(value: oid4vci::client::WaitingForAuthorizationCode<FlowClient>) -> Self {
        Self {
            redirect_url: value.redirect_url().as_str().to_owned(),
            inner: RwLock::new(Some(value)),
        }
    }
}
