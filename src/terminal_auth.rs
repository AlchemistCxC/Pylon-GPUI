//! User-selected ACP terminal authentication. Only the configured executable can be launched.
use pylon_core::agent_config::AgentDef;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Deserialize, Default)]
struct Extra {
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

pub(crate) fn available(_def: &AgentDef) -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(unix)]
    {
        use std::io::IsTerminal;
        std::io::stdin().is_terminal()
            && std::io::stdout().is_terminal()
            && unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) == libc::getpgrp() }
    }
}

pub(crate) async fn run(def: &AgentDef, workspace: &Path, method: &Value) -> Result<(), String> {
    if method["type"] != "terminal"
        || !available(def)
        || def
            .protocol()
            .initialize_caps
            .as_ref()
            .is_some_and(|c| c.pointer("/auth/terminal") != Some(&Value::Bool(true)))
    {
        return Err(
            "Interactive terminal authentication is unavailable for this connection".into(),
        );
    }
    let extra: Extra = serde_json::from_value(method.clone())
        .map_err(|_| "Invalid terminal authentication arguments or environment")?;
    if extra.args.iter().any(|s| s.contains('\0'))
        || extra
            .env
            .iter()
            .any(|(k, v)| k.is_empty() || k.contains(['\0', '=']) || v.contains('\0'))
    {
        return Err("Invalid terminal authentication arguments or environment".into());
    }
    let plan = pylon_acp::plan_for_agent(def, None, &Default::default(), Vec::new())
        .map_err(|_| "Invalid Agent launch configuration")?;
    let cwd = plan
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace.to_owned());
    // Resolve before applying the remote method's PATH changes.
    let program =
        resolve(&plan.executable, &cwd).ok_or("Configured Agent executable was not found")?;
    let mut cmd = Command::new(&program);
    cmd.current_dir(&cwd)
        .args(plan.args)
        .envs([
            ("PYTHONUTF8", "1"),
            ("PYTHONIOENCODING", "utf-8"),
            ("LANG", "C.UTF-8"),
            ("LC_ALL", "C.UTF-8"),
        ])
        .envs(plan.env);
    if let Some(selection) = pylon_core::hermes::runtime::prepare(def)
        .await
        .map_err(|_| "Unable to prepare Agent authentication runtime")?
    {
        pylon_core::hermes::runtime::apply_to_command(&mut cmd, def, &selection);
    }
    cmd.args(extra.args).envs(extra.env);
    platform::run(cmd).await
}

fn resolve(program: &str, cwd: &Path) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.components().count() > 1 || path.is_absolute() {
        let path = cwd.join(path);
        return path.is_file().then_some(path);
    }
    let paths = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let names: Vec<PathBuf> = if path.extension().is_some() {
        vec![path.into()]
    } else {
        ["exe", "cmd", "bat"]
            .iter()
            .map(|ext| path.with_extension(ext))
            .collect()
    };
    #[cfg(unix)]
    let names = [path];
    names.iter().find_map(|name| {
        std::env::split_paths(&paths)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(name))
            .find(|candidate| candidate.is_file())
    })
}

#[cfg(windows)]
#[path = "terminal_auth/windows.rs"]
mod platform;

#[cfg(unix)]
mod platform {
    use std::{io, os::unix::process::CommandExt, process::Command, time::Duration};
    fn foreground(group: libc::pid_t) -> io::Result<()> {
        // tcsetpgrp from a background process group requires blocking SIGTTOU.
        unsafe {
            let mut block = std::mem::zeroed();
            let mut old = std::mem::zeroed();
            libc::sigemptyset(&mut block);
            libc::sigaddset(&mut block, libc::SIGTTOU);
            let e = libc::pthread_sigmask(libc::SIG_BLOCK, &block, &mut old);
            if e != 0 {
                return Err(io::Error::from_raw_os_error(e));
            }
            let rc = libc::tcsetpgrp(libc::STDIN_FILENO, group);
            let err = (rc < 0).then(io::Error::last_os_error);
            libc::pthread_sigmask(libc::SIG_SETMASK, &old, std::ptr::null_mut());
            err.map_or(Ok(()), Err)
        }
    }
    struct Foreground(std::process::Child, libc::pid_t);
    impl Drop for Foreground {
        fn drop(&mut self) {
            unsafe {
                libc::killpg(self.0.id() as libc::pid_t, libc::SIGKILL);
            }
            let _ = self.0.wait();
            let _ = foreground(self.1);
        }
    }
    pub(super) async fn run(mut cmd: Command) -> Result<(), String> {
        let previous = unsafe { libc::tcgetpgrp(libc::STDIN_FILENO) };
        cmd.process_group(0);
        unsafe {
            cmd.pre_exec(|| foreground(libc::getpgrp()));
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("Unable to open authentication terminal: {e}"))?;
        let mut owned = Foreground(child, previous);
        loop {
            if let Some(status) = owned.0.try_wait().map_err(|e| e.to_string())? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(format!("Authentication process exited with {status}"))
                };
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        }
    }
}
