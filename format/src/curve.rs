//! Key tangents: how a curve enters and leaves a key, and the edits of them.
//!
//! A segment takes its shape from the key it leaves ([`Interp`]): held,
//! straight, eased, or a cubic. A cubic uses the leaving tangent of its first
//! key and the arriving one of its second. [`Interp::Auto`] works them out from
//! the neighbours; [`Interp::User`] and [`Interp::Break`] keep the ones set
//! here, one slope a channel, in value units a second. User keeps the two sides
//! of a key in one line, Break lets them differ.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{Id, Interp, Key, Sequence, TrackData, TICKS_PER_SECOND};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tangents {
    /// The slope arriving at the key, a channel each.
    pub arrive: Vec<f64>,
    /// The slope leaving it.
    pub leave: Vec<f64>,
}

impl Tangents {
    /// The slopes after the sequence's time was scaled so that what took a
    /// second takes `1 / rate` seconds.
    pub(crate) fn rated(&mut self, rate: f64) {
        for slope in self.arrive.iter_mut().chain(&mut self.leave) {
            *slope *= rate;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Arrive,
    Leave,
}

impl Interp {
    /// Whether the key keeps the tangents set on it.
    pub fn keeps_tangents(self) -> bool {
        matches!(self, Self::User | Self::Break)
    }
}

/// The Catmull-Rom slope of channel `c` at key `j`, a second; flat at the ends.
fn auto_slope(keys: &[Key], j: usize, c: usize) -> f64 {
    if j == 0 || j + 1 >= keys.len() {
        return 0.0;
    }
    let (p, n) = (&keys[j - 1], &keys[j + 1]);
    match (p.value.channels().get(c), n.value.channels().get(c)) {
        (Some(p0), Some(n0)) if n.t > p.t => {
            (n0 - p0) / (n.t - p.t) as f64 * TICKS_PER_SECOND as f64
        }
        _ => 0.0,
    }
}

/// The slope of channel `c` on `side` of key `j`, a second, as the curve uses
/// it: the key's own when it keeps one, else worked out from its neighbours.
pub fn slope_at(keys: &[Key], j: usize, c: usize, side: Side) -> f64 {
    let key = &keys[j];
    let kept = key
        .tangents
        .as_ref()
        .filter(|_| key.interp.keeps_tangents())
        .and_then(|t| match side {
            Side::Arrive => t.arrive.get(c),
            Side::Leave => t.leave.get(c),
        });
    kept.copied().unwrap_or_else(|| auto_slope(keys, j, c))
}

/// The tangents key `j` of `keys` has now, every channel.
fn tangents_of(keys: &[Key], j: usize) -> Tangents {
    let channels = keys[j].value.channels().len();
    let side = |side| (0..channels).map(|c| slope_at(keys, j, c, side)).collect();
    Tangents {
        arrive: side(Side::Arrive),
        leave: side(Side::Leave),
    }
}

impl Sequence {
    /// Give the property keys in `ids` the shape `interp`. A key that starts to
    /// keep tangents starts with the ones it had, so nothing jumps; one that
    /// becomes User again has its two sides brought into line; one that stops
    /// keeping them drops them. Keys that hold no numbers only step.
    pub fn set_interp(&mut self, ids: &BTreeSet<Id>, interp: Interp) {
        for track in self.tracks.iter_mut().filter(|t| !t.locked) {
            let TrackData::Property { keys, .. } = &mut track.data else {
                continue;
            };
            // All read before any changes: an auto slope depends on neighbours.
            let seeded: Vec<(usize, Option<Tangents>)> = keys
                .iter()
                .enumerate()
                .filter(|(_, k)| ids.contains(&k.id))
                .map(|(i, k)| {
                    let tangents = (interp.keeps_tangents() && !k.value.channels().is_empty())
                        .then(|| {
                            let mut t = tangents_of(keys, i);
                            if interp == Interp::User {
                                t.arrive = t.leave.clone();
                            }
                            t
                        });
                    (i, tangents)
                })
                .collect();
            for (i, tangents) in seeded {
                keys[i].interp = interp;
                keys[i].tangents = tangents.map(Box::new);
            }
        }
    }

    /// Set the slope of channel `channel` on `side` of property key `id`, a
    /// second. An Auto (or other) key becomes a User one, which keeps both
    /// sides in one line; a Break key changes only the side named. Returns
    /// whether there was such a key and channel.
    pub fn set_tangent(&mut self, id: Id, channel: usize, side: Side, slope: f64) -> bool {
        if !slope.is_finite() {
            return false;
        }
        for track in self.tracks.iter_mut().filter(|t| !t.locked) {
            let TrackData::Property { keys, .. } = &mut track.data else {
                continue;
            };
            let Some(i) = keys.iter().position(|k| k.id == id) else {
                continue;
            };
            if channel >= keys[i].value.channels().len() {
                return false;
            }
            let mut tangents = tangents_of(keys, i);
            let broken = keys[i].interp == Interp::Break;
            if !broken {
                keys[i].interp = Interp::User;
            }
            if !broken || side == Side::Arrive {
                tangents.arrive[channel] = slope;
            }
            if !broken || side == Side::Leave {
                tangents.leave[channel] = slope;
            }
            keys[i].tangents = Some(Box::new(tangents));
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{evaluate, Target, Value};

    fn ramp() -> (Sequence, Id, Vec<Id>) {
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
        let ids = [(0, 0.0), (1, 1.0), (2, 4.0)]
            .map(|(t, v)| {
                s.set_key(track, t * TICKS_PER_SECOND, Value::Number(v))
                    .unwrap()
            })
            .to_vec();
        (s, track, ids)
    }

    fn keys(s: &Sequence, track: Id) -> &[Key] {
        match &s.track(track).unwrap().data {
            TrackData::Property { keys, .. } => keys,
            _ => unreachable!(),
        }
    }

    fn at(s: &Sequence, track: Id, seconds: f64) -> f64 {
        let t = (seconds * TICKS_PER_SECOND as f64) as i64;
        evaluate(keys(s, track), t).unwrap().channels()[0]
    }

    #[test]
    fn a_key_that_starts_keeping_tangents_does_not_move_the_curve() {
        let (mut s, track, ids) = ramp();
        let before = at(&s, track, 0.5);
        s.set_interp(&[ids[0], ids[1], ids[2]].into(), Interp::Break);
        assert_eq!(at(&s, track, 0.5), before);
        assert_eq!(keys(&s, track)[1].tangents.as_ref().unwrap().leave, [2.0]);
    }

    #[test]
    fn a_user_tangent_shapes_both_sides_and_a_break_one_only_its_own() {
        let (mut s, track, ids) = ramp();
        assert!(s.set_tangent(ids[1], 0, Side::Leave, 8.0));
        let k = &keys(&s, track)[1];
        assert_eq!(k.interp, Interp::User);
        assert_eq!(k.tangents.as_ref().unwrap().arrive, [8.0]);
        s.set_interp(&[ids[1]].into(), Interp::Break);
        let before = at(&s, track, 0.5);
        assert!(s.set_tangent(ids[1], 0, Side::Leave, -3.0));
        assert_eq!(at(&s, track, 0.5), before);
        let k = &keys(&s, track)[1];
        assert_eq!(k.tangents.as_ref().unwrap().arrive, [8.0]);
        assert_eq!(k.tangents.as_ref().unwrap().leave, [-3.0]);
        s.set_interp(&[ids[1]].into(), Interp::Auto);
        assert!(keys(&s, track)[1].tangents.is_none());
        assert!(!s.set_tangent(ids[1], 3, Side::Leave, 1.0));
        assert!(!s.set_tangent(ids[1], 0, Side::Leave, f64::NAN));
    }

    #[test]
    fn a_flat_user_tangent_is_flat_and_is_saved() {
        let (mut s, track, ids) = ramp();
        s.set_tangent(ids[1], 0, Side::Leave, 0.0);
        let before = at(&s, track, 1.0 + 1.0 / 100.0);
        assert!((before - 1.0).abs() < 0.01, "{before}");
        let back = Sequence::from_json(s.to_json().unwrap().as_bytes()).unwrap();
        assert_eq!(keys(&back, track)[1], keys(&s, track)[1]);
    }
}
