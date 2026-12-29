//! What playing sequences ask of the world besides its objects, held on an
//! entity of its own: the fade in the world's view transition, and time
//! dilation, the input lock and the hidden HUD as presentation requests. Each
//! request is withdrawn when no sequence asks for it any more.

use pulsar_scene_model::presentation::{self, HudHide, InputLock, TimeDilation};
use pulsar_scene_model::view_transition::{set_view_transition, view_transition};
use pulsar_scenedb::World;
use sequencer_format::Fade;

/// What is asked for now. The default asks for nothing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Staging {
    pub fade: Option<Fade>,
    pub dilation: Option<f32>,
    /// Input is locked but for these actions.
    pub lock_input: Option<Vec<String>>,
    pub hide_hud: bool,
}

#[derive(Default)]
struct Held {
    input: Option<(Vec<String>, InputLock)>,
    hud: Option<HudHide>,
    dilation: Option<TimeDilation>,
    faded: bool,
}

/// Have `world` hold exactly `wanted`.
pub fn set(world: &mut World, wanted: &Staging) {
    let holder = world.query::<&Held>().next().map(|(entity, _)| entity);
    let entity = match holder {
        Some(entity) => entity,
        None if *wanted == Staging::default() => return,
        None => {
            let entity = world.spawn();
            world.insert(entity, Held::default());
            entity
        }
    };
    let Some(mut held) = world
        .get_mut::<Held>(entity)
        .map(|mut h| std::mem::take(&mut *h))
    else {
        return;
    };

    // Only the fade is changed: a dissolve someone else set stays.
    if wanted.fade.is_some() || held.faded {
        let mut transition = view_transition(world);
        let fade = wanted.fade.unwrap_or(Fade {
            color: [0.0; 3],
            weight: 0.0,
        });
        transition.fade = fade.weight;
        transition.fade_color = fade.color;
        set_view_transition(world, transition);
        held.faded = wanted.fade.is_some();
    }
    match (wanted.dilation, &held.dilation) {
        (Some(factor), Some(guard)) => guard.set(factor),
        (Some(factor), None) => held.dilation = Some(presentation::of(world).dilate_time(factor)),
        (None, _) => held.dilation = None,
    }
    match &wanted.lock_input {
        Some(actions) if held.input.as_ref().is_none_or(|(had, _)| had != actions) => {
            let names: Vec<&str> = actions.iter().map(String::as_str).collect();
            // The new request before the old is dropped, so input is never
            // free in between.
            let lock = presentation::of(world).lock_input(&names);
            held.input = Some((actions.clone(), lock));
        }
        Some(_) => {}
        None => held.input = None,
    }
    if wanted.hide_hud && held.hud.is_none() {
        held.hud = Some(presentation::of(world).hide_hud());
    } else if !wanted.hide_hud {
        held.hud = None;
    }

    if let Some(mut slot) = world.get_mut::<Held>(entity) {
        *slot = held;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use engine_backend::scene::{new_scene, SceneWorldExt, SpawnObject};
    use pulsar_scene_model::presentation;
    use pulsar_scene_model::view_transition::view_transition;
    use pulsar_scene_model::ViewOverride;
    use sequencer_format::{Sequence, Target, Value, WorldTrack, TICKS_PER_SECOND};

    use crate::director::PlayOptions;
    use crate::session::{advance, with_playback};

    fn staged() -> Sequence {
        let mut s = Sequence::new("stage");
        s.duration = 4 * TICKS_PER_SECOND;
        let fade = s.add_world_track(WorldTrack::Fade);
        s.set_key(fade, 0, Value::Vector(vec![0.0, 0.0, 0.0, 1.0]));
        let time = s.add_world_track(WorldTrack::TimeDilation);
        s.set_key(time, 0, Value::Number(0.5));
        s.settings.lock_input = true;
        s.settings.hide_hud = true;
        s
    }

    #[test]
    fn a_sequence_stages_the_world_and_every_ending_releases_it() {
        for ending in ["finish", "skip", "stop"] {
            let mut scene = new_scene();
            let world = &mut scene.world;
            let id = with_playback(world, |p| {
                p.director
                    .play(Arc::new(staged()), PlayOptions::default(), "test")
                    .unwrap()
            });
            advance(world, 0.0);
            let held = presentation::get(world).unwrap();
            assert_eq!(view_transition(world).fade, 1.0);
            assert_eq!(held.time_scale(), 0.5);
            assert_eq!(held.input_passthrough().unwrap(), ["Skip"]);
            assert!(held.hud_hidden());
            match ending {
                "finish" => {
                    // The sequence's own dilation does not slow it.
                    advance(world, 2.0);
                    assert!(with_playback(world, |p| p.director.is_idle()));
                }
                "skip" => {
                    with_playback(world, |p| p.director.skip(id));
                    advance(world, 0.0);
                }
                _ => {
                    with_playback(world, |p| p.director.stop(id));
                    advance(world, 0.0);
                }
            }
            assert_eq!(view_transition(world).fade, 0.0, "{ending}");
            assert_eq!(held.time_scale(), 1.0, "{ending}");
            assert!(!held.input_locked() && !held.hud_hidden(), "{ending}");
        }
    }

    #[test]
    fn the_view_blends_in_from_gameplay_and_out_again() {
        let mut scene = new_scene();
        let world = &mut scene.world;
        let camera = world
            .spawn_object(SpawnObject::new("a").with_id("a"))
            .unwrap();
        let mut s = Sequence::new("blend");
        s.duration = 4 * TICKS_PER_SECOND;
        let a = s.add_binding("A", Target::Object("a".into()));
        s.punch_camera(0, a);
        s.settings.blend_in = 1.0;
        s.settings.blend_out = 1.0;
        s.settings.blend_curve = sequencer_format::BlendCurve::Linear;
        with_playback(world, |p| {
            p.director
                .play(Arc::new(s), PlayOptions::default(), "test")
                .unwrap()
        });
        let mut weight = |seconds| {
            advance(world, seconds);
            world.get::<ViewOverride>(camera).map(|v| v.weight)
        };
        assert_eq!(weight(0.0), Some(0.0));
        assert_eq!(weight(0.5), Some(0.5));
        assert_eq!(weight(1.0), Some(1.0));
        assert_eq!(weight(2.0), Some(0.5));
        assert_eq!(weight(1.0), None);
    }
}
