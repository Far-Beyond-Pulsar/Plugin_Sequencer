use crate::{
    slope_at, Id, Interp, Key, Sequence, Side, Tick, TrackData, Value, TICKS_PER_SECOND,
};

/// What a track has a property of a binding hold.
#[derive(Debug, PartialEq)]
pub struct PropertyValue<'a> {
    pub binding: Id,
    pub component: &'a str,
    pub property: &'a str,
    pub value: Value,
}

impl Sequence {
    /// What playing has written by `t`, in the order to apply it: a later
    /// entry for the same property wins. A track past its window (a
    /// sub-sequence that ended) still holds what it wrote last.
    pub fn values_at(&self, t: Tick) -> Vec<PropertyValue<'_>> {
        let end_of = |track: &crate::Track| track.window.map_or(Tick::MAX, |(_, to)| to);
        let mut tracks: Vec<_> = self
            .tracks
            .iter()
            .filter(|track| !track.muted && track.window.is_none_or(|(from, _)| t >= from))
            .collect();
        // Ended ones first, as they ended; the running ones keep their order.
        tracks.sort_by_key(|track| {
            let to = end_of(track);
            (to >= t, if to < t { to } else { 0 })
        });
        tracks
            .into_iter()
            .filter_map(|track| {
                let TrackData::Property {
                    component,
                    property,
                    keys,
                } = &track.data
                else {
                    return None;
                };
                Some(PropertyValue {
                    binding: track.binding,
                    component,
                    property,
                    value: evaluate(keys, t.min(end_of(track)))?,
                })
            })
            .collect()
    }
}

/// The value of sorted `keys` at `t`; `None` with no keys. Outside the keys the
/// nearest one holds.
pub fn evaluate(keys: &[Key], t: Tick) -> Option<Value> {
    let next = keys.partition_point(|k| k.t <= t);
    if next == 0 {
        return keys.first().map(|k| k.value.clone());
    }
    let i = next - 1;
    let a = &keys[i];
    let Some(b) = keys.get(next) else {
        return Some(a.value.clone());
    };
    let (from, to) = (a.value.channels(), b.value.channels());
    if a.interp == Interp::Step || from.is_empty() || from.len() != to.len() {
        return Some(a.value.clone());
    }
    let span = (b.t - a.t) as f64;
    let x = (t - a.t) as f64 / span;
    Some(a.value.with_channels((0..from.len()).map(|c| {
        let (p0, p1) = (from[c], to[c]);
        match a.interp {
            Interp::Linear => p0 + (p1 - p0) * x,
            Interp::Ease => p0 + (p1 - p0) * x * x * (3.0 - 2.0 * x),
            _ => {
                let seconds = span / TICKS_PER_SECOND as f64;
                let m0 = slope_at(keys, i, c, Side::Leave) * seconds;
                let m1 = slope_at(keys, next, c, Side::Arrive) * seconds;
                let (x2, x3) = (x * x, x * x * x);
                p0 * (2.0 * x3 - 3.0 * x2 + 1.0)
                    + m0 * (x3 - 2.0 * x2 + x)
                    + p1 * (-2.0 * x3 + 3.0 * x2)
                    + m1 * (x3 - x2)
            }
        }
    })))
}
