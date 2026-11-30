use pylon_foundations::job_object::KillOnCloseJob;
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    process::Command,
    ptr,
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::*,
};

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

fn quoted(value: &OsStr, line: &mut Vec<u16>) {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    line.push(QUOTE);
    let mut slashes = 0;
    for ch in value.encode_wide() {
        if ch == SLASH {
            slashes += 1;
            continue;
        }
        if ch == QUOTE {
            line.extend(std::iter::repeat_n(SLASH, 2 * slashes + 1));
        } else {
            line.extend(std::iter::repeat_n(SLASH, slashes));
        }
        slashes = 0;
        line.push(ch);
    }
    line.extend(std::iter::repeat_n(SLASH, 2 * slashes));
    line.push(QUOTE);
}

fn batch_token(value: &OsStr) -> Result<String, String> {
    let token = value
        .to_str()
        .ok_or("Batch authentication arguments must be Unicode")?;
    if token
        .chars()
        .any(|c| c.is_control() || "\"%!^&|<>()".contains(c))
    {
        return Err(
            "This argument requires a native executable for terminal authentication".into(),
        );
    }
    Ok(format!("\"{token}\""))
}

struct Invocation {
    executable: PathBuf,
    line: Vec<u16>,
    cwd: Option<Vec<u16>>,
}
fn invocation(cmd: &Command) -> Result<Invocation, String> {
    let exe = Path::new(cmd.get_program());
    let cwd = cmd.get_current_dir();
    let mut line = Vec::new();
    let batch = exe
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if batch {
        // cmd.exe runs only the configured batch file. Reject shell grammar in
        // every dynamic token; unsupported argv can still use a native Agent exe.
        let shell =
            PathBuf::from(std::env::var_os("SystemRoot").ok_or("Missing Windows directory")?)
                .join("System32")
                .join("cmd.exe");
        quoted(shell.as_os_str(), &mut line);
        let mut script = batch_token(exe.as_os_str())?;
        for arg in cmd.get_args() {
            script.push(' ');
            script.push_str(&batch_token(arg)?);
        }
        let mut child_cwd = cwd.map(|p| wide(p.as_os_str()));
        if let Some(dir) = cwd.and_then(Path::to_str) {
            let unc = dir
                .strip_prefix(r"\\?\UNC\")
                .map(|s| format!(r"\\{s}"))
                .or_else(|| {
                    (dir.starts_with(r"\\") && !dir.starts_with(r"\\?\")).then(|| dir.to_string())
                });
            if let Some(unc) = unc {
                script = format!("pushd {} && {script}", batch_token(unc.as_ref())?);
                child_cwd = None;
            }
        }
        line.extend(format!(" /d /e:on /v:off /s /c \"{script}\"").encode_utf16());
        line.push(0);
        Ok(Invocation {
            executable: shell,
            line,
            cwd: child_cwd,
        })
    } else {
        if !exe
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        {
            return Err("Unsupported Windows Agent executable for terminal authentication".into());
        }
        quoted(exe.as_os_str(), &mut line);
        for arg in cmd.get_args() {
            line.push(b' ' as u16);
            quoted(arg, &mut line);
        }
        line.push(0);
        Ok(Invocation {
            executable: exe.into(),
            line,
            cwd: cwd.map(|p| wide(p.as_os_str())),
        })
    }
}

fn environment(cmd: &Command) -> Vec<u16> {
    let mut env = BTreeMap::new();
    for (k, v) in std::env::vars_os() {
        env.insert(k.to_string_lossy().to_uppercase(), (k, v));
    }
    for (k, v) in cmd.get_envs() {
        let key = k.to_string_lossy().to_uppercase();
        if let Some(v) = v {
            env.insert(key, (k.to_owned(), v.to_owned()));
        } else {
            env.remove(&key);
        }
    }
    let mut block = Vec::new();
    for (k, v) in env.into_values() {
        block.extend(k.encode_wide());
        block.push(b'=' as u16);
        block.extend(wide(&v));
    }
    block.push(0);
    block
}

fn spawn(cmd: &Command) -> Result<(OwnedHandle, KillOnCloseJob), String> {
    let Invocation {
        executable: exe,
        mut line,
        cwd,
    } = invocation(cmd)?;
    if line.len() > 32767 {
        return Err("Authentication command exceeds the Windows argument limit".into());
    }
    let exe = wide(exe.as_os_str());
    let env = environment(cmd);
    // No inherited standard handles. The console subsystem creates real CONIN/
    // CONOUT for the chosen Agent even if the GUI was launched with redirection.
    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        if CreateProcessW(
            exe.as_ptr(),
            line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            0,
            CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED,
            env.as_ptr().cast(),
            cwd.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
            &si,
            &mut pi,
        ) == 0
        {
            return Err(format!(
                "Unable to start authentication terminal: {}",
                io::Error::last_os_error()
            ));
        }
        let process = OwnedHandle::from_raw_handle(pi.hProcess);
        let thread = OwnedHandle::from_raw_handle(pi.hThread);
        let job = KillOnCloseJob::attach_process(process.as_raw_handle())
            .inspect_err(|_| {
                TerminateProcess(process.as_raw_handle(), 1);
            })
            .map_err(|e| e.to_string())?;
        if ResumeThread(thread.as_raw_handle()) == u32::MAX {
            return Err(io::Error::last_os_error().to_string());
        }
        Ok((process, job))
    }
}

pub(super) async fn run(cmd: Command) -> Result<(), String> {
    let (process, _job) = spawn(&cmd)?;
    loop {
        match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => {
                let mut code = 0;
                if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut code) } == 0 {
                    return Err(io::Error::last_os_error().to_string());
                }
                return if code == 0 {
                    Ok(())
                } else {
                    Err(format!("Authentication process exited with code {code}"))
                };
            }
            WAIT_TIMEOUT => tokio::time::sleep(Duration::from_millis(80)).await,
            _ => return Err(io::Error::last_os_error().to_string()),
        }
    }
}
