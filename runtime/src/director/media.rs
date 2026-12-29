//! The clips and subtitles under each playhead, given to the stage every
//! frame and released when they pass.

use std::collections::{BTreeMap, BTreeSet};

use pulsar_timeline::EvalMode;
use sequencer_format::{Id, Tick, WORLD_BINDING};

use super::{Director, Notice, PlayId, Player, Stage};

/// One clip under a playhead.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipCall {
    /// The play and the clip in it.
    pub key: (PlayId, Id),
    /// The stable id of the bound object; `None` for a track of the sequence.
    pub object: Option<String>,
    pub asset: String,
    /// Seconds into the asset, not yet wrapped by looping.
    pub local_time: f64,
    pub looping: bool,
    pub weight: f32,
    pub rate: f32,
}

/// What a play has live on the stage.
#[derive(Default)]
pub(super) struct Live {
    /// The driver of each live clip.
    clips: BTreeMap<Id, String>,
    lines: BTreeSet<Id>,
    preloaded: bool,
}

impl Director {
    /// How clips are sampled; [`EvalMode::Baking`] for a render to disk.
    pub fn set_eval_mode(&mut self, mode: EvalMode) {
        self.mode = mode;
    }

    pub(super) fn play_media(&mut self, stage: &mut dyn Stage) {
        let mode = self.mode;
        // A clip's rate is per second of game time, which a sequence's own
        // dilation does not slow its playhead by.
        let dilation = f64::from(self.dilation());
        let mut calls: BTreeMap<String, Vec<ClipCall>> = BTreeMap::new();
        let mut released: BTreeMap<String, Vec<(PlayId, Id)>> = BTreeMap::new();
        for player in &mut self.players {
            // So the first sample of a later clip is not late.
            if !std::mem::replace(&mut player.media.preloaded, true) {
                stage.preload(&player.sequence);
            }
            let t = player.time.round() as Tick;
            let running = !player.paused && player.flow.waiting.is_none();
            let rate = if running {
                player.rate() / dilation
            } else {
                0.0
            };
            let mut live = BTreeMap::new();
            for active in player.sequence.clips_at(t) {
                let object = if active.binding == WORLD_BINDING {
                    None
                } else {
                    // A clip of an absent object is not played.
                    match player.objects.get(&active.binding) {
                        Some(object) => Some(object.clone()),
                        None => continue,
                    }
                };
                live.insert(active.clip.id, active.driver.to_owned());
                calls
                    .entry(active.driver.to_owned())
                    .or_default()
                    .push(ClipCall {
                        key: (player.id, active.clip.id),
                        object,
                        asset: active.clip.asset.clone(),
                        local_time: active.local_time,
                        looping: active.clip.looping,
                        weight: active.weight,
                        rate: (active.clip.rate() * rate) as f32,
                    });
            }
            for (clip, driver) in &player.media.clips {
                if live.get(clip) != Some(driver) {
                    released
                        .entry(driver.clone())
                        .or_default()
                        .push((player.id, *clip));
                }
            }
            player.media.clips = live;

            let lines = player.sequence.subtitles_at(t);
            let now: BTreeSet<Id> = lines.iter().map(|l| l.id).collect();
            for gone in player.media.lines.difference(&now) {
                stage.subtitle((player.id, *gone), None);
            }
            for line in lines {
                stage.subtitle((player.id, line.id), Some(line));
            }
            player.media.lines = now;
        }
        for (driver, keys) in released {
            stage.release_clips(&driver, &keys);
        }
        for (driver, calls) in calls {
            if let Err(error) = stage.evaluate_clips(&driver, &calls, mode) {
                self.notices.push(Notice {
                    key: format!("driver:{driver}"),
                    message: error,
                });
            }
        }
    }

    /// Release everything a play that ended has live.
    pub(super) fn release_media(stage: &mut dyn Stage, player: &Player) {
        let mut released: BTreeMap<&str, Vec<(PlayId, Id)>> = BTreeMap::new();
        for (clip, driver) in &player.media.clips {
            released.entry(driver).or_default().push((player.id, *clip));
        }
        for (driver, keys) in released {
            stage.release_clips(driver, &keys);
        }
        for line in &player.media.lines {
            stage.subtitle((player.id, *line), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use sequencer_format::{
        ChoiceOption, EventKey, MarkerAction, Sequence, SubtitleClip, Target, TrackData, Value,
        TICKS_PER_SECOND,
    };

    use super::*;
    use crate::director::{PlayOptions, PropertyRef, SignalKind};

    const S: Tick = TICKS_PER_SECOND;

    #[derive(Default)]
    struct Fake {
        live: BTreeSet<(PlayId, Id)>,
        samples: Vec<ClipCall>,
        released: Vec<(PlayId, Id)>,
        lines: BTreeSet<(PlayId, Id)>,
        calls: Vec<String>,
    }

    impl Stage for Fake {
        fn resolve(&self, object: &str) -> Option<String> {
            Some(object.into())
        }
        fn read(&self, _: &PropertyRef) -> Option<Value> {
            None
        }
        fn write(&mut self, _: &PropertyRef, _: &Value) -> Result<(), String> {
            Ok(())
        }
        fn call(&mut self, _: &str, _: &str, method: &str) -> Result<(), String> {
            self.calls.push(method.into());
            Ok(())
        }
        fn set_view(&mut self, _: Option<&str>) {}
        fn evaluate_clips(
            &mut self,
            _: &str,
            calls: &[ClipCall],
            _: EvalMode,
        ) -> Result<(), String> {
            self.live.extend(calls.iter().map(|c| c.key));
            self.samples.extend_from_slice(calls);
            Ok(())
        }
        fn release_clips(&mut self, _: &str, keys: &[(PlayId, Id)]) {
            for key in keys {
                self.live.remove(key);
                self.released.push(*key);
            }
        }
        fn subtitle(&mut self, key: (PlayId, Id), line: Option<&SubtitleClip>) {
            match line {
                Some(_) => self.lines.insert(key),
                None => self.lines.remove(&key),
            };
        }
    }

    /// A clip over 1s..3s, a line over 0s..2s, events at 1s, 2.5s and 3.5s.
    fn sequence(edit: impl FnOnce(&mut Sequence)) -> Arc<Sequence> {
        let mut seq = Sequence::new("s");
        seq.duration = 4 * S;
        let clips = seq.add_track(
            WORLD_BINDING,
            TrackData::Clips {
                driver: "audio".into(),
                clips: Vec::new(),
            },
        );
        seq.add_clip(clips, "a.wav", S, 2 * S).unwrap();
        let lines = seq.add_track(WORLD_BINDING, TrackData::Subtitles(Vec::new()));
        seq.add_subtitle(lines, "hi", 0, 2 * S).unwrap();
        let door = seq.add_binding("Door", Target::Object("door".into()));
        let events = [(S, "one"), (5 * S / 2, "two"), (7 * S / 2, "three")]
            .map(|(t, method)| EventKey {
                id: seq.alloc_id(),
                t,
                component: "Door".into(),
                method: method.into(),
                required: true,
            })
            .to_vec();
        seq.add_track(door, TrackData::Events(events));
        edit(&mut seq);
        Arc::new(seq)
    }

    fn start(seq: Arc<Sequence>) -> (Director, Fake, PlayId) {
        let mut director = Director::default();
        let id = director.play(seq, PlayOptions::default(), "test").unwrap();
        let mut stage = Fake::default();
        director.advance(&mut stage, 0.0);
        (director, stage, id)
    }

    #[test]
    fn clips_and_lines_are_live_while_under_the_playhead() {
        let (mut director, mut stage, id) = start(sequence(|_| {}));
        assert_eq!((stage.live.len(), stage.lines.len()), (0, 1));
        director.advance(&mut stage, 1.5);
        assert_eq!((stage.live.len(), stage.lines.len()), (1, 1));
        assert_eq!(stage.samples.last().unwrap().local_time, 0.5);
        director.set_paused(id, true);
        director.advance(&mut stage, 1.0);
        assert_eq!(stage.samples.last().unwrap().rate, 0.0, "held still");
        director.set_paused(id, false);
        director.advance(&mut stage, 2.0);
        assert!(stage.live.is_empty() && stage.lines.is_empty());
        assert_eq!(stage.released.len(), 1);
    }

    #[test]
    fn stopping_releases_what_is_live() {
        let (mut director, mut stage, id) = start(sequence(|_| {}));
        director.advance(&mut stage, 1.5);
        director.stop(id);
        director.advance(&mut stage, 0.0);
        assert!(stage.live.is_empty() && stage.lines.is_empty());
    }

    #[test]
    fn a_choice_holds_until_picked_and_a_skip_takes_the_default() {
        let branch = |seq: &mut Sequence| {
            let ask = seq.add_marker(2 * S, "ask");
            seq.add_marker(3 * S, "end part");
            seq.set_marker_action(
                ask,
                Some(MarkerAction::Choice {
                    options: vec![ChoiceOption {
                        label: "Leave".into(),
                        to: "end part".into(),
                    }],
                    default: 0,
                }),
            );
        };
        let (mut director, mut stage, id) = start(sequence(branch));
        director.advance(&mut stage, 3.0);
        assert_eq!(director.time(id), Some(2.0));
        assert_eq!(director.choices(id), ["Leave"]);
        assert!(director
            .take_signals()
            .iter()
            .any(|s| s.kind == SignalKind::Choice("ask".into())));
        director.advance(&mut stage, 1.0);
        assert_eq!(director.time(id), Some(2.0));
        assert_eq!(stage.samples.last().unwrap().rate, 0.0);
        assert!(!director.choose(id, "Stay"));
        assert!(director.choose(id, "Leave"));
        director.advance(&mut stage, 0.0);
        director.advance(&mut stage, 0.75);
        // Jumped past "two"; "three" fires as it goes on.
        assert_eq!(stage.calls, ["one", "three"]);

        let (mut director, mut stage, id) = start(sequence(branch));
        director.skip(id);
        director.advance(&mut stage, 0.0);
        assert_eq!(stage.calls, ["one", "three"], "the default path only");
    }

    #[test]
    fn a_loop_repeats_until_released() {
        let (mut director, mut stage, id) = start(sequence(|seq| {
            seq.add_marker(S / 2, "from");
            let back = seq.add_marker(2 * S, "back");
            seq.set_marker_action(back, Some(MarkerAction::Loop { to: "from".into() }));
        }));
        for _ in 0..8 {
            director.advance(&mut stage, 0.75);
        }
        assert!(director.time(id).unwrap() < 2.0);
        assert!(stage.calls.iter().all(|c| c == "one") && stage.calls.len() > 1);
        director.release_loop(id);
        for _ in 0..8 {
            director.advance(&mut stage, 0.75);
        }
        assert!(stage.calls.contains(&"three".to_owned()));
    }
}
