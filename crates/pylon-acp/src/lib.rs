//! ACP Client — spawn the agent as a child process and speak JSON-RPC over
//! stdin/stdout through the official `agent-client-protocol` SDK (the only
//! backend since A1c; the legacy hand-rolled transport was removed).
//!
//! Architecture: the SDK engine's untyped dispatch classifies inbound frames
//! once and feeds a reliable inbound relay (bounded updates/control inboxes +
//! bounded spill, issue #99). stderr is drained in a background task to
//! prevent pipe buffer deadlock.

/// Maximum unanswered permission requests per connection, including SDK responders awaiting UI delivery.
pub const MAX_PENDING_PERMISSIONS: usize = 8;

pub mod adapter;
mod capabilities;
mod client;
mod engine;
mod error;
pub mod file_system_runtime;
pub mod fs_policy;
pub mod host_tools;
mod launch_plan;
pub use launch_plan::plan_for_agent;
pub mod cause;
pub mod initialize_plan;
pub mod interaction_queue;
pub mod negotiated;
pub mod runtime_sink;
#[allow(unused_imports)] // CapabilityFact 供测试/诊断按路径引用，主链路暂未直用
pub use negotiated::{CapabilityConsumer, CapabilityFact, NegotiatedCapabilitySnapshot};
pub mod plan_policy;
pub mod question_policy;
pub mod terminal_policy;
pub mod terminal_runtime;
pub use capabilities::CapabilityRegistry;
pub use client::*;
pub use error::*;

// #245：原 crate 根的两个 ACP 相关测试模块就近归入（模块 basename 保持不变，
// `cargo test --lib p1_wire` / `real_acp` 等既有 filter 命令继续有效）。

mod process;
pub use process::ManagedChild;
mod prediction;
mod protocol;
pub use prediction::PredictionLane;
mod replay;
mod windows_launch;
pub use engine::{RequestId, ResponderHandle};
pub mod stderr;
mod stderr_tail;
pub use stderr_tail::StderrTail;
mod state;
pub use state::{AcpSessionState, AcpStateDelta};
pub mod turn_ledger;
pub use turn_ledger::{
    empty_turn_cause, terminal_cause_from_prompt_result, ActivityFlags, BeginOutcome,
    SettleOutcome, TurnKey, TurnLedger, TurnTerminalCause,
};
pub mod wire_trace;
pub use engine::{
    wait_prompt_with_recovery, CancelSettleResolution, PreparedRpc, PromptTimeoutKind,
    PromptWaitOutcome,
};
pub use engine::{CrashReason, BROADCAST_CAP, DEFAULT_WRITE_TIMEOUT_SECS, NOTIFICATION_CHAN_CAP};
pub use protocol::{
    classify_session_update, load_params, prompt_blocks, prompt_stop_outcome,
    resume_capability_advertised, resume_params, session_id_from, session_prompt_params,
    validate_protocol_version, PromptStopOutcome,
};
pub use protocol::{
    session_close_params, session_delete_params, session_new_params,
    session_set_config_option_params, session_set_mode_params, session_set_model_params,
    SessionUpdateVariant,
};
pub use replay::{load_session_with_replay, ReplayMetadata};
pub use stderr::spawn_stderr_reader;
pub use wire_trace::AcpWireHub;
#[cfg_attr(not(test), allow(unused_imports))] // Wire* 类型仅测试消费（obs03/p1_wire 回归测试）
pub use wire_trace::{AcpWireCapture, CanonicalCorrelation, WireDirection, WireIdKind, WireRecord};
