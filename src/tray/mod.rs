//! `credhop tray`: the usage limits left, in the system tray.

// Removed once `credhop tray` runs the module.
#![allow(dead_code)]

#[cfg(not(target_os = "linux"))]
compile_error!("the tray feature supports only Linux for now");

mod icon;
mod schedule;
mod view;
