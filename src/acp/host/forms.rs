use super::{HostField, HostForm, WireError};
use pylon_acp::{plan_policy, question_policy as questions};
use serde_json::{Value, json};

pub(super) enum Interaction {
    Questions {
        pi: bool,
        specs: Vec<questions::QuestionSpec>,
    },
    Plan,
    Elicit(Value),
    Url {
        id: String,
        url: String,
    },
}

fn field(key: &str, label: &str) -> HostField {
    HostField {
        key: key.into(),
        label: label.into(),
        description: String::new(),
        options: vec![],
        multi: false,
        secret: false,
        required: false,
        input: true,
    }
}
fn actions(entries: &[(&str, &str)]) -> Vec<(String, String)> {
    entries
        .iter()
        .map(|(v, l)| (v.to_string(), l.to_string()))
        .collect()
}

impl Interaction {
    pub fn parse(method: &str, params: &Value) -> Result<(Self, HostForm), WireError> {
        let mut form = HostForm {
            request: 0,
            url: None,
            title: String::new(),
            fields: vec![],
            actions: vec![],
        };
        let interaction = match method {
            "_x.ai/ask_user_question" | "pi/select_ask" => {
                let specs =
                    questions::parse_questions(params).map_err(|e| WireError::invalid(&e))?;
                questions::validate_specs(&specs).map_err(|e| WireError::invalid(&e))?;
                let pi = method == "pi/select_ask";
                form.title = "Agent 提问".into();
                for spec in &specs {
                    let mut f = field(&spec.id, &spec.question);
                    f.description = spec.header.clone();
                    f.multi = spec.multi_select;
                    f.secret = spec.is_secret;
                    f.required = true;
                    f.options = spec
                        .options
                        .iter()
                        .map(|o| {
                            (
                                o.label.clone(),
                                if o.description.is_empty() {
                                    o.label.clone()
                                } else {
                                    format!("{} — {}", o.label, o.description)
                                },
                            )
                        })
                        .collect();
                    form.fields.push(f);
                }
                form.actions = actions(&[("accept", "提交回答"), ("cancel", "跳过")]);
                Self::Questions { pi, specs }
            }
            "_x.ai/exit_plan_mode" => {
                let (plan, _) = plan_policy::parse_exit_plan_request(params)
                    .map_err(|e| WireError::invalid(&e))?;
                form.title = format!("批准执行计划？\n{plan}");
                form.fields.push(field("feedback", "反馈"));
                form.actions = actions(&[
                    ("approved", "批准执行"),
                    ("keep_planning", "继续规划"),
                    ("abandoned", "放弃计划"),
                ]);
                Self::Plan
            }
            "elicitation/create" if params["mode"] == "url" => {
                let id = params["elicitationId"]
                    .as_str()
                    .filter(|id| !id.is_empty() && id.len() <= 256)
                    .ok_or_else(|| WireError::invalid("invalid elicitationId"))?;
                let raw = params["url"]
                    .as_str()
                    .filter(|s| s.len() <= 8192 && !s.chars().any(char::is_control))
                    .ok_or_else(|| WireError::invalid("invalid elicitation URL"))?;
                let url = url::Url::parse(raw)
                    .map_err(|_| WireError::invalid("invalid elicitation URL"))?;
                if !matches!(url.scheme(), "http" | "https")
                    || url.host().is_none()
                    || !url.username().is_empty()
                    || url.password().is_some()
                {
                    return Err(WireError::invalid(
                        "elicitation URL must be HTTP(S) without userinfo",
                    ));
                }
                form.title = params["message"]
                    .as_str()
                    .ok_or_else(|| WireError::invalid("missing elicitation message"))?
                    .to_owned();
                let url = String::from(url);
                form.url = Some(url.clone());
                form.actions = actions(&[
                    ("accept", "打开链接"),
                    ("decline", "拒绝"),
                    ("cancel", "取消"),
                ]);
                Self::Url {
                    id: id.to_owned(),
                    url,
                }
            }
            "elicitation/create" => {
                if params.get("mode").is_some_and(|m| m != "form") {
                    return Err(WireError::invalid("only form elicitation is supported"));
                }
                form.title = params["message"]
                    .as_str()
                    .unwrap_or("Agent 请求填写表单")
                    .to_owned();
                let schema = params
                    .get("requestedSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type":"object","properties":{}}));
                if !schema.is_object() || schema.get("type").is_some_and(|t| t != "object") {
                    return Err(WireError::invalid("elicitation schema must be an object"));
                }
                let props = schema["properties"].as_object().ok_or_else(|| {
                    WireError::invalid("elicitation properties must be an object")
                })?;
                if props.len() > 32 {
                    return Err(WireError::invalid("too many elicitation fields"));
                }
                for (key, prop) in props {
                    let mut f = field(key, prop["title"].as_str().unwrap_or(key));
                    f.description = prop["description"].as_str().unwrap_or_default().into();
                    f.required = schema["required"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v == key));
                    f.secret = prop["format"] == "password"
                        || prop.pointer("/_meta/codex/isSecret") == Some(&Value::Bool(true))
                        || prop["writeOnly"] == true;
                    let kind = prop["type"].as_str().unwrap_or("string");
                    if !matches!(kind, "array" | "boolean" | "string" | "integer" | "number") {
                        return Err(WireError::invalid("unsupported elicitation field type"));
                    }
                    f.multi = kind == "array";
                    let item = if f.multi { &prop["items"] } else { prop };
                    f.options = options(item)?;
                    if kind == "boolean" {
                        f.options = actions(&[("true", "是"), ("false", "否")]);
                    }
                    if f.multi && f.options.is_empty() {
                        return Err(WireError::invalid(
                            "array elicitation requires selectable options",
                        ));
                    }
                    f.input = f.options.is_empty();
                    form.fields.push(f);
                }
                form.actions =
                    actions(&[("accept", "提交"), ("decline", "拒绝"), ("cancel", "取消")]);
                Self::Elicit(schema)
            }
            _ => return Err(WireError::unknown()),
        };
        Ok((interaction, form))
    }

    pub fn cancelled(&self) -> Value {
        match self {
            Self::Plan => plan_policy::approval_response("keep_planning", ""),
            Self::Elicit(_) | Self::Url { .. } => json!({"action":"cancel"}),
            Self::Questions { pi: true, .. } => json!({"cancelled":true}),
            Self::Questions { pi: false, .. } => json!({"outcome":"skip_interview"}),
        }
    }

    pub fn answer(&self, action: &str, values: &Value) -> Result<Value, WireError> {
        match self {
            Self::Plan if matches!(action, "approved" | "keep_planning" | "abandoned") => {
                Ok(plan_policy::approval_response(
                    action,
                    values["feedback"].as_str().unwrap_or_default(),
                ))
            }
            Self::Elicit(_) | Self::Url { .. } if matches!(action, "decline" | "cancel") => {
                Ok(json!({"action":action}))
            }
            Self::Elicit(schema) if action == "accept" => {
                let fields = values
                    .as_object()
                    .ok_or_else(|| WireError::invalid("expected elicitation fields"))?;
                let props = schema["properties"].as_object().unwrap();
                let mut content = serde_json::Map::new();
                for (k, v) in fields {
                    let prop = props
                        .get(k)
                        .ok_or_else(|| WireError::invalid("unknown elicitation field"))?;
                    content.insert(k.clone(), typed_value(prop, v)?);
                }
                if schema["required"].as_array().is_some_and(|required| {
                    required
                        .iter()
                        .any(|r| !r.as_str().is_some_and(|key| content.contains_key(key)))
                }) {
                    return Err(WireError::invalid("missing required elicitation field"));
                }
                Ok(json!({"action":"accept","content":content}))
            }
            Self::Questions { .. } if action == "cancel" => Ok(self.cancelled()),
            Self::Questions { pi, specs } if action == "accept" => {
                let mut answers = Vec::new();
                for spec in specs {
                    let value = &values[&spec.id];
                    let selected = if spec.multi_select {
                        value
                            .as_array()
                            .and_then(|v| v.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
                    } else {
                        value.as_str().map(|s| vec![s])
                    }
                    .ok_or_else(|| WireError::invalid("missing question answer"))?;
                    if selected.is_empty()
                        || selected.len() > spec.options.len() + 1
                        || selected.iter().any(|s| {
                            s.trim().is_empty()
                                || s.chars().count() > questions::MAX_QUESTION_TEXT_CHARS
                        })
                    {
                        return Err(WireError::invalid("invalid question answer"));
                    }
                    answers.push(questions::QuestionAnswerItem {
                        question_id: spec.id.clone(),
                        labels: selected.into_iter().map(str::to_owned).collect(),
                    });
                }
                let result = questions::build_outcome(
                    specs,
                    &questions::QuestionAnswer {
                        answers,
                        declined: false,
                    },
                );
                if *pi {
                    return result
                        .answers
                        .first()
                        .and_then(|a| a.selected.first())
                        .map(|id| json!({"optionId":id}))
                        .ok_or_else(|| WireError::invalid("empty pi answer"));
                }
                let map: serde_json::Map<String, Value> = result
                    .answers
                    .into_iter()
                    .map(|a| {
                        let v = if a.multi_select {
                            json!(a.selected)
                        } else {
                            json!(a.selected.first())
                        };
                        (a.question, v)
                    })
                    .collect();
                Ok(json!({"outcome":"accepted","answers":map,"partial_answers":{}}))
            }
            _ => Err(WireError::invalid("unsupported interaction action")),
        }
    }
}

fn options(prop: &Value) -> Result<Vec<(String, String)>, WireError> {
    let Some(items) = prop
        .get("enum")
        .or_else(|| prop.get("oneOf"))
        .or_else(|| prop.get("anyOf"))
    else {
        return Ok(vec![]);
    };
    let items = items
        .as_array()
        .filter(|a| a.len() <= 256)
        .ok_or_else(|| WireError::invalid("invalid elicitation option list"))?;
    items
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let id = v
                .as_str()
                .or_else(|| v["const"].as_str())
                .ok_or_else(|| WireError::invalid("invalid elicitation option"))?;
            let label = v["title"]
                .as_str()
                .or_else(|| prop["enumNames"].get(i).and_then(Value::as_str))
                .unwrap_or(id);
            Ok((id.into(), label.into()))
        })
        .collect()
}
fn typed_value(prop: &Value, v: &Value) -> Result<Value, WireError> {
    let bad = || WireError::invalid("value does not match the elicitation schema");
    let text = v.as_str().unwrap_or_default();
    match prop["type"].as_str().unwrap_or("string") {
        "boolean" => match (v.as_bool(), text) {
            (Some(b), _) => Ok(b.into()),
            (_, "true") => Ok(true.into()),
            (_, "false") => Ok(false.into()),
            _ => Err(bad()),
        },
        kind @ ("integer" | "number") => {
            let n = if v.is_number() {
                v.clone()
            } else {
                serde_json::from_str::<Value>(text).map_err(|_| bad())?
            };
            let number = n.as_f64().ok_or_else(bad)?;
            if kind == "integer" && !n.is_i64() && !n.is_u64()
                || prop["minimum"].as_f64().is_some_and(|m| number < m)
                || prop["maximum"].as_f64().is_some_and(|m| number > m)
            {
                return Err(bad());
            }
            Ok(n)
        }
        "array" => {
            let a = v.as_array().ok_or_else(bad)?;
            let choices = options(&prop["items"])?;
            if a.len() > choices.len()
                || prop["minItems"]
                    .as_u64()
                    .is_some_and(|n| (a.len() as u64) < n)
                || prop["maxItems"]
                    .as_u64()
                    .is_some_and(|n| a.len() as u64 > n)
            {
                return Err(bad());
            }
            let mut seen = std::collections::HashSet::new();
            if a.iter().any(|x| {
                !x.as_str()
                    .is_some_and(|s| seen.insert(s) && choices.iter().any(|(id, _)| s == id))
            }) {
                return Err(bad());
            }
            Ok(v.clone())
        }
        "string" => {
            let text = v.as_str().ok_or_else(bad)?;
            let size = text.chars().count() as u64;
            let choices = options(prop)?;
            if prop["minLength"].as_u64().is_some_and(|n| size < n)
                || prop["maxLength"].as_u64().is_some_and(|n| size > n)
                || !choices.is_empty() && !choices.iter().any(|(id, _)| id == text)
            {
                return Err(bad());
            }
            Ok(text.into())
        }
        _ => Err(bad()),
    }
}
