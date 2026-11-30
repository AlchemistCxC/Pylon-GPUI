use super::*;

impl FakeAgent {
    pub(super) fn gpui_reply(&mut self, request: &Value, out: &mut impl Write) -> Flow {
        if request["id"] == "prediction-fs" {
            if let Some(id) = self
                .pending_prompt
                .take()
                .filter(|_| request["error"]["code"] == -32601)
            {
                Self::write_frame(
                    out,
                    &Self::response(&id, Some(json!({"stopReason":"end_turn"})), None),
                );
            }
        } else if let Some(id) = self
            .pending_prompt
            .take()
            .filter(|_| request["id"] == "auth-callback")
        {
            if request.get("error").is_some() {
                self.seen.push("authenticated".into());
                Self::write_frame(out, &Self::response(&id, Some(json!({})), None));
            }
        }
        Flow::Continue
    }

    pub(super) fn gpui_session(
        &mut self,
        method: &str,
        id: &Value,
        params: &Value,
        out: &mut impl Write,
    ) -> Flow {
        let response = match method {
            "initialize" => {
                json!({"protocolVersion":1,"agentInfo":{"name":"session-fixture","version":"1"},"authMethods":[{"id":"local","name":"Local fixture"}],
                "agentCapabilities":{"loadSession":true,"sessionCapabilities":{"list":{},"fork":{},"delete":{},"resume":{}},
                "promptCapabilities":{"image":true,"audio":true,"embeddedContext":true},"mcpCapabilities":{"http":true}}})
            }
            "authenticate" => {
                self.pending_prompt = Some(id.clone());
                Self::write_frame(
                    out,
                    &json!({"jsonrpc":"2.0","id":"auth-callback","method":"_fixture/unsupported","params":{}}),
                );
                return Flow::Continue;
            }
            "session/new" | "session/load" | "session/resume" => {
                if self.config.scenario == "gpui-auth"
                    && !self.seen.iter().any(|s| s == "authenticated")
                {
                    Self::write_frame(
                        out,
                        &Self::response(
                            id,
                            None,
                            Some(json!({"code":-32000,"message":"Authentication required"})),
                        ),
                    );
                    return Flow::Continue;
                }
                if self.config.scenario == "gpui-resume-fallback" && method == "session/resume" {
                    Self::write_frame(
                        out,
                        &Self::response(
                            id,
                            None,
                            Some(json!({"code":-32601,"message":"method missing"})),
                        ),
                    );
                    return Flow::Continue;
                }
                let sid = params["sessionId"].as_str().unwrap_or("new-id");
                if sid == "early-metadata" {
                    self.emit_update(out,sid,json!({"sessionUpdate":"available_commands_update","availableCommands":[{"name":"early","description":"before reply"}]}));
                }
                if method == "session/load" {
                    self.emit_update(out,sid,json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"old user"}}));
                    self.emit_update(out, sid, Self::chunk_update("old assistant"));
                    if sid == "large-load" {
                        for n in 0..5000 {
                            self.emit_update(out, sid, Self::chunk_update(&n.to_string()));
                        }
                    }
                }
                if sid == "failed-load" {
                    Self::write_frame(
                        out,
                        &Self::response(
                            id,
                            None,
                            Some(json!({"code":-32002,"message":"not found"})),
                        ),
                    );
                    return Flow::Continue;
                }
                json!({"sessionId":sid, "modes":{"currentModeId":"basic","availableModes":[{"id":"basic","name":"Basic"},{"id":"edit","name":"Edit"}]},
                    "models":{"currentModelId":"small","availableModels":[{"modelId":"small","name":"Small"},{"modelId":"large","name":"Large"}]},
                    "configOptions":[{"id":"model","category":"model","type":"select","currentValue":"small","options":[{"value":"small","name":"Small"},{"value":"large","name":"Large"}]},{"id":"think","type":"boolean","currentValue":false}]})
            }
            "session/list" if params["cursor"] == "next" => {
                json!({"sessions":[{"sessionId":"page-b","cwd":params["cwd"]}]})
            }
            "session/list" => {
                json!({"sessions":[{"sessionId":"page-a","cwd":params["cwd"]}],"nextCursor":"next"})
            }
            "session/fork" => json!({"sessionId":"child-id"}),
            "session/set_config_option" => {
                json!({"configOptions":[{"id":"model","category":"model","type":"select","currentValue":"large","options":[{"value":"large","name":"Large"}]},{"id":"think","type":"boolean","currentValue":params["value"]}]})
            }
            "session/prompt" => {
                let sid = params["sessionId"].as_str().unwrap_or("new-id");
                if sid == "child-id" {
                    if params["prompt"][0]["text"] == "wait" {
                        return Flow::Continue;
                    }
                    self.emit_update(out,sid,json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Draft only"}}));
                    self.pending_prompt = Some(id.clone());
                    Self::write_frame(
                        out,
                        &json!({"jsonrpc":"2.0","id":"prediction-fs","method":"fs/read_text_file","params":{"sessionId":sid,"path":"fixture-never-opened"}}),
                    );
                    return Flow::Continue;
                }
                for update in [
                    json!({"sessionUpdate":"plan","entries":[{"content":"next","status":"pending","priority":"medium"}]}),
                    json!({"sessionUpdate":"available_commands_update","availableCommands":[{"name":"test","description":"Fixture"}]}),
                    json!({"sessionUpdate":"tool_call","toolCallId":"t1","title":"Read","rawInput":{"path":"a.rs"},"status":"in_progress"}),
                    json!({"sessionUpdate":"tool_call_update","toolCallId":"t1","locations":[{"path":"a.rs","line":1}],"rawOutput":{"ok":true},"status":"completed"}),
                    json!({"sessionUpdate":"usage_update","used":9,"size":64}),
                    json!({"sessionUpdate":"session_info_update","title":"Test session"}),
                    Self::chunk_update("answer"),
                ] {
                    self.emit_update(out, sid, update);
                }
                json!({"stopReason":"max_tokens"})
            }
            _ => json!({}),
        };
        Self::write_frame(out, &Self::response(id, Some(response), None));
        Flow::Continue
    }
}
