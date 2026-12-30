//! Types shared by every module. This file is the contract: do not change it from a worker copy.
use serde::{Deserialize, Serialize};

pub const SLOTS: usize = 12;
/// Hotkey of each slot, in slot order.
pub const SLOT_KEYS: [char; SLOTS] = ['1', '2', '3', '4', '5', '6', '7', '8', '9', '0', 'a', 'b'];

/// Environment variables clgrid sets on each session it launches; the hook reads them.
pub const ENV_LAUNCH_ID: &str = "CLGRID_LAUNCH_ID";
pub const ENV_STATE_DIR: &str = "CLGRID_STATE_DIR";

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Starting,
    Busy,
    Waiting,
    Idle,
    Error,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WaitKind {
    Permission,
    Question,
    Skill,
    Elicitation,
    Input,
}

/// One thing the session is waiting on. Several can be open at once (parallel tools, subagents).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    /// Matches the event that resolves it: agent, tool name and a hash of the tool input.
    pub key: String,
    #[serde(default)]
    pub agent_id: Option<String>,
    pub kind: WaitKind,
    pub summary: String,
    pub since_ms: u64,
}

/// Contents of `<state dir>/<launch_id>.json`, written only by `clgrid hook`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[serde(default)]
pub struct SessionState {
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub status: Status,
    /// When `status` last changed.
    pub since_ms: u64,
    /// When this file was last written.
    pub updated_ms: u64,
    /// Last action or message, one line, no control characters.
    pub snippet: String,
    pub pending: Vec<Pending>,
    /// SessionEnd arrived (and it was not /clear or /resume).
    pub ended: bool,
}

/// What the grid draws for one slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileView {
    pub slot: usize,
    /// For example `claude-work`.
    pub profile: String,
    /// Last component of the session folder.
    pub folder: String,
    pub status: Status,
    pub wait: Option<WaitKind>,
    pub snippet: String,
    pub since_ms: u64,
    pub ram_mb: Option<u64>,
    pub ram_warn: bool,
    pub reload: bool,
    /// The user typed into this session after the wait began, so it may already be answered.
    pub maybe_answered: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Modal {
    Confirm { title: String, body: String },
    Spawn { profiles: Vec<String>, selected: usize, folder: String, editing_folder: bool, error: Option<String> },
    Help,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GridView {
    pub tiles: [Option<TileView>; SLOTS],
    pub selected: usize,
    pub total_ram_mb: Option<u64>,
    pub now_ms: u64,
    pub message: Option<String>,
    pub modal: Option<Modal>,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}
