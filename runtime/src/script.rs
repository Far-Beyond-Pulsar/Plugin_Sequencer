//! What scripts call. The plugin's root submits [`natives`] to the script VM.

use pulsar_script_vm::{Host, NativeFn, ScriptError};

use crate::director::{PlayId, PlayOptions};
use crate::session::with_playback;

fn play(host: &mut Host<'_>, path: &str, mut options: PlayOptions) -> Result<i64, ScriptError> {
    options.owner = Some(host.entity.bits());
    let caller = format!("a script on {:?}", host.entity);
    let world = host.world_mut()?;
    with_playback(world, |p| p.play(path, options, &caller))
        .map(|id| id as i64)
        .map_err(ScriptError::native)
}

fn on<R>(
    host: &mut Host<'_>,
    f: impl FnOnce(&mut crate::director::Director) -> R,
) -> Result<R, ScriptError> {
    Ok(with_playback(host.world_mut()?, |p| f(&mut p.director)))
}

/// The `sequence::*` script functions.
pub fn natives() -> Vec<NativeFn> {
    vec![
        NativeFn::builder("sequence::play")
            .doc("Play a sequence asset. An exclusive one replaces the one playing.")
            .params(["path"])
            .build(|host: &mut Host<'_>, path: String| play(host, &path, PlayOptions::default())),
        NativeFn::builder("sequence::play_bound")
            .doc("Play a sequence with one of its bindings pointed at another object.")
            .params(["path", "binding", "object"])
            .build(
                |host: &mut Host<'_>, path: String, binding: String, object: String| {
                    let mut options = PlayOptions::default();
                    options.bindings.insert(binding, object);
                    play(host, &path, options)
                },
            ),
        NativeFn::builder("sequence::preload")
            .doc("Read a sequence ahead, so that playing it starts at once.")
            .params(["path"])
            .build(|host: &mut Host<'_>, path: String| {
                with_playback(host.world_mut()?, |p| p.preload(&path));
                Ok::<(), ScriptError>(())
            }),
        NativeFn::builder("sequence::stop")
            .doc("Stop where it is.")
            .params(["id"])
            .build(|host: &mut Host<'_>, id: i64| on(host, |d| d.stop(id as PlayId))),
        NativeFn::builder("sequence::skip")
            .doc("Jump to the end, firing the required events.")
            .params(["id"])
            .build(|host: &mut Host<'_>, id: i64| on(host, |d| d.skip(id as PlayId))),
        NativeFn::builder("sequence::skip_current")
            .doc("Skip every playing sequence that may be skipped: what a skip action does.")
            .build(|host: &mut Host<'_>| on(host, |d| d.skip_all())),
        NativeFn::builder("sequence::set_paused")
            .params(["id", "paused"])
            .build(|host: &mut Host<'_>, id: i64, paused: bool| {
                on(host, |d| d.set_paused(id as PlayId, paused))
            }),
        NativeFn::builder("sequence::seek")
            .params(["id", "seconds"])
            .build(|host: &mut Host<'_>, id: i64, seconds: f64| {
                on(host, |d| d.seek(id as PlayId, seconds))
            }),
        NativeFn::builder("sequence::outcome")
            .doc("How an ended sequence ended: Finished, Skipped, Interrupted or Stopped; empty while it plays.")
            .params(["id"])
            .build(|host: &mut Host<'_>, id: i64| {
                on(host, |d| {
                    d.outcome(id as PlayId)
                        .map(|o| format!("{o:?}"))
                        .unwrap_or_default()
                })
            }),
        NativeFn::builder("sequence::goto")
            .doc("Jump a playing sequence to a marker; false when there is none of that name.")
            .params(["id", "marker"])
            .build(|host: &mut Host<'_>, id: i64, marker: String| {
                on(host, |d| d.goto(id as PlayId, &marker))
            }),
        NativeFn::builder("sequence::choose")
            .doc("Pick an option of the choice a sequence holds at (SequenceChoice); false when it holds at none with that option.")
            .params(["id", "option"])
            .build(|host: &mut Host<'_>, id: i64, option: String| {
                on(host, |d| d.choose(id as PlayId, &option))
            }),
        NativeFn::builder("sequence::choices")
            .doc("The options of the choice a sequence holds at, one a line; empty while it holds at none.")
            .params(["id"])
            .build(|host: &mut Host<'_>, id: i64| {
                on(host, |d| d.choices(id as PlayId).join("\n"))
            }),
        NativeFn::builder("sequence::release")
            .doc("Let the marker loop a sequence is in end.")
            .params(["id"])
            .build(|host: &mut Host<'_>, id: i64| on(host, |d| d.release_loop(id as PlayId))),
        NativeFn::builder("sequence::is_playing")
            .params(["id"])
            .build(|host: &mut Host<'_>, id: i64| on(host, |d| d.is_playing(id as PlayId))),
    ]
}
