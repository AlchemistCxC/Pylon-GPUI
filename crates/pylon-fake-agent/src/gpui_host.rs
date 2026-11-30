//! Benign ACP peer used by native host integration tests.
use serde_json::{json, Value};
use std::{
    fs,
    io::{self, BufRead, Write},
    path::Path,
    process::Command,
    time::Duration,
};

fn emit(v: Value) {
    let mut stream = io::stdout().lock();
    serde_json::to_writer(&mut stream, &v).unwrap();
    writeln!(stream).unwrap();
    stream.flush().unwrap();
}
struct Peer<R> {
    input: R,
    seq: u64,
}
impl<R: BufRead> Peer<R> {
    fn read(&mut self) -> Option<Value> {
        let mut line = String::new();
        if self.input.read_line(&mut line).unwrap() == 0 {
            return None;
        }
        Some(serde_json::from_str(&line).unwrap())
    }
    fn call(&mut self, method: &str, params: Value) -> Value {
        self.seq += 1;
        let id = format!("fixture-{}", self.seq);
        emit(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
        let reply = self.read().unwrap();
        assert_eq!(reply["id"], id);
        reply
    }
    fn exercise(&mut self, cwd: &Path, prompt: Value) {
        let s = "host-session";
        let file = cwd.join("sample.txt");
        let write = |session: &str, path: &Path| json!({"sessionId":session,"path":path,"content":"one\ntwo\nthree"});
        assert_eq!(
            self.call("fs/write_text_file", write("other", &cwd.join("wrong.txt")))["error"]
                ["code"],
            -32602
        );
        assert_eq!(
            self.call(
                "fs/write_text_file",
                write(s, &cwd.parent().unwrap().join("outside.txt"))
            )["error"]["code"],
            -32602
        );
        assert!(self.call("fs/write_text_file", write(s, &file))["result"].is_object());
        assert_eq!(
            self.call(
                "fs/read_text_file",
                json!({"sessionId":s,"path":file,"line":2,"limit":1})
            )["result"]["content"],
            "two\n"
        );
        let missing = cwd.join("missing.txt");
        let err = self.call("fs/read_text_file", json!({"sessionId":s,"path":missing}));
        assert_eq!(err["error"]["code"], -32002);
        assert_eq!(
            err["error"]["data"]["uri"],
            missing.to_string_lossy().as_ref()
        );
        assert_eq!(
            self.call("fixture/unknown", json!({"sessionId":s}))["error"]["code"],
            -32601
        );
        let form = |id: Value| json!({"mode":"form","requestId":id,"message":"How many?","requestedSchema":{"type":"object","properties":{"count":{"type":"integer","minimum":1}},"required":["count"]}});
        assert_eq!(
            self.call("elicitation/create", form(json!("unrelated")))["error"]["code"],
            -32602
        );
        assert_eq!(
            self.call("elicitation/create", form(prompt))["result"],
            json!({"action":"accept","content":{"count":2}})
        );
        let link = |id: &str, url: &str| json!({"sessionId":s,"mode":"url","elicitationId":id,"message":format!("URL {id}"),"url":url});
        for url in ["file:///invalid", "https://name:pass@example.invalid/"] {
            assert_eq!(
                self.call("elicitation/create", link("unsafe", url))["error"]["code"],
                -32602
            );
        }
        let safe = "https://example.invalid/user-selected";
        for choice in ["decline", "cancel", "accept"] {
            assert_eq!(
                self.call("elicitation/create", link(choice, safe))["result"],
                json!({"action":choice})
            );
        }
        assert_eq!(
            self.call("elicitation/create", link("accept", safe))["error"]["code"],
            -32602
        );
        for id in ["unknown", "decline", "accept", "accept"] {
            emit(
                json!({"jsonrpc":"2.0","method":"elicitation/complete","params":{"elicitationId":id}}),
            );
        }
        let q = json!({"sessionId":s,"questions":[{"header":"Pick","question":"Which?","options":[{"label":"A"},{"label":"B"}]}]});
        assert_eq!(
            self.call("_x.ai/ask_user_question", q.clone())["result"],
            json!({"outcome":"accepted","answers":{"Which?":"B"},"partial_answers":{}})
        );
        assert_eq!(
            self.call("pi/select_ask", q)["result"],
            json!({"cancelled":true})
        );
        assert_eq!(
            self.call(
                "_x.ai/exit_plan_mode",
                json!({"sessionId":s,"planContent":"benign fixture plan"})
            )["result"],
            json!({"outcome":"keep_planning","feedback":""})
        );
        let launch = |scenario: &str| json!({"sessionId":s,"command":std::env::current_exe().unwrap(),"args":["two words","literal & text"],"env":[{"name":"PYLON_FAKE_HOST_SCENARIO","value":scenario}],"outputByteLimit":32});
        assert_eq!(
            self.call("terminal/create", launch("echo"))["error"]["code"],
            -32602
        );
        assert!(!cwd.join("ran.txt").exists());
        let created = self.call("terminal/create", launch("echo"));
        assert!(created["result"].is_object(), "{created}");
        let id = created["result"]["terminalId"].as_str().unwrap().to_owned();
        let req = json!({"sessionId":s,"terminalId":id});
        assert_eq!(
            self.call("terminal/wait_for_exit", req.clone())["result"]["exitCode"],
            0
        );
        let output = self.call("terminal/output", req.clone());
        assert_eq!(output["result"]["exitStatus"]["exitCode"], 0);
        assert_eq!(output["result"]["truncated"], true);
        assert!(output["result"]["output"].as_str().unwrap().len() <= 32);
        assert!(output["result"]["output"]
            .as_str()
            .unwrap()
            .contains("literal & text"));
        assert!(self.call("terminal/release", req.clone())["result"].is_object());
        assert_eq!(self.call("terminal/output", req)["error"]["code"], -32002);
        let created = self.call("terminal/create", launch("long"));
        assert!(created["result"].is_object(), "{created}");
        let id = created["result"]["terminalId"].as_str().unwrap().to_owned();
        let req = json!({"sessionId":s,"terminalId":id});
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !cwd.join("heartbeat").is_file() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            self.call(
                "terminal/kill",
                json!({"sessionId":"wrong","terminalId":id})
            )["error"]["code"],
            -32602
        );
        assert!(self.call("terminal/kill", req.clone())["result"].is_object());
        assert!(self.call("terminal/release", req)["result"].is_object());
        let beat = fs::metadata(cwd.join("heartbeat")).unwrap().len();
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(fs::metadata(cwd.join("heartbeat")).unwrap().len(), beat);
        let mut retained = Vec::new();
        for _ in 0..4 {
            let v = self.call("terminal/create", launch("echo"));
            retained.push(
                v["result"]["terminalId"]
                    .as_str()
                    .expect("terminal allocation")
                    .to_owned(),
            );
        }
        assert_eq!(
            self.call("terminal/create", launch("echo"))["error"]["code"],
            -32602
        );
        for id in retained {
            assert!(
                self.call("terminal/release", json!({"sessionId":s,"terminalId":id}))["result"]
                    .is_object()
            );
        }
    }
}
pub fn run() {
    match std::env::var("PYLON_FAKE_HOST_SCENARIO").unwrap().as_str() {
        "auth-companion" => {
            use std::io::IsTerminal;
            fs::write(
                "auth-proof.json",
                serde_json::to_vec(&json!({
                    "argv":std::env::args().skip(1).collect::<Vec<_>>(),
                    "env":std::env::var("FIXTURE_AUTH_OVERLAY").unwrap(),
                    "input":io::stdin().is_terminal(),"output":io::stdout().is_terminal(),
                }))
                .unwrap(),
            )
            .unwrap();
            if std::env::var("FIXTURE_AUTH_RESULT").ok().as_deref() == Some("failed") {
                std::process::exit(19);
            }
            return;
        }
        "echo" => {
            fs::write("ran.txt", "ok").unwrap();
            println!(
                "{} {}",
                "0123456789".repeat(12),
                std::env::args().skip(1).collect::<Vec<_>>().join("|")
            );
            return;
        }
        "long" => {
            let mut child = Command::new(std::env::current_exe().unwrap())
                .env("PYLON_FAKE_HOST_SCENARIO", "heartbeat")
                .spawn()
                .unwrap();
            let _ = child.wait();
            return;
        }
        "heartbeat" => {
            let mut file = fs::File::create("heartbeat").unwrap();
            for _ in 0..250 {
                file.write_all(b".").unwrap();
                file.flush().unwrap();
                std::thread::sleep(Duration::from_millis(40));
            }
            return;
        }
        _ => {}
    }
    std::panic::set_hook(Box::new(|info| {
        let _ = fs::write("fixture-error.txt", info.to_string());
    }));
    let mut peer = Peer {
        input: io::stdin().lock(),
        seq: 0,
    };
    let scenario = std::env::var("PYLON_FAKE_HOST_SCENARIO").unwrap();
    let mut pending = Value::Null;
    while let Some(f) = peer.read() {
        let id = &f["id"];
        let result = match f["method"].as_str() {
            Some("initialize") => {
                let caps = &f["params"]["clientCapabilities"];
                if scenario == "auth-wire" {
                    assert_eq!(caps["auth"]["terminal"], true);
                    let auth = |id: &str, outcome: &str| {
                        json!({"type":"terminal","id":id,"name":id,
                        "args":["two words","","slash end\\","quo\"te","literal & text"],
                        "env":{"PYLON_FAKE_HOST_SCENARIO":"auth-companion","FIXTURE_AUTH_OVERLAY":"method","FIXTURE_AUTH_RESULT":outcome}})
                    };
                    emit(
                        json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":1,"agentCapabilities":{},"authMethods":[auth("fail","failed"),auth("login","ok")]}}),
                    );
                    continue;
                }
                if scenario == "disabled" {
                    assert!(caps.get("fs").is_none() && caps.get("terminal").is_none());
                } else {
                    assert_eq!(caps["fs"]["writeTextFile"], true);
                    assert_eq!(caps["terminal"], true);
                }
                assert!(caps["elicitation"]["form"].is_object());
                json!({"protocolVersion":1,"agentCapabilities":{}})
            }
            Some("session/new") => {
                if scenario == "auth-wire" {
                    let mut calls = fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open("session-new-count")
                        .unwrap();
                    calls.write_all(b".").unwrap();
                    if !Path::new("auth-proof.json").exists() {
                        emit(
                            json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"Authentication required"}}),
                        );
                        continue;
                    }
                }
                if scenario == "wire" {
                    let form = json!({"mode":"form","requestId":id,"message":"Setup form","requestedSchema":{"type":"object","properties":{}}});
                    assert_eq!(
                        peer.call("elicitation/create", form)["result"]["action"],
                        "cancel"
                    );
                }
                json!({"sessionId":"host-session"})
            }
            Some("session/prompt") => {
                let cwd = std::env::current_dir().unwrap();
                match scenario.as_str() {
                    "disabled" => {
                        assert_eq!(peer.call("fs/write_text_file",json!({"sessionId":"host-session","path":cwd.join("must-not-exist"),"content":"no"}))["error"]["code"],-32601);
                        assert_eq!(
                            peer.call(
                                "terminal/create",
                                json!({"sessionId":"host-session","command":"absent"})
                            )["error"]["code"],
                            -32601
                        );
                    }
                    "cancel" | "shutdown" => {
                        let launch = json!({"sessionId":"host-session","command":std::env::current_exe().unwrap(),"env":[{"name":"PYLON_FAKE_HOST_SCENARIO","value":"long"}]});
                        assert!(peer.call("terminal/create", launch)["result"]["terminalId"]
                            .is_string());
                        let deadline = std::time::Instant::now() + Duration::from_secs(8);
                        while !cwd.join("heartbeat").is_file() {
                            assert!(std::time::Instant::now() < deadline);
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        emit(
                            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"host-session","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"tree running"}}}}),
                        );
                        pending = id.clone();
                        continue;
                    }
                    _ => peer.exercise(&cwd, id.clone()),
                }
                fs::write(cwd.join("wire-ok"), "ok").unwrap();
                json!({"stopReason":"end_turn"})
            }
            Some("session/cancel") => {
                emit(json!({"jsonrpc":"2.0","id":pending,"result":{"stopReason":"cancelled"}}));
                continue;
            }
            Some("authenticate") if scenario == "auth-wire" => {
                panic!("Terminal authentication must not call authenticate")
            }
            Some("session/close") => json!({}),
            _ => continue,
        };
        emit(json!({"jsonrpc":"2.0","id":id,"result":result}));
    }
}
