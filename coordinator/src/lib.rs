pub mod config;
pub mod control;
pub mod radio;
pub mod remote_protocol;
pub mod startup;
pub mod znp;

pub const APP_NAME: &str = "Zigbee Coordinator";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
