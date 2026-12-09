use super::{
    Catalog,
    config::{self, Document, Entries},
};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

const CATALOG: &str = "agents.json";

pub(crate) fn data_dir() -> Result<PathBuf, String> {
    if let Some(path) = env::var_os("PYLON_GPUI_DATA_DIR") {
        if path.is_empty() {
            return Err("PYLON_GPUI_DATA_DIR 不能为空".into());
        }
        return std::path::absolute(path).map_err(|e| format!("无法定位配置目录：{e}"));
    }
    #[cfg(windows)]
    let base = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(target_os = "macos")]
    let base =
        env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"));
    #[cfg(not(any(windows, target_os = "macos")))]
    let base = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    base.filter(|p| p.is_absolute())
        .map(|base| base.join("Pylon-GPUI"))
        .ok_or_else(|| "找不到用户数据目录；可设置 PYLON_GPUI_DATA_DIR".into())
}

pub(super) fn read_entries(directory: &Path) -> Result<Entries, String> {
    let bytes = match fs::read(directory.join(CATALOG)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Entries::new()),
        Err(e) => return Err(format!("无法读取已保存的 Agent：{e}")),
    };
    config::parse(&bytes, true).map(|doc| doc.agents)
}

pub(super) fn load(directory: &Path) -> Result<Catalog, String> {
    config::materialize(&read_entries(directory)?)
}

fn lock(directory: &Path) -> io::Result<fs::File> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("agents.lock"))?;
    file.lock()?;
    Ok(file)
}

fn save(document: &Document, directory: &Path) -> io::Result<()> {
    // The temp file is private on Unix and inherits the user directory's ACL on Windows.
    let mut file = NamedTempFile::new_in(directory)?;
    {
        let mut writer = io::BufWriter::new(file.as_file_mut());
        serde_json::to_writer_pretty(&mut writer, document)?;
        writer.flush()?;
    }
    file.as_file().sync_all()?;
    file.persist(directory.join(CATALOG))?;
    pylon_foundations::atomic_write::sync_parent(&directory.join(CATALOG))
}

pub(super) fn import(path: &Path, directory: &Path) -> Result<(Catalog, usize), String> {
    let path = std::path::absolute(path).map_err(|e| format!("无法定位 Agent 配置：{e}"))?;
    let base = path.parent().ok_or("Agent 配置缺少父目录")?;
    let bytes = fs::read(&path).map_err(|e| format!("无法读取 Agent 配置：{e}"))?;
    let json = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
    let mut incoming = config::parse(&bytes, json)?.agents;
    let count = incoming.len();
    config::rebase(&mut incoming, base)?;

    // All writers lock the same persistent inode, even when the catalog is atomically replaced.
    // Re-read under this lock so two already-open windows can import disjoint IDs concurrently.
    let _lock = lock(directory).map_err(|e| format!("无法锁定 Agent 目录：{e}"))?;
    let mut agents = read_entries(directory)?;
    config::materialize(&agents)?;
    if incoming.values().any(|v| v["default"] == true) {
        for old in agents.values_mut().filter(|v| v["default"] == true) {
            old["default"] = false.into();
        }
    }
    agents.extend(incoming);
    let catalog = config::materialize(&agents)?;
    if count != 0 {
        save(&Document { agents }, directory).map_err(|e| format!("无法保存导入的 Agent：{e}"))?;
    }
    Ok((catalog, count))
}

pub(super) fn change(
    directory: &Path,
    id: &str,
    expected: Option<&serde_json::Value>,
    replacement: Option<serde_json::Value>,
) -> Result<Catalog, String> {
    let _lock = lock(directory).map_err(|e| format!("无法锁定 Agent 目录：{e}"))?;
    let mut entries = read_entries(directory)?;
    if entries.get(id) != expected {
        return Err("配置已被其他窗口修改，请重新打开后编辑".into());
    }
    match replacement {
        Some(value) => {
            if value["default"] == true {
                for old in entries.values_mut().filter(|v| v["default"] == true) {
                    old["default"] = false.into();
                }
            }
            entries.insert(id.to_owned(), value);
        }
        None => {
            entries.remove(id);
        }
    }
    let catalog = config::materialize(&entries)?;
    save(&Document { agents: entries }, directory)
        .map_err(|e| format!("无法保存 Agent 配置：{e}"))?;
    Ok(catalog)
}
