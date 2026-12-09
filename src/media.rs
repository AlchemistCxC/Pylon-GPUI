use crate::model::Agent;
use serde_json::{Value, json};
use std::path::PathBuf;

/// Prepare selected files off the UI thread. The session validates content capabilities before sending.
pub fn prompt(text: String, files: &[PathBuf], agent: &Agent) -> Result<Vec<Value>, String> {
    let paths = files
        .iter()
        .map(|path| {
            path.to_str()
                .map(str::to_owned)
                .ok_or_else(|| "附件路径无法表示为 UTF-8".to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    pylon_acp::prompt_blocks(
        text,
        &paths,
        agent.definition().protocol().attachment_limits(),
    )
}

pub fn resource_link(uri: &str, name: &str) -> Result<Value, String> {
    let parsed = url::Url::parse(uri.trim()).map_err(|_| "请输入绝对资源 URI".to_string())?;
    let title = if name.trim().is_empty() {
        parsed.as_str()
    } else {
        name.trim()
    };
    Ok(json!({"type":"resource_link","uri":parsed.as_str(),"name":title}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resource_links_retain_uri_and_label_without_opening_anything() {
        assert!(resource_link("local path", "x").is_err());
        assert_eq!(
            resource_link("https://example.org/a", "标题").unwrap(),
            json!({"type":"resource_link","uri":"https://example.org/a","name":"标题"})
        );
    }
    #[test]
    fn audio_file_is_a_typed_block_and_non_files_fail() {
        let tmp = tempfile::tempdir().unwrap();
        let wav = tmp.path().join("sound.wav");
        std::fs::write(&wav, b"RIFF\x24\x00\x00\x00WAVEfmt ").unwrap();
        let a = Agent::stdio("test", "name", "unused");
        let blocks = prompt("note".into(), &[wav], &a).unwrap();
        assert_eq!(blocks[1]["type"], "audio");
        assert!(blocks[1]["data"].is_string());
        assert!(prompt("".into(), &[tmp.path().to_owned()], &a).is_err());
    }
}
