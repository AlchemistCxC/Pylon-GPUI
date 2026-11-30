//! Capture one background child's text at ingress. It has no local session,
//! journal, interaction UI or host-tool permissions. Ordinary traffic skips
//! the mutex when no prediction is active on this connection.

use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::watch;

#[derive(Default, Debug)]
pub struct PredictionLane {
    active: AtomicBool,
    current: Mutex<Option<Pending>>,
}

#[derive(Debug)]
struct Pending {
    request: String,
    child: Option<String>,
    text: Option<String>,
    cancelled: watch::Sender<bool>,
}

pub struct PredictionGuard {
    lane: Arc<PredictionLane>,
    pub cancelled: watch::Receiver<bool>,
}

impl PredictionLane {
    pub fn start(self: &Arc<Self>, request: &str) -> Option<PredictionGuard> {
        let mut current = self.current.lock().unwrap();
        if current.is_some() {
            return None;
        }
        let (cancelled, rx) = watch::channel(false);
        *current = Some(Pending {
            request: request.into(),
            child: None,
            text: Some(String::new()),
            cancelled,
        });
        self.active.store(true, Ordering::Release);
        Some(PredictionGuard {
            lane: self.clone(),
            cancelled: rx,
        })
    }

    pub fn cancel(&self, request: &str) {
        if let Some(pending) = self
            .current
            .lock()
            .unwrap()
            .as_ref()
            .filter(|p| p.request == request)
        {
            pending.cancelled.send_replace(true);
        }
    }

    pub(crate) fn intercept(&self, method: &str, params: &Value) -> bool {
        if !self.active.load(Ordering::Acquire) {
            return false;
        }
        let Some(session) = params.get("sessionId").and_then(Value::as_str) else {
            return false;
        };
        let mut current = self.current.lock().unwrap();
        let Some(pending) = current
            .as_mut()
            .filter(|p| p.child.as_deref() == Some(session))
        else {
            return false;
        };
        if method == crate::NOTIF_SESSION_UPDATE {
            pending.capture_update(&params["update"]);
        }
        true
    }
}

impl Pending {
    fn capture_update(&mut self, update: &Value) {
        if update["sessionUpdate"] != "agent_message_chunk" || update["content"]["type"] != "text" {
            return;
        }
        let (Some(text), Some(chunk)) = (
            &mut self.text,
            update.pointer("/content/text").and_then(Value::as_str),
        ) else {
            return;
        };
        if text.len().saturating_add(chunk.len()) > 8192 {
            self.text = None;
            self.cancelled.send_replace(true);
        } else {
            text.push_str(chunk);
        }
    }
}

impl PredictionGuard {
    pub fn bind_child(&self, child: &str) {
        self.lane.current.lock().unwrap().as_mut().unwrap().child = Some(child.to_owned());
    }
    pub fn take_text(&self) -> Option<String> {
        self.lane
            .current
            .lock()
            .unwrap()
            .as_mut()?
            .text
            .take()
            .filter(|s| !s.trim().is_empty())
    }
}

impl Drop for PredictionGuard {
    fn drop(&mut self) {
        let mut current = self.lane.current.lock().unwrap();
        *current = None;
        self.lane.active.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fork_prediction_isolates_only_child_traffic_and_bounds_text() {
        let lane = Arc::new(PredictionLane::default());
        let guard = lane.start("first").unwrap();
        assert!(lane.start("second").is_none());
        guard.bind_child("child");
        for method in [
            "fs/read_text_file",
            "session/request_permission",
            "terminal/create",
        ] {
            assert!(lane.intercept(method, &json!({"sessionId":"child"})));
            assert!(!lane.intercept(method, &json!({"sessionId":"parent"})));
        }
        lane.cancel("second");
        assert!(!*guard.cancelled.borrow());
        let update = |text: &str| {
            json!({"sessionId":"child","update":{
            "sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}})
        };
        assert!(lane.intercept(crate::NOTIF_SESSION_UPDATE, &update(&"x".repeat(8192))));
        assert!(!*guard.cancelled.borrow());
        assert!(lane.intercept(crate::NOTIF_SESSION_UPDATE, &update("!")));
        assert!(*guard.cancelled.borrow());
        assert!(guard.take_text().is_none());
        drop(guard);
        let next = lane.start("second").unwrap();
        assert!(!lane.intercept("fs/read_text_file", &json!({"sessionId":"child"})));
        lane.cancel("second");
        assert!(*next.cancelled.borrow());
    }
}
