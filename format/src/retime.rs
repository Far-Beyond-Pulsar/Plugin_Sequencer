//! Retiming: scaling the times of several keys about one end.

use std::collections::BTreeSet;

use crate::{nearest_frame, Id, Sequence, Tick, TrackData};

/// A selected key: where it is and how far it may go.
struct Moving {
    at: Tick,
    low: Tick,
    high: Tick,
    /// The times of the other keys of its track, which it must not take.
    taken: BTreeSet<Tick>,
}

impl Sequence {
    /// Scale the times of the keys in `ids` about `anchor`, so that what was
    /// at `edge` goes to `to`. The scale stops short of overwriting or passing
    /// a property key that is not moving, of two moving ones meeting, of
    /// leaving the sequence and of turning inside out. Locked tracks stay.
    /// Returns where `edge` went.
    pub fn retime_keys(
        &mut self,
        ids: &BTreeSet<Id>,
        anchor: Tick,
        edge: Tick,
        to: Tick,
        snap: bool,
    ) -> Tick {
        if edge == anchor {
            return edge;
        }
        let unit = if snap { self.ticks_per_frame() } else { 1 };
        let duration = self.duration;
        let span = (edge - anchor) as f64;
        // Never to nothing, never turned over.
        let mut least = (unit as f64 / span.abs()).min(1.0);
        let mut most = f64::INFINITY;
        for track in self.tracks.iter().filter(|t| !t.locked) {
            for moving in moving(&track.data, ids, unit, duration) {
                let d = (moving.at - anchor) as f64;
                if d == 0.0 {
                    continue;
                }
                let a = (moving.low - anchor) as f64 / d;
                let b = (moving.high - anchor) as f64 / d;
                most = most.min(a.max(b));
                least = least.max(a.min(b));
            }
            // Two moving keys of a property keep apart.
            if let TrackData::Property { keys, .. } = &track.data {
                let times: Vec<Tick> = keys
                    .iter()
                    .filter(|k| ids.contains(&k.id))
                    .map(|k| k.t)
                    .collect();
                for pair in times.windows(2) {
                    let gap = pair[1] - pair[0];
                    least = least.max(unit.min(gap) as f64 / gap.max(1) as f64);
                }
            }
        }
        // As it is now is always allowed.
        let factor = ((to - anchor) as f64 / span).clamp(least.min(1.0), most.max(1.0));
        let scaled = |t: Tick| anchor + ((t - anchor) as f64 * factor).round() as Tick;
        let frame = self.ticks_per_frame();
        for track in self.tracks.iter_mut().filter(|t| !t.locked) {
            let moved: Vec<Moving> = moving(&track.data, ids, unit, duration);
            let place = |t: Tick| {
                let exact = scaled(t);
                let Some(found) = moved.iter().find(|m| m.at == t) else {
                    return exact;
                };
                let grid = nearest_frame(exact, frame);
                let free = grid >= found.low && grid <= found.high && !found.taken.contains(&grid);
                if snap && free && t != anchor {
                    grid
                } else {
                    exact
                }
            };
            match &mut track.data {
                TrackData::Property { keys, .. } => {
                    for key in keys.iter_mut().filter(|k| ids.contains(&k.id)) {
                        key.t = place(key.t);
                    }
                    keys.sort_by_key(|k| k.t);
                }
                TrackData::Events(events) => {
                    for event in events.iter_mut().filter(|e| ids.contains(&e.id)) {
                        event.t = place(event.t);
                    }
                    events.sort_by_key(|e| e.t);
                }
                TrackData::Clips { .. } | TrackData::Subtitles(_) => {}
            }
        }
        let new_edge = scaled(edge);
        if snap {
            nearest_frame(new_edge, frame)
        } else {
            new_edge
        }
    }
}

fn moving(data: &TrackData, ids: &BTreeSet<Id>, unit: Tick, duration: Tick) -> Vec<Moving> {
    let all: Vec<(Id, Tick)> = match data {
        TrackData::Property { keys, .. } => keys.iter().map(|k| (k.id, k.t)).collect(),
        TrackData::Events(events) => events.iter().map(|e| (e.id, e.t)).collect(),
        // Spans are not retimed with keys.
        TrackData::Clips { .. } | TrackData::Subtitles(_) => Vec::new(),
    };
    // Events may share a time, so nothing stands in their way.
    let taken: BTreeSet<Tick> = match data {
        TrackData::Property { .. } => all
            .iter()
            .filter(|(id, _)| !ids.contains(id))
            .map(|(_, t)| *t)
            .collect(),
        _ => BTreeSet::new(),
    };
    all.iter()
        .filter(|(id, _)| ids.contains(id))
        .map(|&(_, at)| {
            let below = taken.range(..at).next_back();
            let above = taken.range(at + 1..).next();
            Moving {
                at,
                low: below.map_or(0, |&w| w + unit.min(at - w)).min(at),
                high: above.map_or(duration, |&w| w - unit.min(w - at)).max(at),
                taken: taken.clone(),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Target, Value, TICKS_PER_SECOND};

    const S: Tick = TICKS_PER_SECOND;

    /// Keys at each of `seconds`; the ids, in order.
    fn sequence(seconds: &[i64]) -> (Sequence, Vec<Id>) {
        let mut seq = Sequence::new("t");
        let a = seq.add_binding("A", Target::Object("a".into()));
        let track = seq.add_track(
            a,
            TrackData::Property {
                component: "Transform".into(),
                property: "position".into(),
                keys: Vec::new(),
            },
        );
        let ids = seconds
            .iter()
            .map(|&t| seq.set_key(track, t * S, Value::Number(0.0)).unwrap())
            .collect();
        (seq, ids)
    }

    fn times(seq: &Sequence) -> Vec<Tick> {
        match &seq.tracks[0].data {
            TrackData::Property { keys, .. } => keys.iter().map(|k| k.t).collect(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn keys_spread_and_close_up_about_either_end() {
        let (mut seq, ids) = sequence(&[1, 2, 3]);
        let all: BTreeSet<Id> = ids.into_iter().collect();
        assert_eq!(seq.retime_keys(&all, S, 3 * S, 5 * S, true), 5 * S);
        assert_eq!(times(&seq), [S, 3 * S, 5 * S]);
        assert_eq!(seq.retime_keys(&all, 5 * S, S, 3 * S, true), 3 * S);
        assert_eq!(times(&seq), [3 * S, 4 * S, 5 * S]);
    }

    #[test]
    fn it_stops_before_a_key_that_is_not_moving() {
        let (mut seq, ids) = sequence(&[1, 2, 4]);
        let two: BTreeSet<Id> = ids[..2].iter().copied().collect();
        let frame = seq.ticks_per_frame();
        assert_eq!(seq.retime_keys(&two, S, 2 * S, 8 * S, true), 4 * S - frame);
        assert_eq!(times(&seq), [S, 4 * S - frame, 4 * S]);
    }

    #[test]
    fn it_neither_collapses_nor_turns_over_nor_leaves_the_sequence() {
        let (mut seq, ids) = sequence(&[1, 2, 3]);
        let all: BTreeSet<Id> = ids.into_iter().collect();
        let frame = seq.ticks_per_frame();
        seq.retime_keys(&all, S, 3 * S, 0, true);
        assert_eq!(times(&seq), [S, S + frame, S + 2 * frame]);
        seq.retime_keys(&all, S, S + 2 * frame, 100 * S, true);
        assert_eq!(times(&seq).last(), Some(&seq.duration));
    }
}
