use super::*;

fn peer(scenario: &str, options: SessionOptions, start: Option<Control>) -> Fixture {
    Fixture::with_options(
        scenario,
        std::env::var("PYLON_GPUI_TEST_AGENT").unwrap(),
        options,
        start,
    )
}

fn response(peer: &Fixture, op: Control, method: &str) -> Result<Value, String> {
    peer.input.send(Command::Control(op)).unwrap();
    loop {
        match peer.next_raw() {
            Event::ControlResult {
                method: actual,
                result,
            } => {
                assert_eq!(actual, method);
                return result;
            }
            Event::Update(_) => {}
            event => panic!("unexpected control event {event:?}"),
        }
    }
}

#[test]
#[ignore = "requires built Rust fixture"]
fn negotiated_controls_auth_list_switch_fork_delete_and_visible_updates() {
    let options = SessionOptions {
        remote_id: None,
        mcp_servers: vec![
            json!({"type":"http","name":"docs","url":"http://127.0.0.1:1/mcp","headers":[]}),
        ],
    };
    let owner = peer("gpui-auth", options, None);
    assert!(
        matches!(owner.next_raw(),Event::Negotiated(info) if info["authMethods"][0]["id"]=="local")
    );
    assert!(matches!(
        owner.next_raw(),
        Event::ControlResult { result: Err(_), .. }
    ));
    response(
        &owner,
        Control::Authenticate("local".into()),
        "authenticate",
    )
    .unwrap();
    assert!(
        matches!(owner.next_raw(),Event::Session{id,state} if id=="new-id" && state["configOptions"][0]["category"]=="model")
    );
    assert_eq!(owner.next_raw(), Event::Ready);
    let first = response(&owner, Control::List { cursor: None }, "session/list").unwrap();
    let last = response(
        &owner,
        Control::List {
            cursor: first["nextCursor"].as_str().map(str::to_owned),
        },
        "session/list",
    )
    .unwrap();
    assert_eq!(last["sessions"][0]["sessionId"], "page-b");
    response(&owner, Control::SetMode("edit".into()), "session/set_mode").unwrap();
    response(
        &owner,
        Control::SetModel("large".into()),
        "session/set_config_option",
    )
    .unwrap();
    response(
        &owner,
        Control::SetConfig {
            id: "think".into(),
            value: json!(true),
        },
        "session/set_config_option",
    )
    .unwrap();
    assert!(
        response(
            &owner,
            Control::SetConfig {
                id: "think".into(),
                value: json!("yes")
            },
            "session/set_config_option"
        )
        .is_err()
    );
    assert!(
        response(
            &owner,
            Control::SetModel("small".into()),
            "session/set_model"
        )
        .is_err()
    );
    assert_eq!(
        response(&owner, Control::Fork, "session/fork").unwrap()["sessionId"],
        "child-id"
    );
    response(&owner, Control::Delete("child-id".into()), "session/delete").unwrap();
    owner
        .input
        .send(Command::PromptBlocks(vec![
            json!({"type":"text","text":"/test run"}),
            json!({"type":"image","mimeType":"image/png","data":"AQID"}),
        ]))
        .unwrap();
    let mut out = Vec::new();
    loop {
        let event = owner.next_raw();
        if event == Event::TurnDone {
            break;
        }
        out.push(event);
    }
    for kind in [
        "plan",
        "available_commands_update",
        "tool_call",
        "tool_call_update",
        "usage_update",
        "session_info_update",
    ] {
        assert!(
            out.iter()
                .any(|e| matches!(e,Event::Update(v) if v["sessionUpdate"]==kind)),
            "missing {kind}"
        );
    }
    assert!(
        out.contains(&Event::Text("answer".into()))
            && out.contains(&Event::Stop("max_tokens".into()))
    );
    owner.shutdown();
    let wire = owner.frame_log();
    assert_eq!(
        wire.iter().filter(|f| f["method"] == "session/new").count(),
        2
    );
    assert!(
        wire.iter()
            .any(|f| f["id"] == "auth-callback" && f["error"]["code"] == -32601)
    );
    assert!(wire.iter().any(|f|f["method"]=="session/new" && f["params"]["mcpServers"][0]["name"]=="docs"));
    assert!(wire.iter().any(|f| f["method"] == "session/fork"
        && f["params"]["mcpServers"][0]["name"] == "docs"
        && Path::new(f["params"]["cwd"].as_str().unwrap()).is_absolute()));
    assert!(
        wire.iter()
            .any(|f| f["method"] == "session/set_config_option"
                && f["params"]["type"] == "boolean"
                && f["params"]["value"] == true)
    );
    assert!(wire.iter().any(|f| f["method"] == "session/prompt"
        && f["params"]["sessionId"] == "new-id"
        && f["params"]["prompt"][1]["data"] == "AQID"));
}

#[test]
#[ignore = "requires built Rust fixture"]
fn reload_uses_existing_identity_and_marks_streamed_load_replay() {
    let options = SessionOptions {
        remote_id: Some("history-id".into()),
        ..Default::default()
    };
    let owner = peer("gpui-resume-fallback", options, None);
    assert!(matches!(owner.next_raw(), Event::Negotiated(_)));
    assert_eq!(owner.next_raw(), Event::ReplayStart("history-id".into()));
    assert!(
        matches!(owner.next_raw(),Event::Update(value) if value["content"]["text"]=="old user")
    );
    assert_eq!(owner.next_raw(), Event::Text("old assistant".into()));
    assert_eq!(
        owner.next_raw(),
        Event::ReplayEnd {
            id: "history-id".into(),
            success: true
        }
    );
    assert!(matches!(owner.next_raw(),Event::Session{id,..} if id=="history-id"));
    assert_eq!(owner.next_raw(), Event::Ready);
    owner.shutdown();
    let names: Vec<_> = owner
        .frame_log()
        .into_iter()
        .filter_map(|v| v["method"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        names,
        [
            "initialize",
            "session/resume",
            "session/load",
            "session/close"
        ]
    );
    let owner = peer(
        "gpui-session",
        Default::default(),
        Some(Control::Load("failed-load".into())),
    );
    assert!(matches!(owner.next_raw(), Event::Negotiated(_)));
    assert_eq!(owner.next_raw(), Event::ReplayStart("failed-load".into()));
    let mut rollback = false;
    loop {
        match owner.next_raw() {
            Event::ReplayEnd { id, success } => {
                assert_eq!(id, "failed-load");
                assert!(!success);
                rollback = true;
            }
            Event::Closed => break,
            Event::Ready | Event::Session { .. } => panic!("failed load bound a remote session"),
            _ => {}
        }
    }
    assert!(rollback);
    assert!(
        !owner
            .frame_log()
            .iter()
            .any(|v| v["method"] == "session/new")
    );
}

#[test]
#[ignore = "requires built Rust fixture"]
fn unavailable_operations_and_attachments_stay_off_wire() {
    let owner = Fixture::start("tool");
    assert_eq!(owner.next(), Event::Ready);
    assert!(response(&owner, Control::Fork, "session/fork").is_err());
    assert!(
        response(
            &owner,
            Control::Authenticate("terminal".into()),
            "authenticate"
        )
        .is_err()
    );
    assert!(response(&owner, Control::List { cursor: None }, "session/list").is_err());
    owner
        .input
        .send(Command::PromptBlocks(vec![
            json!({"type":"image","mimeType":"image/png","data":"AQID"}),
        ]))
        .unwrap();
    assert!(matches!(owner.next(), Event::Error(_)));
    assert_eq!(owner.next(), Event::TurnDone);
    owner.shutdown();
    assert!(!owner.frame_log().iter().any(|v| matches!(
        v["method"].as_str(),
        Some("session/list" | "session/fork" | "session/prompt" | "authenticate")
    )));
}

#[test]
#[ignore = "requires built Rust fixture"]
fn prediction_isolates_child_prompts_and_denies_host_io_even_on_cancellation() {
    let owner = peer("gpui-session", Default::default(), None);
    assert_eq!(owner.next(), Event::Ready);
    for (request, instruction, expected) in [
        (1, "predict", Some("Draft only".to_owned())),
        (2, "wait", None),
    ] {
        owner
            .input
            .send(Command::Predict {
                request,
                instruction: instruction.into(),
            })
            .unwrap();
        if request == 2 {
            owner.await_log(|log| {
                log.iter().any(|f| {
                    f["method"] == "session/prompt" && f["params"]["prompt"][0]["text"] == "wait"
                })
            });
            owner
                .input
                .send(Command::CancelPrediction { request })
                .unwrap();
        }
        assert_eq!(
            owner.next_raw(),
            Event::Prediction {
                request,
                result: Ok(expected)
            }
        );
    }
    let open = peer(
        "gpui-session",
        Default::default(),
        Some(Control::Resume("child-id".into())),
    );
    assert_eq!(open.next(), Event::Ready);
    owner
        .input
        .send(Command::Predict {
            request: 3,
            instruction: "collision".into(),
        })
        .unwrap();
    assert!(matches!(
        owner.next_raw(),
        Event::Prediction {
            request: 3,
            result: Err(_)
        }
    ));
    open.shutdown();
    owner.shutdown();
    let wire = owner.frame_log();
    assert_eq!(
        wire.iter()
            .filter(|v| v["method"] == "session/fork" && v["params"]["sessionId"] == "new-id")
            .count(),
        3
    );
    assert_eq!(
        wire.iter()
            .filter(|v| v["method"] == "session/prompt")
            .count(),
        2
    );
    assert!(
        wire.iter()
            .filter(|v| v["method"] == "session/prompt")
            .all(|v| v["params"]["sessionId"] == "child-id")
    );
    assert!(
        wire.iter()
            .any(|v| v["id"] == "prediction-fs" && v["error"]["code"] == -32601)
    );
    assert!(
        wire.iter()
            .any(|v| v["method"] == "session/cancel" && v["params"]["sessionId"] == "child-id")
    );
    assert_eq!(
        wire.iter()
            .filter(|v| v["method"] == "session/delete" && v["params"]["sessionId"] == "child-id")
            .count(),
        2
    );
    assert_eq!(
        wire.iter()
            .filter(|v| v["method"] == "session/close" && v["params"]["sessionId"] == "child-id")
            .count(),
        2
    );
}

#[test]
#[ignore = "requires built Rust fixture"]
fn load_drains_all_ordered_history_and_retains_metadata_received_before_response() {
    let large = peer(
        "gpui-session",
        Default::default(),
        Some(Control::Load("large-load".into())),
    );
    let mut count = 0usize;
    loop {
        match large.next_raw() {
            Event::Text(s) if s != "old assistant" => {
                assert_eq!(s, count.to_string());
                count += 1;
            }
            Event::ReplayEnd { success: true, .. } => break,
            Event::Error(e) => panic!("{e}"),
            _ => {}
        }
    }
    assert_eq!(count, 5000);
    assert_eq!(large.next(), Event::Ready);
    large.shutdown();
    let early = peer(
        "gpui-session",
        Default::default(),
        Some(Control::Resume("early-metadata".into())),
    );
    assert!(matches!(early.next_raw(), Event::Negotiated(_)));
    assert!(
        matches!(early.next_raw(),Event::Session{state,..} if state["availableCommands"][0]["name"]=="early")
    );
    assert!(
        matches!(early.next_raw(),Event::Update(v) if v["sessionUpdate"]=="available_commands_update")
    );
    assert_eq!(early.next(), Event::Ready);
    early.shutdown();
}
