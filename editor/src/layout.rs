//! Where things are on the timeline. Pure, so hit testing is tested.

use std::collections::{BTreeSet, HashMap, HashSet};

use sequencer_format::{Id, Sequence, Tick, TrackData, TICKS_PER_SECOND, WORLD_BINDING};

pub const LABEL_WIDTH: f32 = 330.0;
pub const RULER_HEIGHT: f32 = 30.0;
/// The filmstrip of what the sequence shows.
pub const STRIP_HEIGHT: f32 = 76.0;
pub const CUTS_HEIGHT: f32 = 30.0;
/// Everything above the rows.
pub const HEAD_HEIGHT: f32 = RULER_HEIGHT + STRIP_HEIGHT + CUTS_HEIGHT;
/// The overview strip under the rows.
pub const NAV_HEIGHT: f32 = 22.0;
pub const ROW_HEIGHT: f32 = 26.0;
pub const CURVE_HEIGHT: f32 = 128.0;
/// How close to a key or a cut the pointer counts as on it.
const GRAB: f32 = 6.0;
/// How far past its time a key's shape reaches.
pub const KEY_REACH: f32 = 12.0;

/// The visible span: `start` at the left edge, `scale` pixels a tick.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub start: f64,
    pub scale: f64,
}

impl View {
    pub fn fit(duration: Tick, width: f32) -> Self {
        let pad = f64::from(width.max(100.0)) * 0.03;
        let scale = (f64::from(width.max(100.0)) - 2.0 * pad) / duration.max(1) as f64;
        Self {
            start: -pad / scale,
            scale,
        }
    }

    pub fn x(&self, t: Tick) -> f32 {
        ((t as f64 - self.start) * self.scale) as f32
    }

    pub fn tick(&self, x: f32) -> Tick {
        (self.start + f64::from(x) / self.scale).round() as Tick
    }

    /// Zoom by `factor` (over 1 zooms in) keeping the time under `x`.
    pub fn zoom(&mut self, factor: f64, x: f32) {
        let anchor = self.start + f64::from(x) / self.scale;
        let second = TICKS_PER_SECOND as f64;
        self.scale = (self.scale * factor).clamp(2.0 / second, 4000.0 / second);
        self.start = anchor - f64::from(x) / self.scale;
    }

    /// The times shown between the pixels `from` and `to`, a pixel's rounding
    /// included.
    pub fn span(&self, from: f32, to: f32) -> (Tick, Tick) {
        (self.tick(from - 1.0), self.tick(to + 1.0))
    }

    pub fn pan(&mut self, pixels: f32) {
        self.start += f64::from(pixels) / self.scale;
    }

    /// A ruler step in ticks, a whole number of frames or seconds, at least
    /// `pixels` wide.
    pub fn step(&self, frame: Tick, pixels: f32) -> Tick {
        let second = TICKS_PER_SECOND;
        [1, 2, 5, 10]
            .map(|n| n * frame)
            .into_iter()
            .chain([1, 2, 5, 10, 15, 30, 60, 120, 300, 600].map(|n| n * second))
            .find(|step| (*step as f64 * self.scale) as f32 >= pixels)
            .unwrap_or(1800 * second)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    /// A sub-sequence's clip.
    Sub(Id),
    Folder(Id),
    Object(Id),
    Track(Id),
}

/// A row and where it is, `top` measured from the first row's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lane {
    pub row: Row,
    pub top: f32,
    pub height: f32,
    /// How many folders and objects the row is inside.
    pub depth: u8,
}

/// The part of `items`, sorted by `time`, that is within `span`.
pub fn within<T>(items: &[T], time: impl Fn(&T) -> Tick, (from, to): (Tick, Tick)) -> &[T] {
    let start = items.partition_point(|item| time(item) < from);
    let end = start + items[start..].partition_point(|item| time(item) <= to);
    &items[start..end]
}

/// Which rows are shown, and how.
#[derive(Default)]
pub struct Rows {
    /// Property tracks shown as curves.
    pub curves: HashSet<Id>,
    /// Objects whose tracks are folded away.
    pub collapsed: HashSet<Id>,
    /// Only rows whose names contain this.
    pub filter: String,
}

/// What a track is called in the list and matched by the search.
pub fn track_name(data: &TrackData) -> String {
    match data {
        TrackData::Property {
            component,
            property,
            ..
        } => format!("{component} {property}"),
        TrackData::Events(events) => events.first().map_or_else(
            || "Events".into(),
            |e| format!("{} {}", e.component, e.method),
        ),
        TrackData::Clips { driver, .. } => pulsar_timeline::driver(driver).map_or_else(
            || format!("{driver} clips"),
            |d| format!("{} clips", d.label),
        ),
        TrackData::Subtitles(_) => "Subtitles".into(),
    }
}

/// The rows in order: at each level the folders, then what is in none.
pub fn lanes(sequence: &Sequence, rows: &Rows) -> Vec<Lane> {
    let mut walk = Walk {
        sequence,
        rows,
        filter: rows.filter.to_lowercase(),
        lanes: Vec::new(),
        top: 0.0,
    };
    for sub in &sequence.subsequences {
        if walk.matches(&sub.path) {
            walk.push(Row::Sub(sub.id), ROW_HEIGHT, 0);
        }
    }
    // The world's tracks, above the objects and in no folder.
    for track in &sequence.tracks {
        if track.binding == WORLD_BINDING && walk.matches(&track_name(&track.data)) {
            let curve = rows.curves.contains(&track.id) && has_numbers(&track.data);
            let height = if curve { CURVE_HEIGHT } else { ROW_HEIGHT };
            walk.push(Row::Track(track.id), height, 0);
        }
    }
    walk.level(None, None, 0, false);
    walk.lanes
}

struct Walk<'a> {
    sequence: &'a Sequence,
    rows: &'a Rows,
    filter: String,
    lanes: Vec<Lane>,
    top: f32,
}

impl Walk<'_> {
    fn push(&mut self, row: Row, height: f32, depth: u8) {
        self.lanes.push(Lane {
            row,
            top: self.top,
            height,
            depth,
        });
        self.top += height;
    }

    /// Whether what `id` holds is shown. A search opens everything.
    fn open(&self, id: Id) -> bool {
        !self.filter.is_empty() || !self.rows.collapsed.contains(&id)
    }

    /// Add a row and what `inside` adds below it. The row is dropped again
    /// when neither it (`named`) nor anything inside matches the search.
    fn group(&mut self, row: Row, id: Id, depth: u8, named: bool, inside: impl FnOnce(&mut Self)) {
        let (rows, top) = (self.lanes.len(), self.top);
        self.push(row, ROW_HEIGHT, depth);
        inside(self);
        if !named && self.lanes.len() == rows + 1 {
            self.lanes.truncate(rows);
            self.top = top;
        } else if !self.open(id) {
            self.lanes.truncate(rows + 1);
            self.top = top + ROW_HEIGHT;
        }
    }

    fn matches(&self, name: &str) -> bool {
        name.to_lowercase().contains(&self.filter)
    }

    /// The contents of folder `parent` of object `binding`'s list, or of the
    /// whole list. `all` once a name above matched the search.
    fn level(&mut self, binding: Option<Id>, parent: Option<Id>, depth: u8, all: bool) {
        let sequence = self.sequence;
        for folder in &sequence.folders {
            if folder.binding != binding || folder.parent != parent {
                continue;
            }
            let named = all || (!self.filter.is_empty() && self.matches(&folder.name));
            let shown = named || self.filter.is_empty();
            self.group(Row::Folder(folder.id), folder.id, depth, shown, |walk| {
                walk.level(binding, Some(folder.id), depth.saturating_add(1), named);
            });
        }
        match binding {
            Some(binding) => {
                for track in &sequence.tracks {
                    if track.binding != binding || track.folder != parent {
                        continue;
                    }
                    if !all && !self.matches(&track_name(&track.data)) {
                        continue;
                    }
                    let curve = self.rows.curves.contains(&track.id) && has_numbers(&track.data);
                    let height = if curve { CURVE_HEIGHT } else { ROW_HEIGHT };
                    self.push(Row::Track(track.id), height, depth);
                }
            }
            None => {
                for found in &sequence.bindings {
                    if found.folder != parent {
                        continue;
                    }
                    let named = all || self.matches(&found.name);
                    self.group(Row::Object(found.id), found.id, depth, named, |walk| {
                        walk.level(Some(found.id), None, depth.saturating_add(1), named);
                    });
                }
            }
        }
    }
}

/// Whether a track has values a curve can show.
fn has_numbers(data: &TrackData) -> bool {
    matches!(data, TrackData::Property { keys, .. }
        if keys.iter().any(|k| !k.value.channels().is_empty()))
}

/// The curve lane range of every track that has one. It takes every key, so
/// the views keep it until the sequence changes.
pub fn value_ranges(sequence: &Sequence) -> HashMap<Id, (f64, f64)> {
    sequence
        .tracks
        .iter()
        .filter_map(|t| Some((t.id, value_range(sequence, t.id)?)))
        .collect()
}

pub fn height(lanes: &[Lane]) -> f32 {
    lanes.last().map_or(0.0, |l| l.top + l.height)
}

/// The values a curve lane shows, padded; `None` for a track with no numbers.
pub fn value_range(sequence: &Sequence, track: Id) -> Option<(f64, f64)> {
    let TrackData::Property { keys, .. } = &sequence.track(track)?.data else {
        return None;
    };
    let (low, high) = keys
        .iter()
        .flat_map(|k| k.value.channels())
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), v| {
            (low.min(*v), high.max(*v))
        });
    if low > high {
        return None;
    }
    let pad = ((high - low) * 0.15).max(0.5);
    Some((low - pad, high + pad))
}

/// Where `value` is drawn in a lane `height` tall.
pub fn value_y(value: f64, (low, high): (f64, f64), height: f32) -> f32 {
    height - ((value - low) / (high - low)) as f32 * height
}

/// The ids and times of a track's keys or events within `span`.
fn keys_within(data: &TrackData, span: (Tick, Tick)) -> Vec<(Id, Tick)> {
    match data {
        TrackData::Property { keys, .. } => within(keys, |k| k.t, span)
            .iter()
            .map(|k| (k.id, k.t))
            .collect(),
        TrackData::Events(events) => within(events, |e| e.t, span)
            .iter()
            .map(|e| (e.id, e.t))
            .collect(),
        TrackData::Clips { .. } | TrackData::Subtitles(_) => Vec::new(),
    }
}

/// The first and last time of an object's keys, over all its tracks.
pub fn key_extent(sequence: &Sequence, binding: Id) -> Option<(Tick, Tick)> {
    sequence
        .tracks
        .iter()
        .filter(|t| t.binding == binding)
        .filter_map(|t| match &t.data {
            TrackData::Property { keys, .. } => Some((keys.first()?.t, keys.last()?.t)),
            TrackData::Events(events) => Some((events.first()?.t, events.last()?.t)),
            TrackData::Clips { clips, .. } => {
                Some((clips.first()?.start, clips.iter().map(|c| c.end()).max()?))
            }
            TrackData::Subtitles(lines) => Some((
                lines.first()?.start,
                lines.iter().map(|l| l.start + l.length).max()?,
            )),
        })
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
}

/// Each key's points in a lane `lane` between the pixels `from` and `to`: one
/// at the middle of a dope lane, one a channel in a curve lane (`range` is the
/// values it shows). `y` is measured from the first row's top.
pub fn points(
    sequence: &Sequence,
    view: View,
    lane: Lane,
    range: Option<(f64, f64)>,
    (from, to): (f32, f32),
) -> Vec<(Id, Option<usize>, f32, f32)> {
    let span = view.span(from, to);
    let y = lane.top + lane.height * 0.5;
    let at = |(id, t): (Id, Tick)| (id, None, view.x(t), y);
    let track = match lane.row {
        Row::Track(track) => track,
        Row::Folder(_) | Row::Sub(_) => return Vec::new(),
        // An object's row gathers the keys of all its tracks.
        Row::Object(binding) => {
            return sequence
                .tracks
                .iter()
                .filter(|t| t.binding == binding)
                .flat_map(|t| keys_within(&t.data, span))
                .map(at)
                .collect();
        }
    };
    let Some(data) = sequence.track(track).map(|t| &t.data) else {
        return Vec::new();
    };
    let range = range.filter(|_| lane.height > ROW_HEIGHT);
    let (Some(range), TrackData::Property { keys, .. }) = (range, data) else {
        return keys_within(data, span).into_iter().map(at).collect();
    };
    within(keys, |k| k.t, span)
        .iter()
        .flat_map(|key| {
            key.value
                .channels()
                .iter()
                .enumerate()
                .map(move |(channel, v)| {
                    let y = lane.top + value_y(*v, range, lane.height);
                    (key.id, Some(channel), view.x(key.t), y)
                })
        })
        .collect()
}

/// The range of the curve lane `lane` shows, when it is one.
fn lane_range(sequence: &Sequence, lane: Lane) -> Option<(f64, f64)> {
    match lane.row {
        Row::Track(track) if lane.height > ROW_HEIGHT => value_range(sequence, track),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    Ruler,
    /// The boundary that starts shot `index`.
    Cut(usize),
    Shot(usize),
    CutLane,
    /// A key, and the channel grabbed in a curve lane.
    Key(Id, Option<usize>),
    /// Every key of an object at one time.
    Keys(Vec<Id>),
    Row(Row),
    Empty,
}

/// What is at `(x, y)` in the lanes, `scroll` pixels of rows scrolled off.
pub fn hit(sequence: &Sequence, rows: &Rows, view: View, x: f32, y: f32, scroll: f32) -> Hit {
    // The filmstrip scrubs like the ruler.
    if y < RULER_HEIGHT + STRIP_HEIGHT {
        return Hit::Ruler;
    }
    if y < HEAD_HEIGHT {
        let boundary = sequence
            .shots
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, s)| (view.x(s.start) - x).abs() <= GRAB);
        if let Some((index, _)) = boundary {
            return Hit::Cut(index);
        }
        let t = view.tick(x);
        return (0..sequence.shots.len())
            .find(|&i| t >= sequence.shots[i].start && t < sequence.shot_end(i))
            .map_or(Hit::CutLane, Hit::Shot);
    }
    let y = y - HEAD_HEIGHT + scroll;
    let Some(lane) = lanes(sequence, rows)
        .into_iter()
        .find(|l| y >= l.top && y < l.top + l.height)
    else {
        return Hit::Empty;
    };
    if matches!(lane.row, Row::Object(_)) {
        let found: Vec<Id> = points(sequence, view, lane, None, (x - GRAB, x + GRAB))
            .into_iter()
            .filter(|(_, _, px, _)| (px - x).abs() <= GRAB)
            .map(|(id, ..)| id)
            .collect();
        return if found.is_empty() {
            Hit::Row(lane.row)
        } else {
            Hit::Keys(found)
        };
    }
    let curve = lane.height > ROW_HEIGHT;
    let range = lane_range(sequence, lane);
    points(sequence, view, lane, range, (x - GRAB, x + GRAB))
        .into_iter()
        .map(|(id, channel, px, py)| {
            // A dope key is grabbed anywhere down its row.
            let dy = if curve { py - y } else { 0.0 };
            (id, channel, (px - x).hypot(dy))
        })
        .filter(|(.., d)| *d <= GRAB)
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map_or(Hit::Row(lane.row), |(id, channel, _)| Hit::Key(id, channel))
}

/// Where a sub-sequence's clip is grabbed: its edges trim it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubPart {
    Start,
    Body,
    End,
}

/// A sub-sequence on its row.
#[derive(Clone, Debug)]
pub struct SubClip {
    pub id: Id,
    pub start: Tick,
    pub end: Tick,
    pub label: String,
    /// Its file could not be read.
    pub missing: bool,
}

impl SubClip {
    pub fn hit(&self, view: View, x: f32) -> Option<SubPart> {
        let (a, b) = (view.x(self.start), view.x(self.end));
        if x < a - 2.0 || x > b + 2.0 {
            return None;
        }
        // A short clip keeps a body to move it by.
        let edge = ((b - a) / 3.0).clamp(1.0, GRAB);
        Some(if x <= a + edge {
            SubPart::Start
        } else if x >= b - edge {
            SubPart::End
        } else {
            SubPart::Body
        })
    }
}

/// How far outside the selected keys the retime handles stand.
pub const HANDLE_GAP: f32 = 10.0;

/// The span of the selected keys shown in the rows, when they are at more than
/// one time: what the retime handles stand beside.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RetimeBox {
    pub first: Tick,
    pub last: Tick,
    /// From the first row's top.
    pub top: f32,
    pub bottom: f32,
}

impl RetimeBox {
    pub fn of(sequence: &Sequence, lanes: &[Lane], keys: &BTreeSet<Id>) -> Option<Self> {
        if keys.len() < 2 {
            return None;
        }
        let mut found: Option<Self> = None;
        for lane in lanes {
            let Row::Track(track) = lane.row else {
                continue;
            };
            let Some(track) = sequence.track(track).filter(|t| !t.locked) else {
                continue;
            };
            let times: Vec<Tick> = match &track.data {
                TrackData::Property { keys: all, .. } => all
                    .iter()
                    .filter(|k| keys.contains(&k.id))
                    .map(|k| k.t)
                    .collect(),
                TrackData::Events(events) => events
                    .iter()
                    .filter(|e| keys.contains(&e.id))
                    .map(|e| e.t)
                    .collect(),
                TrackData::Clips { .. } | TrackData::Subtitles(_) => Vec::new(),
            };
            let (Some(&first), Some(&last)) = (times.first(), times.last()) else {
                continue;
            };
            let here = Self {
                first,
                last,
                top: lane.top,
                bottom: lane.top + lane.height,
            };
            found = Some(found.map_or(here, |b| Self {
                first: b.first.min(first),
                last: b.last.max(last),
                top: b.top,
                bottom: here.bottom,
            }));
        }
        found.filter(|b| b.first < b.last)
    }

    /// Where the left and right handles are.
    pub fn handles(&self, view: View) -> (f32, f32) {
        (
            view.x(self.first) - HANDLE_GAP,
            view.x(self.last) + HANDLE_GAP,
        )
    }

    /// The handle at `(x, y)` in the lanes: `Some(true)` the left one.
    pub fn hit(&self, view: View, x: f32, y: f32, scroll: f32) -> Option<bool> {
        let y = y - HEAD_HEIGHT + scroll;
        if y < self.top.max(scroll) || y >= self.bottom {
            return None;
        }
        let (left, right) = self.handles(view);
        if (x - left).abs() <= 4.0 {
            Some(true)
        } else {
            ((x - right).abs() <= 4.0).then_some(false)
        }
    }
}

/// The keys inside a box dragged over the rows, `y` measured as in [`hit`].
pub fn keys_in(
    sequence: &Sequence,
    rows: &Rows,
    view: View,
    (x0, y0): (f32, f32),
    (x1, y1): (f32, f32),
    scroll: f32,
) -> Vec<Id> {
    let (left, right) = (x0.min(x1), x0.max(x1));
    let origin = HEAD_HEIGHT - scroll;
    let (top, bottom) = (y0.min(y1) - origin, y0.max(y1) - origin);
    let mut ids: Vec<Id> = lanes(sequence, rows)
        .into_iter()
        .filter(|lane| matches!(lane.row, Row::Track(_)))
        .flat_map(|lane| {
            let range = lane_range(sequence, lane);
            points(sequence, view, lane, range, (left, right))
        })
        .filter(|(_, _, x, y)| (left..=right).contains(x) && (top..=bottom).contains(y))
        .map(|(id, ..)| id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use sequencer_format::{Target, Value};

    use super::*;

    #[test]
    fn keys_outside_the_view_are_culled() {
        let times = [0, 10, 20, 20, 30, 40];
        assert_eq!(within(&times, |t| *t, (10, 30)), [10, 20, 20, 30]);
        assert_eq!(within(&times, |t| *t, (21, 29)), [0; 0]);
        assert_eq!(within(&times, |t| *t, (-5, 0)), [0]);
        assert!(within(&times, |t| *t, (41, 90)).is_empty());

        let mut seq = Sequence::new("t");
        let a = seq.add_binding("A", Target::Object("a".into()));
        let track = seq.add_track(
            a,
            TrackData::Property {
                component: "Transform".into(),
                property: "position".into(),
                keys: Vec::new(),
            },
        );
        for second in 0..10 {
            seq.set_key(track, second * TICKS_PER_SECOND, Value::Number(1.0));
        }
        let view = View {
            start: 0.0,
            scale: 100.0 / TICKS_PER_SECOND as f64,
        };
        let shown = |row| {
            let lane = Lane {
                row,
                top: 0.0,
                height: ROW_HEIGHT,
                depth: 0,
            };
            points(&seq, view, lane, None, (150.0, 450.0)).len()
        };
        assert_eq!(shown(Row::Track(track)), 3);
        assert_eq!(shown(Row::Object(a)), 3);
        assert_eq!(key_extent(&seq, a), Some((0, 9 * TICKS_PER_SECOND)));
    }

    #[test]
    fn zoom_keeps_the_time_under_the_pointer() {
        let mut view = View::fit(10 * TICKS_PER_SECOND, 800.0);
        let before = view.tick(300.0);
        view.zoom(2.0, 300.0);
        assert!((view.tick(300.0) - before).abs() <= 1);
    }

    #[test]
    fn retime_handles_stand_beside_several_keys() {
        let mut seq = Sequence::new("t");
        let a = seq.add_binding("A", Target::Object("a".into()));
        let track = seq.add_track(
            a,
            TrackData::Property {
                component: "Transform".into(),
                property: "position".into(),
                keys: Vec::new(),
            },
        );
        let keys: BTreeSet<Id> = [1, 3]
            .map(|s| {
                seq.set_key(track, s * TICKS_PER_SECOND, Value::Number(0.0))
                    .unwrap()
            })
            .into();
        let lanes = lanes(&seq, &Rows::default());
        let one: BTreeSet<Id> = keys.iter().take(1).copied().collect();
        assert_eq!(RetimeBox::of(&seq, &lanes, &one), None);
        let found = RetimeBox::of(&seq, &lanes, &keys).unwrap();
        assert_eq!((found.top, found.bottom), (ROW_HEIGHT, 2.0 * ROW_HEIGHT));
        let view = View::fit(seq.duration, 800.0);
        let (left, right) = found.handles(view);
        let y = HEAD_HEIGHT + 1.5 * ROW_HEIGHT;
        assert_eq!(found.hit(view, left, y, 0.0), Some(true));
        assert_eq!(found.hit(view, right, y, 0.0), Some(false));
        assert_eq!(found.hit(view, view.x(found.first), y, 0.0), None);
    }

    #[test]
    fn a_sub_sequence_clip_is_moved_by_its_body_and_trimmed_by_its_edges() {
        let mut seq = Sequence::new("t");
        let id = seq.add_subsequence("cuts/a.sequence", 0);
        assert_eq!(lanes(&seq, &Rows::default())[0].row, Row::Sub(id));
        let view = View::fit(seq.duration, 800.0);
        let clip = SubClip {
            id,
            start: 0,
            end: 4 * TICKS_PER_SECOND,
            label: String::new(),
            missing: false,
        };
        let (a, b) = (view.x(clip.start), view.x(clip.end));
        assert_eq!(clip.hit(view, a + 1.0), Some(SubPart::Start));
        assert_eq!(clip.hit(view, (a + b) / 2.0), Some(SubPart::Body));
        assert_eq!(clip.hit(view, b - 1.0), Some(SubPart::End));
        assert_eq!(clip.hit(view, b + 20.0), None);
    }

    #[test]
    fn folders_nest_fold_and_follow_the_search() {
        let mut seq = Sequence::new("t");
        let a = seq.add_binding("Hero", Target::Object("a".into()));
        let b = seq.add_binding("Lamp", Target::Object("b".into()));
        let folder = seq.add_folder("Cast", None, None);
        let inner = seq.add_folder("Sound", None, Some(a));
        let track = seq.add_track(a, TrackData::Events(Vec::new()));
        seq.move_to_folder(&[a].into(), Some(folder));
        seq.move_to_folder(&[track].into(), Some(inner));
        let shown = |rows: &Rows| {
            lanes(&seq, rows)
                .into_iter()
                .map(|l| (l.row, l.depth))
                .collect::<Vec<_>>()
        };
        let mut rows = Rows::default();
        assert_eq!(
            shown(&rows),
            [
                (Row::Folder(folder), 0),
                (Row::Object(a), 1),
                (Row::Folder(inner), 2),
                (Row::Track(track), 3),
                (Row::Object(b), 0),
            ]
        );
        rows.collapsed.insert(folder);
        assert_eq!(
            shown(&rows),
            [(Row::Folder(folder), 0), (Row::Object(b), 0)]
        );
        rows.filter = "lamp".into();
        assert_eq!(shown(&rows), [(Row::Object(b), 0)]);
        // A folder's name shows what it holds.
        rows.filter = "cast".into();
        assert_eq!(shown(&rows).len(), 4);
    }

    #[test]
    fn keys_cuts_and_rows_are_found_where_they_are_drawn() {
        let mut seq = Sequence::new("t");
        let a = seq.add_binding("A", Target::Object("a".into()));
        let b = seq.add_binding("B", Target::Object("b".into()));
        let track = seq.add_track(
            a,
            TrackData::Property {
                component: "Transform".into(),
                property: "position".into(),
                keys: Vec::new(),
            },
        );
        let key = seq
            .set_key(track, TICKS_PER_SECOND, Value::Vector(vec![0.0, 5.0, 10.0]))
            .unwrap();
        seq.punch_camera(0, a);
        seq.punch_camera(4 * TICKS_PER_SECOND, b);
        let view = View::fit(seq.duration, 800.0);
        let none = Rows::default();
        let x = view.x(TICKS_PER_SECOND);
        let rows_top = HEAD_HEIGHT;
        let track_y = rows_top + 1.5 * ROW_HEIGHT;
        assert_eq!(hit(&seq, &none, view, x, track_y, 0.0), Hit::Key(key, None));
        assert_eq!(
            hit(&seq, &none, view, x + 40.0, track_y, 0.0),
            Hit::Row(Row::Track(track))
        );
        let cut_y = RULER_HEIGHT + STRIP_HEIGHT + 10.0;
        let cut_x = view.x(4 * TICKS_PER_SECOND);
        assert_eq!(hit(&seq, &none, view, cut_x, cut_y, 0.0), Hit::Cut(1));
        assert_eq!(hit(&seq, &none, view, x, cut_y, 0.0), Hit::Shot(0));
        assert_eq!(
            keys_in(&seq, &none, view, (0.0, rows_top), (800.0, 900.0), 0.0),
            [key]
        );
        // An object's row finds its tracks' keys.
        assert_eq!(
            hit(&seq, &none, view, x, rows_top + 5.0, 0.0),
            Hit::Keys(vec![key])
        );
        // In a curve lane each channel is its own point.
        let curves = Rows {
            curves: HashSet::from([track]),
            ..Rows::default()
        };
        let range = value_range(&seq, track).unwrap();
        let y = rows_top + ROW_HEIGHT + value_y(5.0, range, CURVE_HEIGHT);
        assert_eq!(hit(&seq, &curves, view, x, y, 0.0), Hit::Key(key, Some(1)));
    }
}
