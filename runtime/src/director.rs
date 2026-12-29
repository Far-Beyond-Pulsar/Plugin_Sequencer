//! The one director of a session: which sequences play, what each drives and
//! how they give it back.
//!
//! Pure logic over a [`Stage`], so it is tested without a world.
//!
//! A sequence is *exclusive* unless its asset says `layered`: starting an
//! exclusive one ends the one playing, as if skipped, so the events the game
//! depends on still fire. Layered sequences run beside it; where both drive a
//! property the exclusive one wins, and between layered ones the later.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sequencer_format::{
    evaluate, seconds_to_ticks, Id, Sequence, Target, Tick, TrackData, Value, TICKS_PER_SECOND,
};

pub type PlayId = u64;

/// One property of one object.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PropertyRef {
    /// The object's stable id.
    pub object: String,
    pub component: String,
    pub property: String,
}

/// What the director drives. Objects are named by stable id.
pub trait Stage {
    /// The stable id of the object `object` names, while there is one.
    fn resolve(&self, object: &str) -> Option<String>;
    fn read(&self, property: &PropertyRef) -> Option<Value>;
    fn write(&mut self, property: &PropertyRef, value: &Value) -> Result<(), String>;
    fn call(&mut self, object: &str, component: &str, method: &str) -> Result<(), String>;
    /// The object the frame looks through, or `None` to give the view back.
    fn set_view(&mut self, object: Option<&str>);
}

/// What a play call changes from the asset.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlayOptions {
    /// Objects by binding name, over the asset's own.
    pub bindings: BTreeMap<String, String>,
    pub looping: Option<bool>,
    pub rate: Option<f64>,
    /// The entity that played it, whose channel its events also go to.
    pub owner: Option<u64>,
    /// The file it was loaded from, named in its events; the sequence's name
    /// when empty.
    pub source: String,
}

/// Something the game is told: see [`crate::events`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signal {
    pub play: PlayId,
    pub sequence: String,
    pub owner: Option<u64>,
    pub kind: SignalKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignalKind {
    Started,
    /// The playhead passed the marker of this name.
    Marker(String),
    Ended(Outcome),
}

/// How a play ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Finished,
    Skipped,
    Interrupted,
    Stopped,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The playing sequence, named, may not be interrupted.
    Uninterruptible(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Uninterruptible(name) => write!(f, "`{name}` cannot be interrupted"),
        }
    }
}

/// Something worth a warning: an interruption, a missing binding, a failed
/// write. The host logs and publishes them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    /// Stable for the same problem.
    pub key: String,
    pub message: String,
}

#[derive(Clone, Copy, PartialEq)]
enum Ending {
    Skip,
    Interrupt,
    Stop,
}

struct Player {
    id: PlayId,
    sequence: Arc<Sequence>,
    options: PlayOptions,
    /// Binding id to stable id. A binding whose object is absent is looked
    /// for again each advance.
    objects: BTreeMap<Id, String>,
    /// The absent bindings already warned about.
    missing: BTreeSet<Id>,
    time: f64,
    /// Events at or before this tick have fired.
    fired: Tick,
    paused: bool,
    ending: Option<Ending>,
    holds: BTreeSet<PropertyRef>,
    /// Whether its start has been signalled.
    started: bool,
}

impl Player {
    fn signal(&self, kind: SignalKind) -> Signal {
        let source = &self.options.source;
        Signal {
            play: self.id,
            sequence: if source.is_empty() {
                self.sequence.name.clone()
            } else {
                source.clone()
            },
            owner: self.options.owner,
            kind,
        }
    }

    fn layered(&self) -> bool {
        self.sequence.settings.layered
    }

    fn looping(&self) -> bool {
        self.options
            .looping
            .unwrap_or(self.sequence.settings.looping)
    }

    fn rate(&self) -> f64 {
        self.options
            .rate
            .unwrap_or(self.sequence.settings.rate)
            .max(0.0)
    }
}

#[derive(Default)]
pub struct Director {
    players: Vec<Player>,
    /// What each driven property held before any sequence touched it.
    before: BTreeMap<PropertyRef, Value>,
    next: PlayId,
    view: Option<String>,
    ended: BTreeMap<PlayId, Outcome>,
    notices: Vec<Notice>,
    signals: Vec<Signal>,
}

impl Director {
    /// Start `sequence`. An exclusive one ends the exclusive one playing (on
    /// the next [`advance`](Self::advance)), with a notice naming both and
    /// `caller`.
    pub fn play(
        &mut self,
        sequence: Arc<Sequence>,
        options: PlayOptions,
        caller: &str,
    ) -> Result<PlayId, Refused> {
        if !sequence.settings.layered {
            if let Some(current) = self
                .players
                .iter_mut()
                .find(|p| !p.layered() && p.ending.is_none())
            {
                let name = current.sequence.name.clone();
                if !current.sequence.settings.interruptible {
                    self.notices.push(Notice {
                        key: format!("refused:{name}:{}", sequence.name),
                        message: format!(
                            "`{}` (from {caller}) was not played: `{name}` cannot be interrupted",
                            sequence.name
                        ),
                    });
                    return Err(Refused::Uninterruptible(name));
                }
                current.ending = Some(Ending::Interrupt);
                self.notices.push(Notice {
                    key: format!("interrupted:{name}:{}", sequence.name),
                    message: format!("`{}` (from {caller}) interrupted `{name}`", sequence.name),
                });
            }
        }
        self.next += 1;
        self.players.push(Player {
            id: self.next,
            sequence,
            options,
            objects: BTreeMap::new(),
            missing: BTreeSet::new(),
            time: 0.0,
            fired: -1,
            paused: false,
            ending: None,
            holds: BTreeSet::new(),
            started: false,
        });
        Ok(self.next)
    }

    fn player(&mut self, id: PlayId) -> Option<&mut Player> {
        self.players.iter_mut().find(|p| p.id == id)
    }

    pub fn stop(&mut self, id: PlayId) {
        if let Some(p) = self.player(id) {
            p.ending = Some(Ending::Stop);
        }
    }

    pub fn stop_all(&mut self) {
        for p in &mut self.players {
            p.ending = Some(Ending::Stop);
        }
    }

    /// Jump to the end, if the sequence allows it.
    pub fn skip(&mut self, id: PlayId) {
        if let Some(p) = self.player(id).filter(|p| p.sequence.settings.skippable) {
            p.ending = Some(Ending::Skip);
        }
    }

    pub fn set_paused(&mut self, id: PlayId, paused: bool) {
        if let Some(p) = self.player(id) {
            p.paused = paused;
        }
    }

    /// Move the playhead. Events passed over do not fire.
    pub fn seek(&mut self, id: PlayId, seconds: f64) {
        if let Some(p) = self.player(id) {
            let t = seconds_to_ticks(seconds).clamp(0, p.sequence.duration);
            p.time = t as f64;
            p.fired = t - 1;
        }
    }

    pub fn is_playing(&self, id: PlayId) -> bool {
        self.players
            .iter()
            .any(|p| p.id == id && p.ending.is_none())
    }

    /// The playhead of a playing sequence, in seconds.
    pub fn time(&self, id: PlayId) -> Option<f64> {
        let p = self.players.iter().find(|p| p.id == id)?;
        Some(p.time / TICKS_PER_SECOND as f64)
    }

    /// How an ended play ended.
    pub fn outcome(&self, id: PlayId) -> Option<Outcome> {
        self.ended.get(&id).copied()
    }

    pub fn is_idle(&self) -> bool {
        self.players.is_empty()
    }

    pub fn take_notices(&mut self) -> Vec<Notice> {
        std::mem::take(&mut self.notices)
    }

    /// What has started, passed a marker or ended since the last call.
    pub fn take_signals(&mut self) -> Vec<Signal> {
        std::mem::take(&mut self.signals)
    }

    fn start_signals(&mut self) {
        for player in self.players.iter_mut().filter(|p| !p.started) {
            player.started = true;
            self.signals.push(player.signal(SignalKind::Started));
        }
    }

    /// One frame: end what is ending, move the playheads, fire events, write
    /// properties and choose the view.
    pub fn advance(&mut self, stage: &mut dyn Stage, delta_seconds: f64) {
        self.bind(stage);
        // Endings first, so a sequence that replaces another starts from
        // what the other left.
        for id in self.ids(|p| p.ending.is_some()) {
            self.end(stage, id);
        }
        // After the endings, so what replaced them is heard after them.
        self.start_signals();
        // Layered in start order, then the exclusive one, so it wins.
        let mut order = self.ids(Player::layered);
        order.extend(self.ids(|p| !p.layered()));
        let mut finished = Vec::new();
        for &id in &order {
            let Some(index) = self.players.iter().position(|p| p.id == id) else {
                continue;
            };
            let player = &mut self.players[index];
            let duration = player.sequence.duration;
            let starting = player.fired < 0;
            if !player.paused && !starting {
                player.time += delta_seconds * player.rate() * TICKS_PER_SECOND as f64;
            }
            if player.time >= duration as f64 {
                if player.looping() {
                    self.fire(stage, index, duration, false);
                    let player = &mut self.players[index];
                    player.time %= duration as f64;
                    player.fired = -1;
                } else {
                    player.time = duration as f64;
                    finished.push(id);
                }
            }
            let t = self.players[index].time.round() as Tick;
            self.fire(stage, index, t, false);
            self.apply(stage, index, t);
        }
        self.choose_view(stage);
        for id in finished {
            self.release(stage, id, Outcome::Finished);
        }
        if self.players.is_empty() {
            self.before.clear();
        }
        self.choose_view(stage);
    }

    fn ids(&self, filter: impl Fn(&Player) -> bool) -> Vec<PlayId> {
        self.players
            .iter()
            .filter(|p| filter(p))
            .map(|p| p.id)
            .collect()
    }

    fn bind(&mut self, stage: &mut dyn Stage) {
        for player in &mut self.players {
            for binding in &player.sequence.bindings {
                if player.objects.contains_key(&binding.id) {
                    continue;
                }
                let wanted = player
                    .options
                    .bindings
                    .get(&binding.name)
                    .or(match &binding.target {
                        Target::Object(id) => Some(id),
                        Target::Role { default } => default.as_ref(),
                    });
                match wanted.and_then(|wanted| stage.resolve(wanted)) {
                    Some(id) => {
                        player.objects.insert(binding.id, id);
                    }
                    None if player.missing.insert(binding.id) => self.notices.push(Notice {
                        key: format!("binding:{}:{}", player.sequence.name, binding.name),
                        message: format!(
                            "`{}`: no object for `{}`; its tracks are skipped until there is one",
                            player.sequence.name, binding.name
                        ),
                    }),
                    None => {}
                }
            }
        }
    }

    /// Call the events in `(fired, to]`; with `required_only`, only those
    /// the game depends on.
    fn fire(&mut self, stage: &mut dyn Stage, index: usize, to: Tick, required_only: bool) {
        let player = &mut self.players[index];
        let from = player.fired;
        player.fired = from.max(to);
        // A skipped or interrupted rest passes no markers.
        if !required_only {
            let markers = player
                .sequence
                .markers
                .iter()
                .filter(|m| m.t > from && m.t <= to);
            for marker in markers {
                self.signals
                    .push(player.signal(SignalKind::Marker(marker.name.clone())));
            }
        }
        let objects = &player.objects;
        let mut due = Vec::new();
        for track in player.sequence.tracks.iter().filter(|t| !t.muted) {
            let (TrackData::Events(events), Some(object)) =
                (&track.data, objects.get(&track.binding))
            else {
                continue;
            };
            due.extend(
                events
                    .iter()
                    .filter(|e| e.t > from && e.t <= to && (e.required || !required_only))
                    .map(|e| (e.t, object, e)),
            );
        }
        due.sort_by_key(|(t, _, _)| *t);
        for (_, object, event) in due {
            if let Err(error) = stage.call(object, &event.component, &event.method) {
                self.notices.push(Notice {
                    key: format!("event:{}:{}", player.sequence.name, event.id),
                    message: format!(
                        "`{}`: {}::{} failed: {error}",
                        player.sequence.name, event.component, event.method
                    ),
                });
            }
        }
    }

    fn apply(&mut self, stage: &mut dyn Stage, index: usize, t: Tick) {
        let player = &mut self.players[index];
        let objects = &player.objects;
        let live = |track: &&sequencer_format::Track| !track.muted && track.active_at(t);
        for track in player.sequence.tracks.iter().filter(live) {
            let TrackData::Property {
                component,
                property,
                keys,
            } = &track.data
            else {
                continue;
            };
            let (Some(object), Some(value)) = (objects.get(&track.binding), evaluate(keys, t))
            else {
                continue;
            };
            let target = PropertyRef {
                object: object.clone(),
                component: component.clone(),
                property: property.clone(),
            };
            if !self.before.contains_key(&target) {
                if let Some(original) = stage.read(&target) {
                    self.before.insert(target.clone(), original);
                }
            }
            match stage.write(&target, &value) {
                Ok(()) => {
                    player.holds.insert(target);
                }
                Err(error) => self.notices.push(Notice {
                    key: format!("write:{}:{}", player.sequence.name, track.id),
                    message: format!(
                        "`{}`: {component}.{property} was not written: {error}",
                        player.sequence.name
                    ),
                }),
            }
        }
    }

    /// End a skipped, interrupted or stopped play. Skipped and interrupted
    /// ones reach their end state first.
    fn end(&mut self, stage: &mut dyn Stage, id: PlayId) {
        let Some(index) = self.players.iter().position(|p| p.id == id) else {
            return;
        };
        let outcome = match self.players[index].ending {
            Some(Ending::Stop) | None => Outcome::Stopped,
            Some(ending) => {
                let duration = self.players[index].sequence.duration;
                self.fire(stage, index, duration, true);
                self.apply(stage, index, duration);
                match ending {
                    Ending::Skip => Outcome::Skipped,
                    _ => Outcome::Interrupted,
                }
            }
        };
        self.release(stage, id, outcome);
    }

    /// Drop a play: put back what it alone held, if its asset asks.
    fn release(&mut self, stage: &mut dyn Stage, id: PlayId, outcome: Outcome) {
        let Some(index) = self.players.iter().position(|p| p.id == id) else {
            return;
        };
        let player = self.players.remove(index);
        if !player.started {
            self.signals.push(player.signal(SignalKind::Started));
        }
        self.signals.push(player.signal(SignalKind::Ended(outcome)));
        for target in &player.holds {
            if self.players.iter().any(|p| p.holds.contains(target)) {
                continue;
            }
            let original = self.before.remove(target);
            if let (true, Some(original)) = (player.sequence.settings.restore_at_end, original) {
                if let Err(error) = stage.write(target, &original) {
                    tracing::warn!("sequencer: restoring {target:?} failed: {error}");
                }
            }
        }
        self.ended.insert(id, outcome);
        // Only recent outcomes are asked about.
        while self.ended.len() > 64 {
            self.ended.pop_first();
        }
    }

    fn choose_view(&mut self, stage: &mut dyn Stage) {
        let shot = |p: &Player| {
            let t = p.time.round() as Tick;
            let camera = p.sequence.shot_at(t)?.camera;
            p.objects.get(&camera).cloned()
        };
        let exclusive = self.players.iter().filter(|p| !p.layered()).find_map(shot);
        let view = exclusive.or_else(|| {
            self.players
                .iter()
                .rev()
                .filter(|p| p.layered())
                .find_map(shot)
        });
        if view != self.view {
            stage.set_view(view.as_deref());
            self.view = view;
        }
    }
}

#[cfg(test)]
mod tests;
