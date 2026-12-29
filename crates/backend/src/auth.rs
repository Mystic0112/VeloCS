mod callback;
#[cfg(windows)]
mod dpapi;
mod provider;
#[cfg(test)]
mod tests;

use std::{
    io,
    net::Ipv4Addr,
    path::PathBuf,
    time::{Duration, SystemTime},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use csclient_store::{Store, StoreError};
use rand::{TryRng, rngs::SysRng};
use reqwest::{Client, Response, Url, redirect::Policy};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{net::TcpListener, sync::oneshot, time::Instant};
use zeroize::Zeroizing;

#[cfg(windows)]
pub use dpapi::Dpapi;
pub use provider::Provider;

pub const LOGIN_TIMEOUT: Duration = Duration::from_secs(5 * 60);
pub use csclient_store::STORE_FILE;

const HTTP_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_OAUTH_BODY: usize = 64 * 1024;
const NAMESPACE: &str = "velocs-auth";
const KEY: &str = "csclient";
const SCHEME: &str = "dpapi";

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("Invalid OAuth provider configuration")]
    Provider,
    #[error("Could not generate login credentials")]
    Random,
    #[error("Could not listen for the browser callback")]
    Loopback(#[source] io::Error),
    #[error("OAuth state did not match")]
    StateMismatch,
    #[error("Sign-in was denied")]
    Denied,
    #[error("Sign-in was cancelled")]
    Cancelled,
    #[error("Sign-in timed out")]
    TimedOut,
    #[error("Could not reach the account service")]
    Offline,
    #[error("The account service returned an invalid response")]
    Response,
    #[error("The authorization code was rejected")]
    CodeRejected,
    #[error("The session has expired")]
    Expired,
    #[error("Could not protect or read the saved session")]
    Cipher(#[from] CipherError),
    #[error("Could not access the local session store")]
    Store(#[from] StoreError),
    #[error("Could not create the local session directory")]
    Directory(#[source] io::Error),
}

#[derive(Debug, thiserror::Error)]
#[error("Token protection failed")]
pub struct CipherError;

pub trait TokenCipher: Send + Sync {
    fn protect(&self, bytes: &[u8]) -> Result<Vec<u8>, CipherError>;
    fn unprotect(&self, bytes: &[u8]) -> Result<Vec<u8>, CipherError>;
}

pub struct LoginAttempt {
    listener: TcpListener,
    redirect: Url,
    authorize: Zeroizing<String>,
    verifier: Zeroizing<String>,
    state: Zeroizing<String>,
    deadline: Instant,
}

impl LoginAttempt {
    pub fn authorize_url(&self) -> &str {
        self.authorize.as_str()
    }
}

pub struct Account {
    pub name: String,
    pub expires_at: SystemTime,
}

struct Secret(Zeroizing<String>);

impl Secret {
    fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl Serialize for Secret {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(|value| Self(Zeroizing::new(value)))
    }
}

#[derive(Serialize, Deserialize)]
struct Session {
    access_token: Secret,
    refresh_token: Secret,
    expires_at: SystemTime,
    account_name: String,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Secret,
    refresh_token: Option<Secret>,
    expires_in: u64,
    account_name: Option<String>,
}

impl TokenResponse {
    fn into_session(self, previous: Option<Session>) -> Result<Session, AuthError> {
        let (old_refresh, old_name) = previous.map_or_else(
            || (None, "Conta VeloCS".into()),
            |session| (Some(session.refresh_token), session.account_name),
        );
        let refresh_token = self
            .refresh_token
            .or(old_refresh)
            .ok_or(AuthError::Response)?;
        if self.access_token.as_str().is_empty() || refresh_token.as_str().is_empty() {
            return Err(AuthError::Response);
        }
        Ok(Session {
            access_token: self.access_token,
            refresh_token,
            expires_at: SystemTime::now()
                .checked_add(Duration::from_secs(self.expires_in))
                .ok_or(AuthError::Response)?,
            account_name: self
                .account_name
                .filter(|name| !name.trim().is_empty())
                .unwrap_or(old_name),
        })
    }
}

impl Session {
    fn account(self) -> Account {
        Account {
            name: self.account_name,
            expires_at: self.expires_at,
        }
    }
}

pub struct Auth {
    provider: Provider,
    client: Client,
    database: PathBuf,
    cipher: Box<dyn TokenCipher>,
}

impl Auth {
    pub fn new(
        provider: Provider,
        database: PathBuf,
        cipher: impl TokenCipher + 'static,
    ) -> Result<Self, AuthError> {
        let client = Client::builder()
            .https_only(provider.https_only)
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .no_proxy()
            .timeout(HTTP_TIMEOUT)
            .build()
            .map_err(|_| AuthError::Provider)?;
        Ok(Self {
            provider,
            client,
            database,
            cipher: Box::new(cipher),
        })
    }

    pub async fn begin(&self, timeout: Duration) -> Result<LoginAttempt, AuthError> {
        let verifier = random_value()?;
        let state = random_value()?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(AuthError::Loopback)?;
        let port = listener.local_addr().map_err(AuthError::Loopback)?.port();
        let redirect = Url::parse(&format!(
            "http://127.0.0.1:{port}{}",
            self.provider.redirect_path
        ))
        .map_err(|_| AuthError::Provider)?;

        let mut authorize = self.provider.authorize_url.clone();
        {
            let mut query = authorize.query_pairs_mut();
            query
                .append_pair("response_type", "code")
                .append_pair("client_id", self.provider.client_id)
                .append_pair("redirect_uri", redirect.as_str())
                .append_pair("code_challenge", &challenge(&verifier))
                .append_pair("code_challenge_method", "S256")
                .append_pair("state", "");
        }
        let state_offset = authorize.as_str().len();
        if !self.provider.scopes.is_empty() {
            authorize
                .query_pairs_mut()
                .append_pair("scope", &self.provider.scopes.join(" "));
        }
        // State is base64url, so it can be inserted verbatim after all URL encoding.
        let mut authorize = Zeroizing::new(String::from(authorize));
        authorize.reserve(state.len());
        authorize.insert_str(state_offset, &state);
        Ok(LoginAttempt {
            listener,
            redirect,
            authorize,
            verifier,
            state,
            deadline: Instant::now()
                .checked_add(timeout)
                .ok_or(AuthError::TimedOut)?,
        })
    }

    pub async fn finish(
        &mut self,
        attempt: LoginAttempt,
        mut cancel: oneshot::Receiver<()>,
    ) -> Result<Account, AuthError> {
        let LoginAttempt {
            listener,
            redirect,
            verifier,
            state,
            deadline,
            ..
        } = attempt;
        let exchange = async {
            let code = callback::receive(listener, redirect.path(), &state, deadline).await?;
            self.tokens(
                &[
                    ("grant_type", "authorization_code"),
                    ("code", &code),
                    ("code_verifier", &verifier),
                    ("redirect_uri", redirect.as_str()),
                ],
                AuthError::CodeRejected,
            )
            .await
        };
        let response = tokio::select! {
            biased;
            _ = &mut cancel => return Err(AuthError::Cancelled),
            result = exchange => result?,
        };
        cancel.close();
        if cancel.try_recv().is_ok() {
            return Err(AuthError::Cancelled);
        }
        let session = response.into_session(None)?;
        self.save(&session)?;
        tracing::debug!("OAuth session saved");
        Ok(session.account())
    }

    /// Returns the account and refreshes an expired session before giving it to the caller.
    pub async fn session(&mut self) -> Result<Option<Account>, AuthError> {
        let Some(session) = self.load()? else {
            return Ok(None);
        };
        if session.expires_at > SystemTime::now() {
            return Ok(Some(session.account()));
        }
        let refreshed = self
            .tokens(
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", session.refresh_token.as_str()),
                ],
                AuthError::Expired,
            )
            .await;
        match refreshed {
            Ok(response) => {
                let session = response.into_session(Some(session))?;
                self.save(&session)?;
                tracing::debug!("OAuth session refreshed");
                Ok(Some(session.account()))
            }
            Err(AuthError::Expired) => {
                self.delete()?;
                Err(AuthError::Expired)
            }
            Err(error) => Err(error),
        }
    }

    pub async fn logout(&mut self) -> Result<(), AuthError> {
        let stored = self.load();
        self.delete()?;
        match stored {
            Ok(Some(session)) => {
                tokio::join!(
                    self.revoke(session.refresh_token.as_str(), "refresh_token"),
                    self.revoke(session.access_token.as_str(), "access_token"),
                );
            }
            Ok(None) => {}
            Err(_) => tracing::debug!("Could not read the local OAuth session for revocation"),
        }
        Ok(())
    }

    async fn revoke(&self, token: &str, kind: &str) {
        let response = self
            .client
            .post(self.provider.revoke_url.clone())
            .form(&[
                ("client_id", self.provider.client_id),
                ("token", token),
                ("token_type_hint", kind),
            ])
            .send()
            .await;
        if !response.is_ok_and(|response| response.status().is_success()) {
            tracing::debug!("OAuth remote revocation failed");
        }
    }

    async fn tokens(
        &self,
        params: &[(&str, &str)],
        rejected: AuthError,
    ) -> Result<TokenResponse, AuthError> {
        #[derive(Deserialize)]
        struct Rejection {
            error: Secret,
        }

        let mut form = params.to_vec();
        form.push(("client_id", self.provider.client_id));
        let mut response = self
            .client
            .post(self.provider.token_url.clone())
            .form(&form)
            .send()
            .await
            .map_err(http_error)?;
        let status = response.status();
        let body = oauth_body(&mut response).await?;
        if status.is_success() {
            serde_json::from_slice(&body).map_err(|_| AuthError::Response)
        } else if status == reqwest::StatusCode::BAD_REQUEST
            && serde_json::from_slice::<Rejection>(&body)
                .is_ok_and(|r| r.error.as_str() == "invalid_grant")
        {
            Err(rejected)
        } else {
            Err(AuthError::Response)
        }
    }

    fn store(&self) -> Result<Store, AuthError> {
        if let Some(parent) = self.database.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(AuthError::Directory)?;
        }
        Ok(Store::open(&self.database)?)
    }

    fn load(&self) -> Result<Option<Session>, AuthError> {
        self.store()?
            .secret_get(NAMESPACE, KEY)?
            .map(|secret| {
                if secret.scheme != SCHEME {
                    return Err(CipherError.into());
                }
                let bytes = Zeroizing::new(self.cipher.unprotect(secret.value())?);
                serde_json::from_slice(&bytes).map_err(|_| CipherError.into())
            })
            .transpose()
    }

    fn save(&self, session: &Session) -> Result<(), AuthError> {
        let mut bytes = SessionJson(Zeroizing::new(Vec::new()));
        serde_json::to_writer(&mut bytes, session).map_err(|_| CipherError)?;
        let protected = Zeroizing::new(self.cipher.protect(&bytes.0)?);
        if bytes.0.as_slice() == protected.as_slice() {
            return Err(CipherError.into());
        }
        Ok(self
            .store()?
            .secret_put(NAMESPACE, KEY, SCHEME, &protected)?)
    }

    fn delete(&self) -> Result<(), AuthError> {
        self.store()?.secret_delete(NAMESPACE, KEY)?;
        Ok(())
    }
}

struct SessionJson(Zeroizing<Vec<u8>>);

impl io::Write for SessionJson {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let capacity = self.0.capacity();
        if bytes.len() > capacity - self.0.len() {
            let required = self
                .0
                .len()
                .checked_add(bytes.len())
                .ok_or(io::ErrorKind::OutOfMemory)?;
            let mut next = Zeroizing::new(Vec::new());
            next.try_reserve_exact(
                required.max(capacity.saturating_mul(2).min(isize::MAX as usize)),
            )
            .map_err(io::Error::other)?;
            next.extend_from_slice(&self.0);
            // Replacing the owner wipes the old allocation before it is freed.
            self.0 = next;
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

async fn oauth_body(response: &mut Response) -> Result<Zeroizing<Vec<u8>>, AuthError> {
    let mut body = Zeroizing::new(Vec::with_capacity(MAX_OAUTH_BODY));
    while let Some(chunk) = response.chunk().await.map_err(http_error)? {
        if chunk.len() > MAX_OAUTH_BODY - body.len() {
            return Err(AuthError::Response);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn http_error(error: reqwest::Error) -> AuthError {
    if error.is_connect() || error.is_timeout() || error.is_body() {
        AuthError::Offline
    } else {
        AuthError::Response
    }
}

fn random_value() -> Result<Zeroizing<String>, AuthError> {
    let mut bytes = Zeroizing::new([0; 32]);
    SysRng
        .try_fill_bytes(bytes.as_mut())
        .map_err(|_| AuthError::Random)?;
    let mut encoded = Zeroizing::new([0; 43]);
    let len = URL_SAFE_NO_PAD
        .encode_slice(bytes.as_ref(), encoded.as_mut())
        .map_err(|_| AuthError::Random)?;
    let value = encoded
        .get(..len)
        .and_then(|bytes| std::str::from_utf8(bytes).ok())
        .ok_or(AuthError::Random)?;
    Ok(Zeroizing::new(value.to_owned()))
}

fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}
