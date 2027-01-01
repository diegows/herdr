//! Tabs put aside by the user: no processes, just what it takes to reopen them.

use serde::{Deserialize, Serialize};

use super::WorkspaceSnapshot;

#[derive(Clone, Serialize, Deserialize)]
pub struct SuspendedTab {
    /// Public tab id, kept while suspended so focusing it can bring it back.
    pub tab_id: String,
    pub label: String,
    pub workspace_label: String,
    #[serde(default)]
    pub agent: Option<String>,
    /// Unix epoch milliseconds.
    #[serde(default)]
    pub suspended_at_ms: u64,
    /// The workspace holding only this tab, so the tab survives its workspace.
    pub workspace: WorkspaceSnapshot,
}

impl SuspendedTab {
    pub(crate) fn workspace_id(&self) -> &str {
        self.workspace.id.as_deref().unwrap_or_default()
    }
}
