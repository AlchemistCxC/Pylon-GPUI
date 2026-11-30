//! A single bounded, text-only prediction on a remote fork. The child never
//! enters the local session table, so a prediction cannot create a chat row.

use super::{close_session_rpc, forked_session_id_from, METHOD_SESSION_FORK};
use crate::{acp, error::PylonError, runtime::AgentRuntime, AppState};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

#[tauri::command(rename_all = "camelCase")]
pub(crate) async fn predict_input_on_fork(
    state: tauri::State<'_, AppState>,
    agent_id: String,
    source: String,
    request_id: String,
    instruction: String,
    timeout_ms: u64,
) -> Result<Option<String>, PylonError> {
    let runtime = state.resolve_agent_runtime(&agent_id)?;
    predict(
        &state,
        &runtime,
        &source,
        &request_id,
        &instruction,
        Duration::from_millis(timeout_ms.clamp(1000, 60_000)),
    )
    .await
}

#[tauri::command(rename_all = "camelCase")]
pub(crate) fn cancel_input_prediction(
    state: tauri::State<'_, AppState>,
    agent_id: String,
    request_id: String,
) {
    if let Ok(runtime) = state.resolve_agent_runtime(&agent_id) {
        runtime
            .snapshot_acp()
            .backend
            .prediction
            .cancel(&request_id);
    }
}

pub(super) async fn predict(
    state: &AppState,
    runtime: &Arc<AgentRuntime>,
    source: &str,
    request: &str,
    instruction: &str,
    timeout: Duration,
) -> Result<Option<String>, PylonError> {
    if request.is_empty()
        || request.len() > 128
        || instruction.trim().is_empty()
        || instruction.len() > 16384
    {
        return Err(PylonError::Protocol(
            "Invalid input prediction request".into(),
        ));
    }
    let deadline = tokio::time::Instant::now() + timeout;
    let client = runtime.snapshot_acp();
    let generation = client.client_generation();
    let Some(mut guard) = client.backend.prediction.start(request) else {
        return Ok(None);
    };
    let capabilities =
        acp::negotiated_snapshot_from_client(&client, generation, &state.capability_consumers);
    if state.current_generation(runtime) != generation || !capabilities.fork_usable() {
        return Ok(None);
    }
    let parent = state.get_peri_id(runtime, source)?;
    if !state.session_matches(runtime, source, &parent, generation)? || *guard.cancelled.borrow() {
        return Ok(None);
    }
    // Wait for the bounded fork RPC even after UI cancellation so that an
    // already-created remote child can still be identified and closed.
    let response = client
        .prepare_rpc(METHOD_SESSION_FORK, json!({"sessionId": parent}))?
        .complete()
        .await?;
    let child = forked_session_id_from(&response).map_err(PylonError::Protocol)?;
    if child == parent
        || runtime
            .sessions
            .lock()
            .unwrap()
            .values()
            .any(|s| s.peri_id == child)
    {
        return Err(PylonError::Protocol(
            "Fork returned an existing session".into(),
        ));
    }
    guard.bind_child(&child);
    let prompt_result: Result<Option<String>, PylonError> = async {
        if *guard.cancelled.borrow()
            || tokio::time::Instant::now() >= deadline
            || state.current_generation(runtime) != generation
            || !state.session_matches(runtime, source, &parent, generation)?
        {
            return Ok(None);
        }
        let prompt =
            client.prepare_prompt(&child, vec![json!({"type":"text", "text":instruction})])?;
        tokio::select! {
            biased;
            _ = guard.cancelled.changed() => Ok(None),
            _ = tokio::time::sleep_until(deadline) => Ok(None),
            response = prompt.complete() => {
                let response = response?;
                if response["stopReason"] == "end_turn" { Ok(guard.take_text()) } else { Ok(None) }
            }
        }
    }
    .await;
    if !matches!(prompt_result, Ok(Some(_))) {
        let _ = client.cancel_session(&child).await;
    }
    close_session_rpc(state, runtime, &child, generation, false).await?;
    if capabilities.usable("delete") {
        // This ID was returned for our own transient fork on this connection.
        let params = acp::session_delete_params(&child).map_err(PylonError::Protocol)?;
        if let Err(err) = state
            .acp_rpc_generation_checked(runtime, acp::METHOD_SESSION_DELETE, params, generation)
            .await
        {
            tracing::debug!("prediction child cleanup failed: {err}");
        }
    }
    if *guard.cancelled.borrow()
        || state.current_generation(runtime) != generation
        || !state.session_matches(runtime, source, &parent, generation)?
    {
        return Ok(None);
    }
    prompt_result
}
