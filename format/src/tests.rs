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

fn keys(seq: &Sequence, track: Id) -> &[Key] {
    match &seq.track(track).unwrap().data {
        TrackData::Property { keys, .. } => keys,
        TrackData::Events(_) => panic!("not a property track"),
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
        seq.set_interp(&[a], interp);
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
    seq.set_interp(&[k], Interp::Linear);
    let first = keys(&seq, track)[0].id;
    seq.set_interp(&[first], Interp::Linear);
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
    seq.move_keys(&[a], S);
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
    seq.offset_keys(&[a], 1, 10.0);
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
    parent.subsequences.push(SubSequence {
        id: 100,
        path: "child".into(),
        start: 2 * S,
    });
    let mut load = |path: &str| {
        let (mut child, track) = with_track();
        child.duration = 3 * S;
        child.set_key(track, S, Value::Number(1.0));
        let close = child.add_binding("Close", Target::Object("close".into()));
        child.punch_camera(0, close);
        if path == "loop" {
            child.subsequences.push(SubSequence {
                id: 101,
                path: "loop".into(),
                start: 0,
            });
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
