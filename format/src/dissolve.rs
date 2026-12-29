//! Dissolves on camera cuts. A shot with a dissolve starts as the picture
//! before the cut and mixes into its own camera over [`Shot::dissolve`] ticks.
//! The outgoing picture is held still (a frozen dissolve).

use crate::{Id, Sequence, Shot, Tick};

/// Whether a shot's dissolve is left out of the file.
pub(crate) fn is_cut(length: &Tick) -> bool {
    *length == 0
}

impl Sequence {
    /// The ticks shot `index` dissolves over: what it asks for, no longer
    /// than the shot itself.
    pub fn dissolve_length(&self, index: usize) -> Tick {
        self.shots.get(index).map_or(0, |shot| {
            shot.dissolve.min(self.shot_end(index) - shot.start).max(0)
        })
    }

    /// The dissolve running at `t`: its shot, and the weight of the outgoing
    /// picture, 1 at the cut and down towards 0.
    pub fn dissolve_at(&self, t: Tick) -> Option<(&Shot, f32)> {
        let after = self.shots.partition_point(|s| s.start <= t);
        let index = after.checked_sub(1)?;
        let length = self.dissolve_length(index);
        let into = t - self.shots[index].start;
        (into < length).then(|| {
            let weight = 1.0 - into as f64 / length as f64;
            (&self.shots[index], weight as f32)
        })
    }

    /// Dissolve into shot `id` over `length` ticks; 0 makes it a plain cut.
    /// Returns whether there is such a shot.
    pub fn set_dissolve(&mut self, id: Id, length: Tick) -> bool {
        let Some(index) = self.shots.iter().position(|s| s.id == id) else {
            return false;
        };
        let room = self.shot_end(index) - self.shots[index].start;
        self.shots[index].dissolve = length.clamp(0, room);
        true
    }
}

#[cfg(test)]
mod tests {
    use crate::{Sequence, Target, TICKS_PER_SECOND};

    #[test]
    fn a_dissolve_weighs_the_outgoing_picture_down_over_its_length() {
        let mut sequence = Sequence::new("cuts");
        let a = sequence.add_binding("A", Target::Object("a".into()));
        let b = sequence.add_binding("B", Target::Object("b".into()));
        sequence.punch_camera(0, a);
        sequence.punch_camera(2 * TICKS_PER_SECOND, b);
        let shot = sequence.shots[1].id;
        assert_eq!(sequence.dissolve_at(2 * TICKS_PER_SECOND), None);
        let plain = sequence.to_json().unwrap();
        assert!(!plain.contains("dissolve"), "a cut is not written");

        assert!(sequence.set_dissolve(shot, TICKS_PER_SECOND));
        let weight = |t| sequence.dissolve_at(t).map(|(_, w)| w);
        assert_eq!(weight(2 * TICKS_PER_SECOND - 1), None);
        assert_eq!(weight(2 * TICKS_PER_SECOND), Some(1.0));
        assert_eq!(weight(5 * TICKS_PER_SECOND / 2), Some(0.5));
        assert_eq!(weight(3 * TICKS_PER_SECOND), None);
        let read = Sequence::from_json(sequence.to_json().unwrap().as_bytes()).unwrap();
        assert_eq!(read.shots[1].dissolve, TICKS_PER_SECOND);

        sequence.set_dissolve(shot, 100 * TICKS_PER_SECOND);
        assert_eq!(sequence.shots[1].dissolve, 8 * TICKS_PER_SECOND);
    }
}
