//! What the playing sequences ask of the world as a whole, and how far the view
//! is between gameplay and their camera.

use sequencer_format::{dilation_of, fade_of, Tick, WorldTrack, TICKS_PER_SECOND};

use super::{Director, Player, Stage};
use crate::staging::Staging;

impl Director {
    /// The factor time runs at because of the sequences: what they must not
    /// be slowed by themselves.
    pub fn dilation(&self) -> f32 {
        self.staged.dilation.unwrap_or(1.0)
    }

    /// Skip every sequence that may be skipped.
    pub fn skip_all(&mut self) {
        // Those still loading are skipped once in, if their sequence lets them.
        for waiting in &mut self.waiting {
            waiting.skip = true;
        }
        let ids = self.ids(|p| p.sequence.settings.skippable);
        for id in ids {
            self.skip(id);
        }
    }

    /// Layered in start order, then the exclusive one, so it wins.
    fn in_order(&self) -> impl Iterator<Item = &Player> {
        let layered = self.players.iter().filter(|p| p.layered());
        layered.chain(self.players.iter().filter(|p| !p.layered()))
    }

    fn wanted(&self) -> Staging {
        let mut wanted = Staging::default();
        let mut passthrough = Vec::new();
        let mut locked = false;
        for player in self.in_order() {
            let t = player.time.round() as Tick;
            let sequence = &player.sequence;
            if let Some(fade) = sequence
                .world_value_at(WorldTrack::Fade, t)
                .and_then(|v| fade_of(&v))
            {
                wanted.fade = Some(fade);
            }
            if let Some(factor) = sequence
                .world_value_at(WorldTrack::TimeDilation, t)
                .and_then(|v| dilation_of(&v))
            {
                wanted.dilation = Some(factor);
            }
            let settings = &sequence.settings;
            wanted.hide_hud |= settings.hide_hud;
            if settings.lock_input {
                locked = true;
                if settings.skippable && !settings.skip_action.is_empty() {
                    passthrough.push(settings.skip_action.clone());
                }
            }
        }
        if locked {
            passthrough.sort_unstable();
            passthrough.dedup();
            wanted.lock_input = Some(passthrough);
        }
        wanted
    }

    /// Give the stage what is asked for, when that changed.
    pub(super) fn stage_world(&mut self, stage: &mut dyn Stage) {
        let wanted = self.wanted();
        if wanted != self.staged {
            stage.set_staging(&wanted);
            self.staged = wanted;
        }
    }

    /// The play whose camera is on air, as `choose_view` picks it.
    fn on_air(&self) -> Option<usize> {
        let shows = |p: &Player| {
            p.sequence
                .shot_at(p.time.round() as Tick)
                .is_some_and(|shot| p.objects.contains_key(&shot.camera))
        };
        let exclusive = self.players.iter().position(|p| !p.layered() && shows(p));
        exclusive.or_else(|| self.players.iter().rposition(|p| p.layered() && shows(p)))
    }

    /// How much of the view the camera on air has. `from_gameplay` says the
    /// view was gameplay's until now; only a play that took it from gameplay
    /// blends in.
    pub(super) fn view_weight(&mut self, from_gameplay: bool) -> f32 {
        let Some(index) = self.on_air() else {
            return 1.0;
        };
        let player = &mut self.players[index];
        let from_gameplay = *player.blends_in.get_or_insert(from_gameplay);
        let settings = &player.sequence.settings;
        let second = TICKS_PER_SECOND as f64;
        let curve = settings.blend_curve;
        let mut weight: f64 = 1.0;
        if from_gameplay && player.loops == 0 && settings.blend_in > 0.0 {
            weight = curve.at(player.time / second / settings.blend_in);
        }
        if !player.looping() && settings.blend_out > 0.0 {
            let left = (player.sequence.duration as f64 - player.time) / second;
            weight = weight.min(curve.at(left / settings.blend_out));
        }
        weight as f32
    }
}
