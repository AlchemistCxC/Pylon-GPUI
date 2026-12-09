use super::*;
use crate::acp::{Command, launch};
use crate::model::Agent;
use std::time::Duration;

#[test]
#[ignore = "requires built Rust fixture"]
fn host_wire_files_forms_terminals_and_denials() {
    let fixture = std::env::var("PYLON_GPUI_TEST_AGENT")
        .expect("set PYLON_GPUI_TEST_AGENT to the fake agent");
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    std::fs::create_dir(&root).unwrap();
    let mut agent = Agent::stdio("fixture", "fixture", fixture);
    agent
        .env
        .insert("PYLON_FAKE_HOST_SCENARIO".into(), "wire".into());
    agent
        .env
        .insert("PYLON_ACP_HOST_TOOLS".into(), "host".into());
    let (tx, rx) = launch(agent, root.clone());
    let mut opens = 0;
    let mut completions = 0;
    let mut questions = 0;
    let mut creates = 0;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let recv = || {
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(25), rx.recv())
                .await
                .unwrap()
                .unwrap()
        })
    };
    loop {
        match recv() {
            Event::Ready => tx.send(Command::Prompt("exercise".into())).unwrap(),
            Event::HostOpenUrl(url) => {
                opens += 1;
                assert_eq!(url, "https://example.invalid/user-selected");
            }
            Event::HostUrlComplete(id) => {
                completions += 1;
                assert_eq!(id, "accept");
            }
            Event::HostInteraction(f) => {
                let (action, values) = if f.title == "Setup form" {
                    ("cancel", json!({}))
                } else if let Some(choice) = f.title.strip_prefix("URL ") {
                    assert_eq!(
                        f.url.as_deref(),
                        Some("https://example.invalid/user-selected")
                    );
                    (choice, json!({}))
                } else if f.title == "How many?" {
                    ("accept", json!({"count":"2"}))
                } else if f.title == "Agent 提问" {
                    questions += 1;
                    let key = &f.fields[0].key;
                    if questions == 1 {
                        ("accept", json!({key:"B"}))
                    } else {
                        ("cancel", json!({}))
                    }
                } else if f.title.contains("benign fixture plan") {
                    ("keep_planning", json!({}))
                } else if f.title.contains("运行以下命令") {
                    creates += 1;
                    (if creates == 1 { "deny" } else { "allow" }, json!({}))
                } else {
                    panic!("unexpected host form")
                };
                tx.send(Command::HostAnswer {
                    request: f.request,
                    action: action.into(),
                    values,
                })
                .unwrap();
            }
            Event::TurnDone => break,
            event @ (Event::Closed | Event::Error(_)) => {
                panic!(
                    "{event:?}; {}",
                    std::fs::read_to_string(root.join("fixture-error.txt")).unwrap_or_default()
                )
            }
            _ => {}
        }
    }
    assert_eq!((questions, creates, opens, completions), (2, 8, 1, 1));
    assert!(root.join("wire-ok").is_file());
    assert!(!root.join("wrong.txt").exists() && !temp.path().join("outside.txt").exists());
    tx.send(Command::Shutdown).unwrap();
    while recv() != Event::Closed {}
}

#[test]
fn host_workspace_handles_existing_links_and_dangling_write_targets() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("work");
    let outside = tmp.path().join("other");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let ws = files::Workspace::new(&root).unwrap();
    let link = root.join("link");
    #[cfg(windows)]
    {
        let output = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .output()
            .unwrap();
        assert!(output.status.success());
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    std::fs::write(outside.join("existing"), "external").unwrap();
    assert!(
        ws.access("fs/read_text_file", json!({"path":link.join("existing")}))
            .is_err()
    );
    assert!(
        ws.access(
            "fs/write_text_file",
            json!({"path":link.join("new"),"content":"no"})
        )
        .is_err()
    );
    assert!(!outside.join("new").exists());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.join("absent"), root.join("dangling")).unwrap();
        assert!(
            ws.access(
                "fs/write_text_file",
                json!({"path":"dangling","content":"no"})
            )
            .is_err()
        );
        assert!(!outside.join("absent").exists());
    }
    #[cfg(windows)]
    std::fs::remove_dir(link).unwrap();
}

#[test]
#[ignore = "requires built Rust fixture"]
fn host_wire_disabled_and_cancelled_or_closed_terminal_trees() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    for scenario in ["disabled", "cancel", "shutdown"] {
        let tmp = tempfile::tempdir().unwrap();
        let fixture = std::env::var("PYLON_GPUI_TEST_AGENT").unwrap();
        let mut agent = Agent::stdio("fixture", "fixture", fixture);
        agent
            .env
            .insert("PYLON_FAKE_HOST_SCENARIO".into(), scenario.into());
        agent.env.insert(
            "PYLON_ACP_HOST_TOOLS".into(),
            if scenario == "disabled" {
                "agent"
            } else {
                "host"
            }
            .into(),
        );
        let (tx, rx) = launch(agent, tmp.path().into());
        let mut shutdown = false;
        loop {
            let event = rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(25), rx.recv())
                    .await
                    .unwrap()
                    .unwrap()
            });
            match event {
                Event::Ready => tx.send(Command::Prompt("exercise".into())).unwrap(),
                Event::HostInteraction(f) => {
                    assert_ne!(scenario, "disabled");
                    tx.send(Command::HostAnswer {
                        request: f.request,
                        action: "allow".into(),
                        values: json!({}),
                    })
                    .unwrap();
                }
                Event::Text(t) if t == "tree running" => {
                    assert_ne!(scenario, "disabled");
                    shutdown = scenario == "shutdown";
                    tx.send(if shutdown {
                        Command::Shutdown
                    } else {
                        Command::Cancel
                    })
                    .unwrap();
                }
                Event::TurnDone if !shutdown => {
                    shutdown = true;
                    tx.send(Command::Shutdown).unwrap();
                }
                Event::Error(e) => panic!(
                    "host fixture {scenario}: {e}; {}",
                    std::fs::read_to_string(tmp.path().join("fixture-error.txt"))
                        .unwrap_or_default()
                ),
                Event::Closed => {
                    assert!(shutdown);
                    break;
                }
                _ => {}
            }
        }
        if scenario == "disabled" {
            assert!(tmp.path().join("wire-ok").is_file());
            assert!(!tmp.path().join("must-not-exist").exists());
        } else {
            let heartbeat = tmp.path().join("heartbeat");
            let len = std::fs::metadata(&heartbeat).unwrap().len();
            std::thread::sleep(Duration::from_millis(250));
            assert_eq!(std::fs::metadata(heartbeat).unwrap().len(), len);
        }
    }
}

#[test]
#[ignore = "requires built Rust fixture"]
fn host_wire_terminal_auth_uses_real_console_and_retries_only_on_success() {
    let root = tempfile::tempdir().unwrap();
    let exe = std::env::var("PYLON_GPUI_TEST_AGENT").unwrap();
    let mut agent = Agent::stdio("auth", "auth", exe);
    if !crate::terminal_auth::available(&agent.definition()) {
        return;
    }
    agent.args.push("base argument".to_string());
    agent
        .env
        .insert("PYLON_FAKE_HOST_SCENARIO".into(), "auth-wire".into());
    agent
        .env
        .insert("FIXTURE_AUTH_OVERLAY".into(), "base".into());
    let (tx, rx) = launch(agent, root.path().into());
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let recv = || {
        rt.block_on(async {
            tokio::time::timeout(Duration::from_secs(25), rx.recv())
                .await
                .unwrap()
                .unwrap()
        })
    };
    assert!(matches!(recv(), Event::Negotiated(_)));
    assert!(matches!(
        recv(),
        Event::ControlResult { result: Err(_), .. }
    ));
    assert!(!root.path().join("auth-proof.json").exists());
    let choose = |id: &str| {
        tx.send(Command::Control(crate::acp::Control::Authenticate(
            id.into(),
        )))
        .unwrap()
    };
    choose("unknown");
    assert!(matches!(
        recv(),
        Event::ControlResult { result: Err(_), .. }
    ));
    assert!(!root.path().join("auth-proof.json").exists());
    choose("fail");
    assert!(matches!(recv(),Event::ControlResult{result:Err(e),..} if e.contains("19")));
    assert_eq!(
        std::fs::read(root.path().join("session-new-count")).unwrap(),
        b"."
    );
    std::fs::remove_file(root.path().join("auth-proof.json")).unwrap();
    choose("login");
    assert!(matches!(recv(), Event::ControlResult { result: Ok(_), .. }));
    assert!(matches!(recv(), Event::Session { .. }));
    assert_eq!(recv(), Event::Ready);
    let proof: Value =
        serde_json::from_slice(&std::fs::read(root.path().join("auth-proof.json")).unwrap())
            .unwrap();
    assert_eq!(
        proof,
        json!({"input":true,"output":true,"env":"method","argv":["base argument","two words","","slash end\\","quo\"te","literal & text"]})
    );
    assert_eq!(
        std::fs::read(root.path().join("session-new-count")).unwrap(),
        b".."
    );
    tx.send(Command::Shutdown).unwrap();
    while recv() != Event::Closed {}
}
