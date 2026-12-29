//! The `.sequence` file type and the editor that opens it.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, AppContext as _, Window};
use plugin_editor_api::*;
use plugin_manager::{BuiltinEditorProvider, EditorContext};
use ui::dock::PanelView;

use crate::panel::SequencerEditor;

pub const PROVIDER_ID: &str = "com.pulsar.sequencer-editor";
const EDITOR_ID: &str = "sequencer-editor";

/// Opens the plugin's files. The root crate registers it.
pub struct SequencerProvider {
    /// The package that registers it: it owns the monitors' renderers.
    pub origin: &'static str,
}

impl BuiltinEditorProvider for SequencerProvider {
    fn provider_id(&self) -> &str {
        PROVIDER_ID
    }

    fn file_types(&self) -> Vec<FileTypeDefinition> {
        vec![FileTypeDefinition {
            id: FileTypeId::new(sequencer_format::EXTENSION),
            extension: sequencer_format::EXTENSION.to_owned(),
            display_name: "Sequence".to_owned(),
            icon: ui::IconName::Play,
            color: gpui::rgb(0xC86BD9).into(),
            structure: FileStructure::Standalone,
            // Read as a new sequence (an empty string would hide the type
            // from the Create menu).
            default_content: serde_json::json!({}),
            creation_directory: None,
            cook: plugin_editor_api::file_types::copy_file_for_cook,
            categories: vec!["Animation".to_owned()],
        }]
    }

    fn editors(&self) -> Vec<EditorMetadata> {
        vec![EditorMetadata {
            id: EditorId::new(EDITOR_ID),
            display_name: "Sequencer".into(),
            supported_file_types: vec![FileTypeId::new(sequencer_format::EXTENSION)],
        }]
    }

    fn can_handle(&self, editor_id: &EditorId) -> bool {
        editor_id.as_str() == EDITOR_ID
    }

    fn create_editor(
        &self,
        file_path: PathBuf,
        _editor_context: &EditorContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Arc<dyn PanelView>, PluginError> {
        let origin = self.origin;
        let panel = cx.new(|cx| SequencerEditor::new(file_path, origin, cx));
        crate::panel::mcp::opened(&panel, window.window_handle(), cx);
        Ok(Arc::new(panel))
    }
}
