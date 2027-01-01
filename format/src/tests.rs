use std::collections::{BTreeMap, BTreeSet};

use super::*;

const S: Tick = TICKS_PER_SECOND;

fn with_track() -> (Sequence, Id) {
    let mut seq = Sequence::new("test");
    let door = seq.add_binding("Door", Target::Object("door".into()));
    let track = seq.add_track(
        door,
        TrackData::Property {
            component: TRANSFORM.into(),
            property: "rotation".into(),
            keys: Vec::new(),
        },
    );
    (seq, track)
}

fn ids(id: Id) -> BTreeSet<Id> {
    BTreeSet::from([id])
}

fn keys(seq: &Sequence, track: Id) -> &[Key] {
    match &seq.track(track).unwrap().data {
        TrackData::Property { keys, .. } => keys,
        _ => panic!("not a property track"),
    }
}

#[test]
fn interpolation_shapes_hit_their_keys_and_differ_between() {
    let (mut seq, track) = with_track();
    let a = seq.set_key(track, 0, Value::Number(0.0)).unwrap();
    seq.set_key(track, 4 * S, Value::Number(10.0)).unwrap();
    for (interp, quarter) in [
        (Interp::Linear, 2.5),
        (Interp::Ease, 1.5625),
        (Interp::Step, 0.0),
    ] {
        seq.set_interp(&ids(a), interp);
        let k = keys(&seq, track);
        assert_eq!(evaluate(k, S), Some(Value::Number(quarter)), "{interp:?}");
        assert_eq!(evaluate(k, -S), Some(Value::Number(0.0)));
        assert_eq!(evaluate(k, 9 * S), Some(Value::Number(10.0)));
    }
}

#[test]
fn vectors_blend_per_channel_and_text_holds() {
    let (mut seq, track) = with_track();
    seq.set_key(track, 0, Value::Vector(vec![0.0, 2.0, 4.0]));
    let k = seq
        .set_key(track, 2 * S, Value::Vector(vec![2.0, 2.0, 0.0]))
        .unwrap();
    seq.set_interp(&ids(k), Interp::Linear);
    let first = keys(&seq, track)[0].id;
    seq.set_interp(&ids(first), Interp::Linear);
    assert_eq!(
        evaluate(keys(&seq, track), S),
        Some(Value::Vector(vec![1.0, 2.0, 2.0]))
    );
    let (mut seq, track) = with_track();
    seq.set_key(track, 0, Value::Text("a".into()));
    seq.set_key(track, S, Value::Text("b".into()));
    assert_eq!(
        evaluate(keys(&seq, track), S - 1),
        Some(Value::Text("a".into()))
    );
}

#[test]
fn moving_a_key_onto_another_replaces_it() {
    let (mut seq, track) = with_track();
    let a = seq.set_key(track, 0, Value::Number(1.0)).unwrap();
    seq.set_key(track, S, Value::Number(2.0));
    seq.move_keys(&ids(a), S);
    assert_eq!(keys(&seq, track).len(), 1);
    assert_eq!(keys(&seq, track)[0].value, Value::Number(1.0));
}

#[test]
fn live_switching_cuts_merges_and_covers_the_whole_sequence() {
    let (mut seq, _) = with_track();
    let a = seq.add_binding("A", Target::Object("a".into()));
    let b = seq.add_binding("B", Target::Object("b".into()));
    seq.punch_camera(3 * S, a);
    assert_eq!(seq.shots[0].start, 0, "the first cut covers the start");
    seq.punch_camera(3 * S, b);
    seq.punch_camera(6 * S, a);
    assert_eq!(seq.shots.len(), 3);
    assert_eq!(seq.shot_at(4 * S).unwrap().camera, b);
    // Cutting the middle shot back to A leaves one shot.
    seq.punch_camera(3 * S, a);
    assert_eq!(seq.shots.len(), 1);
}

#[test]
fn rolling_a_cut_keeps_both_shots_at_least_a_frame() {
    let (mut seq, _) = with_track();
    let a = seq.add_binding("A", Target::Object("a".into()));
    let b = seq.add_binding("B", Target::Object("b".into()));
    seq.punch_camera(0, a);
    seq.punch_camera(5 * S, b);
    seq.roll_cut(1, -S);
    assert_eq!(seq.shots[1].start, seq.ticks_per_frame());
    seq.roll_cut(1, 100 * S);
    assert_eq!(seq.shots[1].start, seq.duration - seq.ticks_per_frame());
}

#[test]
fn a_saved_sequence_loads_the_same_and_keeps_allocating_fresh_ids() {
    let (mut seq, track) = with_track();
    seq.set_key(track, S, Value::Bool(true));
    seq.add_marker(S, "here");
    let mut loaded = Sequence::from_json(seq.to_json().unwrap().as_bytes()).unwrap();
    assert_eq!(loaded, seq);
    assert_eq!(loaded.alloc_id(), seq.alloc_id());
}

#[test]
fn timecode_and_snapping_follow_the_rate() {
    let mut seq = Sequence::new("t");
    assert_eq!(seq.timecode(61 * S + S / 2), "00:01:01:12");
    seq.fps = 30;
    assert_eq!(seq.snap(S / 30 + 10), S / 30);
}

#[test]
fn offsetting_a_key_changes_one_channel_and_leaves_text_alone() {
    let (mut seq, track) = with_track();
    let a = seq
        .set_key(track, 0, Value::Vector(vec![1.0, 2.0, 3.0]))
        .unwrap();
    seq.offset_keys(&ids(a), 1, 10.0);
    assert_eq!(
        keys(&seq, track)[0].value,
        Value::Vector(vec![1.0, 12.0, 3.0])
    );
    assert_eq!(
        Value::Text("x".into()).offset(0, 1.0),
        Value::Text("x".into())
    );
}

#[test]
fn sub_sequences_flatten_at_their_offset_and_cycles_end() {
    let (mut parent, _) = with_track();
    let cam = parent.add_binding("Main", Target::Object("main".into()));
    parent.punch_camera(0, cam);
    parent
        .subsequences
        .push(SubSequence::new(100, "child", 2 * S));
    let mut load = |path: &str| {
        let (mut child, track) = with_track();
        child.duration = 3 * S;
        child.set_key(track, S, Value::Number(1.0));
        let close = child.add_binding("Close", Target::Object("close".into()));
        child.punch_camera(0, close);
        if path == "loop" {
            child.subsequences.push(SubSequence::new(101, "loop", 0));
        }
        Ok(child)
    };
    let (flat, problems) = parent.flatten(&mut load);
    assert!(problems.is_empty());
    let nested = flat.tracks.last().unwrap();
    assert_eq!(nested.window, Some((2 * S, 5 * S)));
    assert!(!nested.active_at(S));
    let TrackData::Property { keys, .. } = &nested.data else {
        panic!("a property track");
    };
    assert_eq!(keys[0].t, 3 * S);
    // The child cuts inside its span, then the parent's camera resumes.
    let cameras: Vec<_> = flat.shots.iter().map(|s| (s.start, s.camera)).collect();
    assert_eq!(cameras.len(), 3);
    assert_eq!(
        (cameras[0].1, cameras[1].0, cameras[2]),
        (cam, 2 * S, (5 * S, cam))
    );
    // The same "Door" binding is shared, not duplicated.
    assert_eq!(flat.bindings.iter().filter(|b| b.name == "Door").count(), 1);

    parent.subsequences[0].path = "loop".into();
    let (_, problems) = parent.flatten(&mut load);
    assert_eq!(problems.len(), 1);
}

#[test]
fn a_sequence_that_names_itself_many_times_is_read_a_bounded_number_of_times() {
    let mut parent = Sequence::new("s");
    parent.subsequences.push(SubSequence::new(1, "loop", 0));
    let mut reads = 0;
    let (_, problems) = parent.flatten(&mut |_| {
        reads += 1;
        let mut child = Sequence::new("loop");
        for id in 0..50 {
            child.subsequences.push(SubSequence::new(id, "loop", 0));
        }
        Ok(child)
    });
    assert_eq!(reads, crate::nest::MAX_INCLUDED);
    assert!(!problems.is_empty());
}

#[test]
fn the_level_changes_freely_until_there_is_content() {
    let mut seq = Sequence::new("s");
    assert!(seq.set_level("maps/a.level"));
    assert!(seq.set_level("maps/b.level"));
    seq.add_binding("Door", Target::Object("door".into()));
    assert!(seq.level_locked());
    assert!(!seq.set_level("maps/a.level"));
    assert_eq!(seq.level.as_deref(), Some("maps/b.level"));
    let json = seq.to_json().unwrap();
    assert_eq!(Sequence::from_json(json.as_bytes()).unwrap(), seq);
    seq.bindings.clear();
    assert!(seq.set_level("maps/a.level"));
}

#[test]
fn punching_a_camera_leaves_splits_elsewhere() {
    let mut seq = Sequence::new("cuts");
    let a = seq.add_binding("A", Target::Object("a".into()));
    let b = seq.add_binding("B", Target::Object("b".into()));
    seq.punch_camera(0, a);
    seq.split_shot(2 * S);
    seq.punch_camera(6 * S, b);
    let cuts = |seq: &Sequence| -> Vec<(Tick, Id)> {
        seq.shots.iter().map(|s| (s.start, s.camera)).collect()
    };
    assert_eq!(cuts(&seq), [(0, a), (2 * S, a), (6 * S, b)]);
    // Retargeting a cut to its neighbour's camera joins just those two.
    seq.punch_camera(6 * S, a);
    assert_eq!(cuts(&seq), [(0, a), (2 * S, a)]);
    // A new cut absorbs a following shot of the same camera.
    seq.punch_camera(6 * S, b);
    seq.punch_camera(4 * S, b);
    assert_eq!(cuts(&seq), [(0, a), (2 * S, a), (4 * S, b)]);
}

#[test]
fn keying_a_missing_track_or_an_existing_key_allocates_nothing() {
    let (mut seq, track) = with_track();
    seq.set_key(track, 0, Value::Number(1.0));
    let before = seq.clone();
    seq.set_key(track, 0, Value::Number(1.0));
    assert!(seq.set_key(9999, 0, Value::Number(1.0)).is_none());
    assert_eq!(seq, before);
}

#[derive(Default)]
struct Level(BTreeMap<&'static str, Value>);

impl Values<&'static str> for Level {
    fn read(&self, key: &&'static str) -> Option<Value> {
        self.0.get(key).cloned()
    }
    fn write(&mut self, key: &&'static str, value: &Value) -> Result<(), String> {
        self.0.insert(key, value.clone());
        Ok(())
    }
}

#[test]
fn a_preview_gives_back_its_own_poses_and_keeps_what_others_wrote() {
    let number = Value::Number;
    let mut level = Level::default();
    level.0.insert("moved", number(0.0));
    level.0.insert("left", number(0.0));
    let pose = || BTreeMap::from([("moved", number(7.0)), ("left", number(7.0))]);
    let mut posed = Posed::default();
    posed.pose(pose(), &mut level);
    level.0.insert("moved", number(3.0));
    posed.give_back(|_| true, &mut level);
    assert_eq!(level.0["moved"], number(3.0), "the user's move");
    assert_eq!(level.0["left"], number(0.0), "the pose");

    // Posed again over an edit made while held, the edit is what comes back.
    posed.pose(pose(), &mut level);
    level.0.insert("moved", number(4.0));
    posed.pose(pose(), &mut level);
    assert_eq!(level.0["moved"], number(7.0));
    posed.give_back(|key| *key == "moved", &mut level);
    assert_eq!(level.0["moved"], number(4.0));
    assert!(posed.holds(|key| *key == "left"));
}

#[test]
fn a_sub_sequence_that_ended_holds_what_it_wrote_last() {
    let mut parent = Sequence::new("parent");
    parent
        .subsequences
        .push(SubSequence::new(100, "child", 2 * S));
    let (flat, problems) = parent.flatten(&mut |_| {
        let (mut child, track) = with_track();
        child.duration = 2 * S;
        child.set_key(track, 0, Value::Number(1.0));
        child.set_key(track, 2 * S, Value::Number(5.0));
        Ok(child)
    });
    assert!(problems.is_empty());
    let at = |t| flat.values_at(t).pop().map(|v| v.value);
    assert_eq!(at(S), None);
    assert_eq!(at(2 * S), Some(Value::Number(1.0)));
    assert_eq!(at(9 * S), Some(Value::Number(5.0)));
    assert!(parent.tracks.is_empty(), "the asset is as it was");
}

#[test]
fn a_version_1_file_reads_unchanged_and_is_saved_as_the_current_version() {
    let old = br#"{"version":1,"name":"Old","fps":30,"duration":96000,
        "bindings":[{"id":1,"name":"Door","target":{"Object":"door"}}],
        "tracks":[{"id":2,"binding":1,"data":{"Property":{"component":"Transform",
            "property":"rotation","keys":[{"id":3,"t":48000,"value":{"Number":4.0}}]}}}],
        "markers":[{"id":4,"t":0,"name":"m"}]}"#;
    let read = Sequence::from_json(old).unwrap();
    assert_eq!(read.version, VERSION);
    assert_eq!(
        (read.name.as_str(), read.fps, read.duration),
        ("Old", 30, 2 * S)
    );
    assert_eq!(read.bindings.len(), 1);
    assert_eq!(keys(&read, 2)[0].value, Value::Number(4.0));
    assert_eq!(read.markers[0].name, "m");
    let saved = read.to_json().unwrap();
    assert!(saved.contains("\"version\": 2"));
    assert_eq!(Sequence::from_json(saved.as_bytes()).unwrap(), read);
}

#[test]
fn a_newer_or_unversioned_file_is_refused() {
    // Whatever shape a newer version has, the version is what is reported.
    let newer = Sequence::from_json(br#"{"version":99,"tracks":7}"#).unwrap_err();
    assert!(newer.contains("newer"), "{newer}");
    assert!(Sequence::from_json(br#"{"name":"x"}"#).is_err());
    assert!(Sequence::from_json(br#"{"version":0}"#).is_err());
    assert!(Sequence::from_json(b"[]").is_err());
}

#[test]
fn removing_a_binding_takes_its_tracks_and_cuts_unless_a_track_is_locked() {
    let (mut seq, track) = with_track();
    let door = seq.bindings[0].id;
    let camera = seq.add_binding("A", Target::Object("a".into()));
    seq.punch_camera(0, camera);
    seq.punch_camera(5 * S, door);
    seq.tracks[0].locked = true;
    seq.remove_bindings(&ids(door));
    assert!(seq.binding(door).is_some() && seq.track(track).is_some());
    seq.remove_tracks(&ids(track));
    assert!(seq.track(track).is_some(), "a locked track stays");
    seq.tracks[0].locked = false;
    seq.remove_bindings(&ids(camera));
    let cuts: Vec<_> = seq.shots.iter().map(|s| (s.start, s.camera)).collect();
    assert_eq!(cuts, [(0, door)]);
    seq.remove_bindings(&ids(door));
    assert!(seq.tracks.is_empty() && seq.shots.is_empty());
}

#[test]
fn flattening_honours_offset_length_and_rate() {
    let mut child = Sequence::new("child");
    child.duration = 8 * S;
    let a = child.add_binding("Door", Target::Object("door".into()));
    let b = child.add_binding("Lamp", Target::Object("lamp".into()));
    let track = child.add_track(
        a,
        TrackData::Property {
            component: "Transform".into(),
            property: "position".into(),
            keys: Vec::new(),
        },
    );
    for second in [0, 4, 8] {
        child.set_key(track, second * S, Value::Number(second as f64));
    }
    for second in [1, 3, 7] {
        child.add_marker(second * S, second.to_string());
    }
    child.punch_camera(0, a);
    child.punch_camera(4 * S, b);

    let mut parent = Sequence::new("parent");
    let id = parent.add_subsequence("child", 2 * S);
    // Seconds 2 to 6 of the file, twice as fast: two seconds here.
    let sub = &mut parent.subsequences[0];
    (sub.offset, sub.rate, sub.length) = (2 * S, 2.0, Some(2 * S));
    assert_eq!(sub.id, id);
    let (flat, problems) = parent.flatten(&mut |_| Ok(child.clone()));
    assert!(problems.is_empty());
    let nested = &flat.tracks[0];
    assert_eq!(nested.window, Some((2 * S, 4 * S)));
    // Times 2 s and 6 s of the file show at the edges.
    let at = |t| match &nested.data {
        TrackData::Property { keys, .. } => evaluate(keys, t).unwrap(),
        _ => panic!("a property track"),
    };
    let file = |t| match &child.tracks[0].data {
        TrackData::Property { keys, .. } => evaluate(keys, t).unwrap(),
        _ => panic!("a property track"),
    };
    assert_eq!(at(2 * S), file(2 * S));
    assert_eq!(at(3 * S), file(4 * S));
    assert_eq!(at(4 * S), file(6 * S));
    let markers: Vec<_> = flat
        .markers
        .iter()
        .map(|m| (m.t, m.name.as_str()))
        .collect();
    assert_eq!(markers, [(2 * S + S / 2, "3")]);
    let door = flat.bindings.iter().find(|b| b.name == "Door").unwrap().id;
    let lamp = flat.bindings.iter().find(|b| b.name == "Lamp").unwrap().id;
    let cuts: Vec<_> = flat.shots.iter().map(|s| (s.start, s.camera)).collect();
    assert_eq!(cuts, [(2 * S, door), (3 * S, lamp)]);
}

#[test]
fn roles_keep_unique_names_and_take_a_default() {
    let mut sequence = Sequence::new("roles");
    let hero = sequence.add_role("Role");
    let other = sequence.add_role("Role");
    assert_eq!(sequence.binding(other).unwrap().name, "Role 2");
    sequence.rename_binding(hero, "  Hero ");
    sequence.rename_binding(other, "Hero");
    sequence.rename_binding(other, "  ");
    assert_eq!(sequence.binding(other).unwrap().name, "Hero 2");
    let target = Target::Role {
        default: Some("knight".into()),
    };
    sequence.set_target(hero, target.clone());
    assert_eq!(sequence.binding(hero).unwrap().target, target);
}

#[test]
fn a_file_of_numbers_no_editor_makes_does_not_panic() {
    let mut sequence = Sequence::new("hostile");
    sequence.fps = 4_000_000_000;
    let read = Sequence::from_json(sequence.to_json().unwrap().as_bytes()).unwrap();
    assert!(read.ticks_per_frame() >= 1);
    read.timecode(read.duration);
    read.snap(read.duration);

    sequence.next_id = u32::MAX;
    assert!(Sequence::from_json(sequence.to_json().unwrap().as_bytes()).is_err());
    sequence.next_id = 0;
    sequence.duration = i64::MAX;
    assert!(Sequence::from_json(sequence.to_json().unwrap().as_bytes()).is_err());
}

#[test]
fn damaged_copies_of_a_sequence_and_a_queue_never_crash_the_reader() {
    let (mut seq, track) = with_track();
    seq.set_key(track, 0, Value::Number(0.0)).unwrap();
    seq.set_key(track, 4 * S, Value::Number(10.0)).unwrap();
    let valid = seq.to_json().unwrap().into_bytes();
    assert!(Sequence::from_json(&valid).is_ok());
    let mut damaged = pulsar_fuzz::json(&valid);
    damaged.extend(pulsar_fuzz::bytes(&valid, 200));
    pulsar_fuzz::survives(&damaged, |file| {
        if let Ok(seq) = Sequence::from_json(file) {
            let _ = seq.to_json();
        }
    });

    let mut queue = queue::RenderQueue::default();
    queue.entries.push(queue::RenderEntry::new("a.sequence"));
    let valid = queue.to_json().unwrap().into_bytes();
    let mut damaged = pulsar_fuzz::json(&valid);
    damaged.extend(pulsar_fuzz::bytes(&valid, 100));
    pulsar_fuzz::survives(&damaged, |file| {
        if let Ok(queue) = queue::RenderQueue::from_json(file) {
            for entry in &queue.entries {
                let _ = (entry.name(), entry.check());
            }
        }
    });
}
