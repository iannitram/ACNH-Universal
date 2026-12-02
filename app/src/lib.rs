//! The desktop and Android launcher shell and its plain Rust view models.

pub mod android_launcher;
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

slint::include_modules!();
