//! The sequencer editor (`pulsar.sequencer`): the `.sequence` file type and
//! its timeline. Design: `.agents/SEQUENCER_PLAN.md`.

rust_i18n::i18n!("locales", fallback = "en");

mod curve_view;
mod layout;
pub mod level;
mod model;
mod monitor;
mod panel;
mod provider;
mod render;
mod selection;

pub use model::Model;
pub use panel::mcp::tools as mcp_tools;
pub use panel::SequencerEditor;
pub use provider::{SequencerProvider, PROVIDER_ID};
