use super::{HostForm, WireError, files::Workspace};
use pylon_acp::terminal_runtime::TerminalRegistry;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) const MAX_TERMINALS: usize = 4;
const MAX_OUTPUT: usize = 1_000_000;
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Create {
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: Vec<Env>,
    cwd: Option<PathBuf>,
    output_byte_limit: Option<u64>,
}
#[derive(Deserialize)]
struct Env {
    name: String,
    value: String,
}
pub(super) struct Launch {
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    cwd: PathBuf,
    limit: usize,
    session: String,
}

impl Launch {
    pub fn parse(
        params: Value,
        session: &str,
        workspace: &Workspace,
    ) -> Result<(Self, HostForm), WireError> {
        let v: Create = serde_json::from_value(params)
            .map_err(|_| WireError::invalid("invalid terminal/create params"))?;
        if v.command.trim().is_empty()
            || v.command.contains('\0')
            || v.args.iter().any(|s| s.contains('\0'))
        {
            return Err(WireError::invalid("invalid terminal argv"));
        }
        let mut env = BTreeMap::new();
        for e in v.env {
            if e.name.is_empty()
                || e.name.contains(['\0', '='])
                || e.value.contains('\0')
                || env.insert(e.name, e.value).is_some()
            {
                return Err(WireError::invalid("invalid terminal environment"));
            }
        }
        #[cfg(windows)]
        if env
            .keys()
            .map(|s| s.to_uppercase())
            .collect::<std::collections::HashSet<_>>()
            .len()
            != env.len()
        {
            return Err(WireError::invalid(
                "duplicate terminal environment variable",
            ));
        }
        let cwd = workspace.cwd(v.cwd.as_deref())?;
        let limit = v
            .output_byte_limit
            .unwrap_or(MAX_OUTPUT as u64)
            .min(MAX_OUTPUT as u64) as usize;
        let rendered = serde_json::to_string(&(&v.command, &v.args))
            .map_err(|_| WireError::invalid("invalid command"))?;
        let names = env.keys().cloned().collect::<Vec<_>>().join(", ");
        let title = format!(
            "允许在本机运行以下命令？\n{rendered}\n目录：{}\n附加环境变量：{names}",
            cwd.display()
        );
        Ok((
            Self {
                command: v.command,
                args: v.args,
                env,
                cwd,
                limit,
                session: session.into(),
            },
            HostForm {
                url: None,
                request: 0,
                title,
                fields: vec![],
                actions: vec![
                    ("allow".into(), "运行".into()),
                    ("deny".into(), "拒绝".into()),
                ],
            },
        ))
    }
    pub async fn start(
        self,
        registry: &TerminalRegistry,
        workspace: &Workspace,
    ) -> Result<Value, WireError> {
        if registry.retained_count().await >= MAX_TERMINALS {
            return Err(WireError::invalid(
                "too many outstanding terminals; release one first",
            ));
        }
        let cwd = workspace.cwd(Some(&self.cwd))?;
        let exe = Path::new(&self.command);
        let mut command = if exe.is_relative() && exe.components().count() > 1 {
            Command::new(cwd.join(exe))
        } else {
            Command::new(exe)
        };
        command.args(self.args).envs(self.env);
        registry
            .create_command(self.session, command, Some(&cwd), Some(self.limit))
            .await
            .map(|id| json!({"terminalId":id}))
            .map_err(|err| WireError::invalid(&err))
    }
}

pub async fn operation(
    registry: &TerminalRegistry,
    method: &str,
    id: &str,
    session: &str,
) -> Result<Value, WireError> {
    let res = match method {
        "terminal/output" => registry.snapshot(id, session).await.map(|s| {
            let mut v = json!({"output":s.output,"truncated":s.truncated});
            if let Some(status) = s.exit_status {
                v["exitStatus"] = json!(status);
            }
            v
        }),
        "terminal/wait_for_exit" | "terminal/waitForExit" => registry
            .wait_for_exit(id, session)
            .await
            .map(|status| json!(status)),
        "terminal/kill" => registry.kill(id, session).await.map(|_| json!({})),
        "terminal/release" => registry.release(id, session).await.map(|_| json!({})),
        _ => return Err(WireError::unknown()),
    };
    res.map_err(|e| {
        if e.ends_with(" not found") {
            WireError::not_found("terminal not found")
        } else {
            WireError::invalid(&e)
        }
    })
}
