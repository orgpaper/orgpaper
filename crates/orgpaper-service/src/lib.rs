//! Org Paper backend service. See the `service` module for the facade.

pub mod config;
pub mod fsio;
pub mod index;
pub mod service;
pub mod spell;
pub mod watcher;

pub use config::{
    AgendaCommandCfg, AgendaSettingsCfg, AppConfig, Locations, SpellSaveLanguages, ThemeChoice,
    WindowState,
};
pub use index::BodyHit;
pub use service::{
    AgendaHit, AgendaQuery, ClockReportRow, FileEntry, LogScope, OrgService, PlanningSlot,
    RunningClock, ServiceEvent, now_utc,
};
