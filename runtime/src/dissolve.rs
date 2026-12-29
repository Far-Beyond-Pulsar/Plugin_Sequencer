//! The dissolve a sequence shows, written into the world's view transition.
//! Only the dissolve is changed: a fade someone else set stays.

use pulsar_scene_model::view_transition::{set_view_transition, view_transition};
use pulsar_scenedb::World;

/// Mix `weight` of the picture captured for `hold` over `world`'s view.
pub fn set(world: &mut World, weight: f32, hold: u64) {
    let mut transition = view_transition(world);
    transition.dissolve = weight;
    transition.hold = hold;
    set_view_transition(world, transition);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use engine_backend::scene::{new_scene, SceneWorldExt, SpawnObject};
    use pulsar_scene_model::view_transition::view_transition;
    use sequencer_format::{Sequence, Target, TICKS_PER_SECOND};

    use crate::director::PlayOptions;
    use crate::session::{advance, with_playback};

    #[test]
    fn playing_into_a_dissolving_shot_writes_the_world_s_transition_and_clears_it() {
        let mut scene = new_scene();
        let world = &mut scene.world;
        for id in ["a", "b"] {
            world
                .spawn_object(SpawnObject::new(id).with_id(id))
                .unwrap();
        }
        let mut sequence = Sequence::new("cuts");
        sequence.duration = 4 * TICKS_PER_SECOND;
        let a = sequence.add_binding("A", Target::Object("a".into()));
        let b = sequence.add_binding("B", Target::Object("b".into()));
        sequence.punch_camera(0, a);
        sequence.punch_camera(TICKS_PER_SECOND, b);
        let shot = sequence.shots[1].id;
        sequence.set_dissolve(shot, TICKS_PER_SECOND);
        with_playback(world, |p| {
            p.director
                .play(Arc::new(sequence), PlayOptions::default(), "test")
                .unwrap()
        });

        advance(world, 0.0);
        assert_eq!(view_transition(world).dissolve, 0.0);
        advance(world, 1.0);
        let start = view_transition(world);
        assert_eq!(start.dissolve, 1.0, "with the switch of view");
        advance(world, 0.5);
        let half = view_transition(world);
        assert_eq!((half.dissolve, half.hold), (0.5, start.hold));
        advance(world, 1.0);
        assert_eq!(view_transition(world).dissolve, 0.0);
    }
}
