use super::*;

#[test]
fn update_projects_only_displayable_content_from_the_current_session() {
    let mut tools = ToolUpdates::default();
    let mut update = |value: &Value, id: &str| super::update(value, id, &mut tools);
    let chunk = |session, kind, content| json!({"sessionId":session,"update":{"sessionUpdate":kind,"content":content}});
    assert_eq!(
        update(
            &chunk(
                "s",
                "agent_thought_chunk",
                json!({"type":"text","text":"think"})
            ),
            "s"
        ),
        Some(Event::Thought("think".into()))
    );
    assert_eq!(
        update(
            &chunk(
                "s",
                "agent_message_chunk",
                json!({"type":"text","text":"a"})
            ),
            "s"
        ),
        Some(Event::Text("a".into()))
    );
    assert_eq!(
        update(
            &chunk("other", "agent_message_chunk", json!({"text":"wrong"})),
            "s"
        ),
        None
    );
    assert_eq!(
        update(
            &chunk(
                "s",
                "agent_message_chunk",
                json!({"type":"image","data":"bytes"})
            ),
            "s"
        ),
        None
    );
}

struct Fixture {
    trace: PathBuf,
    input: SessionHandle,
    events: async_channel::Receiver<Event>,
}

impl Fixture {
    fn start(scenario: &str) -> Self {
        let executable = std::env::var("PYLON_GPUI_TEST_AGENT")
            .expect("set PYLON_GPUI_TEST_AGENT to pylon-fake-agent");
        Self::start_executable(scenario, executable)
    }

    fn start_executable(scenario: &str, executable: String) -> Self {
        Self::with_options(scenario, executable, SessionOptions::default(), None)
    }

    fn with_options(
        scenario: &str,
        executable: String,
        options: SessionOptions,
        start: Option<Control>,
    ) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let trace = std::env::temp_dir().join(format!(
            "pylon-gpui-acp-{}-{}.jsonl",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut agent = Agent::stdio(scenario, "Fixture", executable);
        agent.args = vec![
            "--scenario".into(),
            scenario.into(),
            "--trace-mode".into(),
            "all".into(),
            "--trace-file".into(),
            trace.display().to_string(),
        ];
        if scenario == "permission-burst" {
            agent.args.extend([
                "--chunks".into(),
                (pylon_acp::MAX_PENDING_PERMISSIONS + 2).to_string(),
            ]);
        }
        let (input, events) = match start {
            Some(start) => launch_control(agent, std::env::temp_dir(), options, start),
            None => launch_with(agent, std::env::temp_dir(), options),
        };
        Self {
            trace,
            input,
            events,
        }
    }

    fn next(&self) -> Event {
        loop {
            match self.next_raw() {
                Event::Negotiated(_)
                | Event::Session { .. }
                | Event::Stop(_)
                | Event::Update(_) => continue,
                event => return event,
            }
        }
    }

    fn next_raw(&self) -> Event {
        RUNTIME.get().unwrap().as_ref().unwrap().block_on(async {
            tokio::time::timeout(Duration::from_secs(15), self.events.recv())
                .await
                .expect("event timed out")
                .expect("missing event")
        })
    }

    fn frame_log(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.trace)
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect()
    }

    fn await_log(&self, condition: impl Fn(&[Value]) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            // A trace may contain a partially written final line during an active turn.
            let text = std::fs::read_to_string(&self.trace).unwrap_or_default();
            let frames: Vec<_> = text
                .lines()
                .filter_map(|line| serde_json::from_str(line).ok())
                .collect();
            if condition(&frames) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "wire condition timed out"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn shutdown(&self) {
        self.input.send(Command::Shutdown).unwrap();
        assert_eq!(self.next(), Event::Closed);
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.input.send(Command::Shutdown);
        let _ = std::fs::remove_file(&self.trace);
    }
}

#[test]
#[ignore = "requires built pylon-fake-agent; set PYLON_GPUI_TEST_AGENT"]
fn acp_multiple_turns_preserve_stream_order_and_advertise_configured_host_capabilities() {
    let peer = Fixture::start("tool");
    assert_eq!(peer.next(), Event::Ready);
    for _ in 0..3 {
        peer.input.send(Command::Prompt("hello".into())).unwrap();
        assert_eq!(peer.next(), Event::Text("golden reply".into()));
        assert_eq!(
            peer.next(),
            Event::Tool {
                id: "tc-golden".into(),
                summary: "golden tool · in_progress".into()
            }
        );
        assert_eq!(
            peer.next(),
            Event::Tool {
                id: "tc-golden".into(),
                summary: "golden tool · completed".into()
            }
        );
        assert_eq!(peer.next(), Event::TurnDone);
    }
    peer.shutdown();
    let frames = peer.frame_log();
    assert_eq!(frames[0]["method"], "initialize");
    let caps = &frames[0]["params"]["clientCapabilities"];
    assert_eq!(
        caps["fs"],
        json!({"readTextFile":true,"writeTextFile":true})
    );
    assert_eq!(caps["elicitation"], json!({"form":{},"url":{}}));
    assert!(caps.get("terminal").is_none());
    assert_eq!(frames[1]["method"], "session/new");
    assert_eq!(
        frames[1]["params"]["cwd"],
        std::env::temp_dir().to_string_lossy().as_ref()
    );
    assert_eq!(
        frames
            .iter()
            .filter(|f| f["method"] == "session/new")
            .count(),
        1
    );
}

#[test]
#[ignore = "requires built pylon-fake-agent; set PYLON_GPUI_TEST_AGENT"]
fn acp_selected_denied_and_dismissed_permissions_use_original_wire_id() {
    let peer = Fixture::start("permission");
    assert_eq!(peer.next(), Event::Ready);
    for option in [Some("allow_once"), Some("deny"), None, Some("unknown")] {
        peer.input
            .send(Command::Prompt("permission".into()))
            .unwrap();
        let mut text = false;
        let mut consent = false;
        loop {
            match peer.next() {
                Event::Text(value) => {
                    assert_eq!(value, "golden reply");
                    text = true;
                }
                Event::Permission {
                    request, options, ..
                } => {
                    assert_eq!(
                        options,
                        vec![
                            ("allow_once".into(), "Allow once".into()),
                            ("deny".into(), "Deny".into())
                        ]
                    );
                    peer.input
                        .send(Command::Permission {
                            request,
                            option: option.map(str::to_owned),
                        })
                        .unwrap();
                    consent = true;
                }
                Event::TurnDone => break,
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(text && consent);
    }
    peer.shutdown();
    let replies: Vec<_> = peer
        .frame_log()
        .into_iter()
        .filter(|f| f["id"] == 9001)
        .map(|f| f["result"].clone())
        .collect();
    assert_eq!(
        replies,
        vec![
            permission_response("allow_once"),
            permission_response("deny"),
            permission_response_cancelled(),
            permission_response_cancelled()
        ]
    );
}

#[test]
#[ignore = "requires built pylon-fake-agent; set PYLON_GPUI_TEST_AGENT"]
fn acp_cancel_completes_and_shutdown_interrupts_handshake() {
    let peer = Fixture::start("cancel");
    assert_eq!(peer.next(), Event::Ready);
    for _ in 0..2 {
        peer.input.send(Command::Prompt("wait".into())).unwrap();
        peer.input.send(Command::Cancel).unwrap();
        assert_eq!(peer.next(), Event::Text("golden reply".into()));
        assert_eq!(peer.next(), Event::TurnDone);
    }
    peer.shutdown();
    let hung = Fixture::start("silent");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !std::fs::read_to_string(&hung.trace)
        .unwrap_or_default()
        .contains("initialize")
    {
        assert!(
            std::time::Instant::now() < deadline,
            "initialize was never sent"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    hung.shutdown();
}

#[test]
#[ignore = "requires built pylon-fake-agent; set PYLON_GPUI_TEST_AGENT"]
fn acp_error_is_reported_and_disconnect_closes() {
    let peer = Fixture::start("done_error");
    assert_eq!(peer.next(), Event::Ready);
    peer.input.send(Command::Prompt("fail".into())).unwrap();
    assert_eq!(peer.next(), Event::Text("golden reply".into()));
    assert!(matches!(peer.next(),Event::Error(message) if message.contains("golden failure")));
    assert_eq!(peer.next(), Event::TurnDone);
    peer.shutdown();
    let disconnected = Fixture::start("exit-immediately");
    assert!(matches!(disconnected.next(), Event::Error(_)));
    assert_eq!(disconnected.next(), Event::Closed);
}

#[cfg(windows)]
#[test]
#[ignore = "requires built pylon-fake-agent; set PYLON_GPUI_TEST_AGENT"]
fn acp_closing_the_window_releases_the_running_executable() {
    let executable = std::env::var("PYLON_GPUI_TEST_AGENT").unwrap();
    let copy =
        std::env::temp_dir().join(format!("pylon-gpui-owned-agent-{}.exe", std::process::id()));
    std::fs::copy(executable, &copy).unwrap();
    let peer = Fixture::start_executable("cancel", copy.display().to_string());
    assert_eq!(peer.next(), Event::Ready);
    peer.input.send(Command::Prompt("pending".into())).unwrap();

    // Windows prevents writing a running executable image. Check the same isolated file
    // before and after dropping the UI, including when there is no receiver for Closed.
    let write_handle = || std::fs::OpenOptions::new().write(true).open(&copy);
    assert!(write_handle().is_err());
    drop(peer);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if write_handle().is_ok() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "agent image still in use"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    std::fs::remove_file(copy).unwrap();
}

#[test]
fn partial_tool_updates_keep_the_title_and_skip_unchanged_progress() {
    let mut tools = ToolUpdates::default();
    let mut project = |update_value| {
        update(
            &json!({"sessionId":"s","update":update_value}),
            "s",
            &mut tools,
        )
    };
    assert_eq!(
        project(json!({"sessionUpdate":"agent_reasoning_chunk","content":{"text":"reason"}})),
        Some(Event::Thought("reason".into()))
    );
    let expected = |summary: &str| {
        Some(Event::Tool {
            id: "id".into(),
            summary: summary.into(),
        })
    };
    assert_eq!(
        project(
            json!({"sessionUpdate":"tool_call","toolCallId":"id","title":"A · B","status":"pending"})
        ),
        expected("A · B · pending")
    );
    for _ in 0..10000 {
        assert_eq!(
            project(json!({"sessionUpdate":"tool_call_update","toolCallId":"id","content":[]})),
            None
        );
    }
    assert_eq!(
        project(json!({"sessionUpdate":"tool_call_update","toolCallId":"id","status":"completed"})),
        expected("A · B · completed")
    );
}

#[test]
#[ignore = "requires built pylon-fake-agent; set PYLON_GPUI_TEST_AGENT"]
fn acp_bounds_permissions_across_turns_and_closes_unresponsive_agent() {
    let peer = Fixture::start("permission-burst");
    assert_eq!(peer.next(), Event::Ready);
    peer.await_log(|frames| {
        frames
            .iter()
            .any(|f| f["id"] == "outside" && f["result"] == permission_response_cancelled())
    });
    let max = pylon_acp::MAX_PENDING_PERMISSIONS;
    let mut previous = None;
    for turn in 0..2 {
        peer.input.send(Command::Prompt("ask".into())).unwrap();
        let mut requests = Vec::new();
        for _ in 0..max {
            let Event::Permission { request, .. } = peer.next() else {
                panic!("missing permission")
            };
            requests.push(request);
        }
        let excess_id = format!("slot-{}", max + 1);
        peer.await_log(|frames| {
            frames
                .iter()
                .filter(|f| f["id"] == excess_id && f["result"] == permission_response_cancelled())
                .count()
                == turn + 1
        });
        if let Some(stale) = previous {
            peer.input
                .send(Command::Permission {
                    request: stale,
                    option: Some("allow".into()),
                })
                .unwrap();
        }
        previous = Some(requests[1]);
        peer.input
            .send(Command::Permission {
                request: requests[0],
                option: Some("allow".into()),
            })
            .unwrap();
        peer.input.send(Command::Cancel).unwrap();
        assert_eq!(peer.next(), Event::TurnDone);
    }
    let start = std::time::Instant::now();
    peer.shutdown();
    assert!(start.elapsed() < Duration::from_secs(3));
    let frames = peer.frame_log();
    assert_eq!(
        frames
            .iter()
            .filter(|f| f["method"] == "session/close")
            .count(),
        1
    );
    assert_eq!(
        frames
            .iter()
            .filter(|f| f["result"] == permission_response("allow"))
            .count(),
        2
    );
    assert_eq!(
        frames
            .iter()
            .filter(|f| f["id"] == "slot-1" && f["result"] == permission_response_cancelled())
            .count(),
        2
    );
}

#[test]
#[ignore = "requires built pylon-fake-agent; set PYLON_GPUI_TEST_AGENT"]
fn acp_last_handle_drop_interrupts_an_incomplete_handshake() {
    let executable = std::env::var("PYLON_GPUI_TEST_AGENT").unwrap();
    let trace = std::env::temp_dir().join(format!(
        "pylon-gpui-last-handle-{}.jsonl",
        std::process::id()
    ));
    let mut agent = Agent::stdio("hang", "hang", executable);
    agent.args = vec![
        "--scenario".into(),
        "silent".into(),
        "--trace-file".into(),
        trace.display().to_string(),
    ];
    let (handle, events) = launch(agent, std::env::temp_dir());
    let last = handle.clone();
    drop(handle);
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while !std::fs::read_to_string(&trace)
        .unwrap_or_default()
        .contains("session/new")
    {
        assert!(
            std::time::Instant::now() < end,
            "session/new did not reach child"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(last);
    let event = RUNTIME.get().unwrap().as_ref().unwrap().block_on(async {
        tokio::time::timeout(Duration::from_secs(3), events.recv())
            .await
            .unwrap()
            .unwrap()
    });
    if matches!(event, Event::Negotiated(_)) {
        assert_eq!(events.recv_blocking().unwrap(), Event::Closed);
    } else {
        assert_eq!(event, Event::Closed);
    }
    std::fs::remove_file(trace).unwrap();
}

#[tokio::test]
#[ignore = "requires built pylon-fake-agent; set PYLON_GPUI_TEST_AGENT"]
async fn acp_explicit_close_obeys_disabled_close_rpc_and_output_drop_cancels_setup() {
    let executable = std::env::var("PYLON_GPUI_TEST_AGENT").unwrap();
    let trace = std::env::temp_dir().join(format!(
        "pylon-gpui-close-disabled-{}.jsonl",
        std::process::id()
    ));
    let mut agent = Agent::stdio("fixture", "Fixture", executable);
    agent.args = vec![
        "--scenario".into(),
        "prompt".into(),
        "--trace-file".into(),
        trace.display().to_string(),
    ];
    let mut def = agent.definition();
    def.acp.get_or_insert_with(Default::default).session_close = Some(false);
    let (input, commands, closing) = SessionHandle::channel();
    let (events, output) = async_channel::bounded(32);
    let (result, ()) = tokio::join!(
        session(
            (agent.id.clone(), def),
            std::env::temp_dir(),
            SessionOptions::default(),
            None,
            commands,
            closing,
            &events
        ),
        async {
            while !matches!(output.recv().await.unwrap(), Event::Ready) {}
            input.send(Command::Shutdown).unwrap();
        }
    );
    result.unwrap();
    let log = std::fs::read_to_string(&trace).unwrap();
    assert!(log.contains("session/new") && !log.contains("session/close"));
    std::fs::remove_file(&trace).unwrap();

    agent.args = vec![
        "--scenario".into(),
        "silent".into(),
        "--trace-file".into(),
        trace.display().to_string(),
    ];
    let (handle, events) = launch(agent, std::env::temp_dir());
    tokio::time::timeout(Duration::from_secs(5), async {
        while !std::fs::read_to_string(&trace)
            .unwrap_or_default()
            .contains("session/new")
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        drop(events);
        handle.commands.closed().await;
    })
    .await
    .expect("dropping event receiver must interrupt session/new even with a live handle");
    assert!(handle.send(Command::Cancel).is_err());
    std::fs::remove_file(trace).unwrap();
}

#[path = "session_tests.rs"]
mod sessions;
