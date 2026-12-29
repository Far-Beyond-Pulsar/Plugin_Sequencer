//! Branching: what a playing sequence does at markers with an action (see
//! `sequencer_format::MarkerAction`).

use sequencer_format::{Id, MarkerAction, Tick};

use super::{Director, Notice, PlayId, Player, SignalKind, Stage};

#[derive(Default)]
pub(super) struct Flow {
    /// The loop the playhead is in ends the next time it is reached.
    released: bool,
    /// The choice marker the playhead holds at.
    pub(super) waiting: Option<Id>,
}

fn jump(player: &mut Player, t: Tick) {
    player.time = t as f64;
    player.fired = t - 1;
}

impl Director {
    /// Act on the markers the playhead reached. True after a jump: what is at
    /// the new place fires from the next frame.
    pub(super) fn follow_markers(&mut self, stage: &mut dyn Stage, index: usize) -> bool {
        loop {
            let player = &self.players[index];
            if player.flow.waiting.is_some() {
                return false;
            }
            let through = (player.time.round() as Tick).min(player.sequence.duration);
            let Some(marker) = player.sequence.next_action(player.fired, through).cloned() else {
                return false;
            };
            self.fire(stage, index, marker.t, false);
            let player = &mut self.players[index];
            let to = match &marker.action {
                Some(MarkerAction::Jump { to }) => to,
                Some(MarkerAction::Loop { to }) => {
                    if std::mem::take(&mut player.flow.released) {
                        continue;
                    }
                    to
                }
                Some(MarkerAction::Choice { options, .. }) if !options.is_empty() => {
                    player.time = marker.t as f64;
                    player.flow.waiting = Some(marker.id);
                    self.signals
                        .push(player.signal(SignalKind::Choice(marker.name.clone())));
                    return false;
                }
                _ => continue,
            };
            match player.sequence.marker_time(to) {
                Some(t) => {
                    jump(player, t);
                    return true;
                }
                None => self.notices.push(Notice {
                    key: format!("marker:{}:{}", player.sequence.name, marker.id),
                    message: format!(
                        "`{}`: marker `{}` goes to `{to}`, which is not a marker",
                        player.sequence.name, marker.name
                    ),
                }),
            }
        }
    }

    /// For a skipped or interrupted play: fire the required events along the
    /// default path.
    pub(super) fn fire_default_path(&mut self, stage: &mut dyn Stage, index: usize) {
        let player = &self.players[index];
        for (after, through) in player.sequence.default_path(player.fired) {
            self.players[index].fired = after;
            self.fire(stage, index, through, true);
        }
    }

    /// Jump to the marker named `marker`.
    pub fn goto(&mut self, id: PlayId, marker: &str) -> bool {
        let Some(player) = self.player(id) else {
            return false;
        };
        let Some(t) = player.sequence.marker_time(marker) else {
            return false;
        };
        player.flow.waiting = None;
        jump(player, t);
        true
    }

    /// Pick `option` of the choice the play holds at.
    pub fn choose(&mut self, id: PlayId, option: &str) -> bool {
        let Some(player) = self.player(id) else {
            return false;
        };
        let Some(Some(MarkerAction::Choice { options, .. })) = player
            .flow
            .waiting
            .and_then(|m| player.sequence.marker(m))
            .map(|m| &m.action)
        else {
            return false;
        };
        let Some(found) = options.iter().find(|o| o.label == option) else {
            return false;
        };
        let target = player.sequence.marker_time(&found.to);
        player.flow.waiting = None;
        if let Some(t) = target {
            jump(player, t);
        }
        true
    }

    /// Let the loop the play is in end.
    pub fn release_loop(&mut self, id: PlayId) {
        if let Some(player) = self.player(id) {
            player.flow.released = true;
        }
    }

    /// The options of the choice the play holds at; empty while it does not.
    pub fn choices(&self, id: PlayId) -> Vec<String> {
        let found = self.players.iter().find(|p| p.id == id).and_then(|p| {
            let marker = p.sequence.marker(p.flow.waiting?)?;
            match &marker.action {
                Some(MarkerAction::Choice { options, .. }) => {
                    Some(options.iter().map(|o| o.label.clone()).collect())
                }
                _ => None,
            }
        });
        found.unwrap_or_default()
    }

    /// Forget the branch state, after a seek.
    pub(super) fn reset_flow(player: &mut Player) {
        player.flow = Flow::default();
    }
}
