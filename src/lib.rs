//! Filavim's reusable editing engine, background services, and native frontend.
//!
//! [`editor`] owns logical editing state; [`gui`] adapts it to GPUI without a
//! second text buffer. Native rendering is gated by the `native` feature, while
//! document, viewport, and service logic remains available to headless tests.
//! See `docs/ARCHITECTURE.md` for the active module graph and subsystem boundaries.
pub mod appearance;
pub mod background;
pub mod buffer;
pub mod config;
pub mod coordinates;
pub mod editing;
pub mod editor;
pub mod files;
pub mod git;
pub mod gui;
pub mod input;
pub mod key;
pub mod language;
pub mod lsp;
pub mod lsp_catalog;
pub mod lsp_manager;
mod lsp_process;
pub mod navigation;
pub mod pairs;
pub mod palette;
pub mod paths;
pub mod perf;
pub mod queue;
pub mod recovery;
pub mod search;
pub mod setup;
pub mod snippet;
pub mod syntax;
#[cfg(any(feature = "native", feature = "test-tools"))]
pub mod terminal;
