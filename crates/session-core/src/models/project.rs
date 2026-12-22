use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectEntry {
    /// "claude" or "codex"
    pub source: String,
    /// Claude: encoded_name, Codex: cwd
    pub id: String,
    /// Full display path
    pub display_path: String,
    /// Last path segment
    pub short_name: String,
    /// Number of session files
    pub session_count: usize,
    /// Last modified time (ISO 8601)
    pub last_modified: Option<String>,
    /// Codex: model provider (e.g. "openai")
    pub model_provider: Option<String>,
    /// Custom alias for the project
    pub alias: Option<String>,
    /// Whether the decoded display_path exists on the filesystem
    pub path_exists: bool,
    /// Codex only: synthesized "unrooted" project for sessions with no cwd,
    /// bucketed by the rollout file's date. Real cwd projects keep this false.
    #[serde(default)]
    pub is_virtual: bool,
    /// Path of the repository this project is a linked Git worktree of.
    /// Filled in by `sources` for display; providers leave it empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_of: Option<String>,
    /// Name of that worktree; set together with `worktree_of`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_name: Option<String>,
}
