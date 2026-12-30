//! The shape of a sequence's keys: [`pulsar_keyframes`] on its tracks.

use std::collections::BTreeSet;

use pulsar_keyframes::Side;

use crate::{Id, Interp, Sequence, TrackData};

impl Sequence {
    /// [`pulsar_keyframes::set_interp`] on the property keys in `ids`; locked
    /// tracks keep theirs.
    pub fn set_interp(&mut self, ids: &BTreeSet<Id>, interp: Interp) {
        for track in self.tracks.iter_mut().filter(|t| !t.locked) {
            if let TrackData::Property { keys, .. } = &mut track.data {
                pulsar_keyframes::set_interp(keys, ids, interp);
            }
        }
    }

    /// [`pulsar_keyframes::set_tangent`] on property key `id`; `false` on a
    /// locked track too.
    pub fn set_tangent(&mut self, id: Id, channel: usize, side: Side, slope: f64) -> bool {
        self.tracks
            .iter_mut()
            .filter(|t| !t.locked)
            .any(|track| match &mut track.data {
                TrackData::Property { keys, .. } => {
                    pulsar_keyframes::set_tangent(keys, id, channel, side, slope)
                }
                _ => false,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{evaluate, Key, Target, Value, TICKS_PER_SECOND};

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
