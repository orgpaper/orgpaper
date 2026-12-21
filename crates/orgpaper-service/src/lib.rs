//! Org Paper backend service. See the `service` module for the facade.

pub mod config;
pub mod fsio;
pub mod index;
pub mod service;
pub mod spell;
pub mod watcher;

pub use config::{AppConfig, Locations, SpellSaveLanguages, ThemeChoice};
pub use service::{AgendaHit, FileEntry, OrgService, ServiceEvent, now_utc};
