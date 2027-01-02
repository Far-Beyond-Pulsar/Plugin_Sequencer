//! The sequencer as MCP tools, `sequencer_*`: what a person does in the
//! panel, done by an assistant.
//!
//! A tool acts on an open [`SequencerEditor`] through the methods and format
//! operations its buttons, keys and drags use, so what it changes is one step
//! of the same undo history and is shown as it happens. No tool edits a file
//! behind an open editor's back.
//!
//! A feature of the panel gets its tool here: a handler
//! (`fn(&mut SequencerEditor, &Call, &mut Context<_>)`) or an action of an
//! existing one, and an entry in [`tools`].

use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{AnyWindowHandle, App, Context, Entity, Global, WeakEntity};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use sequencer_format::{
    seconds_to_ticks, ticks_to_seconds, Id, Sequence, Target, Tick, TrackData, Value,
};
use serde_json::{json, Map, Value as Json};

use self::part::{selection_json, Part};
use super::subsequences::NewTake;
use super::SequencerEditor;
use crate::level::{self, Addable};
use crate::monitor::Still;
use crate::selection::Selection;

/// How long a call waits for the UI thread.
const UI_WAIT: Duration = Duration::from_secs(30);

// ── Open editors ────────────────────────────────────────────────────────

/// The sequence editors opened so far, newest last.
#[derive(Default)]
struct Opened(Vec<(WeakEntity<SequencerEditor>, AnyWindowHandle)>);

impl Global for Opened {}

pub(crate) fn opened(editor: &Entity<SequencerEditor>, window: AnyWindowHandle, cx: &mut App) {
    cx.default_global::<Opened>()
        .0
        .push((editor.downgrade(), window));
}

fn editors(cx: &mut App) -> Vec<(Entity<SequencerEditor>, AnyWindowHandle)> {
    let opened = cx.default_global::<Opened>();
    opened.0.retain(|(editor, _)| editor.upgrade().is_some());
    opened
        .0
        .iter()
        .filter_map(|(editor, window)| Some((editor.upgrade()?, *window)))
        .collect()
}

fn slashed(path: &str) -> String {
    path.replace('\\', "/").to_lowercase()
}

/// The open editor `sequence` names, or the only one open.
fn pick(args: &Json, cx: &mut App) -> Result<(Entity<SequencerEditor>, AnyWindowHandle), String> {
    let mut open = editors(cx);
    if let Some(wanted) = text(args, "sequence") {
        let wanted = slashed(wanted);
        open.retain(|(editor, _)| {
            let path = slashed(&editor.read(cx).model.path.to_string_lossy());
            path == wanted || path.ends_with(&format!("/{wanted}"))
        });
    }
    // The same file in two windows is one thing to a caller.
    let paths: BTreeSet<PathBuf> = open
        .iter()
        .map(|(editor, _)| editor.read(cx).model.path.clone())
        .collect();
    match (paths.len(), open.pop()) {
        (1, Some(found)) => Ok(found),
        (0, _) => Err("no such sequence is open; open its file with editor_open_file".into()),
        _ => Err(format!(
            "several sequences are open, pass `sequence`: {}",
            paths
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

// ── Calls ───────────────────────────────────────────────────────────────

pub(crate) struct Call<'a> {
    args: &'a Json,
    /// The editor's window, for what needs one.
    window: Option<AnyWindowHandle>,
    /// Set by a handler whose undo step comes after it returns.
    landing: Cell<Option<Landing>>,
}

/// What hears of a step that comes later: a new take's path.
type Landing = Receiver<Result<String, String>>;

type Handler =
    fn(&mut SequencerEditor, &Call<'_>, &mut Context<SequencerEditor>) -> Result<Json, String>;

/// Run `handler` on `editor` as a shortcut would: any drag ends first, and
/// the panel, the level preview and the program monitor follow.
fn apply(
    editor: &mut SequencerEditor,
    handler: Handler,
    call: &Call<'_>,
    cx: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    if editor.model.loading {
        return Err("the sequence is still opening; try again".into());
    }
    editor.end_drag();
    editor.model.status.clear();
    let before = editor.model.version().0;
    let mut answer = handler(editor, call, cx)?;
    editor.model.pose();
    editor.aim_program();
    cx.notify();
    if let Json::Object(answer) = &mut answer {
        answer.insert("changed".into(), json!(editor.model.version().0 != before));
        if !editor.model.status.is_empty() {
            answer.insert("status".into(), json!(editor.model.status));
        }
    }
    Ok(answer)
}

fn parse(arguments: &str) -> Json {
    serde_json::from_str(arguments).unwrap_or_else(|_| json!({}))
}

fn answer(result: Result<Json, String>) -> ToolResult {
    match result {
        Ok(value) => ToolResult::json(&value),
        Err(message) => ToolResult::error(message),
    }
}

/// Run `handler` on the editor the arguments name, on the UI thread.
fn on_editor(arguments: &str, handler: Handler) -> ToolResult {
    let args = parse(arguments);
    let done = ui_common::ui_call::call(UI_WAIT, move |cx| {
        let (editor, window) = pick(&args, cx)?;
        let call = Call {
            args: &args,
            window: Some(window),
            landing: Cell::new(None),
        };
        let answer = editor.update(cx, |editor, cx| apply(editor, handler, &call, cx))?;
        Ok::<_, String>((answer, call.landing.take()))
    });
    answer(
        done.and_then(|inner| inner)
            .and_then(|(answer, landing)| match landing {
                Some(landing) => land(answer, &landing, UI_WAIT),
                None => Ok(answer),
            }),
    )
}

/// `answer` once the take is in the history, so that the next call's undo
/// takes back this one. Waits off the UI thread, which adds the take.
fn land(mut answer: Json, landing: &Landing, wait: Duration) -> Result<Json, String> {
    match landing.recv_timeout(wait) {
        Ok(Ok(path)) => {
            answer["changed"] = json!(true);
            answer["take"] = json!(path);
            Ok(answer)
        }
        Ok(Err(error)) => Err(format!("no new take, the sequence is unchanged: {error}")),
        Err(RecvTimeoutError::Timeout) => Err(format!(
            "the take was not added within {wait:?}. It is still being made and will be one \
             undo step when it is added; check sequencer_inspect before you undo"
        )),
        Err(RecvTimeoutError::Disconnected) => {
            Err("the take was not added: its task failed. The sequence is unchanged".into())
        }
    }
}

// ── Arguments ───────────────────────────────────────────────────────────

fn text<'a>(args: &'a Json, name: &str) -> Option<&'a str> {
    args.get(name)?.as_str().filter(|s| !s.is_empty())
}

fn need<'a>(args: &'a Json, name: &str) -> Result<&'a str, String> {
    text(args, name).ok_or_else(|| format!("`{name}` is required"))
}

fn flag(args: &Json, name: &str) -> Option<bool> {
    args.get(name)?.as_bool()
}

fn number(args: &Json, name: &str) -> Option<f64> {
    args.get(name)?.as_f64().filter(|n| n.is_finite())
}

fn id(args: &Json, name: &str) -> Result<Id, String> {
    args.get(name)
        .and_then(Json::as_u64)
        .and_then(|n| Id::try_from(n).ok())
        .ok_or_else(|| format!("`{name}` (an id from sequencer_inspect) is required"))
}

fn ids(args: &Json, name: &str) -> Option<BTreeSet<Id>> {
    Some(
        args.get(name)?
            .as_array()?
            .iter()
            .filter_map(|n| n.as_u64().and_then(|n| Id::try_from(n).ok()))
            .collect(),
    )
}

/// `time` in seconds as ticks, on a frame while the editor snaps.
fn time(editor: &SequencerEditor, args: &Json, name: &str) -> Option<Tick> {
    let t = seconds_to_ticks(number(args, name)?);
    Some(if editor.model.snap {
        editor.model.sequence.snap(t)
    } else {
        t
    })
}

/// `time`, or the playhead without one.
fn at(editor: &SequencerEditor, args: &Json) -> Tick {
    time(editor, args, "time")
        .unwrap_or(editor.model.time)
        .clamp(0, editor.model.sequence.duration)
}

fn unknown(action: &str) -> String {
    format!("unknown `action`: {action}")
}

/// The index of the cut `id`.
fn shot(editor: &SequencerEditor, args: &Json) -> Result<usize, String> {
    let id = id(args, "id")?;
    editor
        .model
        .sequence
        .shots
        .iter()
        .position(|s| s.id == id)
        .ok_or_else(|| format!("no cut {id}"))
}

fn binding(editor: &SequencerEditor, args: &Json, name: &str) -> Result<Id, String> {
    let id = id(args, name)?;
    match editor.model.sequence.binding(id) {
        Some(_) => Ok(id),
        None => Err(format!("no object or role {id}")),
    }
}

fn track(editor: &SequencerEditor, args: &Json, name: &str) -> Result<Id, String> {
    let id = id(args, name)?;
    match editor.model.sequence.track(id) {
        Some(_) => Ok(id),
        None => Err(format!("no track {id}")),
    }
}

/// What an edit left selected, which is what it made.
fn selected(editor: &SequencerEditor) -> Json {
    json!({ "selection": selection_json(&editor.model.selection) })
}

/// Everything `edits` changes is one undo step.
fn one_step<T>(editor: &mut SequencerEditor, edits: impl FnOnce(&mut SequencerEditor) -> T) -> T {
    editor.model.begin_group();
    let made = edits(editor);
    editor.model.end_group();
    made
}

/// Give the object just added, which is selected, the `name` asked for.
fn name_added(editor: &mut SequencerEditor, args: &Json) {
    if let (Some(name), Some(&id)) = (text(args, "name"), editor.model.selection.bindings.first()) {
        editor.rename_item(id, name);
    }
}

/// Select `made` alone, so the delete and clipboard commands act on it.
fn select_only(editor: &mut SequencerEditor, made: Selection) {
    editor.model.select(|s| *s = made);
}

// ── Inspect ─────────────────────────────────────────────────────────────

fn seconds(t: Tick) -> f64 {
    ticks_to_seconds(t)
}

fn describe_track(sequence: &Sequence, id: Id, keys: bool, part: &mut Part) -> Option<Json> {
    let track = sequence.track(id)?;
    let mut out = Map::new();
    out.insert("id".into(), json!(track.id));
    out.insert("muted".into(), json!(track.muted));
    out.insert("locked".into(), json!(track.locked));
    out.insert("folder".into(), json!(track.folder));
    match &track.data {
        TrackData::Property {
            component,
            property,
            keys: values,
        } => {
            out.insert("kind".into(), json!("property"));
            out.insert("component".into(), json!(component));
            out.insert("property".into(), json!(property));
            out.insert("key_count".into(), json!(values.len()));
            if keys {
                let values: Vec<Json> = values
                    .iter()
                    .filter(|k| part.key(k.t))
                    .map(|k| {
                        json!({
                            "id": k.id,
                            "time": seconds(k.t),
                            "value": k.value.to_json(),
                            "interp": format!("{:?}", k.interp),
                        })
                    })
                    .collect();
                out.insert("keys".into(), json!(values));
            }
        }
        TrackData::Events(events) => {
            out.insert("kind".into(), json!("events"));
            out.insert("key_count".into(), json!(events.len()));
            if keys {
                let events: Vec<Json> = events
                    .iter()
                    .filter(|e| part.key(e.t))
                    .map(|e| {
                        json!({
                            "id": e.id,
                            "time": seconds(e.t),
                            "component": e.component,
                            "method": e.method,
                            "required": e.required,
                        })
                    })
                    .collect();
                out.insert("keys".into(), json!(events));
            }
        }
        data @ (TrackData::Clips { .. } | TrackData::Subtitles(_)) => {
            clips::describe_track(data, &mut out, part);
        }
    }
    Some(Json::Object(out))
}

fn inspect(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    let keys = flag(args, "keys").unwrap_or(true);
    let model = &editor.model;
    let sequence = &model.sequence;
    let mut part = Part::of(args, sequence)?;
    let shown: Vec<_> = sequence
        .bindings
        .iter()
        .filter(|b| part.shows_binding(sequence, b.id))
        .collect();
    let bindings: Vec<Json> = shown
        .into_iter()
        .map(|b| {
            let target = match &b.target {
                Target::Object(object) => json!({ "object": object }),
                Target::Role { default } => json!({ "role": true, "default": default }),
                Target::Spawned(spawn) => {
                    json!({ "spawned": spawn.class, "position": spawn.position })
                }
            };
            let mut tracks = Vec::new();
            for t in sequence.tracks.iter().filter(|t| t.binding == b.id) {
                if part.shows(t) {
                    tracks.extend(describe_track(sequence, t.id, keys, &mut part));
                }
            }
            json!({
                "id": b.id,
                "name": b.name,
                "target": target,
                "folder": b.folder,
                "tracks": tracks,
            })
        })
        .collect();
    let cuts: Vec<Json> = sequence
        .shots
        .iter()
        .enumerate()
        .map(|(i, s)| {
            json!({
                "id": s.id,
                "start": seconds(s.start),
                "end": seconds(sequence.shot_end(i)),
                "camera": s.camera,
                "dissolve": seconds(sequence.dissolve_length(i)),
            })
        })
        .collect();
    let subsequences: Vec<Json> = sequence
        .subsequences
        .iter()
        .map(|sub| {
            let length = model
                .child_duration(&sub.path)
                .map(|d| seconds(sub.length(d)));
            json!({
                "id": sub.id,
                "path": sub.path,
                "start": seconds(sub.start),
                "length": length,
                "offset": seconds(sub.offset),
                "rate": sub.rate(),
                "takes": sub.take_list(),
            })
        })
        .collect();
    let settings = &sequence.settings;
    let mut out = json!({
        "path": model.path.display().to_string(),
        "name": sequence.name,
        "level": sequence.level,
        "fps": sequence.fps,
        "duration": seconds(sequence.duration),
        "unsaved": model.dirty,
        "settings": {
            "layered": settings.layered,
            "interruptible": settings.interruptible,
            "skippable": settings.skippable,
            "looping": settings.looping,
            "restore_at_end": settings.restore_at_end,
            "rate": settings.rate,
        },
        "transport": {
            "time": seconds(model.time),
            "playing": model.playing,
            "preview": model.previewing,
            "look_through_camera": model.looking,
            "snap": model.snap,
            "loop": model.looping,
            "speed": model.speed,
        },
        "folders": sequence.folders.iter().map(|f| json!({
            "id": f.id,
            "name": f.name,
            "color": format!("#{:06x}", f.color),
            "parent": f.parent,
            "object": f.binding,
            "collapsed": editor.rows.collapsed.contains(&f.id),
        })).collect::<Vec<_>>(),
        "bindings": bindings,
        "cuts": cuts,
        "markers": clips::describe_markers(sequence),
        "subsequences": subsequences,
        "selection": selection_json(&model.selection),
        "solo": model.solo,
        "can_undo": model.can_undo(),
        "can_redo": model.can_redo(),
    });
    look::describe(editor, &mut out, keys, &mut part);
    if flag(args, "level_objects") == Some(true) {
        let scene = model
            .scene()
            .ok_or("the sequence's level is not open for editing")?;
        let scene = scene.read();
        let objects = level::objects(&scene.world)
            .into_iter()
            .map(|(object, camera)| {
                json!({ "id": object.id, "name": object.name, "camera": camera })
            })
            .collect();
        part.objects(objects, &mut out);
    }
    if args.get("addable_to").is_some() {
        let binding = binding(editor, args, "addable_to")?;
        out["addable"] = addable(editor, binding)?
            .iter()
            .map(|a| match a {
                Addable::Property {
                    component,
                    property,
                } => json!({ "component": component, "property": property }),
                Addable::Event { component, method } => {
                    json!({ "component": component, "method": method })
                }
            })
            .collect();
    }
    part.finish(&mut out);
    Ok(out)
}

/// What the "+" of `binding`'s row offers.
fn addable(editor: &SequencerEditor, binding: Id) -> Result<Vec<Addable>, String> {
    let object = editor
        .model
        .object_of(binding)
        .ok_or("the role has no default object")?
        .to_owned();
    let scene = editor
        .model
        .scene()
        .ok_or("the sequence's level is not open for editing")?;
    let found = level::addable(&mut scene.write().world, &object);
    Ok(found)
}

// ── Objects and tracks ──────────────────────────────────────────────────

/// The object of the open level `wanted` names, by id or name.
fn level_object(editor: &SequencerEditor, wanted: &str) -> Result<level::LevelObject, String> {
    let scene = editor
        .model
        .scene()
        .ok_or("the sequence's level is not open for editing")?;
    let scene = scene.read();
    let objects = level::objects(&scene.world);
    objects
        .iter()
        .find(|(o, _)| o.id == wanted)
        .or_else(|| objects.iter().find(|(o, _)| o.name == wanted))
        .map(|(o, _)| o.clone())
        .ok_or_else(|| format!("no object `{wanted}` in the open level"))
}

fn object(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    match need(args, "action")? {
        "add" => {
            let object = level_object(editor, need(args, "object")?)?;
            editor.add_object(object);
        }
        "add_role" => one_step(editor, |editor| {
            editor.new_role();
            name_added(editor, args);
        }),
        "add_spawned" => {
            let class = need(args, "class")?;
            let known = super::objects::class_names();
            if !known.iter().any(|name| name == class) {
                return Err(format!("no class `{class}`; the classes are {known:?}"));
            }
            one_step(editor, |editor| {
                editor.add_spawned(class);
                name_added(editor, args);
            });
        }
        "rename" => {
            let id = binding(editor, args, "id")?;
            editor.rename_item(id, need(args, "name")?);
        }
        "set_object" => {
            let id = binding(editor, args, "id")?;
            let object = level_object(editor, need(args, "object")?)?;
            editor.set_object(id, object.id);
        }
        "clear_default" => {
            let id = binding(editor, args, "id")?;
            let role = editor
                .model
                .sequence
                .binding(id)
                .is_some_and(|b| matches!(b.target, Target::Role { .. }));
            if role {
                editor
                    .model
                    .edit(|s| s.set_target(id, Target::Role { default: None }));
            }
        }
        action @ ("make_role" | "fix_to_object") => {
            let id = binding(editor, args, "id")?;
            editor.set_role(id, action == "make_role");
        }
        "remove" => {
            let id = binding(editor, args, "id")?;
            select_only(
                editor,
                Selection {
                    bindings: [id].into(),
                    ..Selection::default()
                },
            );
            editor.delete_selection();
        }
        action => return Err(unknown(action)),
    }
    Ok(selected(editor))
}

fn tracks(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    match need(args, "action")? {
        "add" => {
            let binding = binding(editor, args, "binding")?;
            let component = need(args, "component")?;
            let wanted = addable(editor, binding)?
                .into_iter()
                .find(|a| match a {
                    Addable::Property {
                        component: c,
                        property,
                    } => c == component && text(args, "property") == Some(property),
                    Addable::Event {
                        component: c,
                        method,
                    } => c == component && text(args, "method") == Some(method),
                })
                .ok_or(
                    "the object has no such property or method; \
                     see sequencer_inspect with addable_to",
                )?;
            let before: BTreeSet<Id> = editor.model.sequence.tracks.iter().map(|t| t.id).collect();
            editor.add_track(binding, wanted);
            let made: Vec<Id> = editor
                .model
                .sequence
                .tracks
                .iter()
                .map(|t| t.id)
                .filter(|id| !before.contains(id))
                .collect();
            return Ok(json!({ "tracks": made }));
        }
        action @ ("mute" | "unmute" | "lock" | "unlock") => {
            let id = track(editor, args, "id")?;
            let found = editor.model.sequence.track(id).ok_or("no track")?;
            let (muted, locked) = (found.muted, found.locked);
            match action {
                "mute" if !muted => editor.toggle_mute(id),
                "unmute" if muted => editor.toggle_mute(id),
                "lock" if !locked => editor.toggle_lock(id),
                "unlock" if locked => editor.toggle_lock(id),
                _ => {}
            }
        }
        "remove" => {
            let id = track(editor, args, "id")?;
            select_only(
                editor,
                Selection {
                    tracks: [id].into(),
                    ..Selection::default()
                },
            );
            editor.delete_selection();
        }
        action => return Err(unknown(action)),
    }
    Ok(json!({}))
}

// ── Keys ────────────────────────────────────────────────────────────────

/// `ids`, or the selected keys.
fn keys_of(editor: &SequencerEditor, args: &Json) -> Result<BTreeSet<Id>, String> {
    let keys = ids(args, "ids").unwrap_or_else(|| editor.model.selection.keys.clone());
    if keys.is_empty() {
        return Err("pass `ids`, or select keys first".into());
    }
    Ok(keys)
}

fn keys(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    let action = need(args, "action")?;
    match action {
        "set" => {
            let track = track(editor, args, "track")?;
            let value = args
                .get("value")
                .and_then(Value::from_json)
                .ok_or("`value` is a number, boolean, text or 2 to 4 numbers")?;
            let t = at(editor, args);
            let mut made = None;
            editor.model.edit(|s| made = s.set_key(track, t, value));
            let made = made.ok_or("that track takes no keys, or is locked")?;
            return Ok(json!({ "key": made }));
        }
        "from_level" => {
            let track = track(editor, args, "track")?;
            if let Some(t) = time(editor, args, "time") {
                editor.model.seek(t);
            }
            editor.key_from_level(track);
        }
        "move" => {
            let keys = keys_of(editor, args)?;
            let delta = number(args, "delta").ok_or("`delta` (seconds) is required")?;
            let delta = seconds_to_ticks(delta);
            editor.model.edit(|s| s.move_keys(&keys, delta));
        }
        "offset" => {
            let keys = keys_of(editor, args)?;
            let channel = args.get("channel").and_then(Json::as_u64).unwrap_or(0) as usize;
            let delta = number(args, "delta").ok_or("`delta` is required")?;
            editor.model.edit(|s| s.offset_keys(&keys, channel, delta));
        }
        "interp" | "toggle_required" | "delete" => {
            let keys = keys_of(editor, args)?;
            // Refused before the selection changes.
            let interp = match action {
                "interp" => Some(look::interp(need(args, "interp")?)?),
                _ => None,
            };
            select_only(
                editor,
                Selection {
                    keys,
                    ..Selection::default()
                },
            );
            match interp {
                Some(interp) => editor.set_interp(interp),
                None if action == "toggle_required" => editor.toggle_required(),
                None => editor.delete_selection(),
            }
        }
        action => return Err(unknown(action)),
    }
    Ok(json!({}))
}

// ── Cuts and markers ────────────────────────────────────────────────────

fn cuts(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    match need(args, "action")? {
        "cut" => {
            let camera = binding(editor, args, "camera")?;
            let t = at(editor, args);
            editor.model.edit(|s| s.punch_camera(t, camera));
        }
        "split" => {
            if let Some(t) = time(editor, args, "time") {
                editor.model.seek(t);
            }
            editor.split_shot();
        }
        "move" => {
            let index = shot(editor, args)?;
            let t = time(editor, args, "time").ok_or("`time` is required")?;
            editor.model.edit(|s| s.roll_cut(index, t));
        }
        "set_camera" => {
            let index = shot(editor, args)?;
            let camera = binding(editor, args, "camera")?;
            editor.set_shot_camera(index, camera);
        }
        "dissolve" => {
            let id = editor.model.sequence.shots[shot(editor, args)?].id;
            let length = time(editor, args, "length").ok_or("`length` is required")?;
            editor.model.edit(|s| {
                s.set_dissolve(id, length);
            });
        }
        "remove" => {
            let id = editor.model.sequence.shots[shot(editor, args)?].id;
            select_only(
                editor,
                Selection {
                    sections: [id].into(),
                    ..Selection::default()
                },
            );
            editor.delete_selection();
        }
        action => return Err(unknown(action)),
    }
    Ok(json!({}))
}

// ── Folders ─────────────────────────────────────────────────────────────

fn folders(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    let folder = |editor: &SequencerEditor, name: &str| -> Result<Id, String> {
        let id = id(args, name)?;
        match editor.model.sequence.folder(id) {
            Some(_) => Ok(id),
            None => Err(format!("no folder {id}")),
        }
    };
    match need(args, "action")? {
        "new" => one_step(editor, |editor| {
            editor.new_folder();
            if let (Some(name), Some(&id)) =
                (text(args, "name"), editor.model.selection.folders.first())
            {
                editor.rename_item(id, name);
            }
        }),
        "rename" => {
            let id = folder(editor, "id")?;
            editor.rename_item(id, need(args, "name")?);
        }
        "color" => {
            let id = folder(editor, "id")?;
            let color = need(args, "color")?;
            let color = u32::from_str_radix(color.trim_start_matches('#'), 16)
                .map_err(|_| "`color` is #rrggbb")?;
            editor.model.edit(|s| s.set_folder_color(id, color));
        }
        "move_selection" => {
            let into = match args.get("id") {
                Some(id) if !id.is_null() => Some(folder(editor, "id")?),
                _ => None,
            };
            editor.move_selection_to(into);
        }
        action @ ("collapse" | "expand") => {
            let id = id(args, "id")?;
            if action == "collapse" {
                editor.rows.collapsed.insert(id);
            } else {
                editor.rows.collapsed.remove(&id);
            }
        }
        "remove" => {
            let id = folder(editor, "id")?;
            select_only(
                editor,
                Selection {
                    folders: [id].into(),
                    ..Selection::default()
                },
            );
            editor.delete_selection();
        }
        action => return Err(unknown(action)),
    }
    Ok(selected(editor))
}

// ── Sub-sequences ───────────────────────────────────────────────────────

fn subsequences(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    cx: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    let action = need(args, "action")?;
    if action == "add" {
        let path = need(args, "path")?.replace('\\', "/");
        let file = super::subsequences::on_disk(&path)?;
        if !engine_fs::virtual_fs::exists(&file).unwrap_or(false) {
            return Err(format!("{path} does not exist; sequencer_new makes one"));
        }
        if let Some(t) = time(editor, args, "time") {
            editor.model.seek(t);
        }
        editor.add_sub(path);
        return Ok(selected(editor));
    }
    let id = id(args, "id")?;
    let sub = editor
        .model
        .sequence
        .subsequence(id)
        .ok_or_else(|| format!("no sub-sequence {id}"))?;
    let (path, takes) = (sub.path.clone(), sub.take_list().join(", "));
    let duration = editor.model.child_duration(&path);
    let to = time(editor, args, "time");
    let need_time = || to.ok_or_else(|| "`time` is required".to_owned());
    match action {
        "move" => {
            let to = need_time()?;
            editor.model.edit(|s| s.move_subsequence(id, to));
        }
        "trim_start" | "trim_end" => {
            let to = need_time()?;
            let duration = duration.ok_or("its file has not been read; try again")?;
            editor.model.edit(|s| {
                if action == "trim_start" {
                    s.trim_subsequence_start(id, to, duration);
                } else {
                    s.trim_subsequence_end(id, to, duration);
                }
            });
        }
        "rate" => {
            let rate = number(args, "rate").ok_or("`rate` is required")?;
            editor.model.edit(|s| s.set_subsequence_rate(id, rate));
        }
        "switch_take" => {
            let take = need(args, "path")?.replace('\\', "/");
            if !editor
                .model
                .sequence
                .subsequence(id)
                .is_some_and(|sub| sub.take_list().contains(&take.as_str()))
            {
                return Err(format!("not a take of it; its takes: {takes}"));
            }
            editor.switch_take(id, &take);
        }
        "new_take" => call
            .landing
            .set(Some(editor.new_take(id, NewTake::Empty, cx))),
        "duplicate_take" => call
            .landing
            .set(Some(editor.new_take(id, NewTake::Duplicate, cx))),
        "remove" => {
            select_only(
                editor,
                Selection {
                    sections: [id].into(),
                    ..Selection::default()
                },
            );
            editor.delete_selection();
        }
        action => return Err(unknown(action)),
    }
    Ok(json!({ "file": path }))
}

// ── Selection, clipboard, history ───────────────────────────────────────

fn select(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    let mut wanted = if flag(args, "all_keys") == Some(true) {
        Selection::all_keys(&editor.model.sequence)
    } else {
        Selection::default()
    };
    for (name, set) in [
        ("keys", &mut wanted.keys),
        ("tracks", &mut wanted.tracks),
        ("bindings", &mut wanted.bindings),
        ("sections", &mut wanted.sections),
        ("folders", &mut wanted.folders),
    ] {
        set.extend(ids(args, name).unwrap_or_default());
    }
    wanted.retain_existing(&editor.model.sequence);
    select_only(editor, wanted);
    Ok(selected(editor))
}

fn clipboard(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    cx: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    match need(args, "action")? {
        "copy" => {
            if !editor.copy_selection(cx) {
                return Err("nothing to copy; select something first".into());
            }
        }
        "cut" => editor.cut_selection(cx),
        "paste" => {
            if let Some(t) = time(editor, args, "time") {
                editor.model.seek(t);
            }
            editor.paste(cx);
        }
        "duplicate" => editor.duplicate_selection(),
        "delete" => editor.delete_selection(),
        "retime" => {
            let keys = keys_of(editor, args)?;
            let times: Vec<Tick> = editor
                .model
                .sequence
                .tracks
                .iter()
                .flat_map(|t| match &t.data {
                    TrackData::Property { keys, .. } => {
                        keys.iter().map(|k| (k.id, k.t)).collect::<Vec<_>>()
                    }
                    TrackData::Events(events) => events.iter().map(|e| (e.id, e.t)).collect(),
                    TrackData::Clips { .. } | TrackData::Subtitles(_) => Vec::new(),
                })
                .filter(|(id, _)| keys.contains(id))
                .map(|(_, t)| t)
                .collect();
            let (Some(&first), Some(&last)) = (times.iter().min(), times.iter().max()) else {
                return Err("no such keys".into());
            };
            // As the two handles: one end is dragged, the other stays.
            let (anchor, edge) = match text(args, "handle").unwrap_or("end") {
                "end" => (first, last),
                "start" => (last, first),
                other => return Err(format!("unknown `handle`: {other}")),
            };
            let to = time(editor, args, "time").ok_or("`time` is required")?;
            let snap = editor.model.snap;
            let mut reached = edge;
            editor
                .model
                .edit(|s| reached = s.retime_keys(&keys, anchor, edge, to, snap));
            return Ok(json!({ "handle_at": seconds(reached) }));
        }
        action => return Err(unknown(action)),
    }
    Ok(selected(editor))
}

fn history(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    match need(call.args, "action")? {
        "undo" if editor.model.can_undo() => editor.model.undo(),
        "redo" if editor.model.can_redo() => editor.model.redo(),
        "undo" | "redo" => return Err("nothing to undo or redo".into()),
        action => return Err(unknown(action)),
    }
    Ok(json!({
        "can_undo": editor.model.can_undo(),
        "can_redo": editor.model.can_redo(),
    }))
}

// ── Transport, view, settings, saving ───────────────────────────────────

fn transport(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    match need(args, "action")? {
        "play" if !editor.model.playing => editor.toggle_play(),
        "pause" if editor.model.playing => editor.toggle_play(),
        "play" | "pause" => {}
        "seek" => {
            let t = time(editor, args, "time").ok_or("`time` is required")?;
            editor.model.seek(t);
        }
        "step" => {
            let frames = args.get("frames").and_then(Json::as_i64).unwrap_or(1);
            editor.model.step(frames);
        }
        "next_cut" => editor.jump_cut(true),
        "previous_cut" => editor.jump_cut(false),
        action => return Err(unknown(action)),
    }
    Ok(json!({
        "time": seconds(editor.model.time),
        "playing": editor.model.playing,
    }))
}

fn view(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    _: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    if let Some(on) = flag(args, "preview") {
        editor.model.set_previewing(on);
    }
    if let Some(on) = flag(args, "look_through_camera") {
        editor.model.set_looking(on);
    }
    if let Some(on) = flag(args, "snap") {
        editor.model.snap = on;
    }
    if let Some(on) = flag(args, "loop") {
        editor.model.looping = on;
    }
    if let Some(speed) = number(args, "speed") {
        editor.model.speed = speed.clamp(0.1, 4.0);
    }
    if flag(args, "clear_solo") == Some(true) {
        editor.model.clear_solo();
    }
    for id in ids(args, "toggle_solo").unwrap_or_default() {
        editor.model.toggle_solo(id);
    }
    for id in ids(args, "toggle_curves").unwrap_or_default() {
        editor.toggle_curve(id);
    }
    Ok(json!({ "solo": editor.model.solo, "curves": editor.rows.curves }))
}

fn settings(
    editor: &mut SequencerEditor,
    call: &Call<'_>,
    cx: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    let args = call.args;
    let staging = look::settings_change(args)?;
    let level = text(args, "level");
    if level.is_some() && editor.model.sequence.level_locked() {
        return Err("the level is fixed once the sequence has content".into());
    }
    let duration = number(args, "duration");
    let frame = editor.model.sequence.ticks_per_frame();
    if duration.is_some_and(|d| seconds_to_ticks(d) < frame) {
        return Err(format!(
            "`duration` is in seconds and at least one frame ({}). Nothing was changed.",
            seconds(frame)
        ));
    }
    editor.model.begin_group();
    if let Some(level) = level {
        let level = level.replace('\\', "/");
        editor.model.edit(|s| {
            s.set_level(level);
        });
        if let Some(window) = call.window {
            // Once this call has let go of the editor.
            let this = cx.entity();
            cx.defer(move |cx| {
                let opened = window.update(cx, |_, window, cx| {
                    this.update(cx, |editor, cx| editor.open_level(window, cx));
                });
                if let Err(error) = opened {
                    tracing::warn!("sequencer: the level was not opened: {error:#}");
                }
            });
        }
    }
    if let Some(duration) = duration {
        let by = seconds_to_ticks(duration) - editor.model.sequence.duration;
        editor.resize(by);
    }
    editor.model.edit(|s| {
        let settings = &mut s.settings;
        for (name, value) in [
            ("layered", &mut settings.layered),
            ("interruptible", &mut settings.interruptible),
            ("skippable", &mut settings.skippable),
            ("looping", &mut settings.looping),
            ("restore_at_end", &mut settings.restore_at_end),
        ] {
            if let Some(on) = flag(args, name) {
                *value = on;
            }
        }
        staging(settings);
    });
    editor.model.end_group();
    Ok(json!({}))
}

fn save(
    editor: &mut SequencerEditor,
    _: &Call<'_>,
    cx: &mut Context<SequencerEditor>,
) -> Result<Json, String> {
    editor.save(cx);
    Ok(json!({}))
}

// ── Tools that are not one call on one editor ───────────────────────────

fn list(_: &str) -> ToolResult {
    let done = ui_common::ui_call::call(UI_WAIT, |cx| {
        let open: Vec<Json> = editors(cx)
            .into_iter()
            .map(|(editor, _)| {
                let model = &editor.read(cx).model;
                json!({
                    "sequence": model.path.display().to_string(),
                    "level": model.sequence.level,
                    "unsaved": model.dirty,
                })
            })
            .collect();
        json!({ "open": open })
    });
    answer(done)
}

/// Write an empty sequence at `path`, relative to the project.
fn create(args: &Json) -> Result<Json, String> {
    let path = need(args, "path")?.replace('\\', "/");
    if !path.ends_with(&format!(".{}", sequencer_format::EXTENSION)) {
        return Err("`path` ends in .sequence".into());
    }
    let file = super::subsequences::on_disk(&path)?;
    if engine_fs::virtual_fs::exists(&file).unwrap_or(false) {
        return Err(format!("{path} already exists"));
    }
    let name = file
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("Sequence");
    let json = Sequence::new(name).to_json()?;
    engine_fs::virtual_fs::save_file(&file, json.as_bytes()).map_err(|e| format!("{e:#}"))?;
    Ok(json!({ "created": path, "next": "editor_open_file" }))
}

fn new_sequence(arguments: &str) -> ToolResult {
    answer(create(&parse(arguments)))
}

/// A picture being drawn, and what the editor showed before it was asked for.
struct Shooting {
    editor: Entity<SequencerEditor>,
    still: Arc<Mutex<Still>>,
    time: Tick,
    previewing: bool,
}

/// Pose the level at `time` and start drawing what `camera` sees.
fn aim(args: &Json, size: (u32, u32), cx: &mut App) -> Result<Shooting, String> {
    let (editor, _) = pick(args, cx)?;
    editor
        .update(cx, |editor, cx| {
            if editor.model.loading {
                return Err("the sequence is still opening; try again".to_owned());
            }
            editor.end_drag();
            let t = at(editor, args);
            let camera = match args.get("camera") {
                Some(c) if !c.is_null() => binding(editor, args, "camera")?,
                _ => editor
                    .model
                    .shown()
                    .shot_at(t)
                    .map(|s| s.camera)
                    .ok_or("the sequence has no cut; pass `camera`")?,
            };
            let (time, previewing) = (editor.model.time, editor.model.previewing);
            let object = editor
                .model
                .object_of(camera)
                .ok_or("the camera has no object")?
                .to_owned();
            let scene = editor
                .model
                .scene()
                .ok_or("the sequence's level is not open for editing")?;
            let pipeline = level::pipeline(editor.model.sequence.level.as_deref())
                .ok_or("the level has no render pipeline")?;
            editor.model.set_previewing(true);
            editor.model.time = t;
            editor.model.pose();
            let pose = level::camera_pose(&scene.read().world, &object);
            let still = pose.and_then(|pose| {
                Still::new(editor.monitors.origin(), &scene, Some(pipeline), pose, size)
            });
            cx.notify();
            let Some(still) = still else {
                restore(editor, time, previewing);
                return Err("the camera could not be drawn".into());
            };
            Ok((still, time, previewing))
        })
        .map(|(still, time, previewing)| Shooting {
            editor: editor.clone(),
            still: Arc::new(Mutex::new(still)),
            time,
            previewing,
        })
}

fn restore(editor: &mut SequencerEditor, time: Tick, previewing: bool) {
    editor.model.time = time;
    if !previewing {
        editor.model.set_previewing(false);
    }
    editor.model.pose();
    editor.aim_program();
}

fn png(rgba: Vec<u8>, width: u32, height: u32) -> Result<Vec<u8>, String> {
    let mut image = image::RgbaImage::from_raw(width, height, rgba).ok_or("a short picture")?;
    for pixel in image.pixels_mut() {
        pixel.0[3] = 255;
    }
    let mut out = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

fn screenshot(arguments: &str) -> ToolResult {
    let args = parse(arguments);
    let side = |name: &str, or: u32| {
        args.get(name)
            .and_then(Json::as_u64)
            .map_or(or, |n| n.clamp(64, 3840) as u32)
    };
    let (width, height) = (side("width", 1280), side("height", 720));
    let shooting = {
        let args = args.clone();
        ui_common::ui_call::call(UI_WAIT, move |cx| aim(&args, (width, height), cx))
    };
    let shooting = match shooting.and_then(|inner| inner) {
        Ok(shooting) => shooting,
        Err(message) => return ToolResult::error(message),
    };
    let started = std::time::Instant::now();
    let pixels = loop {
        std::thread::sleep(Duration::from_millis(30));
        let still = shooting.still.clone();
        let polled = ui_common::ui_call::call(UI_WAIT, move |_| {
            still.lock().ok().and_then(|mut still| still.poll())
        });
        match polled {
            Ok(Some(done)) => break done.ok_or_else(|| "the frame was never drawn".to_owned()),
            Ok(None) if started.elapsed() < UI_WAIT => {}
            Ok(None) => break Err("the frame took too long".into()),
            Err(message) => break Err(message),
        }
    };
    let Shooting {
        editor,
        still,
        time,
        previewing,
    } = shooting;
    let restored = ui_common::ui_call::call(UI_WAIT, move |cx| {
        drop(still);
        editor.update(cx, |editor, cx| {
            restore(editor, time, previewing);
            cx.notify();
        });
    });
    if let Err(message) = restored {
        tracing::warn!("sequencer_screenshot: the playhead was not put back: {message}");
    }
    match pixels.and_then(|rgba| png(rgba, width, height)) {
        Ok(bytes) => ToolResult::json(&json!({ "width": width, "height": height }))
            .with_image("image/png", &bytes),
        Err(message) => ToolResult::error(message),
    }
}

// ── Registrations ───────────────────────────────────────────────────────

macro_rules! on_editor {
    ($handler:path) => {
        |arguments: &str| on_editor(arguments, $handler)
    };
}

/// The schema of a tool's arguments; every one takes `sequence`.
macro_rules! schema {
    ($required:literal, $properties:literal) => {
        concat!(
            r#"{"type":"object","properties":{"sequence":{"type":"string","description":"Which open sequence: its file path or name. Optional when one is open."},"#,
            $properties,
            r#"},"required":["#,
            $required,
            "]}"
        )
    };
}

mod clips;
mod look;
mod part;
mod record;
mod render;

fn tool(
    origin: &'static str,
    name: &'static str,
    title: &'static str,
    description: &'static str,
    input_schema: &'static str,
    annotations: Annotations,
    call: fn(&str) -> ToolResult,
) -> McpToolRegistration {
    McpToolRegistration {
        origin,
        name,
        title,
        description,
        input_schema,
        annotations,
        call,
    }
}

/// Every tool, for the plugin to register as `origin`.
pub fn tools(origin: &'static str) -> Vec<McpToolRegistration> {
    let mut all = vec![
        tool(
            origin,
            "sequencer_list",
            "List open sequences",
            "List the sequences open in the editor. Open one with editor_open_file (a .sequence file); sequencer_new creates one.",
            r#"{"type":"object","properties":{}}"#,
            Annotations::READ_ONLY,
            list,
        ),
        tool(
            origin,
            "sequencer_new",
            "Create a sequence file",
            "Write a new empty .sequence file in the project. Then open it with editor_open_file. No undo.",
            r#"{"type":"object","properties":{"path":{"type":"string","description":"Project-relative path ending in .sequence."}},"required":["path"]}"#,
            Annotations::WRITES,
            new_sequence,
        ),
        tool(
            origin,
            "sequencer_inspect",
            "Read a sequence",
            "Everything of an open sequence: settings, level, transport, folders, objects and roles with their tracks and keys, camera cuts, markers, sub-sequences and takes, selection, solo. Times are seconds. Ids from here are what the other tools take. One answer lists at most 500 keys (clips and subtitle lines count as keys) and 500 level objects: `next_offset` is the `offset` of the rest. A selection of more than 500 ids is its `count` and the first 500.",
            schema!(
                "",
                r#""keys":{"type":"boolean","description":"Include the keys (default true)."},"tracks":{"type":"array","items":{"type":"integer"},"description":"Only these tracks, and the objects that hold them. Not with bindings."},"bindings":{"type":"array","items":{"type":"integer"},"description":"Only these objects and roles."},"from":{"type":"number","description":"Seconds: only keys, clips and lines from here on."},"to":{"type":"number","description":"Seconds: only keys, clips and lines up to here."},"offset":{"type":"integer","description":"next_offset of the answer before."},"level_objects":{"type":"boolean","description":"Also list the open level's objects."},"addable_to":{"type":"integer","description":"Binding id: also list the properties and methods a track can be added for."}"#
            ),
            Annotations::READ_ONLY,
            on_editor!(inspect),
        ),
        tool(
            origin,
            "sequencer_save",
            "Save the sequence",
            "Write the sequence to its file. The write is queued; sequencer_inspect's `unsaved` says whether edits are left. No undo.",
            schema!("", r#""_":{"type":"null","description":"No arguments."}"#),
            Annotations::DESTRUCTIVE,
            on_editor!(save),
        ),
        tool(
            origin,
            "sequencer_settings",
            "Set length, level and playback",
            "Set the sequence's duration in seconds, its level (only while it is empty; the level is opened) and how the game plays it. One undo step.",
            schema!(
                "",
                r#""duration":{"type":"number","description":"Seconds."},"level":{"type":"string","description":"Project-relative level path."},"layered":{"type":"boolean","description":"Plays beside others instead of replacing."},"interruptible":{"type":"boolean","description":"A later sequence may replace it."},"skippable":{"type":"boolean","description":"May be skipped."},"looping":{"type":"boolean","description":"Loops in game."},"restore_at_end":{"type":"boolean","description":"Put driven properties back when it ends."},"lock_input":{"type":"boolean","description":"No gameplay input while it plays, but for skip_action."},"hide_hud":{"type":"boolean","description":"Hide the HUD while it plays."},"skip_action":{"type":"string","description":"The input action let through while locked."},"blend_in":{"type":"number","description":"Seconds from gameplay's view to the first camera."},"blend_out":{"type":"number","description":"Seconds back to gameplay's view at the end."},"blend_curve":{"type":"string","enum":["linear","ease_in","ease_out","ease_in_out"],"description":"Shape of the blends."}"#
            ),
            Annotations::WRITES_IDEMPOTENT,
            on_editor!(settings),
        ),
        tool(
            origin,
            "sequencer_object",
            "Add and bind objects and roles",
            "add (a level object), add_role (a slot filled when played), add_spawned (an object of `class` made for the play and removed after it), rename, set_object (the object, or a role's default), clear_default, make_role, fix_to_object, remove (with its tracks and cuts).",
            schema!(
                r#""action""#,
                r#""action":{"type":"string","enum":["add","add_role","add_spawned","rename","set_object","clear_default","make_role","fix_to_object","remove"],"description":"What to do."},"id":{"type":"integer","description":"Binding id."},"object":{"type":"string","description":"Level object id or name."},"class":{"type":"string","description":"Class name, for add_spawned."},"name":{"type":"string","description":"New name."}"#
            ),
            Annotations::DESTRUCTIVE,
            on_editor!(object),
        ),
        tool(
            origin,
            "sequencer_track",
            "Add and change tracks",
            "add a property or event track to a binding (see sequencer_inspect addable_to; it is keyed or called at the playhead), mute, unmute, lock, unlock, remove.",
            schema!(
                r#""action""#,
                r#""action":{"type":"string","enum":["add","mute","unmute","lock","unlock","remove"],"description":"What to do."},"id":{"type":"integer","description":"Track id."},"binding":{"type":"integer","description":"Binding id, for add."},"component":{"type":"string","description":"Component class, or Transform."},"property":{"type":"string","description":"Property of the component."},"method":{"type":"string","description":"Method, for an event track."}"#
            ),
            Annotations::DESTRUCTIVE,
            on_editor!(tracks),
        ),
        tool(
            origin,
            "sequencer_key",
            "Set and edit keys",
            "set a key (`track`, `value`, `time`), from_level (key the value the level has now), move (by `delta` seconds), offset (add `delta` to a numeric `channel`), interp, toggle_required (events fired even when skipped), delete. Without `ids` the selected keys are used.",
            schema!(
                r#""action""#,
                r#""action":{"type":"string","enum":["set","from_level","move","offset","interp","toggle_required","delete"],"description":"What to do."},"track":{"type":"integer","description":"Track id, for set and from_level."},"ids":{"type":"array","items":{"type":"integer"},"description":"Key ids."},"time":{"type":"number","description":"Seconds; default the playhead."},"value":{"description":"Number, boolean, text or 2 to 4 numbers."},"delta":{"type":"number","description":"Seconds for move, value for offset."},"channel":{"type":"integer","description":"Which number of a vector, from 0."},"interp":{"type":"string","enum":["auto","user","break","ease","linear","step"],"description":"Shape after each key."}"#
            ),
            Annotations::DESTRUCTIVE,
            on_editor!(keys),
        ),
        tool(
            origin,
            "sequencer_cut",
            "Edit the camera cuts",
            "cut (to `camera` at `time`), split the cut at `time`, move a cut's start, set_camera of a cut, dissolve into a cut over `length` seconds (0: a plain cut; the outgoing picture is held still), remove a cut.",
            schema!(
                r#""action""#,
                r#""action":{"type":"string","enum":["cut","split","move","set_camera","dissolve","remove"],"description":"What to do."},"length":{"type":"number","description":"Seconds, for dissolve."},"id":{"type":"integer","description":"Cut id."},"camera":{"type":"integer","description":"Binding id of a camera object."},"time":{"type":"number","description":"Seconds; default the playhead."}"#
            ),
            Annotations::DESTRUCTIVE,
            on_editor!(cuts),
        ),
        tool(
            origin,
            "sequencer_marker",
            "Edit markers and branching",
            "Without `action`, add a named marker at `time`; playing past it raises SequenceMarker. set changes `id`: name, time, or what the playhead does there (kind jump or loop with `to`; choice with `options`, waiting for sequence::choose and taking `default` on a skip; none). remove deletes it.",
            schema!(
                "",
                r#""action":{"type":"string","enum":["add","set","remove"],"description":"Default add."},"id":{"type":"integer","description":"Marker id."},"time":{"type":"number","description":"Seconds; default the playhead."},"name":{"type":"string","description":"Marker name."},"kind":{"type":"string","enum":["none","jump","loop","choice"],"description":"What the playhead does at the marker."},"to":{"type":"string","description":"Marker name to jump or loop to."},"options":{"type":"array","description":"The choices of a choice marker, each with its label and the marker it jumps to.","items":{"type":"object","properties":{"label":{"type":"string"},"to":{"type":"string"}}}},"default":{"type":"integer","description":"Option a skip takes."}"#
            ),
            Annotations::WRITES,
            on_editor!(clips::marker),
        ),
        tool(
            origin,
            "sequencer_folder",
            "Organise tracks in folders",
            "new (around the selected objects or tracks, or inside the selected folder), rename, color, move_selection (into `id`, or out to the top without it), collapse, expand, remove (keeps what it holds). collapse and expand make no undo step.",
            schema!(
                r#""action""#,
                r##""action":{"type":"string","enum":["new","rename","color","move_selection","collapse","expand","remove"],"description":"What to do."},"id":{"type":"integer","description":"Folder id (collapse and expand also take a binding id)."},"name":{"type":"string","description":"Folder name."},"color":{"type":"string","description":"#rrggbb."}"##
            ),
            Annotations::WRITES,
            on_editor!(folders),
        ),
        tool(
            origin,
            "sequencer_subsequence",
            "Edit sub-sequences and takes",
            "add a .sequence file as a clip, move it, trim_start, trim_end, rate, switch_take, new_take, duplicate_take (the call waits, up to 30 seconds, until the take is added; undo takes it off the clip and the file stays), remove. To edit a sub-sequence's contents open its file with editor_open_file.",
            schema!(
                r#""action""#,
                r#""action":{"type":"string","enum":["add","move","trim_start","trim_end","rate","switch_take","new_take","duplicate_take","remove"],"description":"What to do."},"id":{"type":"integer","description":"Sub-sequence id."},"path":{"type":"string","description":"File to add, or take to switch to."},"time":{"type":"number","description":"Seconds: where to put or trim to."},"rate":{"type":"number","description":"Playback rate of the clip."}"#
            ),
            Annotations::WRITES,
            on_editor!(subsequences),
        ),
        tool(
            origin,
            "sequencer_select",
            "Select",
            "Replace the selection with the given ids (none clears it). Folder, clipboard and key actions act on it. No undo step.",
            schema!(
                "",
                r#""keys":{"type":"array","items":{"type":"integer"},"description":"Key ids."},"tracks":{"type":"array","items":{"type":"integer"},"description":"Track ids."},"bindings":{"type":"array","items":{"type":"integer"},"description":"Binding ids."},"sections":{"type":"array","items":{"type":"integer"},"description":"Cut and sub-sequence ids."},"folders":{"type":"array","items":{"type":"integer"},"description":"Folder ids."},"all_keys":{"type":"boolean","description":"Every key of the unlocked tracks."}"#
            ),
            Annotations::WRITES_IDEMPOTENT,
            on_editor!(select),
        ),
        tool(
            origin,
            "sequencer_clipboard",
            "Copy, paste, duplicate, retime",
            "copy, cut, paste (at `time`, default the playhead; uses the system clipboard), duplicate, delete the selection, or retime keys by dragging the `handle` at their start or end to `time`. copy makes no undo step.",
            schema!(
                r#""action""#,
                r#""action":{"type":"string","enum":["copy","cut","paste","duplicate","delete","retime"],"description":"What to do."},"time":{"type":"number","description":"Seconds."},"handle":{"type":"string","enum":["start","end"],"description":"Which end retime drags (default end)."},"ids":{"type":"array","items":{"type":"integer"},"description":"Keys to retime; default the selection."}"#
            ),
            Annotations::DESTRUCTIVE,
            on_editor!(clipboard),
        ),
        tool(
            origin,
            "sequencer_history",
            "Undo or redo",
            "Undo or redo one step of the sequence's history, edits made by hand included.",
            schema!(
                r#""action""#,
                r#""action":{"type":"string","enum":["undo","redo"],"description":"What to do."}"#
            ),
            Annotations::WRITES,
            on_editor!(history),
        ),
        tool(
            origin,
            "sequencer_transport",
            "Play, pause and seek",
            "Move the playhead or play the preview. Playback advances while the sequencer's tab is shown. No undo step.",
            schema!(
                r#""action""#,
                r#""action":{"type":"string","enum":["play","pause","seek","step","next_cut","previous_cut"],"description":"What to do."},"time":{"type":"number","description":"Seconds, for seek."},"frames":{"type":"integer","description":"Frames to step, negative to go back."}"#
            ),
            Annotations::WRITES,
            on_editor!(transport),
        ),
        tool(
            origin,
            "sequencer_view",
            "Preview, solo and view options",
            "Editor-only state, never saved: level preview, looking through the cut camera, snapping, preview loop and speed, solo, curve display. No undo step.",
            schema!(
                "",
                r#""preview":{"type":"boolean","description":"Pose the level at the playhead."},"look_through_camera":{"type":"boolean","description":"Show the cut camera in the viewport."},"snap":{"type":"boolean","description":"Snap times to frames."},"loop":{"type":"boolean","description":"Loop the preview."},"speed":{"type":"number","description":"Preview speed."},"toggle_solo":{"type":"array","items":{"type":"integer"},"description":"Binding, track or folder ids."},"clear_solo":{"type":"boolean","description":"Solo nothing."},"toggle_curves":{"type":"array","items":{"type":"integer"},"description":"Track ids to show as curves or back."}"#
            ),
            Annotations::WRITES,
            on_editor!(view),
        ),
        tool(
            origin,
            "sequencer_screenshot",
            "Picture of the camera output",
            "Render what the sequence's camera sees at `time` (PNG). The level is previewed at that time while it draws, then the playhead is put back. No undo step.",
            schema!(
                "",
                r#""time":{"type":"number","description":"Seconds; default the playhead."},"camera":{"type":"integer","description":"Binding id; default the camera on air."},"width":{"type":"integer","description":"64 to 3840, default 1280."},"height":{"type":"integer","description":"64 to 3840, default 720."}"#
            ),
            Annotations::WRITES_IDEMPOTENT,
            screenshot,
        ),
    ];
    all.extend(look::tools(origin));
    all.extend(clips::tools(origin));
    all.extend(render::tools(origin));
    all.extend(record::tools(origin));
    all
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, TestAppContext};

    use super::*;

    #[test]
    fn every_tool_is_named_once_and_its_schema_parses() {
        let all = tools("test");
        let names: BTreeSet<&str> = all.iter().map(|t| t.name).collect();
        assert_eq!(names.len(), all.len());
        for tool in &all {
            assert!(tool.name.starts_with("sequencer_"), "{}", tool.name);
            let schema: Json = serde_json::from_str(tool.input_schema)
                .unwrap_or_else(|e| panic!("{}: {e}", tool.name));
            assert_eq!(schema["type"], "object", "{}", tool.name);
        }
    }

    #[gpui::test]
    fn tools_edit_through_the_editor_and_its_history(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Intro.sequence");
        engine_fs::virtual_fs::write_file(&path, b"{}").unwrap();
        let editor =
            cx.update(|cx| cx.new(|cx| SequencerEditor::new(path.clone(), "sequencer_editor", cx)));
        // The file is read on an editor task.
        for _ in 0..200 {
            cx.run_until_parked();
            if !cx.read(|cx| editor.read(cx).model.loading) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut run = |handler: Handler, args: Json| {
            cx.update(|cx| {
                editor.update(cx, |editor, cx| {
                    let call = Call {
                        args: &args,
                        window: None,
                        landing: Cell::new(None),
                    };
                    apply(editor, handler, &call, cx)
                })
            })
        };
        let added = run(object, json!({ "action": "add_role", "name": "Hero" })).unwrap();
        let hero = added["selection"]["bindings"][0].as_u64().unwrap();
        assert_eq!(added["changed"], true);
        // Only a class of the project can be spawned.
        assert!(run(object, json!({ "action": "add_spawned", "class": "Nope" })).is_err());
        run(clips::marker, json!({ "time": 1.0, "name": "beat" })).unwrap();
        run(settings, json!({ "duration": 8.0, "looping": true })).unwrap();
        // Shorter than a frame is refused, and nothing else of the call is done.
        for duration in [-1.0, 0.0, 0.001] {
            let refused = run(settings, json!({ "duration": duration, "looping": false }));
            assert!(refused.unwrap_err().contains("one frame"), "{duration}");
        }
        run(folders, json!({ "action": "new", "name": "Cast" })).unwrap();
        run(
            cuts,
            json!({ "action": "cut", "camera": hero, "time": 0.0 }),
        )
        .unwrap();
        run(cuts, json!({ "action": "split", "time": 2.0 })).unwrap();
        let read = run(inspect, json!({})).unwrap();
        assert_eq!(read["bindings"][0]["name"], "Hero");
        assert_eq!(read["duration"], 8.0);
        assert_eq!(read["settings"]["looping"], true);
        assert_eq!(read["folders"][0]["name"], "Cast");
        assert_eq!(read["markers"][0]["name"], "beat");
        assert_eq!(read["cuts"].as_array().unwrap().len(), 2);
        let second = read["cuts"][1]["id"].clone();
        run(
            cuts,
            json!({ "action": "dissolve", "id": second, "length": 0.5 }),
        )
        .unwrap();
        let read = run(inspect, json!({})).unwrap();
        assert_eq!(read["cuts"][1]["dissolve"], 0.5);
        run(history, json!({ "action": "undo" })).unwrap();

        // One history: undo takes back the last edit.
        run(history, json!({ "action": "undo" })).unwrap();
        let read = run(inspect, json!({})).unwrap();
        assert_eq!(read["cuts"].as_array().unwrap().len(), 1);
        run(history, json!({ "action": "redo" })).unwrap();

        run(select, json!({ "bindings": [hero] })).unwrap();
        run(clipboard, json!({ "action": "copy" })).unwrap();
        run(object, json!({ "action": "remove", "id": hero })).unwrap();
        assert!(run(
            object,
            json!({ "action": "rename", "id": hero, "name": "x" })
        )
        .is_err());
        run(clipboard, json!({ "action": "paste" })).unwrap();
        let read = run(inspect, json!({})).unwrap();
        assert_eq!(read["bindings"][0]["name"], "Hero");

        // The look: world tracks, curves and staging settings.
        run(
            settings,
            json!({ "lock_input": true, "blend_in": 0.5, "blend_curve": "linear" }),
        )
        .unwrap();
        assert!(run(settings, json!({ "blend_out": -1.0 })).is_err());
        let fade = run(
            look::world,
            json!({ "action": "set", "kind": "fade", "time": 0.0, "weight": 1.0 }),
        )
        .unwrap();
        let (track, key) = (fade["track"].clone(), fade["key"].clone());
        run(
            look::curve,
            json!({ "action": "tangent", "id": key, "channel": 3, "side": "leave", "slope": -2.0 }),
        )
        .unwrap();
        let curve = run(look::curve, json!({ "action": "keys", "track": track })).unwrap();
        assert_eq!(curve["keys"][0]["interp"], "User");
        assert_eq!(curve["keys"][0]["leave"][3], -2.0);
        run(
            look::curve,
            json!({ "action": "mode", "ids": [key], "interp": "constant" }),
        )
        .unwrap();
        let read = run(inspect, json!({})).unwrap();
        assert_eq!(read["settings"]["lock_input"], true);
        assert_eq!(read["settings"]["blend_curve"], "linear");
        assert_eq!(read["world_tracks"][0]["property"], "fade");
        assert_eq!(read["world_tracks"][0]["keys"][0]["interp"], "Step");

        let sought = run(transport, json!({ "action": "seek", "time": 3.0 })).unwrap();
        assert_eq!(sought["time"], 3.0);
        assert!(run(subsequences, json!({ "action": "move", "id": 999 })).is_err());
        assert!(run(keys, json!({ "action": "delete" })).is_err());

        // Subtitles, clips' tracks and branching.
        let line = run(
            clips::subtitle,
            json!({ "action": "add", "text": "Hello", "speaker": "Ada", "time": 1.0 }),
        )
        .unwrap()["id"]
            .clone();
        run(
            clips::subtitle,
            json!({ "action": "set", "id": line, "text": "Hi", "length": 3.0 }),
        )
        .unwrap();
        let read = run(inspect, json!({})).unwrap();
        let marker = read["markers"][0]["id"].clone();
        run(
            clips::marker,
            json!({ "action": "set", "id": marker, "kind": "loop", "to": "beat" }),
        )
        .unwrap();
        let read = run(inspect, json!({})).unwrap();
        assert_eq!(read["markers"][0]["kind"], "loop");
        assert!(run(clips::clip, json!({ "action": "add", "path": "a.nothing" })).is_err());
        run(clips::subtitle, json!({ "action": "remove", "id": line })).unwrap();
        assert!(run(clips::subtitle, json!({ "action": "remove", "id": line })).is_err());
    }

    /// The editor of a new sequence file in `dir`, once the file is read.
    fn open(cx: &mut TestAppContext, dir: &std::path::Path) -> Entity<SequencerEditor> {
        cx.executor().allow_parking();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        let path = dir.join("Steps.sequence");
        engine_fs::virtual_fs::write_file(&path, b"{}").unwrap();
        let editor =
            cx.update(|cx| cx.new(|cx| SequencerEditor::new(path, "sequencer_editor", cx)));
        wait(cx, |cx| !cx.read(|cx| editor.read(cx).model.loading));
        editor
    }

    /// Run the editor's tasks until `done`.
    fn wait(cx: &mut TestAppContext, mut done: impl FnMut(&mut TestAppContext) -> bool) {
        for _ in 0..500 {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the editor's task did not finish");
    }

    fn run(
        cx: &mut TestAppContext,
        editor: &Entity<SequencerEditor>,
        handler: Handler,
        args: &Json,
    ) -> (Result<Json, String>, Option<Landing>) {
        cx.update(|cx| {
            editor.update(cx, |editor, cx| {
                let call = Call {
                    args,
                    window: None,
                    landing: Cell::new(None),
                };
                (apply(editor, handler, &call, cx), call.landing.take())
            })
        })
    }

    fn sequence(cx: &mut TestAppContext, editor: &Entity<SequencerEditor>) -> Arc<Sequence> {
        cx.read(|cx| editor.read(cx).model.sequence.clone())
    }

    /// One undo takes back all that was done since `before`; redo, so that the
    /// next call has it.
    fn one_undo(
        cx: &mut TestAppContext,
        editor: &Entity<SequencerEditor>,
        before: &Sequence,
        what: &Json,
    ) {
        let after = sequence(cx, editor);
        assert_ne!(*after, *before, "{what} changed nothing");
        run(cx, editor, history, &json!({ "action": "undo" }))
            .0
            .unwrap();
        assert_eq!(*sequence(cx, editor), *before, "one undo of {what}");
        run(cx, editor, history, &json!({ "action": "redo" }))
            .0
            .unwrap();
        assert_eq!(*sequence(cx, editor), *after, "redo of {what}");
    }

    /// Call `handler` and check that it made one step.
    fn step(
        cx: &mut TestAppContext,
        editor: &Entity<SequencerEditor>,
        handler: Handler,
        args: Json,
    ) -> Json {
        let before = sequence(cx, editor);
        let answer = run(cx, editor, handler, &args)
            .0
            .unwrap_or_else(|error| panic!("{args}: {error}"));
        one_undo(cx, editor, &before, &args);
        answer
    }

    #[gpui::test]
    fn a_long_sequence_is_read_in_parts(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Long.sequence");
        let mut sequence = Sequence::new("Long");
        let fade = sequence.add_world_track(sequencer_format::WorldTrack::Fade);
        for i in 0..600 {
            sequence.set_key(fade, i * 1000, Value::Vector(vec![0.0; 4]));
        }
        let lines = sequence.add_track(
            sequencer_format::WORLD_BINDING,
            TrackData::Subtitles(Vec::new()),
        );
        sequence.add_subtitle(lines, "Hello", 0, 1000);
        engine_fs::virtual_fs::write_file(&path, sequence.to_json().unwrap().as_bytes()).unwrap();
        let editor =
            cx.update(|cx| cx.new(|cx| SequencerEditor::new(path.clone(), "sequencer_editor", cx)));
        for _ in 0..200 {
            cx.run_until_parked();
            if !cx.read(|cx| editor.read(cx).model.loading) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut run = |handler: Handler, args: Json| {
            cx.update(|cx| {
                editor.update(cx, |editor, cx| {
                    let call = Call {
                        args: &args,
                        window: None,
                        landing: Cell::new(None),
                    };
                    apply(editor, handler, &call, cx)
                })
            })
        };
        let keys = |read: &Json| read["world_tracks"][0]["keys"].as_array().unwrap().len();

        let first = run(inspect, json!({})).unwrap();
        assert_eq!(first["world_tracks"][0]["key_count"], 600);
        assert_eq!(keys(&first), 500);
        assert_eq!(first["next_offset"], 500);
        let rest = run(inspect, json!({ "offset": 500 })).unwrap();
        assert_eq!(keys(&rest), 100);
        assert!(rest.get("next_offset").is_none());

        // A subtitle track of no object is read by its id.
        let read = run(inspect, json!({ "tracks": [lines] })).unwrap();
        assert_eq!(read["world_tracks"][0]["lines"][0]["text"], "Hello");
        assert!(read.get("next_offset").is_none());
        let later = run(inspect, json!({ "tracks": [lines], "from": 1.0 })).unwrap();
        assert_eq!(later["world_tracks"][0]["line_count"], 1);
        assert_eq!(later["world_tracks"][0]["lines"], json!([]));
        assert!(run(inspect, json!({ "tracks": [999] })).is_err());

        let first = run(look::curve, json!({ "action": "keys", "track": fade })).unwrap();
        assert_eq!(first["keys"].as_array().unwrap().len(), 500);
        assert_eq!(first["key_count"], 600);
        let rest = run(
            look::curve,
            json!({ "action": "keys", "track": fade, "offset": first["next_offset"] }),
        )
        .unwrap();
        assert_eq!(rest["keys"].as_array().unwrap().len(), 100);
        assert!(rest.get("next_offset").is_none());

        let all = run(select, json!({ "all_keys": true })).unwrap();
        assert_eq!(all["selection"]["count"], 600);
        assert_eq!(all["selection"]["keys"].as_array().unwrap().len(), 500);
    }

    #[gpui::test]
    fn each_call_is_one_undo_step(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        // Without a context the project's path is not kept.
        engine_state::EngineContext::new().set_global();
        engine_state::set_project_path(dir.path().to_string_lossy().into_owned());
        let child = Sequence::new("child").to_json().unwrap();
        engine_fs::virtual_fs::write_file(&dir.path().join("child.sequence"), child.as_bytes())
            .unwrap();
        let editor = open(cx, dir.path());
        let e = &editor;

        // Length, level and a setting: three edits.
        step(
            cx,
            e,
            settings,
            json!({ "duration": 12.0, "level": "a.level", "looping": true }),
        );

        // Added and named in one call.
        let made = step(
            cx,
            e,
            object,
            json!({ "action": "add_role", "name": "Hero" }),
        );
        let hero = made["selection"]["bindings"][0].clone();
        step(
            cx,
            e,
            object,
            json!({ "action": "rename", "id": hero, "name": "Lead" }),
        );
        let made = step(cx, e, object, json!({ "action": "add_role" }));
        let other = made["selection"]["bindings"][0].clone();

        run(cx, e, select, &json!({ "bindings": [hero] }))
            .0
            .unwrap();
        let made = step(cx, e, folders, json!({ "action": "new", "name": "Cast" }));
        let folder = made["selection"]["folders"][0].clone();
        step(
            cx,
            e,
            folders,
            json!({ "action": "rename", "id": folder, "name": "Crew" }),
        );
        step(
            cx,
            e,
            folders,
            json!({ "action": "color", "id": folder, "color": "#ff0000" }),
        );
        run(cx, e, select, &json!({ "bindings": [other] }))
            .0
            .unwrap();
        step(
            cx,
            e,
            folders,
            json!({ "action": "move_selection", "id": folder }),
        );
        step(cx, e, folders, json!({ "action": "remove", "id": folder }));

        step(
            cx,
            e,
            cuts,
            json!({ "action": "cut", "camera": hero, "time": 0.0 }),
        );
        step(cx, e, cuts, json!({ "action": "split", "time": 2.0 }));
        let read = run(cx, e, inspect, &json!({})).0.unwrap();
        let second = read["cuts"][1]["id"].clone();
        step(
            cx,
            e,
            cuts,
            json!({ "action": "move", "id": second, "time": 3.0 }),
        );
        step(
            cx,
            e,
            cuts,
            json!({ "action": "set_camera", "id": second, "camera": other }),
        );
        step(
            cx,
            e,
            cuts,
            json!({ "action": "dissolve", "id": second, "length": 0.5 }),
        );
        step(cx, e, cuts, json!({ "action": "remove", "id": second }));

        let marker =
            step(cx, e, clips::marker, json!({ "time": 1.0, "name": "beat" }))["id"].clone();
        step(cx, e, clips::marker, json!({ "time": 2.0 }));
        step(
            cx,
            e,
            clips::marker,
            json!({ "action": "set", "id": marker, "name": "drop" }),
        );
        step(
            cx,
            e,
            clips::marker,
            json!({ "action": "remove", "id": marker }),
        );

        let made = step(
            cx,
            e,
            look::world,
            json!({ "action": "add", "kind": "time_dilation" }),
        );
        let dilation = made["track"].clone();
        let made = step(
            cx,
            e,
            look::world,
            json!({ "action": "set", "kind": "fade", "time": 1.0, "weight": 1.0 }),
        );
        let (fade, key) = (made["track"].clone(), made["key"].clone());
        step(
            cx,
            e,
            look::curve,
            json!({ "action": "tangent", "id": key, "channel": 3, "side": "leave", "slope": 2.0 }),
        );
        step(
            cx,
            e,
            look::curve,
            json!({ "action": "mode", "ids": [key], "interp": "constant" }),
        );
        step(
            cx,
            e,
            look::world,
            json!({ "action": "remove", "kind": "time_dilation" }),
        );
        assert!(run(cx, e, inspect, &json!({})).0.unwrap()["world_tracks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["id"] != dilation));

        let made = step(
            cx,
            e,
            keys,
            json!({ "action": "set", "track": fade, "time": 2.0, "value": [0.0, 0.0, 0.0, 0.5] }),
        );
        let later = made["key"].clone();
        step(
            cx,
            e,
            keys,
            json!({ "action": "move", "ids": [later], "delta": 1.0 }),
        );
        step(
            cx,
            e,
            keys,
            json!({ "action": "offset", "ids": [later], "channel": 3, "delta": 0.25 }),
        );
        step(
            cx,
            e,
            keys,
            json!({ "action": "interp", "ids": [later], "interp": "linear" }),
        );
        let spare =
            json!({ "action": "set", "track": fade, "time": 8.0, "value": [0.0, 0.0, 0.0, 0.1] });
        let spare = step(cx, e, keys, spare)["key"].clone();
        step(cx, e, keys, json!({ "action": "delete", "ids": [spare] }));
        // A refused call leaves the selection too.
        let selected = cx.read(|cx| e.read(cx).model.selection.clone());
        let bad = json!({ "action": "interp", "ids": [key], "interp": "wavy" });
        assert!(run(cx, e, keys, &bad).0.is_err());
        assert_eq!(cx.read(|cx| e.read(cx).model.selection.clone()), selected);
        let retime = json!({ "action": "retime", "ids": [key, later], "time": 5.0 });
        step(cx, e, clipboard, retime);
        run(cx, e, select, &json!({ "keys": [later] })).0.unwrap();
        run(cx, e, clipboard, &json!({ "action": "copy" }))
            .0
            .unwrap();
        step(cx, e, clipboard, json!({ "action": "paste", "time": 6.0 }));
        // The copies start at the last of the two and reach past it.
        run(cx, e, select, &json!({ "keys": [key, later] }))
            .0
            .unwrap();
        step(cx, e, clipboard, json!({ "action": "duplicate" }));
        step(cx, e, clipboard, json!({ "action": "delete" }));
        run(cx, e, select, &json!({ "keys": [key] })).0.unwrap();
        step(cx, e, clipboard, json!({ "action": "cut" }));

        step(cx, e, tracks, json!({ "action": "mute", "id": fade }));
        step(cx, e, tracks, json!({ "action": "unmute", "id": fade }));
        step(cx, e, tracks, json!({ "action": "lock", "id": fade }));
        // A refused call leaves the sequence as it was.
        let before = sequence(cx, e);
        let refused = json!({ "action": "set", "track": fade, "time": 4.0, "value": 1.0 });
        assert!(run(cx, e, keys, &refused).0.is_err());
        assert!(Arc::ptr_eq(&before, &sequence(cx, e)));
        step(cx, e, tracks, json!({ "action": "unlock", "id": fade }));
        step(cx, e, tracks, json!({ "action": "remove", "id": fade }));

        let line = step(
            cx,
            e,
            clips::subtitle,
            json!({ "action": "add", "text": "Hello", "time": 1.0 }),
        )["id"]
            .clone();
        step(
            cx,
            e,
            clips::subtitle,
            json!({ "action": "set", "id": line, "text": "Hi" }),
        );
        step(
            cx,
            e,
            clips::subtitle,
            json!({ "action": "remove", "id": line }),
        );
        step(cx, e, clips::subtitle, json!({ "action": "add_track" }));

        step(cx, e, object, json!({ "action": "remove", "id": hero }));

        let made = step(
            cx,
            e,
            subsequences,
            json!({ "action": "add", "path": "child.sequence", "time": 0.0 }),
        );
        let sub = made["selection"]["sections"][0].clone();
        step(
            cx,
            e,
            subsequences,
            json!({ "action": "move", "id": sub, "time": 1.0 }),
        );
        step(
            cx,
            e,
            subsequences,
            json!({ "action": "rate", "id": sub, "rate": 2.0 }),
        );
        // A new take's step comes after the handler; the call waits for it.
        for action in ["new_take", "duplicate_take"] {
            let args = json!({ "action": action, "id": sub });
            let before = sequence(cx, e);
            let (answer, landing) = run(cx, e, subsequences, &args);
            let landing = landing.unwrap();
            wait(cx, |cx| sequence(cx, e) != before);
            let answer = land(answer.unwrap(), &landing, Duration::ZERO).unwrap();
            assert_eq!(answer["changed"], true);
            assert_eq!(
                answer["take"],
                sequence(cx, e).subsequences[0].path.as_str()
            );
            one_undo(cx, e, &before, &args);
        }
        step(
            cx,
            e,
            subsequences,
            json!({ "action": "switch_take", "id": sub, "path": "child.sequence" }),
        );
        step(
            cx,
            e,
            subsequences,
            json!({ "action": "remove", "id": sub }),
        );

        // A refused entry is not queued.
        wait(cx, |cx| {
            run(cx, e, render::render, &json!({ "action": "list" }))
                .0
                .is_ok()
        });
        let bad = json!({ "action": "add", "quality": "best" });
        assert!(run(cx, e, render::render, &bad).0.is_err());
        let listed = run(cx, e, render::render, &json!({ "action": "list" }))
            .0
            .unwrap();
        assert_eq!(listed["entries"], json!([]));
    }

    #[test]
    fn a_take_that_does_not_land_is_said() {
        let (done, landing) = std::sync::mpsc::channel();
        let late = land(json!({}), &landing, Duration::ZERO).unwrap_err();
        assert!(late.contains("not added within"), "{late}");
        done.send(Err("no file".into())).unwrap();
        let failed = land(json!({}), &landing, Duration::ZERO).unwrap_err();
        assert!(failed.contains("no file"), "{failed}");
        drop(done);
        assert!(land(json!({}), &landing, Duration::ZERO).is_err());
    }
}
