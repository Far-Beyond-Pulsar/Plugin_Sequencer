//! Clip and subtitle lanes: painting with waveforms, dragging (move, trim,
//! slip, fades), the blade, dropping assets and adding their tracks.

use std::path::Path;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::*;
use plugin_editor_api::AssetPayload;
use pulsar_timeline::{DriverRegistration, Peak};
use sequencer_format::{
    seconds_to_ticks, wrap_loop, Id, Sequence, Tick, TimelineClip, TrackData, TICKS_PER_SECOND,
    WORLD_BINDING,
};
use ui::button::{Button, ButtonVariants as _};
use ui::popup_menu::{PopupMenu, PopupMenuExt as _};
use ui::Sizable as _;
use ui_gpu_canvas::DrawList;

use super::{Drag, SequencerEditor};
use crate::layout::{self, Row, View, HEAD_HEIGHT};
use crate::selection::{Kind, Selection};

/// The length of a clip whose asset has none to tell, and of a new subtitle.
const DEFAULT_SECONDS: f64 = 2.0;
/// How close to an edge or a fade handle the pointer counts as on it.
const GRAB: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SpanPart {
    Start,
    Body,
    End,
    FadeIn,
    FadeOut,
}

/// A clip or subtitle drag in progress.
pub(super) struct SpanDrag {
    id: Id,
    part: SpanPart,
    grabbed: Tick,
    before: Arc<Sequence>,
    /// Alt: the content slides inside the clip.
    slip: bool,
}

/// The ids, starts and lengths of the spans of a track.
fn spans(data: &TrackData) -> Vec<(Id, Tick, Tick)> {
    match data {
        TrackData::Clips { clips, .. } => clips.iter().map(|c| (c.id, c.start, c.length)).collect(),
        TrackData::Subtitles(lines) => lines.iter().map(|l| (l.id, l.start, l.length)).collect(),
        TrackData::Property { .. } | TrackData::Events(_) => Vec::new(),
    }
}

/// The span and part at `x` of a track; the later one where two overlap.
pub(super) fn part_at(
    data: &TrackData,
    view: View,
    x: f32,
    top_half: bool,
) -> Option<(Id, SpanPart)> {
    spans(data)
        .into_iter()
        .rev()
        .find_map(|(id, start, length)| {
            let (a, b) = (view.x(start), view.x(start + length));
            if x < a - 2.0 || x > b + 2.0 {
                return None;
            }
            if top_half {
                if let TrackData::Clips { clips, .. } = data {
                    let clip = clips.iter().find(|c| c.id == id)?;
                    // The fade handles sit where each ramp ends.
                    if (x - view.x(start + clip.ease_in)).abs() <= GRAB {
                        return Some((id, SpanPart::FadeIn));
                    }
                    if (x - view.x(start + length - clip.ease_out)).abs() <= GRAB {
                        return Some((id, SpanPart::FadeOut));
                    }
                }
            }
            // A short span keeps a body to move it by.
            let edge = ((b - a) / 3.0).clamp(1.0, GRAB);
            let part = if x <= a + edge {
                SpanPart::Start
            } else if x >= b - edge {
                SpanPart::End
            } else {
                SpanPart::Body
            };
            Some((id, part))
        })
}

/// The driver of the track holding clip `id`.
fn driver_of(sequence: &Sequence, id: Id) -> Option<&'static DriverRegistration> {
    let (track, _) = sequence.clip(id)?;
    match &sequence.track(track)?.data {
        TrackData::Clips { driver, .. } => pulsar_timeline::driver(driver),
        _ => None,
    }
}

/// The length of a clip's asset on the timeline, while it is known.
pub(super) fn asset_length(sequence: &Sequence, id: Id) -> Option<Tick> {
    let driver = driver_of(sequence, id)?;
    let (_, clip) = sequence.clip(id)?;
    driver.driver.length(&clip.asset).map(seconds_to_ticks)
}

/// `path` as sequences store it: relative to the project, with `/`.
pub(super) fn project_path(path: &str) -> String {
    let relative = engine_state::get_project_path()
        .and_then(|root| {
            Path::new(path)
                .strip_prefix(root)
                .ok()
                .map(Path::to_path_buf)
        })
        .map(|p| p.to_string_lossy().into_owned());
    relative
        .unwrap_or_else(|| path.to_owned())
        .replace('\\', "/")
}

/// The track of `binding` that clips of `driver` go on, made when there is
/// none; `preferred` is taken when it fits.
pub(super) fn clip_track(
    sequence: &mut Sequence,
    binding: Id,
    driver: &str,
    preferred: Option<Id>,
) -> Id {
    let fits = |t: &sequencer_format::Track| {
        !t.locked && matches!(&t.data, TrackData::Clips { driver: d, .. } if d == driver)
    };
    let found = preferred
        .and_then(|id| sequence.track(id).filter(|t| fits(t)).map(|t| t.id))
        .or_else(|| {
            sequence
                .tracks
                .iter()
                .find(|t| t.binding == binding && fits(t))
                .map(|t| t.id)
        });
    found.unwrap_or_else(|| {
        sequence.add_track(
            binding,
            TrackData::Clips {
                driver: driver.to_owned(),
                clips: Vec::new(),
            },
        )
    })
}

/// Add a clip of `asset` at `start`, as long as the asset when it is known.
pub(super) fn add_asset_clip(
    sequence: &mut Sequence,
    driver: &DriverRegistration,
    asset: &str,
    binding: Id,
    preferred: Option<Id>,
    start: Tick,
    length: Option<Tick>,
) -> Option<Id> {
    let length = length
        .or_else(|| driver.driver.length(asset).map(seconds_to_ticks))
        .unwrap_or_else(|| seconds_to_ticks(DEFAULT_SECONDS));
    let track = clip_track(sequence, binding, driver.name, preferred);
    let before = sequence.clone();
    let id = sequence.add_clip(track, asset, start, length)?;
    sequence.crossfade(&before);
    Some(id)
}

impl SequencerEditor {
    fn lane_track(&self, x: f32, y: f32) -> Option<(Id, bool)> {
        if y < HEAD_HEIGHT || x < 0.0 {
            return None;
        }
        let y = y - HEAD_HEIGHT + self.scroll;
        let lane = layout::lanes(&self.model.sequence, &self.rows)
            .into_iter()
            .find(|l| y >= l.top && y < l.top + l.height)?;
        match lane.row {
            Row::Track(id) => Some((id, y - lane.top < lane.height * 0.5)),
            _ => None,
        }
    }

    /// Start dragging the clip or subtitle under the pointer, if any.
    pub(super) fn grab_span(&mut self, event: &MouseDownEvent) -> bool {
        let (x, y) = self.local(event.position);
        let view = self.view();
        // A click on a marker in the ruler selects it, for its inspector.
        if y < layout::RULER_HEIGHT {
            let marker = self
                .model
                .sequence
                .markers
                .iter()
                .find(|m| (view.x(m.t) - x).abs() <= GRAB)
                .map(|m| (m.id, m.t));
            if let Some((id, t)) = marker {
                self.model.select(|s| s.click(Kind::Section, &[id], false));
                self.model.playing = false;
                self.model.seek(t);
                return true;
            }
        }
        let Some((track, top_half)) = self.lane_track(x, y) else {
            return false;
        };
        let Some(found) = self.model.sequence.track(track) else {
            return false;
        };
        let Some((id, part)) = part_at(&found.data, view, x, top_half) else {
            return false;
        };
        let locked = found.locked;
        let extend = event.modifiers.shift || event.modifiers.control || event.modifiers.platform;
        self.model.select(|s| s.pick(Kind::Section, &[id], extend));
        if !locked {
            self.model.begin();
            self.drag = Some(Drag::Span(SpanDrag {
                id,
                part,
                grabbed: view.tick(x),
                before: self.model.sequence.clone(),
                slip: event.modifiers.alt,
            }));
        }
        true
    }

    pub(super) fn drag_span(&mut self, t: Tick) {
        let Some(Drag::Span(drag)) = &self.drag else {
            return;
        };
        let (id, part, before) = (drag.id, drag.part, drag.before.clone());
        let mut delta = t - drag.grabbed;
        let slip = drag.slip && part == SpanPart::Body;
        if self.model.snap {
            delta = before.snap(delta);
        }
        let Some((start, length)) = before.span(id) else {
            return;
        };
        let mut moved = Sequence::clone(&before);
        match part {
            SpanPart::Body if slip => {
                let length = asset_length(&before, id);
                moved.slip_clip(id, -delta, length);
            }
            SpanPart::Body => {
                // Everything selected that can move goes along.
                let selected: Vec<(Id, Tick)> = self
                    .model
                    .selection
                    .sections
                    .iter()
                    .filter_map(|&s| Some((s, before.span(s)?.0)))
                    .collect();
                let first = selected.iter().map(|(_, s)| *s).min().unwrap_or(start);
                let delta = delta.max(-first);
                for (span, start) in selected {
                    moved.move_span(span, start + delta);
                }
            }
            SpanPart::Start => moved.trim_span_start(id, start + delta),
            SpanPart::End => {
                let asset = asset_length(&before, id);
                moved.trim_span_end(id, start + length + delta, asset);
            }
            SpanPart::FadeIn | SpanPart::FadeOut => {
                moved.edit_clip(id, |c| {
                    if part == SpanPart::FadeIn {
                        c.ease_in = (c.ease_in + delta).clamp(0, c.length - c.ease_out);
                    } else {
                        c.ease_out = (c.ease_out - delta).clamp(0, c.length - c.ease_in);
                    }
                });
            }
        }
        if !matches!(part, SpanPart::FadeIn | SpanPart::FadeOut) && !slip {
            moved.crossfade(&before);
        }
        if moved != *self.model.sequence {
            self.model.sequence = Arc::new(moved);
            self.model.changed();
        }
    }

    /// The blade: split the selected clips and subtitles at the playhead.
    /// False when none is selected.
    pub(super) fn split_selected_spans(&mut self) -> bool {
        let selected: std::collections::BTreeSet<Id> = self
            .model
            .selection
            .sections
            .iter()
            .copied()
            .filter(|id| self.model.sequence.is_span(*id))
            .collect();
        if selected.is_empty() {
            return false;
        }
        self.blade(&selected, self.model.time);
        true
    }

    /// Split `ids` (all spans when empty) at `t` and select what was made.
    pub(super) fn blade(
        &mut self,
        ids: &std::collections::BTreeSet<Id>,
        t: Tick,
    ) -> std::collections::BTreeSet<Id> {
        let mut made = Default::default();
        self.model.edit_selecting(|s| {
            made = s.split_spans(ids, t);
            (!made.is_empty()).then(|| Selection {
                sections: made.clone(),
                ..Selection::default()
            })
        });
        made
    }

    /// An asset dropped on the lanes becomes a clip where it lands: on the
    /// track under the pointer, the object's row, or else the sequence.
    pub(super) fn drop_asset(
        &mut self,
        dragged: &AssetPayload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (x, y) = self.local(window.mouse_position());
        let asset = project_path(&dragged.engine_path);
        let Some(driver) = pulsar_timeline::driver_for(&asset) else {
            self.model.status = format!("No plugin plays `{}` on a timeline", dragged.name);
            cx.notify();
            return;
        };
        let mut start = self.view().tick(x).max(0);
        if self.model.snap {
            start = self.model.sequence.snap(start);
        }
        let row = (y >= HEAD_HEIGHT)
            .then(|| {
                let y = y - HEAD_HEIGHT + self.scroll;
                layout::lanes(&self.model.sequence, &self.rows)
                    .into_iter()
                    .find(|l| y >= l.top && y < l.top + l.height)
                    .map(|l| l.row)
            })
            .flatten();
        let (binding, preferred) = match row {
            Some(Row::Object(id)) => (id, None),
            Some(Row::Track(id)) => (
                self.model
                    .sequence
                    .track(id)
                    .map_or(WORLD_BINDING, |t| t.binding),
                Some(id),
            ),
            _ => (WORLD_BINDING, None),
        };
        self.model.edit_selecting(|s| {
            let id = add_asset_clip(s, driver, &asset, binding, preferred, start, None)?;
            Some(Selection {
                sections: [id].into(),
                ..Selection::default()
            })
        });
        cx.notify();
    }

    /// Add an empty clip track of `driver`, or a subtitle track, to
    /// `binding`.
    pub(super) fn add_span_track(&mut self, binding: Id, driver: Option<&str>) -> Id {
        let mut made = 0;
        self.model.edit_selecting(|s| {
            made = s.add_track(
                binding,
                match driver {
                    Some(driver) => TrackData::Clips {
                        driver: driver.to_owned(),
                        clips: Vec::new(),
                    },
                    None => TrackData::Subtitles(Vec::new()),
                },
            );
            Some(Selection {
                tracks: [made].into(),
                ..Selection::default()
            })
        });
        self.rows.collapsed.remove(&binding);
        made
    }

    /// A subtitle at the playhead on `track`, selected for its inspector.
    pub(super) fn add_line(&mut self, track: Id) {
        let (start, length) = (self.model.time, seconds_to_ticks(DEFAULT_SECONDS));
        self.model.edit_selecting(|s| {
            let id = s.add_subtitle(track, "Subtitle", start, length)?;
            Some(Selection {
                sections: [id].into(),
                ..Selection::default()
            })
        });
    }

    /// The button that adds clip and subtitle tracks.
    pub(super) fn clip_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        Button::new("seq-new-clips")
            .label("+ Track")
            .tooltip("A track of clips (sound, animation, effects) or subtitles")
            .ghost()
            .xsmall()
            .popup_menu(move |menu, _, cx| {
                let binding = entity
                    .read(cx)
                    .model
                    .selection
                    .bindings
                    .first()
                    .copied()
                    .unwrap_or(WORLD_BINDING);
                span_track_items(menu, &entity, binding)
            })
    }
}

/// Menu items adding a clip track for each driver, and a subtitle track on
/// the sequence itself.
pub(super) fn span_track_items(
    mut menu: PopupMenu,
    entity: &Entity<SequencerEditor>,
    binding: Id,
) -> PopupMenu {
    let kinds = pulsar_timeline::drivers()
        .map(|d| (Some(d.name), format!("{} track", d.label)))
        .chain((binding == WORLD_BINDING).then(|| (None, "Subtitle track".to_owned())));
    for (driver, label) in kinds {
        let entity = entity.clone();
        menu = menu.menu_handler(label, move |_, cx| {
            entity.update(cx, |this, cx| {
                this.add_span_track(binding, driver);
                cx.notify();
            });
        });
    }
    menu
}

/// What a lane's spans are drawn with.
pub(super) struct SpanColors {
    pub fill: Hsla,
    pub selected: Hsla,
    pub edge: Hsla,
    pub text: Hsla,
}

/// Paint the clips or subtitles of one lane; `(ox, top, width, height)`.
pub(super) fn paint_spans(
    list: &mut DrawList,
    data: &TrackData,
    selection: &Selection,
    view: View,
    (ox, top, width, height): (f32, f32, f32, f32),
    colors: &SpanColors,
) {
    let clips: &[TimelineClip] = match data {
        TrackData::Clips { clips, .. } => clips,
        _ => &[],
    };
    for (id, start, length) in spans(data) {
        let (a, b) = (view.x(start), view.x(start + length));
        if b < 0.0 || a > width {
            continue;
        }
        let selected = selection.sections.contains(&id);
        let fill = if selected {
            colors.selected
        } else {
            colors.fill
        };
        let (y, h) = (top + 2.0, height - 5.0);
        list.quad(
            Bounds::new(point(px(ox + a), px(y)), size(px((b - a).max(1.0)), px(h))),
            3.0,
            fill,
            1.0,
            colors.edge,
            false,
        );
        let clip = clips.iter().find(|c| c.id == id);
        if let (Some(clip), TrackData::Clips { driver, .. }) = (clip, data) {
            paint_waveform(list, driver, clip, view, (ox, y, width, h), colors.text);
            // The ramps, with a handle where each ends.
            let ramps = [
                (a, view.x(start + clip.ease_in), clip.ease_in),
                (b, view.x(start + length - clip.ease_out), clip.ease_out),
            ];
            for (from, to, ease) in ramps {
                if ease > 0 {
                    let steps = (to - from).abs().min(200.0).ceil() as usize;
                    for i in 0..steps {
                        let f = i as f32 / steps.max(1) as f32;
                        let x = from + (to - from) * f;
                        list.fill_rect(ox + x, y + h * (1.0 - f), 1.5, 1.5, colors.edge);
                    }
                }
                if selected {
                    list.fill_rect(ox + to - 2.0, y, 4.0, 4.0, colors.edge);
                }
            }
        }
        let label = match (clip, data) {
            (Some(clip), _) => clip.asset.rsplit('/').next().unwrap_or_default().to_owned(),
            (None, TrackData::Subtitles(lines)) => lines
                .iter()
                .find(|l| l.id == id)
                .map(|l| l.text.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let room = (b - a - 8.0).max(0.0);
        let mut shown = label;
        while !shown.is_empty() && list.text_width(&shown) > room {
            shown.pop();
        }
        if !shown.is_empty() {
            list.text(&shown, ox + a.max(0.0) + 4.0, y + 2.0, colors.text, false);
        }
    }
}

/// The asset's shape inside a clip, from its driver's peaks.
fn paint_waveform(
    list: &mut DrawList,
    driver: &str,
    clip: &TimelineClip,
    view: View,
    (ox, y, width, h): (f32, f32, f32, f32),
    color: Hsla,
) {
    let Some(found) = pulsar_timeline::driver(driver) else {
        return;
    };
    let Some(length) = found.driver.length(&clip.asset).filter(|l| *l > 0.0) else {
        return;
    };
    // A column for each pixel the whole asset would cover at this zoom.
    let pixels = length / clip.rate().abs().max(0.01) * TICKS_PER_SECOND as f64 * view.scale;
    let columns = pixels.clamp(1.0, 4096.0) as usize;
    let mut peaks: Vec<Peak> = Vec::new();
    if !found.driver.peaks(&clip.asset, columns, &mut peaks) || peaks.is_empty() {
        return;
    }
    let from = view.x(clip.start).max(0.0).ceil() as i32;
    let to = view.x(clip.end()).min(width).floor() as i32;
    let middle = y + h * 0.5;
    for x in from..to {
        let mut local = clip.local_seconds(view.tick(x as f32));
        if clip.looping {
            local = wrap_loop(local, length);
        }
        if !(0.0..length).contains(&local) {
            continue;
        }
        let peak = peaks[((local / length * peaks.len() as f64) as usize).min(peaks.len() - 1)];
        let (high, low) = (peak.max.clamp(-1.0, 1.0), peak.min.clamp(-1.0, 1.0));
        let tall = ((high - low) * h * 0.45).max(1.0);
        list.fill_rect(
            ox + x as f32,
            middle - high * h * 0.45,
            1.0,
            tall,
            color.opacity(0.45),
        );
    }
}
