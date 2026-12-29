//! Where things are in the curve editor. Pure, so hit testing, framing and the
//! drags are tested.

use std::collections::BTreeSet;

use sequencer_format::{
    slope_at, Id, Interp, Key, Sequence, Side, Tick, TrackData, TICKS_PER_SECOND,
};

/// How long a tangent handle is drawn, in pixels.
pub const HANDLE_LENGTH: f32 = 46.0;
/// How close the pointer counts as on a key or a handle.
const GRAB: f32 = 7.0;
/// The share of the area left free around what is framed.
const PAD: f64 = 0.08;

/// `start` ticks at the left edge and `top` at the upper one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CurveView {
    pub start: f64,
    pub top: f64,
    /// Pixels a tick.
    pub x_scale: f64,
    /// Pixels a value unit.
    pub y_scale: f64,
}

impl CurveView {
    pub fn x(&self, t: Tick) -> f32 {
        ((t as f64 - self.start) * self.x_scale) as f32
    }

    pub fn tick(&self, x: f32) -> Tick {
        (self.start + f64::from(x) / self.x_scale).round() as Tick
    }

    pub fn y(&self, value: f64) -> f32 {
        ((self.top - value) * self.y_scale) as f32
    }

    pub fn value(&self, y: f32) -> f64 {
        self.top - f64::from(y) / self.y_scale
    }

    /// The view that shows every point of `points` (time, value) in an area
    /// `width` by `height`. A span of nothing is given a second, or one unit.
    pub fn frame(points: impl Iterator<Item = (Tick, f64)>, width: f32, height: f32) -> Self {
        let mut times = (f64::INFINITY, f64::NEG_INFINITY);
        let mut values = (f64::INFINITY, f64::NEG_INFINITY);
        for (t, v) in points {
            times = (times.0.min(t as f64), times.1.max(t as f64));
            values = (values.0.min(v), values.1.max(v));
        }
        if times.0 > times.1 {
            times = (0.0, TICKS_PER_SECOND as f64);
            values = (0.0, 1.0);
        }
        let open = |(low, high): (f64, f64), least: f64| {
            let span = high - low;
            if span < least {
                let middle = (low + high) * 0.5;
                (middle - least * 0.5, middle + least * 0.5)
            } else {
                (low - span * PAD, high + span * PAD)
            }
        };
        let times = open(times, TICKS_PER_SECOND as f64);
        let values = open(values, 1.0);
        Self {
            start: times.0,
            top: values.1,
            x_scale: f64::from(width.max(100.0)) / (times.1 - times.0),
            y_scale: f64::from(height.max(50.0)) / (values.1 - values.0),
        }
    }

    /// Zoom time by `fx` and values by `fy` (over 1 zooms in), keeping what is
    /// under `(x, y)`.
    pub fn zoom(&mut self, fx: f64, fy: f64, x: f32, y: f32) {
        let time = self.start + f64::from(x) / self.x_scale;
        let value = self.value(y);
        let second = TICKS_PER_SECOND as f64;
        self.x_scale = (self.x_scale * fx).clamp(2.0 / second, 8000.0 / second);
        self.y_scale = (self.y_scale * fy).clamp(1e-4, 1e6);
        self.start = time - f64::from(x) / self.x_scale;
        self.top = value + f64::from(y) / self.y_scale;
    }

    /// Move what is shown by `(dx, dy)` pixels, as the hand moves it.
    pub fn pan(&mut self, dx: f32, dy: f32) {
        self.start -= f64::from(dx) / self.x_scale;
        self.top += f64::from(dy) / self.y_scale;
    }
}

/// The keys of property track `id`.
pub fn keys(sequence: &Sequence, id: Id) -> Option<&[Key]> {
    match &sequence.track(id)?.data {
        TrackData::Property { keys, .. } => Some(keys),
        _ => None,
    }
}

/// The key points of `tracks`: id, channel, time and value.
pub fn points<'a>(
    sequence: &'a Sequence,
    tracks: &'a [Id],
) -> impl Iterator<Item = (Id, usize, Tick, f64)> + 'a {
    tracks
        .iter()
        .filter_map(move |id| keys(sequence, *id))
        .flatten()
        .flat_map(|key| {
            key.value
                .channels()
                .iter()
                .enumerate()
                .map(move |(channel, v)| (key.id, channel, key.t, *v))
        })
}

/// What a frame command takes: the selected keys' points, or all of them.
pub fn framed(sequence: &Sequence, tracks: &[Id], selected: &BTreeSet<Id>) -> Vec<(Tick, f64)> {
    let all = || points(sequence, tracks);
    let chosen = all().any(|(id, ..)| selected.contains(&id));
    all()
        .filter(|(id, ..)| !chosen || selected.contains(id))
        .map(|(_, _, t, v)| (t, v))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Handle {
    pub key: Id,
    pub channel: usize,
    pub side: Side,
    pub from: (f32, f32),
    pub to: (f32, f32),
}

/// Whether the segment leaving a key is a cubic, shaped by tangents.
fn cubic(interp: Interp) -> bool {
    matches!(interp, Interp::Auto | Interp::User | Interp::Break)
}

/// The tangent handles of the selected keys: a side is shown when the segment
/// there is shaped by it.
pub fn handles(
    sequence: &Sequence,
    tracks: &[Id],
    view: CurveView,
    selected: &BTreeSet<Id>,
) -> Vec<Handle> {
    let mut out = Vec::new();
    for keys in tracks.iter().filter_map(|id| keys(sequence, *id)) {
        for (i, key) in keys.iter().enumerate() {
            if !selected.contains(&key.id) {
                continue;
            }
            let arrives = i > 0 && cubic(keys[i - 1].interp);
            let leaves = i + 1 < keys.len() && cubic(key.interp);
            for (channel, v) in key.value.channels().iter().enumerate() {
                let from = (view.x(key.t), view.y(*v));
                for (side, shown, sign) in
                    [(Side::Arrive, arrives, -1.0), (Side::Leave, leaves, 1.0)]
                {
                    if !shown {
                        continue;
                    }
                    let slope = slope_at(keys, i, channel, side);
                    // One second along the tangent, in pixels.
                    let dx = view.x_scale * TICKS_PER_SECOND as f64;
                    let dy = -slope * view.y_scale;
                    let length = dx.hypot(dy);
                    let to = (
                        from.0 + sign * HANDLE_LENGTH * (dx / length) as f32,
                        from.1 + sign * HANDLE_LENGTH * (dy / length) as f32,
                    );
                    out.push(Handle {
                        key: key.id,
                        channel,
                        side,
                        from,
                        to,
                    });
                }
            }
        }
    }
    out
}

/// The slope, a second, of a handle on `side` of a key at `key` pulled to
/// `pointer`. The handle stays on its own side of the key.
pub fn slope_from(view: CurveView, side: Side, key: (f32, f32), pointer: (f32, f32)) -> f64 {
    let dx = match side {
        Side::Leave => (pointer.0 - key.0).max(1.0),
        Side::Arrive => (pointer.0 - key.0).min(-1.0),
    };
    let seconds = f64::from(dx) / view.x_scale / TICKS_PER_SECOND as f64;
    let rise = -f64::from(pointer.1 - key.1) / view.y_scale;
    rise / seconds
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CurveHit {
    Handle(Handle),
    Key(Id, usize),
    Empty,
}

/// What is at `(x, y)`: handles first, then the nearest key.
pub fn hit(
    sequence: &Sequence,
    tracks: &[Id],
    view: CurveView,
    selected: &BTreeSet<Id>,
    (x, y): (f32, f32),
) -> CurveHit {
    let near = |(px, py): (f32, f32)| (px - x).hypot(py - y);
    let handle = handles(sequence, tracks, view, selected)
        .into_iter()
        .filter(|h| near(h.to) <= GRAB)
        .min_by(|a, b| near(a.to).total_cmp(&near(b.to)));
    if let Some(handle) = handle {
        return CurveHit::Handle(handle);
    }
    points(sequence, tracks)
        .map(|(id, channel, t, v)| (id, channel, near((view.x(t), view.y(v)))))
        .filter(|(.., d)| *d <= GRAB)
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map_or(CurveHit::Empty, |(id, channel, _)| {
            CurveHit::Key(id, channel)
        })
}

/// The keys with a point inside the box from `a` to `b`.
pub fn keys_in(
    sequence: &Sequence,
    tracks: &[Id],
    view: CurveView,
    a: (f32, f32),
    b: (f32, f32),
) -> BTreeSet<Id> {
    let (left, right) = (a.0.min(b.0), a.0.max(b.0));
    let (top, bottom) = (a.1.min(b.1), a.1.max(b.1));
    points(sequence, tracks)
        .filter(|(_, _, t, v)| {
            let (x, y) = (view.x(*t), view.y(*v));
            x >= left && x <= right && y >= top && y <= bottom
        })
        .map(|(id, ..)| id)
        .collect()
}

/// Which way a key drag may move.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AxisLock {
    #[default]
    Free,
    /// Only in time.
    Time,
    /// Only in value.
    Value,
}

impl AxisLock {
    /// The drag `(dx, dy)` under this lock. With `constrain` (Shift held) a
    /// free drag keeps to the way it has gone further.
    pub fn apply(self, (dx, dy): (f32, f32), constrain: bool) -> (f32, f32) {
        let lock = match self {
            Self::Free if constrain && dx.abs() >= dy.abs() => Self::Time,
            Self::Free if constrain => Self::Value,
            other => other,
        };
        match lock {
            Self::Free => (dx, dy),
            Self::Time => (dx, 0.0),
            Self::Value => (0.0, dy),
        }
    }
}

#[cfg(test)]
mod tests {
    use sequencer_format::{Target, Value};

    use super::*;

    fn ramp() -> (Sequence, Vec<Id>, Vec<Id>) {
        let mut s = Sequence::new("s");
        let b = s.add_binding("A", Target::Object("a".into()));
        let track = s.add_track(
            b,
            TrackData::Property {
                component: "C".into(),
                property: "p".into(),
                keys: Vec::new(),
            },
        );
        let keys = [(0, 0.0), (1, 1.0), (2, 4.0)]
            .map(|(t, v)| {
                s.set_key(track, t * TICKS_PER_SECOND, Value::Number(v))
                    .unwrap()
            })
            .to_vec();
        (s, vec![track], keys)
    }

    #[test]
    fn framing_shows_the_selection_or_everything() {
        let (s, tracks, keys) = ramp();
        let all = framed(&s, &tracks, &BTreeSet::new());
        assert_eq!(all.len(), 3);
        let one = framed(&s, &tracks, &[keys[2]].into());
        assert_eq!(one, [(2 * TICKS_PER_SECOND, 4.0)]);
        let view = CurveView::frame(all.into_iter(), 1000.0, 500.0);
        assert!(view.x(0) > 0.0 && view.x(2 * TICKS_PER_SECOND) < 1000.0);
        assert!(view.y(4.0) > 0.0 && view.y(0.0) < 500.0);
        // One point is still given a span.
        let view = CurveView::frame(one.into_iter(), 1000.0, 500.0);
        assert!((view.x(2 * TICKS_PER_SECOND) - 500.0).abs() < 1.0);
        assert!((view.y(4.0) - 250.0).abs() < 1.0);
    }

    #[test]
    fn a_handle_is_grabbed_before_its_key_and_gives_its_slope_back() {
        let (s, tracks, keys) = ramp();
        let view = CurveView::frame(
            framed(&s, &tracks, &BTreeSet::new()).into_iter(),
            900.0,
            600.0,
        );
        let selected: BTreeSet<Id> = [keys[1]].into();
        let found = handles(&s, &tracks, view, &selected);
        assert_eq!(found.len(), 2);
        for handle in found {
            assert_eq!(
                hit(&s, &tracks, view, &selected, handle.to),
                CurveHit::Handle(handle)
            );
            let slope = slope_from(view, handle.side, handle.from, handle.to);
            assert!((slope - 2.0).abs() < 0.01, "{slope}");
        }
        let at = (view.x(TICKS_PER_SECOND), view.y(1.0));
        assert_eq!(
            hit(&s, &tracks, view, &selected, at),
            CurveHit::Key(keys[1], 0)
        );
        // The first key has no arriving side.
        assert_eq!(handles(&s, &tracks, view, &[keys[0]].into()).len(), 1);
        assert_eq!(
            keys_in(&s, &tracks, view, (0.0, 0.0), (900.0, 600.0)).len(),
            3
        );
    }

    #[test]
    fn zoom_keeps_what_is_under_the_pointer_and_shift_locks_an_axis() {
        let mut view = CurveView {
            start: 0.0,
            top: 10.0,
            x_scale: 0.01,
            y_scale: 20.0,
        };
        let (t, v) = (view.tick(100.0), view.value(40.0));
        view.zoom(2.0, 3.0, 100.0, 40.0);
        assert!((view.tick(100.0) - t).abs() <= 1);
        assert!((view.value(40.0) - v).abs() < 1e-9);
        assert_eq!(AxisLock::Free.apply((10.0, 3.0), true), (10.0, 0.0));
        assert_eq!(AxisLock::Free.apply((3.0, 10.0), true), (0.0, 10.0));
        assert_eq!(AxisLock::Free.apply((3.0, 10.0), false), (3.0, 10.0));
        assert_eq!(AxisLock::Time.apply((3.0, 10.0), true), (3.0, 0.0));
    }
}
