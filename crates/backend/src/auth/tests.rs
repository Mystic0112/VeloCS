use std::{
    collections::HashMap,
    io::{self, Write},
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    task::JoinHandle,
};

use super::*;

const ACCESS: &str = "test-access-token-02a6";
const REFRESH: &str = "test-refresh-token-a63d";
const RENEWED: &str = "test-renewed-token-f632";
const CODE: &str = "one-time-code";

struct TestCipher;

impl TokenCipher for TestCipher {
    fn protect(&self, bytes: &[u8]) -> Result<Vec<u8>, CipherError> {
        Ok(bytes.iter().map(|byte| byte ^ 0xa5).collect())
    }

    fn unprotect(&self, bytes: &[u8]) -> Result<Vec<u8>, CipherError> {
        self.protect(bytes)
    }
}

struct FakeProvider {
    task: JoinHandle<()>,
    port: u16,
    state: Arc<Mutex<FakeState>>,
}

#[derive(Default)]
struct FakeState {
    challenge: Option<String>,
    redirect: Option<String>,
    code_used: bool,
    refresh_rejected: bool,
    expires_in: u64,
    refresh_calls: usize,
    revoked: Vec<String>,
}

impl FakeProvider {
    async fn start(expires_in: u64) -> Self {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(FakeState {
            expires_in,
            ..FakeState::default()
        }));
        let task_state = state.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let mut stream = BufReader::new(stream);
                let mut request = String::new();
                if stream.read_line(&mut request).await.unwrap() == 0 {
                    continue;
                }
                let mut length = 0;
                loop {
                    let mut header = String::new();
                    if stream.read_line(&mut header).await.unwrap() == 0 || header == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = header.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                stream.read_exact(&mut body).await.unwrap();
                let mut line = request.split_whitespace();
                let method = line.next().unwrap();
                let target = line.next().unwrap();
                let (status, headers, body) = reply(
                    &mut task_state.lock().unwrap(),
                    method,
                    target,
                    str::from_utf8(&body).unwrap(),
                );
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nConnection: close\r\n\
                     {headers}Content-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                stream
                    .get_mut()
                    .write_all(response.as_bytes())
                    .await
                    .unwrap();
            }
        });
        Self { task, port, state }
    }

    fn auth(&self) -> (tempfile::TempDir, Auth) {
        let dir = tempfile::tempdir().unwrap();
        let auth = Auth::new(
            Provider::fake(self.port).unwrap(),
            dir.path().join(STORE_FILE),
            TestCipher,
        )
        .unwrap();
        (dir, auth)
    }
}

impl Drop for FakeProvider {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn reply(
    state: &mut FakeState,
    method: &str,
    target: &str,
    body: &str,
) -> (&'static str, String, String) {
    fn json(status: &'static str, value: serde_json::Value) -> (&'static str, String, String) {
        (status, String::new(), value.to_string())
    }
    let mut url = Url::parse(&format!("http://127.0.0.1{target}")).unwrap();
    if method == "POST" {
        assert!(url.query().is_none());
        url.set_query(Some(body));
    }
    let fields: HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(fields.get("client_id").unwrap(), "velocs-test");
    assert!(!fields.contains_key("client_secret"));
    match (method, url.path()) {
        ("GET", "/authorize") => {
            assert_eq!(fields.get("response_type").unwrap(), "code");
            assert_eq!(fields.get("code_challenge_method").unwrap(), "S256");
            assert_eq!(fields.get("scope").unwrap(), "test:read");
            let mut redirect = Url::parse(fields.get("redirect_uri").unwrap()).unwrap();
            assert_eq!(redirect.host_str(), Some("127.0.0.1"));
            assert_eq!(redirect.path(), "/callback");
            state.redirect = Some(redirect.to_string());
            state.challenge = Some(fields.get("code_challenge").unwrap().to_string());
            redirect
                .query_pairs_mut()
                .append_pair("code", CODE)
                .append_pair("state", fields.get("state").unwrap());
            (
                "302 Found",
                format!("Location: {redirect}\r\n"),
                String::new(),
            )
        }
        ("POST", "/token")
            if fields
                .get("grant_type")
                .is_some_and(|grant| grant == "authorization_code") =>
        {
            let verifier = fields.get("code_verifier").unwrap();
            assert_eq!(verifier.len(), 43);
            assert_eq!(
                state.challenge.as_deref(),
                Some(challenge(verifier).as_str())
            );
            assert_eq!(
                state.redirect.as_deref(),
                fields.get("redirect_uri").map(|v| v.as_ref())
            );
            if state.code_used || !fields.get("code").is_some_and(|code| code == CODE) {
                return json(
                    "400 Bad Request",
                    serde_json::json!({"error": "invalid_grant"}),
                );
            }
            state.code_used = true;
            json(
                "200 OK",
                serde_json::json!({
                    "access_token": ACCESS, "refresh_token": REFRESH,
                    "expires_in": state.expires_in, "account_name": "Conta de teste",
                }),
            )
        }
        ("POST", "/token")
            if fields
                .get("grant_type")
                .is_some_and(|grant| grant == "refresh_token") =>
        {
            assert_eq!(fields.get("refresh_token").unwrap(), REFRESH);
            state.refresh_calls += 1;
            if state.refresh_rejected {
                return json(
                    "400 Bad Request",
                    serde_json::json!({
                        "error": "invalid_grant", "error_description": REFRESH,
                    }),
                );
            }
            json(
                "200 OK",
                serde_json::json!({"access_token": RENEWED, "expires_in": 3600}),
            )
        }
        ("POST", "/revoke") => {
            let token = fields.get("token").unwrap();
            let hint = fields.get("token_type_hint").unwrap();
            match hint.as_ref() {
                "refresh_token" => assert_eq!(token, REFRESH),
                "access_token" => assert!(token == ACCESS || token == RENEWED),
                other => panic!("Unexpected token hint: {other}"),
            }
            state.revoked.push(token.to_string());
            json("200 OK", serde_json::json!({}))
        }
        _ => json(
            "400 Bad Request",
            serde_json::json!({"error": "unsupported_grant_type"}),
        ),
    }
}

fn browser() -> Client {
    Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(3))
        .no_proxy()
        .build()
        .unwrap()
}

async fn authorize(attempt: &LoginAttempt) -> Url {
    let response = browser().get(attempt.authorize_url()).send().await.unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::FOUND);
    Url::parse(response.headers()["location"].to_str().unwrap()).unwrap()
}

async fn follow(url: Url) {
    let response = browser().get(url).send().await.unwrap();
    assert!(response.status().is_success());
    assert_eq!(response.headers()["cache-control"], "no-store");
}

async fn assert_closed(address: SocketAddr) {
    assert!(tokio::net::TcpStream::connect(address).await.is_err());
}

async fn sign_in(auth: &mut Auth) -> Account {
    let attempt = auth.begin(LOGIN_TIMEOUT).await.unwrap();
    let callback = authorize(&attempt).await;
    let (_sender, cancel) = oneshot::channel();
    let (result, ()) = tokio::join!(auth.finish(attempt, cancel), follow(callback));
    result.unwrap()
}

#[tokio::test]
async fn login_with_pkce_closes_callback_and_rejects_code_replay() {
    let fake = FakeProvider::start(3600).await;
    let (_dir, mut auth) = fake.auth();
    let attempt = auth.begin(LOGIN_TIMEOUT).await.unwrap();
    let address = attempt.listener.local_addr().unwrap();
    assert_eq!(address.ip(), Ipv4Addr::LOCALHOST);
    let callback = authorize(&attempt).await;
    let verifier = attempt.verifier.clone();
    let redirect = attempt.redirect.clone();
    let (_sender, cancel) = oneshot::channel();
    let (result, ()) = tokio::join!(auth.finish(attempt, cancel), follow(callback));
    assert_eq!(result.unwrap().name, "Conta de teste");
    assert_closed(address).await;
    assert_eq!(auth.load().unwrap().unwrap().access_token.as_str(), ACCESS);

    let replay = auth
        .tokens(
            &[
                ("grant_type", "authorization_code"),
                ("code", CODE),
                ("code_verifier", &verifier),
                ("redirect_uri", redirect.as_str()),
            ],
            AuthError::CodeRejected,
        )
        .await;
    assert!(matches!(replay, Err(AuthError::CodeRejected)));
}

#[tokio::test]
async fn wrong_state_cancels_and_closes_callback() {
    let fake = FakeProvider::start(3600).await;
    let (_dir, mut auth) = fake.auth();
    let attempt = auth.begin(LOGIN_TIMEOUT).await.unwrap();
    let address = attempt.listener.local_addr().unwrap();
    let mut callback = attempt.redirect.clone();
    callback.set_query(Some("code=unused&state=wrong"));
    let (_sender, cancel) = oneshot::channel();
    let (result, ()) = tokio::join!(auth.finish(attempt, cancel), follow(callback));
    assert!(matches!(result, Err(AuthError::StateMismatch)));
    assert!(!fake.state.lock().unwrap().code_used);
    assert_closed(address).await;
}

#[tokio::test]
async fn refusal_closes_callback() {
    let fake = FakeProvider::start(3600).await;
    let (_dir, mut auth) = fake.auth();
    let attempt = auth.begin(LOGIN_TIMEOUT).await.unwrap();
    let address = attempt.listener.local_addr().unwrap();
    let mut callback = attempt.redirect.clone();
    callback
        .query_pairs_mut()
        .append_pair("error", "access_denied")
        .append_pair("state", &attempt.state);
    let (_sender, cancel) = oneshot::channel();
    let (result, ()) = tokio::join!(auth.finish(attempt, cancel), follow(callback));
    assert!(matches!(result, Err(AuthError::Denied)));
    assert_closed(address).await;
}

#[tokio::test]
async fn callback_timeout_closes_listener() {
    let fake = FakeProvider::start(3600).await;
    let (_dir, mut auth) = fake.auth();
    let attempt = auth.begin(Duration::from_millis(30)).await.unwrap();
    let address = attempt.listener.local_addr().unwrap();
    let (_sender, cancel) = oneshot::channel();
    assert!(matches!(
        auth.finish(attempt, cancel).await,
        Err(AuthError::TimedOut)
    ));
    assert_closed(address).await;
}

#[tokio::test]
async fn cancellation_closes_listener_even_with_a_pending_connection() {
    let fake = FakeProvider::start(3600).await;
    let (_dir, mut auth) = fake.auth();
    let attempt = auth.begin(LOGIN_TIMEOUT).await.unwrap();
    let address = attempt.listener.local_addr().unwrap();
    let (sender, cancel) = oneshot::channel();
    let (result, ()) = tokio::join!(auth.finish(attempt, cancel), async {
        let _stream = tokio::net::TcpStream::connect(address).await.unwrap();
        sender.send(()).unwrap();
    });
    assert!(matches!(result, Err(AuthError::Cancelled)));
    assert_closed(address).await;
}

#[tokio::test]
async fn login_attempts_use_distinct_credentials_and_s256_matches_rfc_vector() {
    let fake = FakeProvider::start(3600).await;
    let (_dir, auth) = fake.auth();
    let first = auth.begin(LOGIN_TIMEOUT).await.unwrap();
    let second = auth.begin(LOGIN_TIMEOUT).await.unwrap();
    assert!(first.state.as_str() != second.state.as_str());
    assert!(first.verifier.as_str() != second.verifier.as_str());
    assert_eq!(
        challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
}

#[tokio::test]
async fn malformed_method_path_or_duplicate_state_cannot_complete_callback() {
    let fake = FakeProvider::start(3600).await;
    let (_dir, mut auth) = fake.auth();
    let attempt = auth.begin(LOGIN_TIMEOUT).await.unwrap();
    let callback = authorize(&attempt).await;
    let (_sender, cancel) = oneshot::channel();
    let (result, ()) = tokio::join!(auth.finish(attempt, cancel), async {
        let browser = browser();
        let mut other_path = callback.clone();
        other_path.set_path("/other");
        let mut duplicate_state = callback.clone();
        duplicate_state
            .query_pairs_mut()
            .append_pair("state", "other");
        for request in [
            browser.post(callback.clone()),
            browser.get(other_path),
            browser.get(duplicate_state),
        ] {
            assert_eq!(
                request.send().await.unwrap().status(),
                reqwest::StatusCode::BAD_REQUEST
            );
        }
        follow(callback).await;
    });
    assert!(result.is_ok());
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn tokens_are_protected_in_sqlite_and_absent_from_trace() {
    // With only one registered dispatcher, tracing can cache `Interest::never`
    // when another test first hits an OAuth callsite without a scoped subscriber.
    // Keep a second dispatcher registered so interest is computed across both.
    let _discard = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::new());
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tracing::subscriber::with_default(subscriber, || {
        runtime.block_on(async {
            let fake = FakeProvider::start(0).await;
            let (_dir, mut auth) = fake.auth();
            sign_in(&mut auth).await;
            let db = rusqlite::Connection::open(&auth.database).unwrap();
            let assert_protected = |expected_access| {
                let (scheme, raw): (String, Vec<u8>) = db
                    .query_row(
                        "SELECT scheme, value FROM secret WHERE ns = ? AND key = ?",
                        [NAMESPACE, KEY],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .unwrap();
                assert_eq!(scheme, "dpapi");
                let plaintext = TestCipher.unprotect(&raw).unwrap();
                assert_ne!(raw, plaintext);
                let session: Session = serde_json::from_slice(&plaintext).unwrap();
                assert_eq!(session.access_token.as_str(), expected_access);
                assert_eq!(session.refresh_token.as_str(), REFRESH);
                for token in [ACCESS, REFRESH, RENEWED] {
                    assert!(
                        !raw.windows(token.len())
                            .any(|part| part == token.as_bytes()),
                        "SQLite contained a plaintext token"
                    );
                }
            };
            assert_protected(ACCESS);
            assert!(auth.session().await.unwrap().is_some());
            assert_protected(RENEWED);
            fake.state.lock().unwrap().refresh_rejected = true;
            let rejected = auth
                .tokens(
                    &[("grant_type", "refresh_token"), ("refresh_token", REFRESH)],
                    AuthError::Expired,
                )
                .await;
            assert!(matches!(rejected, Err(AuthError::Expired)));
            auth.logout().await.unwrap();
        })
    });
    let bytes = log.0.lock().unwrap();
    let output = str::from_utf8(&bytes).unwrap();
    assert!(output.contains("OAuth session saved"));
    assert!(output.contains("OAuth session refreshed"));
    for token in [ACCESS, REFRESH, RENEWED] {
        assert!(!output.contains(token), "Trace contained a plaintext token");
    }
}

#[tokio::test]
async fn expired_token_refreshes_and_refused_refresh_ends_the_session() {
    let fake = FakeProvider::start(0).await;
    let (_dir, mut auth) = fake.auth();
    sign_in(&mut auth).await;
    let account = auth.session().await.unwrap().unwrap();
    assert_eq!(account.name, "Conta de teste");
    assert!(account.expires_at > SystemTime::now());
    let mut token = auth.load().unwrap().unwrap();
    assert_eq!(token.access_token.as_str(), RENEWED);
    assert_eq!(token.refresh_token.as_str(), REFRESH);
    auth.session().await.unwrap();
    assert_eq!(fake.state.lock().unwrap().refresh_calls, 1);

    token.expires_at = SystemTime::now();
    auth.save(&token).unwrap();
    fake.state.lock().unwrap().refresh_rejected = true;
    assert!(matches!(auth.session().await, Err(AuthError::Expired)));
    assert!(auth.load().unwrap().is_none());
}

#[tokio::test]
async fn logout_revokes_both_tokens_and_deletes_the_session() {
    let fake = FakeProvider::start(3600).await;
    let (_dir, mut auth) = fake.auth();
    sign_in(&mut auth).await;
    auth.logout().await.unwrap();
    assert!(auth.load().unwrap().is_none());
    let mut revoked = fake.state.lock().unwrap().revoked.clone();
    revoked.sort();
    assert_eq!(revoked, [ACCESS, REFRESH]);
}

#[tokio::test]
async fn offline_refresh_keeps_session_but_offline_logout_deletes_it() {
    let mut fake = FakeProvider::start(0).await;
    let (_dir, mut auth) = fake.auth();
    sign_in(&mut auth).await;
    fake.task.abort();
    assert!((&mut fake.task).await.unwrap_err().is_cancelled());
    assert!(matches!(auth.session().await, Err(AuthError::Offline)));
    assert!(auth.load().unwrap().is_some());
    auth.logout().await.unwrap();
    assert!(
        auth.store()
            .unwrap()
            .secret_get(NAMESPACE, KEY)
            .unwrap()
            .is_none()
    );
}

#[cfg(windows)]
#[test]
fn dpapi_protects_and_unprotects_for_current_user() {
    let plaintext = b"VeloCS test credential";
    let ciphertext = Dpapi.protect(plaintext).unwrap();
    assert_ne!(ciphertext, plaintext);
    assert_eq!(Dpapi.unprotect(&ciphertext).unwrap(), plaintext);
}
