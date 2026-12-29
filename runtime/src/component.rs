//! Placing a sequence in a level. Not needed to play one: it is how a level
//! plays a sequence when it starts.

use engine_class_derive::{engine_class, world_component};

pulsar_world_registry::asset_path_type! {
    /// A sequence file, project-relative.
    pub SequenceAssetPath, empty = "No sequence", extensions = ["sequence"]
}

#[engine_class(category = "Cinematics", clone, debug, serialize, deserialize)]
#[category("Sequence", category_color = "#C86BD9")]
#[serde(default)]
pub struct SequencePlayerComponent {
    #[property(category = "Sequence")]
    pub sequence: SequenceAssetPath,
    /// Play when the level starts.
    #[property(category = "Sequence")]
    pub play_on_start: bool,
    /// Set once `play_on_start` has played, so a loaded game, or a level
    /// returned to, does not play it again. Not a property: saved games carry
    /// it, level files and the inspector do not show it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub started: bool,
}

impl Default for SequencePlayerComponent {
    fn default() -> Self {
        Self {
            sequence: SequenceAssetPath::default(),
            play_on_start: true,
            started: false,
        }
    }
}

#[world_component]
impl SequencePlayerComponent {}
