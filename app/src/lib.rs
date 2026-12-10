//! The desktop launcher shell and its plain Rust view models.

pub mod build_actions;
pub mod first_run;
pub mod fleet_report;
pub mod hub_host;
pub mod input;
pub mod local_time;
pub mod play;
pub mod player_env;
pub mod relay;
pub mod relay_setup;
pub mod shell;
pub mod ui;
pub mod vm;

#[cfg(test)]
#[path = "../build_id.rs"]
pub(crate) mod build_id;

slint::include_modules!();
