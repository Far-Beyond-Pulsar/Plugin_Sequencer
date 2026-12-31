//! Sequencer (`pulsar.sequencer`): the plugin's root crate, the one place it
//! registers what it contributes.
//!
//! - `SequencePlayerComponent`, with the system that advances the session's
//!   director.
//! - The `sequence::*` script functions.
//! - With `editor`: the `.sequence` file type, its timeline editor and the
//!   hooks that undo previews before a save, an edit or Play.
//!
//! Design: `.agents/SEQUENCER_PLAN.md`.

use engine_backend::scene::level_streaming::{StreamingSource, StreamingSourceRegistration};
use engine_backend::scene::{ClassSpec, ComponentsBuilder};
use pulsar_world_registry::{systems::COMPONENTS, System};
use sequencer_runtime::state::SequenceStateComponent;
use sequencer_runtime::SequencePlayerComponent;

pulsar_plugins::installed!("pulsar-plugin.toml", build);

/// After the component ticks, so a sequence has the last word on what it
/// drives, and before physics reads the transforms.
const STEP: System = System::new("pulsar.sequencer.apply", sequencer_runtime::session::run)
    .after(&[COMPONENTS])
    .before(&["pulsar.physics.step"]);

// Script functions are link-time registrations, like every native.
inventory::submit! {
    pulsar_script_vm::NativeProvider { natives: sequencer_runtime::script::natives }
}

/// Everything the plugin registers.
pub fn build(p: &mut pulsar_plugins::PluginBuilder) {
    p.components().class::<SequencePlayerComponent>(ClassSpec {
        systems: &[STEP],
        ..ClassSpec::default()
    });
    // Copied with the objects of its roles, it plays with the copies.
    p.add(pulsar_world_registry::ObjectReferenceRegistration {
        origin: p.origin(),
        class_name: "SequencePlayerComponent",
        visit: |value, visit| {
            if let Some(it) = value.downcast_mut::<SequencePlayerComponent>() {
                for role in &mut it.roles {
                    visit(&mut role.object);
                }
            }
        },
    });
    p.add(engine_backend::scene::game_hooks::LevelEndRegistration {
        origin: p.origin(),
        name: "sequencer.level",
        level_ended: |world, _| sequencer_runtime::session::level_ended(world),
    });

    // Players play what the server plays; who joins late is told.
    p.add(pulsar_class::replication::ReplicatedStateRegistration {
        origin: p.origin(),
        name: sequencer_runtime::net::STATE,
        news: sequencer_runtime::net::news,
        hear: sequencer_runtime::net::hear,
    });

    // What `--render-movie` plays for a job that names a sequence.
    p.add(pulsar_movie::MovieDriverRegistration {
        origin: p.origin(),
        id: sequencer_runtime::movie::DRIVER_ID,
        label: "Sequence",
        create: sequencer_runtime::movie::SequenceDriver::create,
    });

    // A level's sequences ship with it, and what they play with them.
    p.add(pulsar_content::PathFileReader {
        origin: p.origin(),
        extension: sequencer_format::EXTENSION,
        needs: sequencer_format::Sequence::files_in,
    });

    // Saved in the middle of a cutscene, a game resumes it.
    p.components()
        .class::<SequenceStateComponent>(ClassSpec::default());
    p.add(engine_backend::scene::game_hooks::BeforeSaveRegistration {
        origin: p.origin(),
        name: "sequencer.playing",
        before_save: |world, _| sequencer_runtime::state::keep(world),
    });
    // What the cuts to come look at is loaded before they do.
    p.add(StreamingSourceRegistration {
        origin: p.origin(),
        name: "sequencer.shots",
        sources: |world, sources| {
            let places = sequencer_runtime::read_ahead::camera_positions(world);
            sources.extend(places.into_iter().map(StreamingSource::at));
        },
    });

    #[cfg(feature = "editor")]
    {
        p.add(plugin_manager::PluginEditorProvider {
            origin: p.origin(),
            id: sequencer_editor::PROVIDER_ID,
            create: || {
                std::sync::Arc::new(sequencer_editor::SequencerProvider {
                    origin: pulsar_plugins::origin!(),
                })
            },
        });
        for tool in sequencer_editor::mcp_tools(p.origin()) {
            p.add(tool);
        }
        p.add(ui_level_editor::extend::SaveHook {
            origin: p.origin(),
            id: "sequencer.previews",
            before_save: |scene, _| sequencer_editor::level::restore_previews(scene),
        });
        p.add(ui_level_editor::extend::EditHook {
            origin: p.origin(),
            id: "sequencer.previews",
            before_edit: sequencer_editor::level::restore_edited,
        });
        // Auto-key and recording keep the edits they are armed for.
        p.add(ui_level_editor::extend::EditRecorder {
            origin: p.origin(),
            id: "sequencer.record",
            begin: sequencer_editor::level::record::begin,
            take: sequencer_editor::level::record::take,
        });
        p.add(ui_level_editor::extend::PlayHook {
            origin: p.origin(),
            id: "sequencer.previews",
            before_play: sequencer_editor::level::restore_previews,
        });
    }
}

pub use sequencer_format;
pub use sequencer_runtime;

#[cfg(feature = "dll")]
plugin_editor_api::export_library_plugin!();
