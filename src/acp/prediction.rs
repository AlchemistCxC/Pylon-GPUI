use super::*;
use std::future::Future;
use std::pin::Pin;
use std::sync::{LazyLock, Mutex};

// Multiple tabs can legitimately load the same remote ID. Temporary forks
// require exclusive ownership before a prompt, cancel, close or delete.
static LIVE: LazyLock<Mutex<HashMap<(String, String), usize>>> = LazyLock::new(Mutex::default);
const TEMPORARY: usize = usize::MAX;

pub(super) struct Lease((String, String));
impl Lease {
    pub fn acquire(agent: &str, id: &str, temporary: bool) -> Result<Self, String> {
        let key = (agent.to_owned(), id.to_owned());
        let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        let count = live.entry(key.clone()).or_default();
        if *count == TEMPORARY || (temporary && *count != 0) {
            return Err("The agent returned a session already in use".into());
        }
        *count = if temporary { TEMPORARY } else { *count + 1 };
        Ok(Self(key))
    }
}
impl Drop for Lease {
    fn drop(&mut self) {
        let mut live = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = live.get_mut(&self.0) {
            if *count == TEMPORARY || *count == 1 {
                live.remove(&self.0);
            } else {
                *count -= 1;
            }
        }
    }
}

type ResultFuture<'a> = Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send + 'a>>;

#[derive(Default)]
pub(super) struct Prediction<'a> {
    pending: Option<(u64, ResultFuture<'a>)>,
}

impl<'a> Prediction<'a> {
    pub fn active(&self) -> bool {
        self.pending.is_some()
    }
    pub fn start(
        &mut self,
        client: &'a AcpClient,
        active: &ActiveSession,
        request: u64,
        instruction: String,
    ) -> Result<(), String> {
        if self.active() {
            return Err("A prediction is already running".into());
        }
        if !control::allowed(client, "fork") {
            return Err("Agent did not advertise fork".into());
        }
        if instruction.trim().is_empty() || instruction.len() > 16_384 {
            return Err("Invalid prediction instruction".into());
        }
        let parent = active.id.clone().ok_or("No remote session is ready")?;
        let cwd = active.cwd.clone();
        let agent = active.agent_id.clone();
        let mut guard = client
            .backend
            .prediction
            .start(&request.to_string())
            .ok_or("A prediction is already running")?;
        let task = async move {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
            let rpc = client
                .prepare_rpc("session/fork", json!({"sessionId":parent,"cwd":cwd}))
                .map_err(|e| e.to_string())?;
            // If cancelled while fork is outstanding, its response still identifies
            // the child we must clean up. Never infer the ID from traffic.
            let value = tokio::time::timeout_at(deadline, rpc.complete())
                .await
                .map_err(|_| "Prediction fork timed out before returning a session id")?
                .map_err(|e| e.to_string())?;
            let child = control::fork_id(&value, &parent)?;
            let _lease = Lease::acquire(&agent, &child, true)?;
            guard.bind_child(&child);
            let result: Result<Option<String>, String> = async {
                if *guard.cancelled.borrow() {
                    return Ok(None);
                }
                let rpc = client
                    .prepare_prompt(&child, vec![json!({"type":"text","text":instruction})])
                    .map_err(|e| e.to_string())?;
                tokio::select! {
                    biased;
                    _=guard.cancelled.changed()=>Ok(None),
                    _=tokio::time::sleep_until(deadline)=>Ok(None),
                    result=rpc.complete()=>{
                        let value=result.map_err(|e|e.to_string())?;
                        Ok((value["stopReason"]=="end_turn").then(||guard.take_text()).flatten())
                    }
                }
            }
            .await;
            let budget = Duration::from_millis(400);
            if !matches!(result, Ok(Some(_))) {
                let _ = tokio::time::timeout(budget, client.cancel_session(&child)).await;
            }
            for (needed, method) in [
                (
                    client.protocol.close_via_rpc(),
                    pylon_acp::METHOD_SESSION_CLOSE,
                ),
                (
                    control::allowed(client, "delete"),
                    pylon_acp::METHOD_SESSION_DELETE,
                ),
            ] {
                if needed && let Ok(rpc) = client.prepare_rpc(method, json!({"sessionId":child})) {
                    let _ = tokio::time::timeout(budget, rpc.complete()).await;
                }
            }
            if *guard.cancelled.borrow() {
                Ok(None)
            } else {
                result
            }
        };
        self.pending = Some((request, Box::pin(task)));
        Ok(())
    }
    pub async fn finish(&mut self) -> (u64, Result<Option<String>, String>) {
        let (request, task) = self.pending.as_mut().unwrap();
        let finished = (*request, task.as_mut().await);
        self.pending = None;
        finished
    }
    pub async fn shutdown(&mut self, client: &AcpClient) {
        if let Some((request, _)) = self.pending.as_ref() {
            client.backend.prediction.cancel(&request.to_string());
            let _ = tokio::time::timeout(Duration::from_millis(1250), self.finish()).await;
        }
    }
}
