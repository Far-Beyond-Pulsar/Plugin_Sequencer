//! Turning what was recorded sample by sample into keys: angles unwrapped,
//! the samples a straight line already says left out, and the take laid over
//! the track's keys.

use crate::{Id, Interp, Sequence, Tick, TrackData, Value};

/// Make each channel continuous: a step of more than half a turn (degrees)
/// between two samples is the other way round.
pub fn unwrap_degrees(samples: &mut [(Tick, Vec<f64>)]) {
    for i in 1..samples.len() {
        let (before, after) = samples.split_at_mut(i);
        for (value, previous) in after[0].1.iter_mut().zip(&before[i - 1].1) {
            *value -= ((*value - previous) / 360.0).round() * 360.0;
        }
    }
}

/// The indices of the samples to keep so that linear interpolation between
/// them is within `tolerance` of every sample, in every channel
/// (Ramer-Douglas-Peucker over time). Samples are in time order.
pub fn reduce(samples: &[(Tick, Vec<f64>)], tolerance: f64) -> Vec<usize> {
    if samples.len() <= 2 {
        return (0..samples.len()).collect();
    }
    let mut keep = vec![false; samples.len()];
    (keep[0], keep[samples.len() - 1]) = (true, true);
    let mut spans = vec![(0, samples.len() - 1)];
    while let Some((from, to)) = spans.pop() {
        let (start, a) = (&samples[from].0, &samples[from].1);
        let (end, b) = (&samples[to].0, &samples[to].1);
        let length = (end - start).max(1) as f64;
        let mut worst = (tolerance, None);
        for (index, (t, value)) in samples.iter().enumerate().take(to).skip(from + 1) {
            let along = (t - start) as f64 / length;
            let error = value
                .iter()
                .zip(a.iter().zip(b))
                .map(|(v, (a, b))| (v - (a + (b - a) * along)).abs())
                .fold(0.0, f64::max);
            if error > worst.0 {
                worst = (error, Some(index));
            }
        }
        if let Some(index) = worst.1 {
            keep[index] = true;
            spans.push((from, index));
            spans.push((index, to));
        }
    }
    (0..samples.len()).filter(|&i| keep[i]).collect()
}

impl Sequence {
    /// Lay a take over property track `track`: its keys from the take's first
    /// sample to its last give way to the reduced samples, linear between
    /// them. The new keys' ids; empty for a missing, locked or non-property
    /// track or an empty take.
    pub fn record_take(
        &mut self,
        track: Id,
        samples: &[(Tick, Vec<f64>)],
        tolerance: f64,
    ) -> Vec<Id> {
        let (Some((from, _)), Some((to, _))) = (samples.first(), samples.last()) else {
            return Vec::new();
        };
        let (from, to) = (*from, *to);
        let Some(found) = self.tracks.iter_mut().find(|t| t.id == track && !t.locked) else {
            return Vec::new();
        };
        let TrackData::Property { keys, .. } = &mut found.data else {
            return Vec::new();
        };
        keys.retain(|key| key.t < from || key.t > to);
        let mut made = Vec::new();
        for index in reduce(samples, tolerance) {
            let (t, channels) = &samples[index];
            let value = match channels.as_slice() {
                [number] => Value::Number(*number),
                channels => Value::Vector(channels.to_vec()),
            };
            if let Some(id) = self.set_key(track, *t, value) {
                made.push(id);
            }
        }
        for found in &mut self.tracks {
            if let TrackData::Property { keys, .. } = &mut found.data {
                for key in keys.iter_mut().filter(|k| made.contains(&k.id)) {
                    key.interp = Interp::Linear;
                }
            }
        }
        made
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{evaluate, Target, TRANSFORM};

    #[test]
    fn angles_go_on_past_a_full_turn() {
        let mut samples = vec![(0, vec![170.0]), (1, vec![-175.0]), (2, vec![-160.0])];
        unwrap_degrees(&mut samples);
        assert_eq!(samples[1].1, vec![185.0]);
        assert_eq!(samples[2].1, vec![200.0]);
    }

    #[test]
    fn a_straight_line_keeps_its_ends_and_a_corner_its_corner() {
        let line: Vec<_> = (0..50).map(|i| (i * 10, vec![i as f64, 0.0])).collect();
        assert_eq!(reduce(&line, 0.01), vec![0, 49]);
        let corner: Vec<_> = (0..=20)
            .map(|i| (i * 10, vec![f64::from(10 - (i as i32 - 10).abs())]))
            .collect();
        assert_eq!(reduce(&corner, 0.01), vec![0, 10, 20]);
        assert_eq!(reduce(&corner[..2], 0.01), vec![0, 1]);
    }

    #[test]
    fn a_take_replaces_only_the_keys_it_spans() {
        let mut sequence = Sequence::new("s");
        let bound = sequence.add_binding("A", Target::Object("a".into()));
        let track = sequence.add_track(
            bound,
            TrackData::Property {
                component: TRANSFORM.into(),
                property: "position".into(),
                keys: Vec::new(),
            },
        );
        for t in [0, 500, 2000] {
            sequence.set_key(track, t, Value::Vector(vec![9.0; 3]));
        }
        let take: Vec<_> = (0..=10)
            .map(|i| (100 + i * 100, vec![i as f64; 3]))
            .collect();
        let made = sequence.record_take(track, &take, 0.01);
        assert_eq!(made.len(), 2);
        let TrackData::Property { keys, .. } = &sequence.track(track).unwrap().data else {
            panic!("property");
        };
        let times: Vec<_> = keys.iter().map(|k| k.t).collect();
        assert_eq!(times, [0, 100, 1100, 2000]);
        assert_eq!(evaluate(keys, 600), Some(Value::Vector(vec![5.0; 3])));
    }
}
