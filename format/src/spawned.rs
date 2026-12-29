//! Objects a sequence makes for itself: a binding that names a class, not an
//! object of the level. Whoever plays it spawns one and removes it when the
//! play ends.

use serde::{Deserialize, Serialize};

use crate::{Id, Sequence, Target};

/// What a spawned binding makes and where it first stands. Tracks on the
/// binding move it from there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spawnable {
    /// The class: its asset path in the project, or its name.
    pub class: String,
    pub position: [f64; 3],
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}

impl Default for Spawnable {
    fn default() -> Self {
        Self {
            class: String::new(),
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        }
    }
}

impl Spawnable {
    pub fn of_class(class: impl Into<String>) -> Self {
        Self {
            class: class.into(),
            ..Self::default()
        }
    }
}

impl Sequence {
    /// A new spawned binding, named `name` or the next free one.
    pub fn add_spawned(&mut self, name: &str, spawn: Spawnable) -> Id {
        let name = self.free_binding_name(name, None);
        self.add_binding(name, Target::Spawned(spawn))
    }

    /// The classes the sequence spawns, which a player loads before it starts.
    pub fn spawned_classes(&self) -> impl Iterator<Item = &str> {
        self.bindings.iter().filter_map(|b| match &b.target {
            Target::Spawned(spawn) => Some(spawn.class.as_str()),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spawned_binding_survives_the_file_and_gets_a_free_name() {
        let mut sequence = Sequence::new("s");
        let first = sequence.add_spawned("Door", Spawnable::of_class("Door"));
        let second = sequence.add_spawned("Door", Spawnable::of_class("Door"));
        assert_eq!(sequence.binding(first).unwrap().name, "Door");
        assert_eq!(sequence.binding(second).unwrap().name, "Door 2");
        let read = Sequence::from_json(sequence.to_json().unwrap().as_bytes()).unwrap();
        assert_eq!(read, sequence);
        assert_eq!(read.spawned_classes().count(), 2);
    }
}
