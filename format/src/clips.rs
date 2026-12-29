//! Clips and subtitles: stretches of time on a track.
//!
//! A clip plays a stretch of an asset (a sound, an animation, an effect). This
//! says only where it is and which part of the asset it shows; what the asset
//! holds is the business of the driver that plays it. A subtitle is a line on
//! screen for a stretch.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{ticks_to_seconds, Id, Sequence, Tick, TrackData, Value, RATE_RANGE};

/// The part of each edge of the picture a subtitle keeps clear.
pub const SAFE_AREA: f32 = 0.05;

/// A stretch of an asset on a clip track.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimelineClip {
    pub id: Id,
    pub start: Tick,
    pub length: Tick,
    /// How far into the asset it starts.
    #[serde(default)]
    pub offset: Tick,
    /// Ticks of the asset for each tick of the sequence.
    #[serde(default = "unit_rate")]
    pub rate: f64,
    /// Start the asset again when it ends inside the clip.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub looping: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub ease_in: Tick,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub ease_out: Tick,
    /// A project-relative path.
    pub asset: String,
    /// Settings for the driver. Kept with the clip; the driver contract does
    /// not pass them on yet.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, Value>,
}

/// A line on screen for a stretch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubtitleClip {
    pub id: Id,
    pub start: Tick,
    pub length: Tick,
    pub text: String,
    /// Who says it; empty for no name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub speaker: String,
    #[serde(default = "safe_area")]
    pub safe_area: f32,
}

fn unit_rate() -> f64 {
    1.0
}

fn safe_area() -> f32 {
    SAFE_AREA
}

fn is_zero(t: &Tick) -> bool {
    *t == 0
}

fn clean_rate(rate: f64) -> f64 {
    if rate.is_finite() {
        rate.clamp(RATE_RANGE.0, RATE_RANGE.1)
    } else {
        1.0
    }
}

impl TimelineClip {
    pub fn new(id: Id, asset: impl Into<String>, start: Tick, length: Tick) -> Self {
        Self {
            id,
            start,
            length,
            offset: 0,
            rate: 1.0,
            looping: false,
            ease_in: 0,
            ease_out: 0,
            asset: asset.into(),
            params: BTreeMap::new(),
        }
    }

    pub fn end(&self) -> Tick {
        self.start + self.length
    }

    pub fn rate(&self) -> f64 {
        clean_rate(self.rate)
    }

    /// Whether it plays at `t`; its end is not part of it.
    pub fn covers(&self, t: Tick) -> bool {
        t >= self.start && t < self.end()
    }

    /// Seconds into the asset at `t`, not wrapped by looping.
    pub fn local_seconds(&self, t: Tick) -> f64 {
        ticks_to_seconds(self.offset) + ticks_to_seconds(t - self.start) * self.rate()
    }

    /// The fades at `t`, 0 to 1.
    pub fn weight(&self, t: Tick) -> f32 {
        let fade = |from: Tick, length: Tick| {
            if length <= 0 {
                1.0
            } else {
                (from as f32 / length as f32).clamp(0.0, 1.0)
            }
        };
        fade(t - self.start, self.ease_in) * fade(self.end() - t, self.ease_out)
    }

    /// Fades no longer than the clip.
    pub(crate) fn bound(&mut self) {
        self.length = self.length.max(1);
        self.ease_in = self.ease_in.clamp(0, self.length);
        self.ease_out = self.ease_out.clamp(0, self.length);
        self.rate = self.rate();
    }
}

/// `local` seconds wrapped into an asset `length` seconds long.
pub fn wrap_loop(local: f64, length: f64) -> f64 {
    if length > 0.0 && local.is_finite() {
        local.rem_euclid(length)
    } else {
        local
    }
}

/// A clip playing at some time.
#[derive(Debug, PartialEq)]
pub struct ActiveClip<'a> {
    pub track: Id,
    /// 0 for a track of the sequence itself.
    pub binding: Id,
    pub driver: &'a str,
    pub clip: &'a TimelineClip,
    pub local_time: f64,
    pub weight: f32,
}

impl Sequence {
    /// The clips playing at `t`, those of muted tracks left out.
    pub fn clips_at(&self, t: Tick) -> Vec<ActiveClip<'_>> {
        let mut found = Vec::new();
        for track in self.tracks.iter().filter(|x| !x.muted && x.active_at(t)) {
            let TrackData::Clips { driver, clips } = &track.data else {
                continue;
            };
            found.extend(clips.iter().filter(|c| c.covers(t)).map(|clip| ActiveClip {
                track: track.id,
                binding: track.binding,
                driver,
                clip,
                local_time: clip.local_seconds(t),
                weight: clip.weight(t),
            }));
        }
        found
    }

    /// The subtitle lines on screen at `t`.
    pub fn subtitles_at(&self, t: Tick) -> Vec<&SubtitleClip> {
        self.tracks
            .iter()
            .filter(|x| !x.muted && x.active_at(t))
            .filter_map(|x| match &x.data {
                TrackData::Subtitles(lines) => Some(lines),
                _ => None,
            })
            .flatten()
            .filter(|l| t >= l.start && t < l.start + l.length)
            .collect()
    }

    /// The clip `id` and the track holding it.
    pub fn clip(&self, id: Id) -> Option<(Id, &TimelineClip)> {
        self.tracks.iter().find_map(|t| match &t.data {
            TrackData::Clips { clips, .. } => clips.iter().find(|c| c.id == id).map(|c| (t.id, c)),
            _ => None,
        })
    }

    pub fn subtitle(&self, id: Id) -> Option<(Id, &SubtitleClip)> {
        self.tracks.iter().find_map(|t| match &t.data {
            TrackData::Subtitles(lines) => lines.iter().find(|c| c.id == id).map(|c| (t.id, c)),
            _ => None,
        })
    }

    /// Whether `id` is a clip or a subtitle line.
    pub fn is_span(&self, id: Id) -> bool {
        self.clip(id).is_some() || self.subtitle(id).is_some()
    }

    /// The start and length of a clip or line.
    pub fn span(&self, id: Id) -> Option<(Tick, Tick)> {
        self.clip(id)
            .map(|(_, c)| (c.start, c.length))
            .or_else(|| self.subtitle(id).map(|(_, l)| (l.start, l.length)))
    }

    fn unlocked_data(&mut self, track: Id) -> Option<&mut TrackData> {
        self.tracks
            .iter_mut()
            .find(|t| t.id == track && !t.locked)
            .map(|t| &mut t.data)
    }

    /// Change the clip `id`, unless its track is locked. The track stays in
    /// order of start.
    pub fn edit_clip(&mut self, id: Id, change: impl FnOnce(&mut TimelineClip)) -> bool {
        for track in self.tracks.iter_mut().filter(|t| !t.locked) {
            let TrackData::Clips { clips, .. } = &mut track.data else {
                continue;
            };
            if let Some(clip) = clips.iter_mut().find(|c| c.id == id) {
                change(clip);
                clip.bound();
                clips.sort_by_key(|c| c.start);
                return true;
            }
        }
        false
    }

    pub fn edit_subtitle(&mut self, id: Id, change: impl FnOnce(&mut SubtitleClip)) -> bool {
        for track in self.tracks.iter_mut().filter(|t| !t.locked) {
            let TrackData::Subtitles(lines) = &mut track.data else {
                continue;
            };
            if let Some(line) = lines.iter_mut().find(|c| c.id == id) {
                change(line);
                line.length = line.length.max(1);
                line.safe_area = if line.safe_area.is_finite() {
                    line.safe_area.clamp(0.0, 0.4)
                } else {
                    SAFE_AREA
                };
                lines.sort_by_key(|c| c.start);
                return true;
            }
        }
        false
    }

    /// Add `asset` to clip track `track` at `start`, `length` long.
    pub fn add_clip(
        &mut self,
        track: Id,
        asset: impl Into<String>,
        start: Tick,
        length: Tick,
    ) -> Option<Id> {
        let start = start.clamp(0, self.duration - 1);
        let id = self.next_id + 1;
        let TrackData::Clips { clips, .. } = self.unlocked_data(track)? else {
            return None;
        };
        clips.push(TimelineClip::new(id, asset, start, length.max(1)));
        clips.sort_by_key(|c| c.start);
        self.alloc_id();
        Some(id)
    }

    pub fn add_subtitle(
        &mut self,
        track: Id,
        text: impl Into<String>,
        start: Tick,
        length: Tick,
    ) -> Option<Id> {
        let start = start.clamp(0, self.duration - 1);
        let id = self.next_id + 1;
        let TrackData::Subtitles(lines) = self.unlocked_data(track)? else {
            return None;
        };
        lines.push(SubtitleClip {
            id,
            start,
            length: length.max(1),
            text: text.into(),
            speaker: String::new(),
            safe_area: SAFE_AREA,
        });
        lines.sort_by_key(|c| c.start);
        self.alloc_id();
        Some(id)
    }

    /// Remove the clips and lines in `ids`; those on locked tracks stay.
    pub fn remove_spans(&mut self, ids: &BTreeSet<Id>) {
        for track in self.tracks.iter_mut().filter(|t| !t.locked) {
            match &mut track.data {
                TrackData::Clips { clips, .. } => clips.retain(|c| !ids.contains(&c.id)),
                TrackData::Subtitles(lines) => lines.retain(|c| !ids.contains(&c.id)),
                _ => {}
            }
        }
    }

    /// Move a clip or line to start at `start`, inside the sequence.
    pub fn move_span(&mut self, id: Id, start: Tick) {
        let start = start.clamp(0, self.duration - 1);
        if !self.edit_clip(id, |c| c.start = start) {
            self.edit_subtitle(id, |l| l.start = start);
        }
    }

    /// Move the left edge to `to`, the content staying where it is in time.
    pub fn trim_span_start(&mut self, id: Id, to: Tick) {
        let frame = self.ticks_per_frame();
        self.edit_clip(id, |c| {
            let rate = c.rate();
            let end = c.end();
            // Not before the start of the asset, unless it loops.
            let earliest = if c.looping {
                0
            } else {
                (c.start - (c.offset as f64 / rate).floor() as Tick).max(0)
            };
            let to = to.clamp(earliest, (end - frame).max(earliest));
            c.offset = (c.offset + ((to - c.start) as f64 * rate).round() as Tick).max(0);
            c.start = to;
            c.length = end - to;
        });
        self.edit_subtitle(id, |l| {
            let end = l.start + l.length;
            let to = to.clamp(0, (end - frame).max(0));
            l.start = to;
            l.length = end - to;
        });
    }

    /// Move the right edge to `to`. `asset_length` in ticks, when known, stops
    /// a clip that does not loop at the end of its asset.
    pub fn trim_span_end(&mut self, id: Id, to: Tick, asset_length: Option<Tick>) {
        let frame = self.ticks_per_frame();
        self.edit_clip(id, |c| {
            let mut length = (to - c.start).max(frame);
            if let (Some(asset), false) = (asset_length, c.looping) {
                let rest = ((asset - c.offset).max(0) as f64 / c.rate()).round() as Tick;
                length = length.min(rest.max(frame));
            }
            c.length = length;
        });
        self.edit_subtitle(id, |l| l.length = (to - l.start).max(frame));
    }

    /// Move the content of a clip by `by` ticks without moving the clip.
    pub fn slip_clip(&mut self, id: Id, by: Tick, asset_length: Option<Tick>) {
        self.edit_clip(id, |c| {
            let rate = c.rate();
            let mut offset = c.offset - (by as f64 * rate).round() as Tick;
            if let (Some(asset), false) = (asset_length, c.looping) {
                offset = offset.min(asset - (c.length as f64 * rate).round() as Tick);
            }
            c.offset = offset.max(0);
        });
    }

    /// Blade: cut the clips and lines of `ids` (all of them when empty) that
    /// cover `t` into two. Returns the ids of the second halves.
    pub fn split_spans(&mut self, ids: &BTreeSet<Id>, t: Tick) -> BTreeSet<Id> {
        let mut next = self.next_id;
        let mut made = BTreeSet::new();
        let wanted = |id: Id| ids.is_empty() || ids.contains(&id);
        for track in self.tracks.iter_mut().filter(|x| !x.locked) {
            match &mut track.data {
                TrackData::Clips { clips, .. } => {
                    let mut halves = Vec::new();
                    for clip in clips
                        .iter_mut()
                        .filter(|c| wanted(c.id) && t > c.start && t < c.end())
                    {
                        let cut = t - clip.start;
                        let mut second = clip.clone();
                        next += 1;
                        second.id = next;
                        second.start = t;
                        second.length = clip.length - cut;
                        second.offset += (cut as f64 * clip.rate()).round() as Tick;
                        second.ease_in = 0;
                        clip.length = cut;
                        clip.ease_out = 0;
                        clip.bound();
                        second.bound();
                        made.insert(second.id);
                        halves.push(second);
                    }
                    clips.append(&mut halves);
                    clips.sort_by_key(|c| c.start);
                }
                TrackData::Subtitles(lines) => {
                    let mut halves = Vec::new();
                    for line in lines
                        .iter_mut()
                        .filter(|l| wanted(l.id) && t > l.start && t < l.start + l.length)
                    {
                        let mut second = line.clone();
                        next += 1;
                        second.id = next;
                        second.start = t;
                        second.length = line.start + line.length - t;
                        line.length = t - line.start;
                        made.insert(second.id);
                        halves.push(second);
                    }
                    lines.append(&mut halves);
                    lines.sort_by_key(|c| c.start);
                }
                _ => {}
            }
        }
        self.next_id = next;
        made
    }

    /// Where two clips of a track overlap, fade one out and the other in over
    /// the overlap. Pairs that overlapped in `before` and no longer do lose
    /// those fades.
    pub fn crossfade(&mut self, before: &Sequence) {
        let overlaps = |sequence: &Sequence, track: Id| -> Vec<(Id, Id, Tick)> {
            let Some(TrackData::Clips { clips, .. }) = sequence.track(track).map(|t| &t.data)
            else {
                return Vec::new();
            };
            clips
                .windows(2)
                .filter_map(|pair| {
                    let over = pair[0].end().min(pair[1].end()) - pair[1].start;
                    (over > 0).then_some((pair[0].id, pair[1].id, over))
                })
                .collect()
        };
        let tracks: Vec<Id> = self
            .tracks
            .iter()
            .filter(|t| !t.locked)
            .map(|t| t.id)
            .collect();
        for track in tracks {
            let was = overlaps(before, track);
            let now = overlaps(self, track);
            if was == now {
                continue;
            }
            for (first, second, _) in &was {
                if !now.iter().any(|(a, b, _)| a == first && b == second) {
                    self.edit_clip(*first, |c| c.ease_out = 0);
                    self.edit_clip(*second, |c| c.ease_in = 0);
                }
            }
            for (first, second, over) in now {
                if !was.contains(&(first, second, over)) {
                    self.edit_clip(first, |c| c.ease_out = over);
                    self.edit_clip(second, |c| c.ease_in = over);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Target, TICKS_PER_SECOND};

    const S: Tick = TICKS_PER_SECOND;

    fn one() -> (Sequence, Id, Id) {
        let mut seq = Sequence::new("t");
        let track = seq.add_track(
            0,
            TrackData::Clips {
                driver: "audio".into(),
                clips: Vec::new(),
            },
        );
        let clip = seq.add_clip(track, "a.wav", 2 * S, 4 * S).unwrap();
        (seq, track, clip)
    }

    fn clip(seq: &Sequence, id: Id) -> TimelineClip {
        seq.clip(id).unwrap().1.clone()
    }

    #[test]
    fn trimming_and_slipping_move_the_part_of_the_asset() {
        let (mut seq, _, id) = one();
        seq.trim_span_start(id, 3 * S);
        assert_eq!(
            (
                clip(&seq, id).start,
                clip(&seq, id).offset,
                clip(&seq, id).length
            ),
            (3 * S, S, 3 * S)
        );
        // Not before the start of the asset.
        seq.trim_span_start(id, 0);
        assert_eq!(clip(&seq, id).start, 2 * S);
        seq.trim_span_end(id, 100 * S, Some(5 * S));
        assert_eq!(clip(&seq, id).length, 5 * S);
        seq.trim_span_end(id, 4 * S, Some(5 * S));
        seq.slip_clip(id, -S, Some(5 * S));
        assert_eq!(clip(&seq, id).offset, S);
        seq.slip_clip(id, -10 * S, Some(5 * S));
        assert_eq!(clip(&seq, id).offset, 3 * S);
        seq.slip_clip(id, 10 * S, Some(5 * S));
        assert_eq!(clip(&seq, id).offset, 0);
    }

    #[test]
    fn a_blade_splits_and_both_halves_play_on() {
        let (mut seq, _, id) = one();
        let made = seq.split_spans(&BTreeSet::new(), 3 * S);
        let second = *made.first().unwrap();
        assert_eq!(clip(&seq, id).end(), 3 * S);
        let second_clip = clip(&seq, second);
        assert_eq!(
            (second_clip.start, second_clip.offset, second_clip.length),
            (3 * S, S, 3 * S)
        );
        assert_eq!(clip(&seq, id).local_seconds(3 * S - 1) < 1.0, true);
        assert_eq!(second_clip.local_seconds(3 * S), 1.0);
    }

    #[test]
    fn overlapping_clips_crossfade_and_the_weights_sum_to_one() {
        let (mut seq, track, first) = one();
        let second = seq.add_clip(track, "b.wav", 6 * S, 4 * S).unwrap();
        let before = seq.clone();
        seq.move_span(second, 4 * S);
        seq.crossfade(&before);
        let (a, b) = (clip(&seq, first), clip(&seq, second));
        assert_eq!((a.ease_out, b.ease_in), (2 * S, 2 * S));
        assert!((a.weight(5 * S) + b.weight(5 * S) - 1.0).abs() < 1e-6);
        let held = seq.clone();
        seq.move_span(second, 7 * S);
        seq.crossfade(&held);
        assert_eq!(
            (clip(&seq, first).ease_out, clip(&seq, second).ease_in),
            (0, 0)
        );
    }

    #[test]
    fn what_plays_at_a_time_and_round_trips() {
        let (mut seq, _, id) = one();
        seq.edit_clip(id, |c| {
            c.rate = 2.0;
            c.looping = true;
        });
        let found = seq.clips_at(3 * S);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].local_time, 2.0);
        assert!(seq.clips_at(6 * S).is_empty(), "the end is not part of it");
        assert_eq!(wrap_loop(2.5, 2.0), 0.5);
        let bound = seq.add_binding("A", Target::Object("a".into()));
        let lines = seq.add_track(bound, TrackData::Subtitles(Vec::new()));
        seq.add_subtitle(lines, "Hello", S, S).unwrap();
        assert_eq!(seq.subtitles_at(S)[0].text, "Hello");
        let loaded = Sequence::from_json(seq.to_json().unwrap().as_bytes()).unwrap();
        assert_eq!(loaded, seq);
    }
}
