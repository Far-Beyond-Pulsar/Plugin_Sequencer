//! Playing sequences (`pulsar.sequencer`): what a game links.
//!
//! - [`director`]: which sequences play, interruption, layering, restore.
//! - [`world`]: the director's hands on a SceneDB world.
//! - [`session`]: the director per session, its frame system and calls.
//! - [`events`]: the game events a sequence raises.
//! - [`component`]: the optional "play on level start" component.
//! - [`script`]: the `sequence::*` script functions.

pub mod clip_stage;
pub mod component;
pub mod director;
pub mod dissolve;
pub mod events;
mod loader;
pub mod movie;
pub mod net;
pub mod read_ahead;
pub mod script;
pub mod session;
pub mod spawned;
pub mod staging;
pub mod state;
pub mod world;

pub use component::{RoleBinding, SequencePlayerComponent};
pub use director::{Director, Outcome, PlayId, PlayOptions, Signal, SignalKind, Stage};
