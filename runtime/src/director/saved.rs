//! What of the director a saved game holds, so a game saved in the middle of a
//! cutscene resumes there: which plays run, their playheads and what each
//! property held before them. Sequences are named by file and loaded again;
//! entities by stable id.

use std::collections::{BTreeMap, BTreeSet};

use sequencer_format::{Tick, Value};
use serde::{Deserialize, Serialize};

use super::waiting::{Resume, Waiting};
use super::{Director, PlayId, PlayOptions, PropertyRef};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedDirector {
    /// The last id given out, so ids scripts hold are not given again.
    pub next: PlayId,
    pub plays: Vec<SavedPlay>,
    /// What driven properties held before any sequence.
    pub before: Vec<(SavedProperty, Value)>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedPlay {
    pub id: PlayId,
    pub source: String,
    /// The stable id of the object that played it.
    pub owner: Option<String>,
    pub bindings: BTreeMap<String, String>,
    pub looping: Option<bool>,
    pub rate: Option<f64>,
    /// The playhead in ticks.
    pub time: f64,
    /// Events at or before this tick have fired.
    pub fired: Tick,
    pub paused: bool,
    pub holds: Vec<SavedProperty>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SavedProperty {
    pub object: String,
    pub component: String,
    pub property: String,
}

impl From<&PropertyRef> for SavedProperty {
    fn from(p: &PropertyRef) -> Self {
        Self {
            object: p.object.clone(),
            component: p.component.clone(),
            property: p.property.clone(),
        }
    }
}

impl From<SavedProperty> for PropertyRef {
    fn from(p: SavedProperty) -> Self {
        Self {
            object: p.object,
            component: p.component,
            property: p.property,
        }
    }
}

fn play_of(id: PlayId, options: &PlayOptions, owner: &impl Fn(u64) -> Option<String>) -> SavedPlay {
    SavedPlay {
        id,
        source: options.source.clone(),
        owner: options.owner.and_then(owner),
        bindings: options.bindings.clone(),
        looping: options.looping,
        rate: options.rate,
        fired: -1,
        ..SavedPlay::default()
    }
}

impl Director {
    /// The plays to save, or `None` when nothing runs. Plays not loaded from
    /// a file cannot be resumed and are left out. `owner` names an entity.
    pub fn save(&self, owner: impl Fn(u64) -> Option<String>) -> Option<SavedDirector> {
        let running = self
            .players
            .iter()
            // A client's plays are the server's to keep.
            .filter(|p| p.ending.is_none() && !p.options.follows_server)
            .filter(|p| !p.options.source.is_empty())
            .map(|p| SavedPlay {
                time: p.time,
                // A play held at a choice stops there again when resumed.
                fired: p.fired - i64::from(p.flow.waiting.is_some()),
                paused: p.paused,
                holds: p.holds.iter().map(SavedProperty::from).collect(),
                ..play_of(p.id, &p.options, &owner)
            });
        let waiting = self.waiting.iter().map(|w| {
            let mut play = play_of(w.id, &w.options, &owner);
            play.paused = w.paused;
            if let Some(resume) = &w.resume {
                play.time = resume.time;
                play.fired = resume.fired;
                play.holds = resume.holds.iter().map(SavedProperty::from).collect();
            }
            play
        });
        let plays: Vec<SavedPlay> = running.chain(waiting).collect();
        if plays.is_empty() {
            return None;
        }
        Some(SavedDirector {
            next: self.next,
            plays,
            before: self
                .before
                .iter()
                .map(|(target, value)| (target.into(), value.clone()))
                .collect(),
        })
    }

    /// Take up what [`save`](Self::save) wrote, in a director nothing has
    /// played in yet. The plays wait for their files.
    pub fn resume(&mut self, saved: SavedDirector, owner: impl Fn(&str) -> Option<u64>) {
        self.next = self.next.max(saved.next);
        self.before.extend(
            saved
                .before
                .into_iter()
                .map(|(target, value)| (target.into(), value)),
        );
        for play in saved.plays {
            self.next = self.next.max(play.id);
            let holds: BTreeSet<PropertyRef> = play.holds.into_iter().map(Into::into).collect();
            self.waiting.push_back(Waiting {
                id: play.id,
                options: PlayOptions {
                    bindings: play.bindings,
                    looping: play.looping,
                    rate: play.rate,
                    owner: play.owner.as_deref().and_then(&owner),
                    source: play.source,
                    ..PlayOptions::default()
                },
                caller: "a saved game".into(),
                paused: play.paused,
                seek: None,
                skip: false,
                resume: Some(Resume {
                    time: play.time,
                    fired: play.fired,
                    holds,
                }),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sequencer_format::{Sequence, TICKS_PER_SECOND};

    use super::*;

    #[test]
    fn a_saved_play_resumes_where_it_was_without_starting_again() {
        let mut sequence = Sequence::new("s");
        sequence.duration = 10 * TICKS_PER_SECOND;
        let sequence = Arc::new(sequence);
        let mut director = Director::default();
        let options = PlayOptions {
            source: "a.sequence".into(),
            owner: Some(7),
            ..PlayOptions::default()
        };
        let id = director.play(sequence.clone(), options, "test").unwrap();
        director.seek(id, 4.0);
        director.set_paused(id, true);
        let saved = director.save(|_| Some("player".into())).unwrap();
        let json = serde_json::to_string(&saved).unwrap();
        let saved: SavedDirector = serde_json::from_str(&json).unwrap();

        let mut loaded = Director::default();
        loaded.resume(saved, |_| Some(9));
        assert!(loaded.is_playing(id));
        loaded.arrive(|_| Some(Ok(sequence.clone())));
        assert_eq!(loaded.time(id), Some(4.0));
        assert_eq!(loaded.player(id).map(|p| p.paused), Some(true));
        assert!(loaded.take_signals().is_empty());
        assert_eq!(loaded.player(id).and_then(|p| p.options.owner), Some(9));
        assert!(Director::default().save(|_| None).is_none());
    }
}
