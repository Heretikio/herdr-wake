//! herdr-wake: starts herdr-core at boot, records coding-agent sessions as
//! labels on herdr-core terminals, and resumes them after a reboot.

pub mod agents;
pub mod boot;
pub mod cli;
pub mod config;
pub mod core;
pub mod facts;
pub mod fullread;
pub mod gate;
pub mod history;
pub mod hook;
pub mod names;
pub mod opencode_store;
pub mod paths;
pub mod platform;
pub mod private;
pub mod proc;
pub mod record;
pub mod report;
pub mod resurrect;
pub mod setup;
pub mod summary;
pub mod transcripts;
pub mod trust;
pub mod wake;
pub mod watch;
