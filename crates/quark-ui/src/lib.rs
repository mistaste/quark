//! Archive browser UI contracts and framework-independent state machine.
//! The desktop feature supplies GPUI; no archive I/O is performed by this crate.
#[cfg(any(feature = "desktop", test))]
mod commands;
#[cfg(any(feature = "desktop", test))]
mod external_drop;
pub mod format_contract;
pub mod i18n;
#[cfg(feature = "desktop")]
macro_rules! ui_fmt {
    ($key:ident, $($arg:expr),+ $(,)?) => {
        crate::i18n::template(crate::i18n::Key::$key, &[$(($arg).to_string()),+], &[])
    };
}
#[cfg(feature = "desktop")]
pub(crate) use ui_fmt;
#[cfg(any(feature = "desktop", test))]
mod layout;
mod model;
#[cfg(any(feature = "desktop", test))]
mod search;
mod selected_inputs;
mod startup;
pub use model::*;
pub use selected_inputs::{
    validate_input_size_paths, SelectedInputSize, INPUT_SIZE_PATH_BYTES, INPUT_SIZE_PATH_LIMIT,
    INPUT_SIZE_SINGLE_PATH_BYTES,
};
pub use startup::*;

#[cfg(feature = "desktop")]
pub mod desktop;
#[cfg(feature = "desktop")]
mod studio_icons;
#[cfg(feature = "desktop")]
mod system_appearance;

#[cfg(any(feature = "desktop", test))]
mod operation_progress;
