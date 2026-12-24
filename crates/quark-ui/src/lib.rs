//! Archive browser UI contracts and framework-independent state machine.
//! The desktop feature supplies GPUI; no archive I/O is performed by this crate.
#[cfg(any(feature = "desktop", test))]
mod commands;
#[cfg(any(feature = "desktop", test))]
mod layout;
mod model;
#[cfg(any(feature = "desktop", test))]
mod search;
mod startup;
pub use model::*;
pub use startup::*;

#[cfg(feature = "desktop")]
pub mod desktop;
