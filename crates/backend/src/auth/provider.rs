use reqwest::Url;

use super::AuthError;

pub(super) const REDIRECT_PATH: &str = "/callback";

pub struct Provider {
    pub(super) authorize_url: Url,
    pub(super) token_url: Url,
    pub(super) revoke_url: Url,
    pub(super) client_id: &'static str,
    pub(super) scopes: &'static [&'static str],
    pub(super) redirect_path: &'static str,
    pub(super) https_only: bool,
}

impl Provider {
    pub fn csclient() -> Result<Self, AuthError> {
        // TODO: substituir somente com endpoints e client_id oficiais do VeloCS.
        Self::new(
            [
                "https://csclient-placeholder.invalid/authorize",
                "https://csclient-placeholder.invalid/token",
                "https://csclient-placeholder.invalid/revoke",
            ],
            "velocs-placeholder",
            &[],
            true,
        )
    }

    #[cfg(test)]
    pub(super) fn fake(port: u16) -> Result<Self, AuthError> {
        let origin = format!("http://127.0.0.1:{port}");
        Self::new(
            [
                &format!("{origin}/authorize"),
                &format!("{origin}/token"),
                &format!("{origin}/revoke"),
            ],
            "velocs-test",
            &["test:read"],
            false,
        )
    }

    fn new(
        [authorize, token, revoke]: [&str; 3],
        client_id: &'static str,
        scopes: &'static [&'static str],
        https_only: bool,
    ) -> Result<Self, AuthError> {
        let parse = |raw| {
            let url = Url::parse(raw).map_err(|_| AuthError::Provider)?;
            let transport_ok = if https_only {
                url.scheme() == "https" && url.has_host()
            } else {
                url.scheme() == "http" && url.host_str() == Some("127.0.0.1")
            };
            if !transport_ok
                || !url.username().is_empty()
                || url.password().is_some()
                || url.fragment().is_some()
                || url.query().is_some()
            {
                return Err(AuthError::Provider);
            }
            Ok(url)
        };
        Ok(Self {
            authorize_url: parse(authorize)?,
            token_url: parse(token)?,
            revoke_url: parse(revoke)?,
            client_id,
            scopes,
            redirect_path: REDIRECT_PATH,
            https_only,
        })
    }
}
