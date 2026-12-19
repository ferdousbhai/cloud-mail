//! Shared API client, types, config and text helpers for the cloudmail CLI and GTK app.

pub mod attach;
pub mod base64;
pub mod client;
pub mod clock;
pub mod config;
mod curl;
pub mod dbus;
pub mod desktop;
pub mod error;
pub mod hash;
pub mod http;
pub mod keyring;
pub mod open;
pub mod push;
pub mod search;
pub mod text;
pub mod types;
pub mod ws;
pub mod xdg;

pub use client::{Client, ThreadQuery};
pub use config::Config;
pub use error::{Error, ErrorKind, Result};
pub use search::{AttachmentKind, SearchQuery};
pub use types::*;
