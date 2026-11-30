use cap_std::{
    ambient_authority,
    fs::{Dir, OpenOptions},
};
use pylon_acp::fs_policy::{MAX_FILE_SIZE_BYTES, MAX_READ_RESPONSE_BYTES, MAX_WRITE_BYTES};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
};

use super::WireError;

pub(super) struct Workspace {
    dir: Dir,
    absolute: PathBuf,
    canonical: PathBuf,
}
impl Workspace {
    pub fn new(path: &Path) -> Result<Self, String> {
        let absolute = std::path::absolute(path).map_err(|e| e.to_string())?;
        let canonical = std::fs::canonicalize(&absolute).map_err(|e| e.to_string())?;
        let dir =
            Dir::open_ambient_dir(&canonical, ambient_authority()).map_err(|e| e.to_string())?;
        Ok(Self {
            dir,
            absolute,
            canonical,
        })
    }
    pub fn relative<'a>(&self, path: &'a Path) -> Result<&'a Path, WireError> {
        if path.is_absolute() {
            path.strip_prefix(&self.absolute)
                .or_else(|_| path.strip_prefix(&self.canonical))
                .map_err(|_| WireError::invalid("sandbox: path is outside the workspace"))
        } else {
            Ok(path)
        }
    }
    pub fn cwd(&self, requested: Option<&Path>) -> Result<PathBuf, WireError> {
        let path = requested.unwrap_or(Path::new("."));
        let rel = self.relative(path)?;
        if rel.as_os_str().is_empty() || rel == Path::new(".") {
            return Ok(self.canonical.clone());
        }
        let canonical = self.dir.canonicalize(rel).map_err(|e| io_error(e, path))?;
        if !self
            .dir
            .metadata(&canonical)
            .map_err(|e| io_error(e, path))?
            .is_dir()
        {
            return Err(WireError::invalid("terminal cwd is not a directory"));
        }
        Ok(self.canonical.join(canonical))
    }
    pub fn access(&self, method: &str, params: Value) -> Result<Value, WireError> {
        let path = Path::new(
            params["path"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| WireError::invalid("missing filesystem path"))?,
        );
        let rel = self.relative(path)?;
        let meta = self.dir.metadata(rel);
        if meta.is_ok_and(|info| !info.is_file()) {
            return Err(WireError::invalid("only regular files are supported"));
        }
        if method == "fs/write_text_file" {
            let content = params["content"]
                .as_str()
                .ok_or_else(|| WireError::invalid("missing file content"))?;
            if content.len() > MAX_WRITE_BYTES {
                return Err(WireError::invalid("write content exceeds maximum size"));
            }
            let mut options = OpenOptions::new();
            options.create(true).write(true);
            #[cfg(unix)]
            {
                use cap_std::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NONBLOCK);
            }
            let mut file = self
                .dir
                .open_with(rel, &options)
                .map_err(|e| io_error(e, path))?;
            if !file.metadata().map_err(|e| io_error(e, path))?.is_file() {
                return Err(WireError::invalid("only regular files are supported"));
            }
            file.set_len(0)
                .and_then(|_| file.write_all(content.as_bytes()))
                .map_err(|e| io_error(e, path))?;
            return Ok(json!({}));
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use cap_std::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK);
        }
        let file = self
            .dir
            .open_with(rel, &options)
            .map_err(|e| io_error(e, path))?;
        let info = file.metadata().map_err(|e| io_error(e, path))?;
        if !info.is_file() || info.len() > MAX_FILE_SIZE_BYTES {
            return Err(WireError::invalid(
                "file is not regular or exceeds maximum size",
            ));
        }
        let integer = |k: &str| {
            params
                .get(k)
                .map(|v| {
                    v.as_u64().filter(|n| *n > 0).ok_or_else(|| {
                        WireError::invalid("line and limit must be positive integers")
                    })
                })
                .transpose()
        };
        let start = integer("line")?.unwrap_or(1);
        let end = start.saturating_add(integer("limit")?.unwrap_or(u64::MAX));
        let mut reader = BufReader::new(file.take(MAX_FILE_SIZE_BYTES + 1));
        let (mut line, mut total, mut output) = (1u64, 0u64, Vec::new());
        while line < end {
            let bytes = reader.fill_buf().map_err(|e| io_error(e, path))?;
            if bytes.is_empty() {
                break;
            }
            total += bytes.len() as u64;
            if total > MAX_FILE_SIZE_BYTES {
                return Err(WireError::invalid("file exceeds maximum size"));
            }
            for part in bytes.split_inclusive(|c| *c == b'\n') {
                if line >= start && line < end {
                    if output.len() + part.len() > MAX_READ_RESPONSE_BYTES {
                        return Err(WireError::invalid("read response exceeds maximum size"));
                    }
                    output.extend_from_slice(part);
                }
                if part.ends_with(b"\n") {
                    line += 1;
                }
                if line >= end {
                    break;
                }
            }
            let n = bytes.len();
            reader.consume(n);
        }
        let content =
            String::from_utf8(output).map_err(|_| WireError::invalid("file is not UTF-8 text"))?;
        Ok(json!({"content":content}))
    }
}
fn io_error(error: io::Error, path: &Path) -> WireError {
    match error.kind() {
        io::ErrorKind::NotFound => WireError::missing(path.to_string_lossy().into_owned()),
        io::ErrorKind::PermissionDenied => WireError::invalid("sandbox: filesystem access denied"),
        _ => WireError::invalid(&error.to_string()),
    }
}
