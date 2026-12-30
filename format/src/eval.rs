use crate::{evaluate, Id, Sequence, Tick, TrackData, Value};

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
