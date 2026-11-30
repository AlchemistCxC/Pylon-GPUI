//! Materialize clipboard images for ACP's path-based prompt attachments.

use std::path::{Path, PathBuf};
use tauri::ipc::{InvokeBody, Request};
use tokio::io::AsyncWriteExt;

#[tauri::command]
pub(crate) async fn cache_clipboard_image(
    webview: tauri::Webview,
    state: tauri::State<'_, crate::AppState>,
    request: Request<'_>,
) -> Result<PathBuf, String> {
    if webview.label() != "main" {
        return Err("只能从主输入区粘贴图片".into());
    }
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err("需要图片字节".into());
    };
    let dirs = state.data_dirs().map_err(|e| e.to_string())?;
    write_clipboard_image(&crate::paths::clipboard_attachment_dir(dirs), bytes).await
}

async fn write_clipboard_image(directory: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    if bytes.len() as u64 > pylon_core::agent_config::DEFAULT_MAX_ATTACHMENT_BYTES {
        return Err("单张粘贴图片最大为 10 MiB".into());
    }
    let extension = match infer::get(bytes).map(|kind| kind.mime_type()) {
        Some("image/png") => "png",
        Some("image/jpeg") => "jpg",
        Some("image/gif") => "gif",
        Some("image/webp") => "webp",
        _ => return Err("支持粘贴 PNG、JPEG、GIF 和 WebP 图片".into()),
    };
    tokio::fs::create_dir_all(directory)
        .await
        .map_err(|e| e.to_string())?;
    let name = format!(
        "paste-{}-{:016x}.{extension}",
        crate::time::Timestamp::now(),
        rand::random::<u64>()
    );
    let path = directory.join(name);
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .await
        .map_err(|e| e.to_string())?;
    let result = async {
        file.write_all(bytes).await?;
        file.flush().await
    }
    .await;
    if let Err(error) = result {
        drop(file);
        let _ = tokio::fs::remove_file(path).await;
        return Err(error.to_string());
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn clipboard_paths_are_unique_and_use_the_detected_format() {
        let root = crate::test_utils::unique_temp("clipboard");
        let png = b"\x89PNG\r\n\x1a\n";
        let (one, two) = tokio::try_join!(
            write_clipboard_image(&root, png),
            write_clipboard_image(&root, png)
        )
        .unwrap();
        assert_ne!(one, two);
        assert_eq!(one.parent(), Some(root.as_path()));
        assert!(one
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("paste-"));
        assert_eq!(one.extension().unwrap(), "png");
        assert_eq!(tokio::fs::read(one).await.unwrap(), png);
        tokio::fs::remove_dir_all(root).await.unwrap();
    }

    #[tokio::test]
    async fn unsupported_or_oversize_input_never_creates_the_cache() {
        let root = crate::test_utils::unique_temp("invalid-clipboard");
        let oversized =
            vec![0; pylon_core::agent_config::DEFAULT_MAX_ATTACHMENT_BYTES as usize + 1];
        for bytes in [&b"not an image"[..], &oversized] {
            assert!(write_clipboard_image(&root, bytes).await.is_err());
        }
        assert!(!root.exists());
    }
}
