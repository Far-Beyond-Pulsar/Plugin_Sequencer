use std::sync::Arc;

use engine_backend::scene::{new_scene, SpawnObject};
use pulsar_class::replication::mirror_server;
use pulsar_scene_model::{SceneWorldExt, Transform, ViewOverride};
use pulsar_scenedb::{Entity, World};
use sequencer_format::{Sequence, Target, TrackData, Value, TICKS_PER_SECOND, TRANSFORM};

use super::*;
use crate::session::advance;

const PATH: &str = "intro.sequence";

/// Four seconds moving `cube` from 0 to 4, cut to it.
fn sequence() -> Arc<Sequence> {
    let mut sequence = Sequence::new("intro");
    sequence.duration = 4 * TICKS_PER_SECOND;
    let cube = sequence.add_binding("Cube", Target::Object("cube".into()));
    let track = sequence.add_track(
        cube,
        TrackData::Property {
            component: TRANSFORM.into(),
            property: "position".into(),
            keys: Vec::new(),
        },
    );
    sequence.set_key(track, 0, Value::Vector(vec![0.0, 0.0, 0.0]));
    sequence.set_key(track, sequence.duration, Value::Vector(vec![4.0, 0.0, 0.0]));
    sequence.punch_camera(0, cube);
    Arc::new(sequence)
}

fn world() -> (pulsar_scenedb::SceneDb, Entity) {
    let mut scene = new_scene();
    let cube = scene
        .world
        .spawn_object(SpawnObject::new("Cube").with_id("cube"))
        .unwrap();
    (scene, cube)
}

fn said(world: &World, anew: bool) -> Vec<(u64, Vec<u8>)> {
    let mut said = Vec::new();
    news(world, anew, &mut |key, bytes| said.push((key, bytes)));
    said
}

#[test]
fn a_late_player_plays_the_server_s_sequence_from_where_it_is() {
    let (mut server, _) = world();
    let (mut client, cube) = world();
    mirror_server(&mut client.world, 1);
    with_playback(&mut client.world, |p| p.cache_asset(PATH, sequence()));
    let id = with_playback(&mut server.world, |p| {
        let options = PlayOptions {
            source: PATH.into(),
            ..PlayOptions::default()
        };
        p.director.play(sequence(), options, "test").unwrap()
    });
    advance(&mut server.world, 0.0);
    let first = said(&server.world, false);
    assert_eq!(first.len(), 2, "the clock and the play");
    advance(&mut server.world, 2.0);
    let second = said(&server.world, false);
    assert_eq!(
        second.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
        [CLOCK],
        "an unchanged play is not said again"
    );
    // Who joins now gets the newest of each key.
    for (key, bytes) in [&second[0], &first[1]] {
        assert_eq!(hear(&mut client.world, *key, bytes), Ok(true));
    }
    advance(&mut client.world, 0.0);
    let x = |world: &World| world.get::<Transform>(cube).unwrap().load().position[0];
    assert!((x(&client.world) - 2.0).abs() < 0.01);
    assert!(client.world.get::<ViewOverride>(cube).is_some());

    with_playback(&mut server.world, |p| p.director.stop(id));
    advance(&mut server.world, 0.0);
    for (key, bytes) in said(&server.world, false) {
        hear(&mut client.world, key, &bytes).unwrap();
    }
    advance(&mut client.world, 0.0);
    assert!(client.world.get::<ViewOverride>(cube).is_none());
}

#[test]
fn only_players_are_told() {
    let (mut server, _) = world();
    assert!(hear(&mut server.world, CLOCK, &[0; 8]).is_err());
}

/// Counts the event methods called.
#[derive(Default)]
struct Calls(usize);

impl crate::director::Stage for Calls {
    fn resolve(&self, object: &str) -> Option<String> {
        Some(object.to_owned())
    }
    fn read(&self, _: &crate::director::PropertyRef) -> Option<Value> {
        None
    }
    fn write(&mut self, _: &crate::director::PropertyRef, _: &Value) -> Result<(), String> {
        Ok(())
    }
    fn call(&mut self, _: &str, _: &str, _: &str) -> Result<(), String> {
        self.0 += 1;
        Ok(())
    }
    fn set_view(&mut self, _: Option<&str>) {}
}

#[test]
fn a_followed_play_calls_no_event_method() {
    let mut sequence = Sequence::new("events");
    let cube = sequence.add_binding("Cube", Target::Object("cube".into()));
    let track = sequence.add_track(cube, TrackData::Events(Vec::new()));
    let event = sequence.alloc_id();
    if let Some(found) = sequence.tracks.iter_mut().find(|t| t.id == track) {
        found.data = TrackData::Events(vec![sequencer_format::EventKey {
            id: event,
            t: 0,
            component: "Door".into(),
            method: "open".into(),
            required: true,
        }]);
    }
    let sequence = Arc::new(sequence);
    let called = |follows_server| {
        let mut director = crate::director::Director::default();
        let options = PlayOptions {
            follows_server,
            ..PlayOptions::default()
        };
        director.play(sequence.clone(), options, "test").unwrap();
        let mut calls = Calls::default();
        director.advance(&mut calls, 0.0);
        calls.0
    };
    assert_eq!((called(false), called(true)), (1, 0));
}
