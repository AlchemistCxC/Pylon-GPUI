//! Read-only Claude Code transcript discovery and explicit offline snapshot import.
use crate::archive::{self, Header, Row};
use pylon_agent_history::{
    CLAUDE_CODE_PROJECTS_DIR, ClaudeCodeParser, ExternalEvent, ExternalSessionSummary,
    TranscriptSegment,
};
use serde_json::Value;
use std::fmt::Write;
use std::path::{Path, PathBuf};

const PREFIX: &str = "external:claude-code:";

#[derive(Clone)]
pub(crate) struct Candidate {
    pub summary: ExternalSessionSummary,
    segment: TranscriptSegment,
}

pub(crate) fn default_root() -> Result<PathBuf, String> {
    pylon_foundations::home::home_dir()
        .map(|home| home.join(CLAUDE_CODE_PROJECTS_DIR))
        .ok_or_else(|| "找不到主目录，请选择 Claude Code 的 projects 目录".into())
}

pub(crate) fn scan(root: &Path) -> Result<Vec<Candidate>, String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("无法打开 Claude Code 的 projects 目录：{e}"))?;
    // Surface a bad or inaccessible selected root; the parser tolerates
    // individual incomplete source files within the directory.
    std::fs::read_dir(&root).map_err(|e| format!("无法读取 Claude Code 的 projects 目录：{e}"))?;
    let segments = ClaudeCodeParser
        .discover_segments(&root)
        .map_err(|e| e.to_string())?;
    Ok(segments
        .into_iter()
        .rev()
        .map(|(segment, summary)| Candidate { segment, summary })
        .collect())
}

pub(crate) fn is_snapshot(key: &str) -> bool {
    key.starts_with(PREFIX)
}

// '#' belongs to the archive copy suffix. Escape it and '%' injectively so
// imported IDs never collide with the forced copies of another source ID.
fn key(id: &str) -> String {
    format!("{PREFIX}{}", id.replace('%', "%25").replace('#', "%23"))
}

pub(crate) fn import(candidate: &Candidate, force: bool) -> Result<bool, String> {
    import_into(&crate::model::data_dir()?, candidate, force)
}

fn import_into(root: &Path, candidate: &Candidate, force: bool) -> Result<bool, String> {
    let summary = &candidate.summary;
    let key = key(&summary.external_id);
    if !force && archive::contains_snapshot(root, &key)? {
        return Ok(false);
    }
    // The handle verifies the exact byte range seen during the preview,
    // including a same-size rewrite with a restored mtime.
    let record = candidate
        .segment
        .read(&summary.external_id)
        .map_err(|e| format!("无法读取所选历史，请重新扫描：{e}"))?;
    let h = Header {
        key,
        agent: record.summary.agent_id,
        identity: None,
        remote: None,
        cwd: candidate
            .segment
            .path()
            .parent()
            .ok_or("项目历史文件缺少父目录")?
            .to_owned(),
        title: record.summary.title.unwrap_or(record.summary.external_id),
        draft: String::new(),
    };
    let rows = record.events.into_iter().map(transcript_row).collect();
    archive::import_snapshot(root, h, rows, force)
}

fn transcript_row(mut event: ExternalEvent) -> Row {
    let mut update = event.payload["update"].take();
    let kind = update["sessionUpdate"].as_str().unwrap_or("");
    let role = match kind {
        "user_message_chunk" => "user",
        "agent_message_chunk" => "assistant",
        "agent_thought_chunk" => "thought",
        "tool_call" | "tool_call_update" => "tool",
        _ => "notice",
    };
    let text = match kind {
        "user_message_chunk" | "agent_message_chunk" | "agent_thought_chunk" => {
            match update["content"]["text"].take() {
                Value::String(text) => text,
                _ => String::new(),
            }
        }
        "tool_call" | "tool_call_update" => {
            let title = update["title"].as_str().unwrap_or("工具结果");
            let mut text = format!("{title}  {}", event.occurred_at);
            if let Some(status) = update["status"].as_str() {
                text.push_str(match status {
                    "completed" => " · 已完成",
                    "failed" => " · 失败",
                    other => other,
                });
            }
            for (key, label) in [
                ("toolCallId", "调用 ID"),
                ("rawInput", "参数"),
                ("rawOutput", "结果"),
            ] {
                if let Some(v) = update.get(key) {
                    append_detail(&mut text, label, v, 0);
                }
            }
            text
        }
        "done" => {
            let mut text = match update["stopReason"].as_str() {
                Some("end_turn") => "回合结束".into(),
                Some("tool_use") => "等待工具结果".into(),
                Some("max_tokens") => "已达到 token 上限".into(),
                Some(reason) => format!("结束原因 · {reason}"),
                None => "回合结束".into(),
            };
            if !event.occurred_at.is_empty() {
                let _ = write!(text, "  {}", event.occurred_at);
            }
            if let Some(v) = update.get("model") {
                append_detail(&mut text, "模型", v, 0);
            }
            if let Some(usage) = update["usage"].as_object() {
                for (k, v) in usage {
                    let label = match k.as_str() {
                        "inputTokens" => "输入 token",
                        "outputTokens" => "输出 token",
                        "cacheReadTokens" => "缓存读取 token",
                        "cacheWriteTokens" => "缓存写入 token",
                        other => other,
                    };
                    append_detail(&mut text, label, v, 0);
                }
            }
            text
        }
        _ => {
            let mut text = event.occurred_at;
            append_detail(&mut text, "事件", &update, 0);
            text
        }
    };
    Row {
        role: role.into(),
        text,
        continuation: false,
    }
}

// Raw tool values are provider-defined. Common text blocks render directly,
// while other argument/result shapes retain their keys and nesting offline.
fn append_detail(text: &mut String, label: &str, value: &Value, level: usize) {
    text.push('\n');
    for _ in 0..level {
        text.push_str("  ");
    }
    text.push_str(label);
    match value {
        Value::Object(map)
            if map.len() == 2 && value["type"] == "text" && value["text"].is_string() =>
        {
            text.push_str(" · ");
            text.push_str(value["text"].as_str().unwrap());
        }
        Value::Object(map) => {
            for (key, v) in map {
                append_detail(text, key, v, level + 1);
            }
        }
        Value::Array(list) => {
            for v in list {
                append_detail(text, "•", v, level + 1);
            }
        }
        Value::String(s) => {
            text.push_str(" · ");
            text.push_str(s);
        }
        Value::Bool(b) => {
            text.push_str(if *b { " · 是" } else { " · 否" });
        }
        Value::Null => text.push_str(" · 无"),
        Value::Number(n) => {
            let _ = write!(text, " · {n}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates/pylon-agent-history/tests/fixtures")
            .join(name)
    }
    #[test]
    fn sealed_import_preserves_roles_tool_payloads_and_usage_while_forks_are_atomic() {
        let db = tempfile::tempdir().unwrap();
        let selected = scan(&fixture("tool-roundtrip")).unwrap().pop().unwrap();
        assert!(!db.path().join("history.sqlite3").exists());
        assert!(import_into(db.path(), &selected, false).unwrap());
        assert!(!import_into(db.path(), &selected, false).unwrap());
        std::thread::scope(|s| {
            let a = s.spawn(|| import_into(db.path(), &selected, true));
            let b = s.spawn(|| import_into(db.path(), &selected, true));
            assert!(a.join().unwrap().unwrap());
            assert!(b.join().unwrap().unwrap());
        });
        let db = archive::connect(db.path()).unwrap();
        let key = key(&selected.summary.external_id);
        assert!(is_snapshot(&key));
        assert_ne!(super::key("foo#2"), format!("{}#2", super::key("foo")));
        assert_ne!(super::key("foo#2"), super::key("foo%232"));
        let count:i64=db.query_row("SELECT count(*) FROM chats WHERE agent='claude-code' AND remote IS NULL AND identity IS NULL",[],|r|r.get(0)).unwrap();
        assert_eq!(count, 3);
        let mut q = db
            .prepare("SELECT role,body FROM messages WHERE chat=? ORDER BY position")
            .unwrap();
        let rows = q
            .query_map([key], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(
            rows.iter().map(|r| r.0.as_str()).collect::<Vec<_>>(),
            ["user", "tool", "notice", "tool", "assistant", "notice"]
        );
        assert!(rows[1].1.contains("Edit") && rows[1].1.contains("file_path · README.md"));
        assert!(
            rows[3].1.contains("已完成")
                && rows[3].1.contains("The file README.md has been updated.")
        );
        assert!(
            rows[5].1.contains("回合结束")
                && rows[5].1.contains("输出 token · 6")
                && rows[5].1.contains("claude-sonnet")
        );
    }

    #[test]
    fn repeated_import_skips_missing_source_but_changed_preview_never_commits() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("archive");
        let root = dir.path().join("projects");
        let project = root.join("demo");
        std::fs::create_dir_all(&project).unwrap();
        let src = std::fs::read_dir(fixture("basic-conversation").join("proj-demo"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let path = project.join("copy.jsonl");
        std::fs::copy(src, &path).unwrap();
        let candidate = scan(&root).unwrap().pop().unwrap();
        assert!(!data.exists());
        assert!(import_into(&data, &candidate, false).unwrap());
        std::fs::write(&path, b"changed").unwrap();
        assert!(import_into(&data, &candidate, true).is_err());
        std::fs::remove_file(path).unwrap();
        assert!(!import_into(&data, &candidate, false).unwrap());
        assert!(scan(&dir.path().join("missing")).is_err());
        assert_eq!(
            archive::connect(&data)
                .unwrap()
                .query_row("SELECT count(*) FROM chats", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
}
