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

use engine_backend::scene::{ClassSpec, ComponentsBuilder};
use pulsar_world_registry::{systems::COMPONENTS, System};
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
    p.add(engine_backend::scene::game_hooks::LevelEndRegistration {
        origin: p.origin(),
        name: "sequencer.level",
        level_ended: |world, _| sequencer_runtime::session::level_ended(world),
    });

    #[cfg(feature = "editor")]
    {
        p.add(plugin_manager::PluginEditorProvider {
            origin: p.origin(),
            id: sequencer_editor::PROVIDER_ID,
            create: sequencer_editor::SequencerProvider::create,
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
