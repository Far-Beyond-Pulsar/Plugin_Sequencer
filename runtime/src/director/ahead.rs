//! Where the running plays will look soon, for streaming to read ahead.

use std::sync::Arc;

use sequencer_format::{Sequence, Tick, TICKS_PER_SECOND};

use super::Director;

/// A cut that is about to happen.
pub struct Upcoming {
    /// The camera object, when it is bound already.
    pub object: Option<String>,
    pub sequence: Arc<Sequence>,
    /// The camera's binding.
    pub camera: sequencer_format::Id,
    /// When in the sequence the shot starts.
    pub at: Tick,
}

impl Director {
    /// The shots starting within `seconds` of each running play's playhead,
    /// a looping one's start included.
    pub fn upcoming_shots(&self, seconds: f64) -> Vec<Upcoming> {
        let mut upcoming = Vec::new();
        for player in self.players.iter().filter(|p| p.ending.is_none()) {
            let now = player.time.round() as Tick;
            let reach = (seconds * player.rate().max(1.0) * TICKS_PER_SECOND as f64) as Tick;
            let duration = player.sequence.duration;
            let wrapped = if player.looping() {
                now + reach - duration
            } else {
                -1
            };
            for shot in &player.sequence.shots {
                let ahead = shot.start > now && shot.start <= now + reach;
                if ahead || shot.start <= wrapped {
                    upcoming.push(Upcoming {
                        object: player.objects.get(&shot.camera).cloned(),
                        sequence: player.sequence.clone(),
                        camera: shot.camera,
                        at: shot.start,
                    });
                }
            }
        }
        upcoming
    }
}

#[cfg(test)]
mod tests {
    use sequencer_format::Target;

    use super::*;
    use crate::director::PlayOptions;

    #[test]
    fn only_the_cuts_coming_up_are_named() {
        let mut sequence = Sequence::new("s");
        sequence.duration = 60 * TICKS_PER_SECOND;
        let a = sequence.add_binding("A", Target::Object("a".into()));
        let b = sequence.add_binding("B", Target::Object("b".into()));
        sequence.punch_camera(0, a);
        sequence.punch_camera(30 * TICKS_PER_SECOND, b);
        let mut director = Director::default();
        let id = director
            .play(Arc::new(sequence), PlayOptions::default(), "test")
            .unwrap();
        assert!(director.upcoming_shots(5.0).is_empty());
        director.seek(id, 27.0);
        let next = director.upcoming_shots(5.0);
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].camera, b);
    }
}
