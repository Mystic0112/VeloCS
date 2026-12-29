use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("erro do SQLite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("erro de E/S em {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(
        "banco {path} está na versão de schema {found}, mas esta build só entende a {supported}; \
         o arquivo não foi alterado"
    )]
    UnsupportedVersion {
        path: PathBuf,
        found: i64,
        supported: i64,
    },
    #[error("JSON inválido em {ns}/{key}: {source}")]
    Json {
        ns: String,
        key: String,
        source: serde_json::Error,
    },
    #[error("valor nulo recusado em {ns}/{key}")]
    NullValue { ns: String, key: String },
}

pub type Result<T> = std::result::Result<T, StoreError>;
