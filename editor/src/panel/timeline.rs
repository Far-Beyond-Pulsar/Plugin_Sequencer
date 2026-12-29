//! The lanes: ruler and markers, the camera output filmstrip, the cuts, the
//! keys and curves, the overview and the playhead. They are drawn into a GPU
//! surface of their own ([`ui_gpu_canvas`]), so panning and zooming redraw
//! only that and nothing of the window is laid out or painted again.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use gpui::prelude::*;
use gpui::*;
use sequencer_format::{evaluate, Id, Interp, Key, Marker, Sequence, Tick, TrackData};
use ui::ActiveTheme;
use ui::PixelsExt as _;
use ui_gpu_canvas::DrawList;

use super::{binding_color, Drag, SequencerEditor};
use crate::layout::{
    self, Lane, RetimeBox, Row, SubClip, View, CUTS_HEIGHT, HEAD_HEIGHT, KEY_REACH, NAV_HEIGHT,
    ROW_HEIGHT, RULER_HEIGHT, STRIP_HEIGHT,
};
use crate::selection::Selection;

const STILL_WIDTH: f32 = (STRIP_HEIGHT - 6.0) * 16.0 / 9.0;

fn area(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
    Bounds::new(point(px(x), px(y)), size(px(w.max(0.0)), px(h.max(0.0))))
}

fn rect(list: &mut DrawList, x: f32, y: f32, w: f32, h: f32, color: Hsla) {
    list.fill_rect(x, y, w, h, color);
}

fn rounded(list: &mut DrawList, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Hsla) {
    list.quad(
        area(x, y, w, h),
        radius,
        color,
        0.0,
        transparent_black(),
        false,
    );
}

fn outlined(list: &mut DrawList, x: f32, y: f32, w: f32, h: f32, color: Hsla) {
    list.quad(
        area(x, y, w, h),
        0.0,
        transparent_black(),
        1.0,
        color,
        false,
    );
}

/// A label on a pill, `room` wide at most.
fn pill(list: &mut DrawList, x: f32, y: f32, text: &str, color: Hsla, fill: Hsla) {
    let width = list.text_width(text);
    rounded(list, x, y, width + 8.0, 16.0, 4.0, fill);
    list.text(text, x + 4.0, y + 1.0, color, false);
}

/// A key: a diamond (auto), a square (step), or smaller variants.
fn key_shape(list: &mut DrawList, x: f32, y: f32, r: f32, interp: Option<Interp>, color: Hsla) {
    match interp {
        // Events are flags.
        None => {
            list.triangle(
                (x - 1.0, y - r),
                (x + r, y - r * 0.4),
                (x - 1.0, y + r * 0.2),
                color,
            );
            rect(list, x - 1.5, y - r, 1.5, 2.0 * r, color);
        }
        Some(Interp::Step) => rect(list, x - r * 0.7, y - r * 0.7, r * 1.4, r * 1.4, color),
        Some(Interp::Linear) => list.diamond(x, y, r * 0.6, r, color),
        Some(_) => list.diamond(x, y, r, r, color),
    }
}

fn channel_color(channel: usize) -> Hsla {
    rgb([0xe4574f, 0x57c267, 0x5b8cf0, 0xe8c84f][channel % 4]).into()
}

/// Each channel of `keys` as a line across the lane `(left, top, width,
/// height)`, sampled from the curve itself.
fn paint_curves(
    list: &mut DrawList,
    keys: &[Key],
    view: View,
    (left, top, width, height): (f32, f32, f32, f32),
    range: (f64, f64),
    stroke: f32,
    tint: impl Fn(usize) -> Hsla,
) {
    let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
        return;
    };
    let channels = first.value.channels().len();
    let start = view.x(first.t).max(0.0);
    let end = view.x(last.t).min(width);
    let samples = ((end - start) / 4.0).ceil().max(0.0) as usize;
    if samples == 0 {
        return;
    }
    for channel in 0..channels {
        let mut from: Option<(f32, f32)> = None;
        for i in 0..=samples {
            let x = (start + i as f32 * 4.0).min(end);
            let Some(value) = evaluate(keys, view.tick(x)) else {
                return;
            };
            let Some(&v) = value.channels().get(channel) else {
                return;
            };
            let at = (left + x, top + layout::value_y(v, range, height));
            if let Some(from) = from {
                list.segment(from, at, stroke, tint(channel));
            }
            from = Some(at);
        }
    }
}

/// How far to the right of its time a marker's name may reach.
const MARKER_REACH: f32 = 240.0;

/// Everything a draw of the lanes reads: shared snapshots, so taking it
/// copies no part of the sequence.
pub(super) struct Scene {
    colors: Colors,
    sequence: Arc<Sequence>,
    view: View,
    lanes: Vec<Lane>,
    selected: Arc<Selection>,
    /// The tracks solo silences.
    silenced: Arc<BTreeSet<Id>>,
    ranges: Arc<HashMap<Id, (f64, f64)>>,
    time: Tick,
    scroll: f32,
    ticks: Vec<Tick>,
    /// Filmstrip cells: left, right clip, and the still drawn there.
    stills: Vec<(f32, f32, f32, Option<Arc<RenderImage>>, Hsla)>,
    selection_box: Option<((f32, f32), (f32, f32))>,
    retime: Option<RetimeBox>,
    subs: Vec<SubClip>,
}

#[derive(Clone, Copy)]
struct Colors {
    background: Hsla,
    secondary: Hsla,
    border: Hsla,
    foreground: Hsla,
    muted: Hsla,
    danger: Hsla,
    info: Hsla,
    warning: Hsla,
}

impl Scene {
    /// The markers a lane `width` wide shows.
    fn shown_markers(&self, width: f32) -> &[Marker] {
        let span = self.view.span(-MARKER_REACH, width + KEY_REACH);
        layout::within(&self.sequence.markers, |m| m.t, span)
    }
}

fn paint_strip(list: &mut DrawList, s: &Scene, c: Colors, (ox, oy, w): (f32, f32, f32)) {
    let top = oy + RULER_HEIGHT;
    rect(list, ox, top, w, STRIP_HEIGHT, black());
    for (left, clip_left, clip_right, still, color) in &s.stills {
        let cell = area(ox + left, top + 3.0, STILL_WIDTH, STRIP_HEIGHT - 6.0);
        let shown = area(
            ox + clip_left,
            top + 3.0,
            clip_right - clip_left,
            STRIP_HEIGHT - 6.0,
        );
        list.clip(shown, |list| {
            if !still.as_ref().is_some_and(|image| list.image(image, cell)) {
                rect(
                    list,
                    ox + left,
                    top + 3.0,
                    STILL_WIDTH,
                    STRIP_HEIGHT - 6.0,
                    color.opacity(0.25),
                );
            }
        });
        rect(list, ox + left, top + 3.0, 1.0, STRIP_HEIGHT - 6.0, black());
    }
    for (index, shot) in s.sequence.shots.iter().enumerate() {
        let (left, right) = (s.view.x(shot.start), s.view.x(s.sequence.shot_end(index)));
        rect(
            list,
            ox + left,
            top + STRIP_HEIGHT - 3.0,
            right - left,
            3.0,
            binding_color(&s.sequence, shot.camera),
        );
        if index > 0 {
            rect(
                list,
                ox + left - 1.0,
                top + 1.0,
                2.0,
                STRIP_HEIGHT - 2.0,
                c.foreground,
            );
        }
        if s.time >= shot.start && s.time < s.sequence.shot_end(index) {
            outlined(
                list,
                ox + left + 1.0,
                top + 2.0,
                right - left - 2.0,
                STRIP_HEIGHT - 4.0,
                c.danger,
            );
        }
    }
}

fn paint_cuts(list: &mut DrawList, s: &Scene, c: Colors, (ox, oy, w): (f32, f32, f32)) {
    let top = oy + RULER_HEIGHT + STRIP_HEIGHT;
    for (index, shot) in s.sequence.shots.iter().enumerate() {
        let (left, right) = (s.view.x(shot.start), s.view.x(s.sequence.shot_end(index)));
        let color = binding_color(&s.sequence, shot.camera);
        let selected = s.selected.sections.contains(&shot.id);
        if selected {
            rounded(
                list,
                ox + left,
                top + 3.0,
                right - left,
                CUTS_HEIGHT - 6.0,
                4.0,
                c.foreground,
            );
        }
        let inset = if selected { 2.0 } else { 1.0 };
        rounded(
            list,
            ox + left + inset,
            top + 3.0 + inset,
            right - left - 2.0 * inset,
            CUTS_HEIGHT - 6.0 - 2.0 * inset,
            4.0,
            color.opacity(if selected { 1.0 } else { 0.65 }),
        );
    }
    super::dissolve::paint(list, &s.sequence, s.view, c.foreground, (ox, oy));
    rect(list, ox, top + CUTS_HEIGHT - 1.0, w, 1.0, c.border);
}

fn paint_rows(list: &mut DrawList, s: &Scene, c: Colors, (ox, oy, w, h): (f32, f32, f32, f32)) {
    let origin = oy + HEAD_HEIGHT - s.scroll;
    let view = s.view;
    // Only the lanes and keys in view are drawn.
    let shown = (-KEY_REACH, w + KEY_REACH);
    let span = view.span(shown.0, shown.1);
    let bottom = s.scroll + h;
    let visible = s
        .lanes
        .iter()
        .skip_while(|lane| lane.top + lane.height < s.scroll)
        .take_while(|lane| lane.top <= bottom);
    for &lane in visible {
        let top = origin + lane.top;
        let y = top + lane.height * 0.5;
        if matches!(lane.row, Row::Object(_)) {
            rect(
                list,
                ox,
                top,
                w,
                lane.height - 1.0,
                c.secondary.opacity(0.8),
            );
        }
        rect(
            list,
            ox,
            top + lane.height - 1.0,
            w,
            1.0,
            c.border.opacity(0.6),
        );
        match lane.row {
            Row::Sub(id) => {
                if let Some(clip) = s.subs.iter().find(|clip| clip.id == id) {
                    paint_sub(list, s, c, clip, (ox, top, lane.height));
                }
            }
            Row::Folder(id) => {
                let Some(folder) = s.sequence.folder(id) else {
                    continue;
                };
                let color: Hsla = rgb(folder.color).into();
                let selected = s.selected.folders.contains(&id);
                let strength = if selected { 0.3 } else { 0.14 };
                rect(list, ox, top, w, lane.height - 1.0, color.opacity(strength));
            }
            // The object's keys at a glance, over the span they cover.
            Row::Object(binding) => {
                let color = binding_color(&s.sequence, binding);
                if s.selected.bindings.contains(&binding) {
                    rect(list, ox, top, w, lane.height - 1.0, c.info.opacity(0.2));
                }
                if let Some((first, last)) = layout::key_extent(&s.sequence, binding) {
                    let (a, b) = (view.x(first), view.x(last));
                    rounded(list, ox + a, y - 2.0, b - a, 4.0, 2.0, color.opacity(0.35));
                }
                for (id, _, x, _) in layout::points(&s.sequence, view, lane, None, shown) {
                    let tint = if s.selected.keys.contains(&id) {
                        c.warning
                    } else {
                        color
                    };
                    key_shape(list, ox + x, y, 5.0, Some(Interp::Linear), tint);
                }
            }
            Row::Track(id) => {
                let Some(track) = s.sequence.track(id) else {
                    continue;
                };
                if s.selected.tracks.contains(&id) {
                    rect(list, ox, top, w, lane.height - 1.0, c.info.opacity(0.2));
                }
                let quiet = track.muted || s.silenced.contains(&id);
                let dim = if quiet { 0.35 } else { 1.0 };
                let key_color = |key: Id| {
                    if s.selected.keys.contains(&key) {
                        c.warning
                    } else {
                        c.foreground.opacity(0.85 * dim)
                    }
                };
                match &track.data {
                    TrackData::Property { keys, .. } => {
                        let range = s.ranges.get(&id).copied();
                        let tall = lane.height > ROW_HEIGHT;
                        if let Some(range) = range {
                            // Tall: the curve. Short: its shape as a sparkline.
                            let (inner, height, stroke, fade) = if tall {
                                (top, lane.height, 1.6, 1.0)
                            } else {
                                (top + 4.0, lane.height - 8.0, 1.0, 0.45)
                            };
                            paint_curves(
                                list,
                                keys,
                                view,
                                (ox, inner, w, height),
                                range,
                                stroke,
                                |channel| channel_color(channel).opacity(fade * dim),
                            );
                        }
                        if tall {
                            let points = layout::points(&s.sequence, view, lane, range, shown);
                            for (key, channel, x, py) in points {
                                let tint = match channel {
                                    _ if s.selected.keys.contains(&key) => c.warning,
                                    Some(channel) => channel_color(channel),
                                    None => c.foreground,
                                };
                                key_shape(list, ox + x, origin + py, 4.5, Some(Interp::Auto), tint);
                            }
                        } else {
                            for k in layout::within(keys, |k| k.t, span) {
                                key_shape(
                                    list,
                                    ox + view.x(k.t),
                                    y,
                                    5.5,
                                    Some(k.interp),
                                    key_color(k.id),
                                );
                            }
                        }
                    }
                    TrackData::Events(events) => {
                        for e in layout::within(events, |e| e.t, span) {
                            key_shape(list, ox + view.x(e.t), y, 7.0, None, key_color(e.id));
                            if e.required {
                                rect(list, ox + view.x(e.t) - 1.0, y + 8.0, 8.0, 2.0, c.warning);
                            }
                        }
                    }
                    data @ (TrackData::Clips { .. } | TrackData::Subtitles(_)) => {
                        super::clips::paint_spans(
                            list,
                            data,
                            &s.selected,
                            view,
                            (ox, top, w, lane.height),
                            &super::clips::SpanColors {
                                fill: c.info.opacity(0.35 * dim),
                                selected: c.info.opacity(0.75),
                                edge: c.foreground.opacity(0.8 * dim),
                                text: c.foreground.opacity(dim),
                            },
                        );
                    }
                }
            }
        }
        if let Row::Track(id) = lane.row {
            if s.sequence.track(id).is_some_and(|t| t.locked) {
                rect(
                    list,
                    ox,
                    top,
                    w,
                    lane.height - 1.0,
                    c.background.opacity(0.45),
                );
            }
        }
    }
}

/// A sub-sequence's clip: a bar with its name, and a grip at each end.
fn paint_sub(
    list: &mut DrawList,
    s: &Scene,
    c: Colors,
    clip: &SubClip,
    (ox, top, height): (f32, f32, f32),
) {
    let (a, b) = (s.view.x(clip.start), s.view.x(clip.end));
    let color = if clip.missing { c.danger } else { c.info };
    let selected = s.selected.sections.contains(&clip.id);
    if selected {
        rounded(
            list,
            ox + a,
            top + 2.0,
            b - a,
            height - 4.0,
            4.0,
            c.foreground,
        );
    }
    let inset = if selected { 1.5 } else { 0.0 };
    rounded(
        list,
        ox + a + inset,
        top + 2.0 + inset,
        b - a - 2.0 * inset,
        height - 4.0 - 2.0 * inset,
        4.0,
        color.opacity(0.55),
    );
    for x in [a + 2.0, b - 4.0] {
        rect(list, ox + x, top + 6.0, 2.0, height - 12.0, c.foreground);
    }
    let shown = a.max(0.0);
    list.clip(
        area(ox + shown + 6.0, top, b - shown - 12.0, height),
        |list| {
            list.text(&clip.label, ox + shown + 8.0, top + 6.0, c.foreground, true);
        },
    );
}

/// A handle on each side of the selected keys.
fn paint_retime(list: &mut DrawList, s: &Scene, c: Colors, b: RetimeBox, (ox, oy): (f32, f32)) {
    let top = oy + HEAD_HEIGHT - s.scroll + b.top;
    let height = b.bottom - b.top;
    let (left, right) = b.handles(s.view);
    for x in [left, right] {
        rounded(
            list,
            ox + x - 2.5,
            top + 2.0,
            5.0,
            height - 4.0,
            2.0,
            c.warning,
        );
    }
    rect(
        list,
        ox + left,
        top + 1.0,
        right - left,
        1.0,
        c.warning.opacity(0.7),
    );
    rect(
        list,
        ox + left,
        top + height - 2.0,
        right - left,
        1.0,
        c.warning.opacity(0.7),
    );
}

/// The whole sequence, with the part in view marked.
fn paint_overview(list: &mut DrawList, s: &Scene, c: Colors, (ox, oy, w, h): (f32, f32, f32, f32)) {
    let top = oy + h - NAV_HEIGHT;
    rect(list, ox, top, w, NAV_HEIGHT, c.background);
    rect(list, ox, top, w, 1.0, c.border);
    let duration = s.sequence.duration.max(1) as f32;
    let at = |t: Tick| (t as f32 / duration).clamp(0.0, 1.0) * w;
    for (index, shot) in s.sequence.shots.iter().enumerate() {
        let (a, b) = (at(shot.start), at(s.sequence.shot_end(index)));
        rounded(
            list,
            ox + a,
            top + 7.0,
            b - a - 1.0,
            8.0,
            2.0,
            binding_color(&s.sequence, shot.camera).opacity(0.6),
        );
    }
    let (a, b) = (at(s.view.tick(0.0)), at(s.view.tick(w)));
    outlined(list, ox + a, top + 3.0, b - a, NAV_HEIGHT - 6.0, c.muted);
    rect(
        list,
        ox + at(s.time),
        top + 2.0,
        1.5,
        NAV_HEIGHT - 4.0,
        c.danger,
    );
}

fn paint(list: &mut DrawList, s: &Scene, bounds: Bounds<Pixels>) {
    let c = s.colors;
    let (ox, oy) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
    let (w, h) = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
    let view = s.view;
    let body = h - NAV_HEIGHT;
    rect(list, ox, oy, w, RULER_HEIGHT, c.secondary);
    for &t in &s.ticks {
        rect(
            list,
            ox + view.x(t),
            oy + 16.0,
            1.0,
            RULER_HEIGHT - 16.0,
            c.muted,
        );
        rect(
            list,
            ox + view.x(t),
            oy + HEAD_HEIGHT,
            1.0,
            body - HEAD_HEIGHT,
            c.border.opacity(0.7),
        );
    }
    paint_strip(list, s, c, (ox, oy, w));
    paint_cuts(list, s, c, (ox, oy, w));
    list.clip(area(ox, oy + HEAD_HEIGHT, w, body - HEAD_HEIGHT), |list| {
        paint_rows(list, s, c, (ox, oy, w, body - HEAD_HEIGHT));
        if let Some(retime) = s.retime {
            paint_retime(list, s, c, retime, (ox, oy));
        }
    });

    // Outside the sequence.
    let shade = c.background.opacity(0.65);
    let start = view.x(0).max(0.0);
    let end = view.x(s.sequence.duration);
    rect(list, ox, oy + HEAD_HEIGHT, start, body - HEAD_HEIGHT, shade);
    rect(
        list,
        ox + end,
        oy + HEAD_HEIGHT,
        w - end,
        body - HEAD_HEIGHT,
        shade,
    );
    rect(
        list,
        ox + view.x(0),
        oy + RULER_HEIGHT - 4.0,
        end - view.x(0),
        3.0,
        c.info,
    );

    for marker in s.shown_markers(w) {
        let x = ox + view.x(marker.t);
        key_shape(list, x + 1.0, oy + 7.0, 6.0, None, rgb(0x22c55e).into());
        rect(
            list,
            x,
            oy + HEAD_HEIGHT,
            1.0,
            body - HEAD_HEIGHT,
            hsla(0.39, 0.7, 0.45, 0.35),
        );
    }
    if let Some(((x0, y0), (x1, y1))) = s.selection_box {
        let (x, y) = (ox + x0.min(x1), oy + y0.min(y1));
        let (bw, bh) = ((x1 - x0).abs(), (y1 - y0).abs());
        rect(list, x, y, bw, bh, c.info.opacity(0.15));
        outlined(list, x, y, bw, bh, c.info);
    }
    let head = ox + view.x(s.time);
    rect(
        list,
        head - 0.5,
        oy + RULER_HEIGHT,
        1.5,
        body - RULER_HEIGHT,
        c.danger,
    );
    paint_labels(list, s, c, (ox, oy, w));
    rect(
        list,
        head - 0.5,
        oy + 12.0,
        1.5,
        RULER_HEIGHT - 12.0,
        c.danger,
    );
    let time = s.sequence.timecode(s.time);
    let at = (s.view.x(s.time) - 34.0).clamp(0.0, (w - 70.0).max(0.0));
    pill(list, ox + at, oy, &time, white(), c.danger);
    paint_overview(list, s, c, (ox, oy, w, h));
}

/// The timecodes, marker names and shot names.
fn paint_labels(list: &mut DrawList, s: &Scene, c: Colors, (ox, oy, width): (f32, f32, f32)) {
    let (view, sequence) = (s.view, &s.sequence);
    let shade = black().opacity(0.7);
    for &t in &s.ticks {
        list.text(
            &sequence.timecode(t),
            ox + view.x(t) + 3.0,
            oy + 13.0,
            c.muted,
            false,
        );
    }
    for marker in s.shown_markers(width) {
        list.text(
            &marker.name,
            ox + view.x(marker.t) + 11.0,
            oy + 1.0,
            c.muted,
            false,
        );
    }
    let cuts_top = oy + RULER_HEIGHT + STRIP_HEIGHT;
    for (index, shot) in sequence.shots.iter().enumerate() {
        let end = sequence.shot_end(index);
        let (left, right) = (view.x(shot.start), view.x(end));
        if right < 0.0 || left > width {
            continue;
        }
        let shown = left.max(0.0);
        let room = right - shown;
        if room > 44.0 {
            let name = format!("SH{:03}", (index + 1) * 10);
            pill(
                list,
                ox + shown + 4.0,
                oy + RULER_HEIGHT + 5.0,
                &name,
                white(),
                shade,
            );
        }
        if room > 120.0 && right < width {
            let frames = (end - shot.start) / sequence.ticks_per_frame();
            pill(
                list,
                ox + right - 44.0,
                cuts_top - 21.0,
                &format!("{frames}f"),
                white(),
                shade,
            );
        }
        if room > 24.0 {
            let name = sequence.binding(shot.camera).map_or("?", |b| &b.name);
            list.clip(
                area(ox + shown + 6.0, cuts_top, room - 12.0, CUTS_HEIGHT),
                |list| {
                    list.text(name, ox + shown + 7.0, cuts_top + 8.0, black(), true);
                },
            );
        }
    }
    if sequence.shots.is_empty() {
        list.text(
            "No cuts: click a camera, or press 1-9, to cut to it at the playhead",
            ox + 8.0,
            cuts_top + 8.0,
            c.muted,
            false,
        );
    }
}

impl SequencerEditor {
    /// The curve lane ranges of the sequence as it is.
    fn ranges(&mut self) -> Arc<HashMap<Id, (f64, f64)>> {
        let revision = self.model.version().0;
        if self.ranges.0 != revision {
            self.ranges = (
                revision,
                Arc::new(layout::value_ranges(&self.model.sequence)),
            );
        }
        self.ranges.1.clone()
    }

    /// What the lanes show now.
    fn scene(&mut self, cx: &mut Context<Self>) -> Scene {
        let ranges = self.ranges();
        let theme = cx.theme();
        let colors = Colors {
            background: theme.background,
            secondary: theme.secondary,
            border: theme.border,
            foreground: theme.foreground,
            muted: theme.muted_foreground,
            danger: theme.danger,
            info: theme.info,
            warning: theme.warning,
        };
        let view = self.view();
        let width = self.lane_width().max(1.0);
        let sequence = self.model.sequence.clone();
        let step = view.step(sequence.ticks_per_frame(), 90.0);
        let first = view.tick(0.0).div_euclid(step) * step;
        let ticks: Vec<Tick> = (0..)
            .map(|i| first + i * step)
            .take_while(|t| view.x(*t) <= width)
            .filter(|t| *t >= 0)
            .collect();

        let mut stills = Vec::new();
        for (index, shot) in sequence.shots.iter().enumerate() {
            let end = sequence.shot_end(index);
            let (left, right) = (view.x(shot.start), view.x(end));
            if right < 0.0 || left > width {
                continue;
            }
            // Cells from the shot's start, so they stay put while panning.
            let mut cell = ((-left).max(0.0) / STILL_WIDTH).floor();
            loop {
                let x = left + cell * STILL_WIDTH;
                if x >= right.min(width) {
                    break;
                }
                let t = view.tick(x + STILL_WIDTH * 0.5).clamp(shot.start, end - 1);
                stills.push((
                    x,
                    left.max(0.0),
                    right.min(width),
                    self.monitors.still(shot.camera, t, shot.start, end),
                    binding_color(&sequence, shot.camera),
                ));
                cell += 1.0;
            }
        }

        Scene {
            colors,
            lanes: layout::lanes(&sequence, &self.rows),
            sequence,
            view,
            selected: self.model.selection.clone(),
            silenced: self.model.silenced.clone(),
            ranges,
            time: self.model.time,
            scroll: self.scroll,
            ticks,
            stills,
            retime: self.retime_box(),
            subs: self.sub_clips(),
            selection_box: match &self.drag {
                Some(Drag::Box { from, to, .. }) => Some((*from, *to)),
                _ => None,
            },
        }
    }

    /// Show a pan or zoom by redrawing the lanes' surface and asking the
    /// window to present its last UI again.
    pub(super) fn redraw_lanes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let scene = self.scene(cx);
        let background = scene.colors.background;
        let (_, complete) = self
            .canvas
            .borrow_mut()
            .draw(window, background, |list, bounds| {
                paint(list, &scene, bounds)
            });
        if complete {
            window.refresh_buffers();
        } else {
            cx.notify();
        }
    }

    pub(super) fn lanes(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let surface = self.canvas.borrow_mut().surface(window);
        let needs_fit = self.view.is_none();
        let scene = self.scene(cx);
        let gpu = self.canvas.clone();
        let bounds_cell = self.bounds.clone();
        let entity = cx.entity();
        let drawing = canvas(
            move |bounds, _, cx| {
                let resized = bounds_cell.replace(bounds) != bounds;
                // Redraw once the size is known.
                if resized && needs_fit {
                    entity.update(cx, |_, cx| cx.notify());
                }
            },
            move |bounds, _, window, _| {
                let mut gpu = gpu.borrow_mut();
                gpu.prepare(bounds, window);
                let background = scene.colors.background;
                let (_, complete) = gpu.draw(window, background, |list, bounds| {
                    paint(list, &scene, bounds)
                });
                if !complete {
                    // The surface is being resized: draw again when it has
                    // its size.
                    window.request_animation_frame();
                }
            },
        )
        .absolute()
        .size_full();

        div()
            .id("seq-lanes")
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .on_drop(cx.listener(Self::drop_asset))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_drag(cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    // A row being dragged is dropped by the track list.
                    if !matches!(this.drag, Some(Drag::Rows { .. })) {
                        this.finish_drag(cx);
                    }
                }),
            )
            .on_scroll_wheel(cx.listener(Self::wheel))
            .children(surface.map(|surface| wgpu_surface(surface).absolute().size_full()))
            .child(drawing)
    }
}
