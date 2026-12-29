mod news;
mod ranking;

use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Duration,
};

use chrono::{Local, Utc};
use csclient_store::Store;
use reqwest::{Client, StatusCode, Url, redirect::Policy};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{sync::Mutex, task::spawn_blocking};

pub use news::{BlockKind, Category, News, Period, date_label, filter_news};
pub use ranking::{Ranking, Region, Team, TeamSort, paginate};

const NEWS_URL: &str = "https://api.steampowered.com/ISteamNews/GetNewsForApp/v2/?appid=730&count=40&maxlength=0&feeds=steam_community_announcements";
const MAX_BODY: usize = 2_000_000;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("URL recusada")]
    Url,
    #[error("resposta excede 2 MB")]
    Size,
    #[error("HTTP {0}")]
    Status(StatusCode),
    #[error("resposta inválida")]
    Data,
    #[error("arquivo não encontrado")]
    Missing,
    #[error(transparent)]
    Http(#[from] reqwest::Error),
}

fn https_url(raw: &str, hosts: &[&str]) -> Option<Url> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.host_str().is_some_and(|host| hosts.contains(&host))
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}

pub fn article_url(raw: &str) -> Option<Url> {
    https_url(
        raw,
        &[
            "store.steampowered.com",
            "steamcommunity.com",
            "www.counter-strike.net",
            "steamstore-a.akamaihd.net",
        ],
    )
}

fn source_url(raw: &str) -> Option<Url> {
    https_url(raw, &["api.steampowered.com", "raw.githubusercontent.com"])
}

fn check_size(size: u64) -> Result<(), Error> {
    if size > MAX_BODY as u64 {
        return Err(Error::Size);
    }
    Ok(())
}

fn append_chunk(body: &mut Vec<u8>, chunk: &[u8]) -> Result<(), Error> {
    check_size((body.len() as u64).saturating_add(chunk.len() as u64))?;
    body.extend_from_slice(chunk);
    Ok(())
}

async fn get(client: &Client, raw: &str) -> Result<Option<Vec<u8>>, Error> {
    let url = source_url(raw).ok_or(Error::Url)?;
    let mut response = client.get(url).send().await?;
    match response.status() {
        StatusCode::NOT_FOUND => return Ok(None),
        StatusCode::OK => (),
        status => return Err(Error::Status(status)),
    }
    check_size(response.content_length().unwrap_or(0))?;
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        append_chunk(&mut body, &chunk)?;
    }
    Ok(Some(body))
}

pub struct Source {
    client: OnceLock<Client>,
    store: PathBuf,
    news: Mutex<()>,
    ranking: [Mutex<()>; 4],
}

impl Source {
    pub fn new(store: PathBuf) -> Self {
        Self {
            client: OnceLock::new(),
            store,
            news: Mutex::default(),
            ranking: Default::default(),
        }
    }

    fn client(&self) -> Result<&Client, Error> {
        if let Some(client) = self.client.get() {
            return Ok(client);
        }
        let client = Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .user_agent("VeloCS")
            .timeout(Duration::from_secs(10))
            .build()?;
        Ok(self.client.get_or_init(|| client))
    }

    pub async fn news(&self, refresh: bool) -> Result<Cached<Vec<News>>, Error> {
        let _guard = self.news.lock().await;
        cached(&self.store, "news", 15 * 60, refresh, unix_now, || async {
            let client = self.client()?;
            news::parse(&get(client, NEWS_URL).await?.ok_or(Error::Missing)?)
        })
        .await
    }

    pub async fn ranking(&self, region: Region, refresh: bool) -> Result<Cached<Ranking>, Error> {
        let _guard = self.ranking[region as usize].lock().await;
        cached(
            &self.store,
            region.as_str(),
            6 * 60 * 60,
            refresh,
            unix_now,
            || async {
                let client = self.client()?.clone();
                ranking::load(region, Local::now().date_naive(), |url| {
                    let client = client.clone();
                    async move { get(&client, &url).await }
                })
                .await
            },
        )
        .await
    }
}

fn unix_now() -> i64 {
    Utc::now().timestamp()
}

#[derive(Debug)]
pub struct Cached<T> {
    pub value: T,
    pub stale: bool,
}

#[derive(Serialize, Deserialize)]
struct Entry<T> {
    saved_at: i64,
    value: T,
}

async fn cached<T, F>(
    store: &Path,
    key: &'static str,
    ttl: i64,
    refresh: bool,
    now: impl Fn() -> i64,
    fetch: impl FnOnce() -> F,
) -> Result<Cached<T>, Error>
where
    T: Serialize + DeserializeOwned + Send + 'static,
    F: Future<Output = Result<T, Error>>,
{
    let path = store.to_owned();
    let old = spawn_blocking(move || {
        Store::open(&path)
            .ok()?
            .kv_get::<Entry<T>>("community", key)
            .ok()?
    })
    .await
    .ok()
    .flatten();
    let old = match old {
        Some(entry) if !refresh && (0..ttl).contains(&now().saturating_sub(entry.saved_at)) => {
            return Ok(Cached {
                value: entry.value,
                stale: false,
            });
        }
        old => old,
    };

    match fetch().await {
        Ok(value) => {
            let path = store.to_owned();
            let entry = Entry {
                saved_at: now(),
                value,
            };
            let value = spawn_blocking(move || {
                if let Ok(store) = Store::open(&path) {
                    let _ = store.kv_put("community", key, &entry);
                }
                entry.value
            })
            .await
            .map_err(|_| Error::Data)?;
            Ok(Cached {
                value,
                stale: false,
            })
        }
        Err(error) => old.map_or(Err(error), |entry| {
            Ok(Cached {
                value: entry.value,
                stale: true,
            })
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_hosts_and_limits_response_size() {
        assert!(source_url(NEWS_URL).is_some());
        for url in [
            "https://raw.githubusercontent.com.evil.test/",
            "https://raw.githubusercontent.com@evil.test/",
            "https://evil.test@raw.githubusercontent.com/",
            "http://raw.githubusercontent.com/",
            "https://raw.githubusercontent.com:444/",
            "https://steamcommunity.com/",
        ] {
            assert!(source_url(url).is_none(), "{url}");
        }
        for host in [
            "store.steampowered.com",
            "steamcommunity.com",
            "www.counter-strike.net",
            "steamstore-a.akamaihd.net",
        ] {
            assert!(article_url(&format!("https://{host}/news")).is_some());
        }
        for url in [
            "file:///C:/windows",
            "javascript:alert(1)",
            "https://evil.test/store.steampowered.com",
            "https://steamcommunity.com/\0",
            "https://api.steampowered.com/",
        ] {
            assert!(article_url(url).is_none(), "{url}");
        }
        assert!(check_size(MAX_BODY as u64).is_ok());
        assert!(matches!(check_size(MAX_BODY as u64 + 1), Err(Error::Size)));
        let mut body = vec![0; MAX_BODY - 1];
        append_chunk(&mut body, &[1]).unwrap();
        assert!(matches!(append_chunk(&mut body, &[1]), Err(Error::Size)));
        assert_eq!(body.len(), MAX_BODY);
    }

    #[tokio::test]
    async fn cache_em_disco_fresco_velho_e_ausente() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("store.sqlite");
        let offline = || async { Err::<u32, _>(Error::Missing) };
        let seed = cached(&path, "news", 900, false, || 1000, || async { Ok(42_u32) })
            .await
            .unwrap();
        assert_eq!(seed.value, 42);
        let fresh = cached(&path, "news", 900, false, || 1899, offline)
            .await
            .unwrap();
        assert_eq!(fresh.value, 42);
        assert!(!fresh.stale);
        let stale = cached(&path, "news", 900, false, || 1900, offline)
            .await
            .unwrap();
        assert_eq!(stale.value, 42);
        assert!(stale.stale);
        assert!(
            cached(&path, "news", 900, true, || 1899, offline)
                .await
                .unwrap()
                .stale
        );
        assert!(matches!(
            cached(&path, "global", 21600, false, || 1900, offline).await,
            Err(Error::Missing)
        ));
    }
}
