//! Native frontend and its headless-testable adapters to the shared editor.
//!
//! `application` creates the window; `view::EditorView` owns documents, focus and
//! service coordination. [`documents`] moves real editors between tabs, while
//! [`services`] validates asynchronous results. Rendering-only modules require
//! `native`; the remaining adapters do not depend on a running GPUI application.
pub mod completion;
mod completion_context;
pub mod cursor;
pub mod documents;
pub mod explorer;
pub mod io;
pub mod model;
pub mod panes;
pub mod popup;
#[cfg(feature = "native")]
mod project_replace;
#[cfg(feature = "native")]
mod project_state;
pub mod services;
pub mod toast;
pub mod viewport;

pub const FONT_FAMILY: &str = "Agave Nerd Font Mono";
pub const FONT_BYTES: &[u8] = include_bytes!("../../assets/fonts/AgaveNerdFontMono-Regular.ttf");

#[cfg(feature = "native")]
mod application;
#[cfg(feature = "native")]
mod backdrop;
#[cfg(feature = "native")]
mod cursor_view;
#[cfg(feature = "native")]
mod design;
#[cfg(feature = "native")]
mod floating;
#[cfg(feature = "native")]
mod icons;
#[cfg(feature = "native")]
pub mod input;
#[cfg(feature = "native")]
mod theme;
#[cfg(feature = "native")]
mod toast_view;
#[cfg(feature = "native")]
mod view;
#[cfg(feature = "native")]
mod wallpaper;

#[cfg(feature = "native")]
pub use application::{run, smoke, smoke_lsp};
