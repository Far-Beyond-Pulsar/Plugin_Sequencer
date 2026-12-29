//! Placing a sequence in a level. Not needed to play one: it is how a level
//! plays a sequence when it starts.

use engine_class_derive::{engine_class, world_component};
use pulsar_reflection::{pulsar_type, ReflectError, ReflectResult};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

pulsar_world_registry::asset_path_type! {
    /// A sequence file, project-relative.
    pub SequenceAssetPath, empty = "No sequence", extensions = ["sequence"]
}

/// The object one of the sequence's roles takes when this player plays it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RoleBinding {
    /// The binding's name in the sequence.
    pub role: String,
    /// An object's id or name.
    pub object: String,
}

fn write_role(role: &RoleBinding) -> ReflectResult<Json> {
    serde_json::to_value(role).map_err(|error| ReflectError::SerializationFailed(error.to_string()))
}

fn read_role(json: Json) -> ReflectResult<RoleBinding> {
    serde_json::from_value(json)
        .map_err(|error| ReflectError::DeserializationFailed(error.to_string()))
}

#[pulsar_type(serialize_json_with = write_role, deserialize_json_with = read_role)]
pub type RegisteredRoleBinding = RoleBinding;

#[engine_class(category = "Cinematics", clone, debug, serialize, deserialize)]
#[category("Sequence", category_color = "#C86BD9")]
#[serde(default)]
pub struct SequencePlayerComponent {
    #[property(category = "Sequence")]
    pub sequence: SequenceAssetPath,
    /// Play when the level starts.
    #[property(category = "Sequence")]
    pub play_on_start: bool,
    /// Objects for the sequence's roles, over the sequence's own.
    #[property(category = "Sequence")]
    pub roles: Vec<RoleBinding>,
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
            roles: Vec::new(),
            started: false,
        }
    }
}

#[world_component]
impl SequencePlayerComponent {}
