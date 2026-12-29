//! Spawned bindings: each play makes its own object and removes it however it
//! ends.

use std::collections::{BTreeMap, BTreeSet};

use sequencer_format::{Id, Spawnable};

use super::{Notice, PlayId, Stage};

/// What became of a spawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpawnState {
    /// The object is there under the id that was asked for.
    Ready,
    /// Its class is still being read; ask again.
    Loading,
    Failed(String),
}

/// The stable id of the object play `play` makes for `binding`: the same after
/// a saved game resumes it.
pub fn spawned_id(play: PlayId, binding: Id) -> String {
    format!("sequence-spawn:{play}:{binding}")
}

/// Make one spawned binding's object, if it can be made now.
#[expect(clippy::too_many_arguments)]
pub(super) fn bind(
    stage: &mut dyn Stage,
    (play, sequence): (PlayId, &str),
    (binding, name): (Id, &str),
    spawn: &Spawnable,
    objects: &mut BTreeMap<Id, String>,
    spawned: &mut BTreeSet<String>,
    missing: &mut BTreeSet<Id>,
    notices: &mut Vec<Notice>,
) {
    if missing.contains(&binding) {
        return;
    }
    let object = spawned_id(play, binding);
    match stage.spawn(&object, name, spawn) {
        SpawnState::Ready => {
            spawned.insert(object.clone());
            objects.insert(binding, object);
        }
        SpawnState::Loading => {}
        SpawnState::Failed(error) => {
            missing.insert(binding);
            notices.push(Notice {
                key: format!("spawn:{sequence}:{name}"),
                message: format!("`{sequence}`: `{name}` was not spawned: {error}"),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sequencer_format::{Sequence, Value, TICKS_PER_SECOND};

    use super::*;
    use crate::director::{Director, PlayOptions, PropertyRef};

    #[derive(Default)]
    struct Made(Vec<String>, bool);

    impl Stage for Made {
        fn resolve(&self, _: &str) -> Option<String> {
            None
        }
        fn read(&self, _: &PropertyRef) -> Option<Value> {
            None
        }
        fn write(&mut self, _: &PropertyRef, _: &Value) -> Result<(), String> {
            Ok(())
        }
        fn call(&mut self, _: &str, _: &str, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn set_view(&mut self, _: Option<&str>) {}
        fn spawn(&mut self, object: &str, _: &str, _: &Spawnable) -> SpawnState {
            if !self.1 {
                return SpawnState::Loading;
            }
            self.0.push(object.to_owned());
            SpawnState::Ready
        }
        fn despawn(&mut self, object: &str) {
            self.0.retain(|held| held != object);
        }
    }

    #[test]
    fn a_spawned_object_is_removed_however_the_play_ends() {
        let mut sequence = Sequence::new("s");
        sequence.duration = TICKS_PER_SECOND;
        sequence.add_spawned("Door", Spawnable::of_class("Door"));
        let sequence = Arc::new(sequence);
        type End = fn(&mut Director, PlayId);
        let ends: [End; 3] = [
            |d, id| d.stop(id),
            |d, id| d.skip(id),
            |d, id| d.seek(id, 1.0),
        ];
        for end in ends {
            let mut director = Director::default();
            let mut stage = Made::default();
            let id = director
                .play(sequence.clone(), PlayOptions::default(), "test")
                .unwrap();
            director.advance(&mut stage, 0.0);
            assert!(stage.0.is_empty(), "waits for the class");
            stage.1 = true;
            director.advance(&mut stage, 0.0);
            assert_eq!(stage.0.len(), 1);
            end(&mut director, id);
            director.advance(&mut stage, 0.5);
            assert!(stage.0.is_empty(), "{:?}", director.outcome(id));
            assert!(director.outcome(id).is_some());
        }
    }
}
