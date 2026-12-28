//! Stopping a command that runs until it is told to stop.

#![allow(
    dead_code,
    unused_imports,
    reason = "for the commands that run for long, which are to come"
)]

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::{Interrupts, on_signal};
#[cfg(windows)]
pub use windows::{Interrupts, on_signal};
