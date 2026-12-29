//! Multiplayer: the players' machines play what the server plays.
//!
//! The server says, as replicated state
//! (`pulsar_class::replication::ReplicatedStateRegistration`), its sequencer
//! clock under key 0 and each of its plays under the play's id: the file, the
//! tick of the clock at which the playhead was 0, the rate and the bindings.
//! Of each key a player gets the newest, so one who joins late hears every
//! running play and starts it part way through.
//!
//! What is heard is only kept; [`follow`], before each step of the director,
//! starts, corrects and ends the local plays. A followed play animates and
//! cuts the camera as the server's does and calls no event method: those run
//! with authority only, and their effects replicate.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use pulsar_class::replication::{has_authority, MAX_PIECE};
use pulsar_scene_model::{Name, SceneWorldExt};
use pulsar_scenedb::World;
use sequencer_format::{ticks_to_seconds, Tick, TICKS_PER_SECOND};
use serde::{Deserialize, Serialize};

use crate::director::{Outcome, PlayId, PlayOptions, PlayState};
use crate::session::{with_playback, Playback};

/// The name of the replicated state.
pub const STATE: &str = "sequencer.plays";
/// The key of the clock; play ids start at 1.
const CLOCK: u64 = 0;
const CLOCK_EVERY: Tick = TICKS_PER_SECOND / 4;
/// A start tick that moved less than this is not said again.
const SAME_START: Tick = TICKS_PER_SECOND / 10;
/// How long an ended play stays told before its key goes.
const KEEP_ENDED: Tick = 5 * TICKS_PER_SECOND;
/// A followed play further than this from the server's is moved, in seconds.
const DRIFT: f64 = 0.25;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Told {
    path: String,
    /// The server's clock when the playhead was 0.
    start: Tick,
    rate: f64,
    /// Where it is held while paused.
    held: Option<Tick>,
    looping: bool,
    /// The stable id of the object that played it.
    owner: Option<String>,
    bindings: BTreeMap<String, String>,
    ended: Option<Ended>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Ended {
    Finished,
    Skipped,
    Interrupted,
    Stopped,
}

impl From<Outcome> for Ended {
    fn from(outcome: Outcome) -> Self {
        match outcome {
            Outcome::Finished => Self::Finished,
            Outcome::Skipped => Self::Skipped,
            Outcome::Interrupted => Self::Interrupted,
            Outcome::Stopped => Self::Stopped,
        }
    }
}

impl From<Ended> for Outcome {
    fn from(ended: Ended) -> Self {
        match ended {
            Ended::Finished => Self::Finished,
            Ended::Skipped => Self::Skipped,
            Ended::Interrupted => Self::Interrupted,
            Ended::Stopped => Self::Stopped,
        }
    }
}

/// What the server has said so far.
#[derive(Default)]
struct Said {
    clock: Option<Tick>,
    /// Each play, with the clock when it was told as ended.
    plays: BTreeMap<PlayId, (Told, Tick)>,
}

struct Following {
    told: Told,
    /// The local play, once started. It is started once: one the player
    /// skipped here stays skipped.
    local: Option<PlayId>,
    tried: bool,
}

/// Both sides' memory, kept in [`Playback`].
#[derive(Default)]
pub(crate) struct Net {
    said: Mutex<Said>,
    /// The server's clock minus this one's, in seconds, once heard.
    ahead: Option<f64>,
    following: BTreeMap<u64, Following>,
    /// Plays the server no longer tells of.
    gone: BTreeSet<PlayId>,
}

fn ticks(seconds: f64) -> Tick {
    sequencer_format::seconds_to_ticks(seconds)
}

fn owner_id(world: &World, bits: u64) -> Option<String> {
    let (entity, _) = world
        .query::<&Name>()
        .find(|(entity, _)| entity.bits() == bits)?;
    world.stable_id_of(entity).map(str::to_owned)
}

fn tell(world: &World, play: PlayState, clock: Tick) -> Told {
    let running = !play.paused && play.rate > 0.0;
    let start = if running {
        clock - (play.time as f64 / play.rate).round() as Tick
    } else {
        0
    };
    Told {
        path: play.source,
        start,
        rate: play.rate,
        held: (!running).then_some(play.time),
        looping: play.looping,
        owner: play.owner.and_then(|bits| owner_id(world, bits)),
        bindings: play.bindings,
        ended: None,
    }
}

fn differs(a: &Told, b: &Told) -> bool {
    (a.start - b.start).abs() > SAME_START
        || Told {
            start: b.start,
            ..a.clone()
        } != *b
}

/// `ReplicatedStateRegistration::news`.
pub fn news(world: &World, anew: bool, say: &mut dyn FnMut(u64, Vec<u8>)) {
    let Some((_, playback)) = world.query::<&Playback>().next() else {
        return;
    };
    let mut said = playback.net.said.lock().unwrap_or_else(|e| e.into_inner());
    if anew {
        *said = Said::default();
    }
    let clock = ticks(playback.clock);
    let plays = playback.director.play_states();
    let running: BTreeSet<PlayId> = plays.iter().map(|p| p.id).collect();
    let due = !plays.is_empty() && said.clock.is_none_or(|at| clock - at >= CLOCK_EVERY);
    if due {
        say(CLOCK, clock.to_le_bytes().to_vec());
        said.clock = Some(clock);
    }
    for play in plays {
        let id = play.id;
        let told = tell(world, play, clock);
        if said
            .plays
            .get(&id)
            .is_none_or(|(old, _)| differs(old, &told))
        {
            if send(id, &told, say) {
                said.plays.insert(id, (told, clock));
            }
        }
    }
    let over: Vec<PlayId> = said
        .plays
        .keys()
        .copied()
        .filter(|id| !running.contains(id))
        .collect();
    for id in over {
        let Some((told, at)) = said.plays.get_mut(&id) else {
            continue;
        };
        if told.ended.is_none() {
            let outcome = playback.director.outcome(id).unwrap_or(Outcome::Stopped);
            told.ended = Some(outcome.into());
            *at = clock;
            let told = told.clone();
            send(id, &told, say);
        } else if clock - *at >= KEEP_ENDED {
            say(id, Vec::new());
            said.plays.remove(&id);
        }
    }
}

fn send(id: PlayId, told: &Told, say: &mut dyn FnMut(u64, Vec<u8>)) -> bool {
    match serde_json::to_vec(told) {
        Ok(bytes) if bytes.len() <= MAX_PIECE => {
            say(id, bytes);
            true
        }
        _ => {
            tracing::warn!(
                "sequencer: `{}` is too large to tell the players (too many bindings)",
                told.path
            );
            false
        }
    }
}

/// `ReplicatedStateRegistration::hear`.
pub fn hear(world: &mut World, key: u64, piece: &[u8]) -> Result<bool, String> {
    if has_authority(world) {
        return Err("only players are told".into());
    }
    let wrong = || "this is no sequence".to_string();
    with_playback(world, |playback| {
        if key == CLOCK {
            let Ok(bytes) = <[u8; 8]>::try_from(piece) else {
                return Err(wrong());
            };
            let sample = ticks_to_seconds(Tick::from_le_bytes(bytes)) - playback.clock;
            let net = &mut playback.net;
            // A later sample is a less delayed one; an earlier one is mostly
            // delay, so it only nudges.
            net.ahead = Some(match net.ahead {
                Some(ahead) if sample < ahead => ahead + (sample - ahead) * 0.05,
                _ => sample,
            });
        } else if piece.is_empty() {
            if let Some(local) = playback.net.following.remove(&key).and_then(|f| f.local) {
                playback.net.gone.insert(local);
            }
        } else {
            let told: Told = serde_json::from_slice(piece).map_err(|_| wrong())?;
            if !told.rate.is_finite() {
                return Err(wrong());
            }
            match playback.net.following.get_mut(&key) {
                Some(following) => following.told = told,
                None => {
                    playback.net.following.insert(
                        key,
                        Following {
                            told,
                            local: None,
                            tried: false,
                        },
                    );
                }
            }
        }
        Ok(true)
    })
}

/// Make the local plays what was heard of the server's. Before each step of
/// the director; on the server there is nothing heard.
pub(crate) fn follow(playback: &mut Playback, world: &World) {
    for local in std::mem::take(&mut playback.net.gone) {
        playback.director.stop(local);
    }
    let Some(ahead) = playback.net.ahead else {
        return;
    };
    let clock = playback.clock + ahead;
    let mut following = std::mem::take(&mut playback.net.following);
    for one in following.values_mut() {
        let told = &one.told;
        if let Some(ended) = told.ended {
            if let Some(local) = one.local.take() {
                playback.director.end_as(local, ended.into());
            }
            // One that ended before this machine heard of it is not played.
            one.tried = true;
            continue;
        }
        let playhead = told
            .held
            .map_or_else(
                || (clock - ticks_to_seconds(told.start)) * told.rate,
                ticks_to_seconds,
            )
            .max(0.0);
        if one.local.is_none() && !one.tried {
            one.tried = true;
            let options = PlayOptions {
                bindings: told.bindings.clone(),
                looping: Some(told.looping),
                rate: Some(told.rate),
                owner: told
                    .owner
                    .as_deref()
                    .and_then(|id| world.entity_for(id))
                    .map(|entity| entity.bits()),
                follows_server: true,
                ..PlayOptions::default()
            };
            match playback.play(&told.path, options, "the server") {
                Ok(local) => one.local = Some(local),
                Err(error) => tracing::warn!("sequencer: {error}"),
            }
        }
        let Some(local) = one.local else {
            continue;
        };
        let (Some(at), Some(length)) = (
            playback.director.time(local),
            playback.director.duration(local),
        ) else {
            continue;
        };
        let playhead = if told.looping {
            playhead.rem_euclid(length)
        } else {
            playhead.min(length)
        };
        playback.director.set_paused(local, told.held.is_some());
        // Held here at a choice the server has made: go on with it.
        let chosen = told.held.is_none() && !playback.director.choices(local).is_empty();
        if chosen || (at - playhead).abs() > DRIFT {
            playback.director.seek(local, playhead);
        }
    }
    playback.net.following = following;
}

#[cfg(test)]
mod tests;
