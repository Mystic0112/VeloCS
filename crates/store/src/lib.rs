//! Persistência em SQLite (EP-1).
//!
//! Este crate é só adaptador de disco: não conhece UI nem as regras do app.

mod clips;
mod db;
mod error;
mod features;
mod shared;
mod store;

pub use clips::{CLIPS_FILE, CLIPS_USER_VERSION, Clip, ClipEvent, ClipFilter, ClipStore};
pub use error::{Result, StoreError};
pub use features::{REMOTE_FEATURES_FILE, RemoteFeatures, core_manifest_version};
pub use shared::{Shared, Subscription};
pub use store::{STORE_FILE, STORE_USER_VERSION, Secret, Store};
