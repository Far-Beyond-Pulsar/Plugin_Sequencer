//! Plays whose sequence is not loaded yet: a first play, or one a saved game
//! brought back. They have their id and answer to it, and start in the order
//! they were asked for once their files are in.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

use sequencer_format::{Sequence, Tick};

use super::{Director, Notice, Outcome, PlayId, PlayOptions, PropertyRef, Signal, SignalKind};

/// Where a saved play was.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Resume {
    pub time: f64,
    pub fired: Tick,
    pub holds: BTreeSet<PropertyRef>,
}

#[derive(Clone, Debug)]
pub(super) struct Waiting {
    pub id: PlayId,
    pub options: PlayOptions,
    pub caller: String,
    pub paused: bool,
    pub seek: Option<f64>,
    pub skip: bool,
    pub resume: Option<Resume>,
}

impl Waiting {
    fn signal(&self, kind: SignalKind) -> Signal {
        Signal {
            play: self.id,
            sequence: self.options.source.clone(),
            owner: self.options.owner,
            kind,
        }
    }
}

pub(super) type Queue = VecDeque<Waiting>;

impl Director {
    /// Play the sequence at `options.source` once it is loaded
    /// ([`arrive`](Self::arrive)).
    pub fn request(&mut self, options: PlayOptions, caller: &str) -> PlayId {
        self.next += 1;
        self.waiting.push_back(Waiting {
            id: self.next,
            options,
            caller: caller.to_owned(),
            paused: false,
            seek: None,
            skip: false,
            resume: None,
        });
        self.next
    }

    pub fn has_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// The files the waiting plays need.
    pub fn awaited(&self) -> impl Iterator<Item = &str> {
        self.waiting.iter().map(|w| w.options.source.as_str())
    }

    /// Start the waiting plays whose sequence `load` has (`None`: not yet),
    /// stopping at the first it does not.
    pub fn arrive(&mut self, mut load: impl FnMut(&str) -> Option<Result<Arc<Sequence>, String>>) {
        while let Some(loaded) = self.waiting.front().and_then(|w| load(&w.options.source)) {
            let Some(waiting) = self.waiting.pop_front() else {
                break;
            };
            match loaded {
                Ok(sequence) => self.begin(sequence, waiting),
                Err(error) => {
                    self.notices.push(Notice {
                        key: format!("load:{}", waiting.options.source),
                        message: error,
                    });
                    self.give_up(&waiting);
                }
            }
        }
    }

    /// Start a waiting play under the id it was given.
    fn begin(&mut self, sequence: Arc<Sequence>, waiting: Waiting) {
        let next = self.next;
        self.next = waiting.id - 1;
        let played = self.play(sequence, waiting.options.clone(), &waiting.caller);
        self.next = next;
        let Ok(id) = played else {
            self.give_up(&waiting);
            return;
        };
        if let Some(seconds) = waiting.seek {
            self.seek(id, seconds);
        }
        if let Some(resume) = waiting.resume {
            if let Some(player) = self.player(id) {
                player.time = resume.time;
                player.fired = resume.fired;
                player.holds = resume.holds;
                // It was heard of when it first started.
                player.started = true;
            }
        }
        self.set_paused(id, waiting.paused);
        if waiting.skip {
            self.skip(id);
        }
    }

    /// A waiting play that will never run: whoever waits for it hears.
    pub(super) fn give_up(&mut self, waiting: &Waiting) {
        if waiting.resume.is_none() {
            self.signals.push(waiting.signal(SignalKind::Started));
        }
        self.signals
            .push(waiting.signal(SignalKind::Ended(Outcome::Stopped)));
        self.ended.insert(waiting.id, Outcome::Stopped);
    }

    pub(super) fn waiting_mut(&mut self, id: PlayId) -> Option<&mut Waiting> {
        self.waiting.iter_mut().find(|w| w.id == id)
    }

    pub(super) fn stop_waiting(&mut self, id: Option<PlayId>) {
        let (stopped, kept): (Queue, Queue) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(|w| id.is_none_or(|id| w.id == id));
        self.waiting = kept;
        for waiting in &stopped {
            self.give_up(waiting);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(source: &str) -> PlayOptions {
        PlayOptions {
            source: source.into(),
            ..PlayOptions::default()
        }
    }

    #[test]
    fn a_waiting_play_keeps_its_id_and_starts_in_order() {
        let mut director = Director::default();
        let first = director.request(options("a"), "test");
        let second = director.request(options("b"), "test");
        assert!(director.is_playing(first) && !director.is_idle());
        director.set_paused(second, true);
        // The second is loaded first and waits its turn.
        director.arrive(|path| (path == "b").then(|| Ok(Arc::new(Sequence::new("b")))));
        assert!(director.has_waiting());
        director.arrive(|path| {
            let mut sequence = Sequence::new(path);
            sequence.settings.layered = true;
            Some(Ok(Arc::new(sequence)))
        });
        assert!(!director.has_waiting());
        assert!(director.is_playing(first) && director.is_playing(second));
        assert_eq!(director.player(second).map(|p| p.paused), Some(true));
    }

    #[test]
    fn a_play_that_cannot_load_or_is_stopped_says_so() {
        let mut director = Director::default();
        let failed = director.request(options("a"), "test");
        director.arrive(|_| Some(Err("no such file".into())));
        assert_eq!(director.outcome(failed), Some(Outcome::Stopped));
        assert_eq!(director.take_signals().len(), 2);
        let stopped = director.request(options("b"), "test");
        director.stop(stopped);
        assert!(!director.is_playing(stopped) && director.is_idle());
    }
}
