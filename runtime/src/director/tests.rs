use sequencer_format::{EventKey, Sequence, Target, TrackData, TICKS_PER_SECOND};

use super::*;

const S: Tick = TICKS_PER_SECOND;

#[derive(Default)]
struct Fake {
    values: BTreeMap<PropertyRef, Value>,
    calls: Vec<String>,
    view: Option<String>,
    /// Whether the object `gone` has turned up.
    arrived: bool,
}

fn door() -> PropertyRef {
    PropertyRef {
        object: "door".into(),
        component: "Door".into(),
        property: "angle".into(),
    }
}

impl Fake {
    fn new() -> Self {
        let mut fake = Self::default();
        fake.values.insert(door(), Value::Number(5.0));
        fake
    }

    fn angle(&self) -> f64 {
        self.values[&door()].channels()[0]
    }
}

impl Stage for Fake {
    fn resolve(&self, object: &str) -> Option<String> {
        match object {
            "gone" => self.arrived.then(|| "door".into()),
            object => Some(object.into()),
        }
    }
    fn read(&self, property: &PropertyRef) -> Option<Value> {
        self.values.get(property).cloned()
    }
    fn write(&mut self, property: &PropertyRef, value: &Value) -> Result<(), String> {
        self.values.insert(property.clone(), value.clone());
        Ok(())
    }
    fn call(&mut self, object: &str, _: &str, method: &str) -> Result<(), String> {
        self.calls.push(format!("{object}.{method}"));
        Ok(())
    }
    fn set_view(&mut self, object: Option<&str>) {
        self.view = object.map(str::to_owned);
    }
}

/// Four seconds: the door goes from 0 to `end`, `open` (required) at 3 s and
/// `creak` (optional) at 1 s, through a camera.
fn sequence(name: &str, end: f64, edit: impl FnOnce(&mut Sequence)) -> Arc<Sequence> {
    let mut seq = Sequence::new(name);
    seq.duration = 4 * S;
    let object = seq.add_binding("Door", Target::Object("door".into()));
    let camera = seq.add_binding("Cam", Target::Object(format!("{name}-cam")));
    let track = seq.add_track(
        object,
        TrackData::Property {
            component: "Door".into(),
            property: "angle".into(),
            keys: Vec::new(),
        },
    );
    let a = seq.set_key(track, 0, Value::Number(0.0)).unwrap();
    seq.set_key(track, 4 * S, Value::Number(end));
    seq.set_interp(
        &std::collections::BTreeSet::from([a]),
        sequencer_format::Interp::Linear,
    );
    let events = [(S, "creak", false), (3 * S, "open", true)]
        .map(|(t, method, required)| EventKey {
            id: seq.alloc_id(),
            t,
            component: "Door".into(),
            method: method.into(),
            required,
        })
        .to_vec();
    seq.add_track(object, TrackData::Events(events));
    seq.punch_camera(0, camera);
    edit(&mut seq);
    Arc::new(seq)
}

fn play(director: &mut Director, seq: Arc<Sequence>) -> PlayId {
    director.play(seq, PlayOptions::default(), "test").unwrap()
}

/// The first advance starts at zero; each later one moves the playhead.
fn run(director: &mut Director, stage: &mut Fake, seconds: f64) {
    director.advance(stage, seconds);
}

#[test]
fn a_sequence_drives_its_property_camera_and_events_then_finishes() {
    let (mut d, mut s) = (Director::default(), Fake::new());
    let id = play(&mut d, sequence("a", 80.0, |_| {}));
    run(&mut d, &mut s, 0.0);
    assert_eq!(s.view.as_deref(), Some("a-cam"));
    assert_eq!(s.angle(), 0.0);
    run(&mut d, &mut s, 2.0);
    assert_eq!(s.angle(), 40.0);
    assert_eq!(s.calls, ["door.creak"]);
    run(&mut d, &mut s, 10.0);
    assert_eq!(s.angle(), 80.0, "holds the end state");
    assert_eq!(s.calls, ["door.creak", "door.open"]);
    assert_eq!(s.view, None, "the view is given back");
    assert_eq!(d.outcome(id), Some(Outcome::Finished));
    assert!(d.is_idle());
}

#[test]
fn restore_at_end_puts_back_what_was_there() {
    let (mut d, mut s) = (Director::default(), Fake::new());
    play(
        &mut d,
        sequence("a", 80.0, |q| q.settings.restore_at_end = true),
    );
    run(&mut d, &mut s, 0.0);
    run(&mut d, &mut s, 10.0);
    assert_eq!(s.angle(), 5.0);
}

#[test]
fn a_new_exclusive_sequence_interrupts_and_required_events_still_fire() {
    let (mut d, mut s) = (Director::default(), Fake::new());
    let first = play(&mut d, sequence("gate", 80.0, |_| {}));
    run(&mut d, &mut s, 0.0);
    let second = play(&mut d, sequence("b", 20.0, |_| {}));
    let notices = d.take_notices();
    assert_eq!(notices.len(), 1);
    assert!(notices[0]
        .message
        .contains("`b` (from test) interrupted `gate`"));
    run(&mut d, &mut s, 0.5);
    assert_eq!(d.outcome(first), Some(Outcome::Interrupted));
    assert_eq!(s.calls, ["door.open"], "the optional creak is not replayed");
    assert_eq!(s.view.as_deref(), Some("b-cam"));
    assert!(d.is_playing(second));
}

#[test]
fn an_uninterruptible_sequence_refuses_the_new_one() {
    let mut d = Director::default();
    play(
        &mut d,
        sequence("story", 1.0, |q| q.settings.interruptible = false),
    );
    let refused = d.play(sequence("b", 2.0, |_| {}), PlayOptions::default(), "test");
    assert_eq!(refused, Err(Refused::Uninterruptible("story".into())));
    assert_eq!(d.take_notices().len(), 1);
}

#[test]
fn a_layered_sequence_runs_beside_the_exclusive_one_which_wins() {
    let (mut d, mut s) = (Director::default(), Fake::new());
    let main = play(&mut d, sequence("main", 80.0, |_| {}));
    let ambient = play(
        &mut d,
        sequence("ambient", -40.0, |q| q.settings.layered = true),
    );
    assert!(d.take_notices().is_empty(), "layered interrupts nothing");
    run(&mut d, &mut s, 0.0);
    run(&mut d, &mut s, 2.0);
    assert_eq!(s.angle(), 40.0);
    assert_eq!(s.view.as_deref(), Some("main-cam"));
    d.stop(main);
    run(&mut d, &mut s, 0.0);
    assert!(d.is_playing(ambient));
    assert_eq!(s.angle(), -20.0, "the layered one has the property now");
    assert_eq!(s.view.as_deref(), Some("ambient-cam"));
}

#[test]
fn skipping_reaches_the_end_state_and_stopping_does_not() {
    let (mut d, mut s) = (Director::default(), Fake::new());
    let a = play(&mut d, sequence("a", 80.0, |_| {}));
    run(&mut d, &mut s, 0.0);
    d.skip(a);
    run(&mut d, &mut s, 0.1);
    assert_eq!(s.angle(), 80.0);
    assert_eq!(s.calls, ["door.open"]);

    let (mut d, mut s) = (Director::default(), Fake::new());
    let a = play(&mut d, sequence("a", 80.0, |_| {}));
    run(&mut d, &mut s, 0.0);
    d.stop(a);
    run(&mut d, &mut s, 0.1);
    assert_eq!(s.angle(), 0.0);
    assert!(s.calls.is_empty());
}

#[test]
fn looping_fires_events_every_pass() {
    let (mut d, mut s) = (Director::default(), Fake::new());
    play(&mut d, sequence("a", 80.0, |q| q.settings.looping = true));
    run(&mut d, &mut s, 0.0);
    for _ in 0..8 {
        run(&mut d, &mut s, 1.0);
    }
    assert_eq!(s.calls.iter().filter(|c| *c == "door.open").count(), 2);
}

#[test]
fn a_missing_binding_skips_its_tracks_and_a_role_can_be_filled() {
    let (mut d, mut s) = (Director::default(), Fake::new());
    let seq = sequence("a", 80.0, |q| {
        q.bindings[0].target = Target::Role {
            default: Some("gone".into()),
        };
    });
    play(&mut d, seq.clone());
    run(&mut d, &mut s, 0.0);
    assert_eq!(s.angle(), 5.0);
    assert_eq!(d.take_notices().len(), 1);
    d.stop_all();
    let options = PlayOptions {
        bindings: [("Door".to_owned(), "door".to_owned())].into(),
        ..Default::default()
    };
    d.play(seq, options, "test").unwrap();
    run(&mut d, &mut s, 0.0);
    assert_eq!(s.angle(), 0.0);
}

#[test]
fn an_absent_actor_is_bound_when_it_turns_up() {
    let (mut d, mut s) = (Director::default(), Fake::new());
    play(
        &mut d,
        sequence("a", 80.0, |q| {
            q.bindings[0].target = Target::Object("gone".into())
        }),
    );
    run(&mut d, &mut s, 0.0);
    run(&mut d, &mut s, 1.0);
    assert_eq!(s.angle(), 5.0);
    assert_eq!(d.take_notices().len(), 1, "warned once");
    s.arrived = true;
    run(&mut d, &mut s, 1.0);
    assert_eq!(s.angle(), 40.0);
}

#[test]
fn starting_markers_and_ending_are_signalled_once() {
    let mut director = Director::default();
    let mut stage = Fake::new();
    let marked = sequence("marked", 1.0, |s| {
        s.add_marker(0, "begin");
        s.add_marker(2 * S, "middle");
    });
    let kinds = |director: &mut Director| {
        director
            .take_signals()
            .into_iter()
            .map(|s| s.kind)
            .collect::<Vec<_>>()
    };
    let marker = |name: &str| SignalKind::Marker(name.into());
    let id = play(&mut director, marked.clone());
    director.advance(&mut stage, 0.0);
    assert_eq!(kinds(&mut director), [SignalKind::Started, marker("begin")]);
    director.advance(&mut stage, 1.0);
    assert!(director.take_signals().is_empty());
    director.advance(&mut stage, 10.0);
    assert_eq!(
        kinds(&mut director),
        [marker("middle"), SignalKind::Ended(Outcome::Finished)]
    );
    assert_eq!(director.outcome(id), Some(Outcome::Finished));

    // Stopped before it ever ran, and skipped past a marker.
    let id = play(&mut director, marked.clone());
    director.stop(id);
    director.advance(&mut stage, 0.0);
    assert_eq!(
        kinds(&mut director),
        [SignalKind::Started, SignalKind::Ended(Outcome::Stopped)]
    );
    let id = play(&mut director, marked);
    director.advance(&mut stage, 0.0);
    director.take_signals();
    director.skip(id);
    director.advance(&mut stage, 0.0);
    assert_eq!(kinds(&mut director), [SignalKind::Ended(Outcome::Skipped)]);
}
