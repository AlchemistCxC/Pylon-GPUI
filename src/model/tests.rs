use super::{Catalog, storage};
use std::{
    env, fs,
    path::Path,
    process::{Command, Stdio},
};
use tempfile::tempdir;

fn write(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
}

#[test]
fn imports_pylon_launch_protocol_and_reloads_without_source() {
    let temp = tempdir().unwrap();
    let source = temp.path().join("agents.yaml");
    let store = temp.path().join("data");
    write(
        &source,
        r#"
agents:
  second: {name: Second, transport: stdio, exe: no-such-executable}
  main:
    name: First
    provider: hermes
    transport: subprocess
    exe: ./bin/adapter
    cwd: workspace
    args: [acp, 2, true, "two words"]
    model: v1
    acp_args: ["--model=v2", "--verbose"]
    env: {TEST_SECRET: hidden-value, PORT: 123, FLAG: false}
    hermes_profile: ./profiles/test
    set_model_api: true
    acp: {prompt_timeout_secs: 75, session_close: false, host_terminal: agent}
    default: true
tool_dictionary: {}
"#,
    );
    assert!(storage::load(&store).unwrap().agents.is_empty());
    let (_, count) = storage::import(&source, &store).unwrap();
    assert_eq!(count, 2);
    fs::remove_file(source).unwrap();
    let reopened = storage::load(&store).unwrap();
    let first = &reopened.agents[0];
    assert_eq!(first.id, "main");
    assert_eq!(first.name, "First");
    assert_eq!(Path::new(&first.command), temp.path().join("bin/adapter"));
    assert_eq!(
        first.cwd.as_deref(),
        Some(temp.path().join("workspace").as_path())
    );
    assert_eq!(first.env["PORT"], "123");
    assert_eq!(first.env["FLAG"], "false");
    assert_eq!(
        Path::new(first.definition().hermes_profile.as_deref().unwrap()),
        temp.path().join("profiles/test")
    );
    assert_eq!(
        first.args,
        ["acp", "2", "true", "two words", "--model=v2", "--verbose"]
    );
    assert!(!format!("{first:?}").contains("hidden-value"));
    let def = first.definition();
    assert_eq!(def.provider.as_deref(), Some("hermes"));
    assert!(def.set_model_api);
    assert_eq!(def.protocol().prompt_timeout_secs, Some(75));
    assert_eq!(def.protocol().session_close, Some(false));
    assert_eq!(reopened.agents[1].command, "no-such-executable");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(store.join("agents.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o077,
            0
        );
    }
}

#[test]
fn named_hermes_profile_can_be_imported_before_installation() {
    let temp = tempdir().unwrap();
    let config = temp.path().join("source.yaml");
    write(
        &config,
        "agents: {h: {name: H, exe: hermes, transport: stdio, hermes_profile: my-profile}}",
    );
    let (catalog, _) = storage::import(&config, &temp.path().join("data")).unwrap();
    assert_eq!(
        catalog.agents[0].definition().hermes_profile.as_deref(),
        Some("my-profile")
    );
}

#[test]
fn json_updates_one_id_and_moves_default_without_losing_others() {
    let temp = tempdir().unwrap();
    let data = temp.path().join("data");
    let path = temp.path().join("agents.json");
    let initial = r#"{"agents":{"x":{"name":"X","exe":"first","transport":"subprocess","default":true},"y":{"name":"Y","exe":"y","transport":"subprocess","env":{"V":"old"}}}}"#;
    let update = r#"{"agents":{"y":{"name":"Updated","exe":"new","transport":"stdio","model":"m","default":true}}}"#;
    write(&path, initial);
    storage::import(&path, &data).unwrap();
    write(&path, update);
    for _ in 0..2 {
        let (catalog, count) = storage::import(&path, &data).unwrap();
        assert_eq!(count, 1);
        assert_eq!(catalog.agents.len(), 2);
        let y = &catalog.agents[0];
        assert_eq!(
            (y.id.as_str(), y.name.as_str(), y.command.as_str()),
            ("y", "Updated", "new")
        );
        assert_eq!(y.args, ["--model", "m"]);
        assert!(y.env.is_empty());
        assert_eq!(catalog.agents[1].id, "x");
    }
}

#[test]
fn rejects_invalid_batches_and_preserves_original() {
    let temp = tempdir().unwrap();
    let data = temp.path().join("data");
    let path = temp.path().join("agents.json");
    let original = r#"{"name":"X","exe":"first","transport":"subprocess"}"#;
    write(&path, &format!(r#"{{"agents":{{"x":{original}}}}}"#));
    storage::import(&path, &data).unwrap();
    let before = fs::read(data.join("agents.json")).unwrap();
    for (input, expected) in [
        (
            r#"{"agents":{"a":{"name":"new","exe":"agent","transport":"stdio"},"b":{"name":"bad","transport":"tcp","exe":"bad"}}}"#,
            "transport",
        ),
        (
            r#"{"agents":{"a":{"name":"bad","transport":"stdio","exe":"bad","args":"private-value"}}}"#,
            "字段",
        ),
        (
            r#"{"agents":{"a":{"name":"bad","transport":"stdio","exe":"bad","acp":{"host_tools":"unrestricted"}}}}"#,
            "host_tools",
        ),
        (
            r#"{"agents":{"a":{"name":"bad","transport":"stdio","exe":"bad","acp":{"initialize_caps":{"private":"private-value"}}}}}"#,
            "initialize_caps",
        ),
        (
            r#"{"agents":{"a":{"name":"bad","transport":"stdio","exe":"bad","acp":{"prompt_timeout_secs":0}}}}"#,
            "prompt_timeout_secs",
        ),
        (
            r#"{"agents":{"a":{"name":"bad","transport":"stdio","exe":"bad","acp":{"typo":123}}}}"#,
            "typo",
        ),
        (
            r#"{"agents":{"a":{"name":"bad","transport":"stdio","exe":"bad","env":{"PYLON_ACP_HOST_TOOLS":"unknown"}}}}"#,
            "PYLON_ACP_HOST_TOOLS",
        ),
        (
            r#"{"agents":{"a":{"name":"bad","transport":"stdio","exe":"bad","env":{"BAD=KEY":"private-value"}}}}"#,
            "env",
        ),
        (
            r#"{"agents":{"a":{"name":"a","transport":"stdio","exe":"a","default":true},"b":{"name":"b","transport":"stdio","exe":"b","default":true}}}"#,
            "default",
        ),
        (r#"{"agents":{"same":{},"same":{}}}"#, "JSON"),
        ("agents: {}", "JSON"),
    ] {
        write(&path, input);
        let err = storage::import(&path, &data).unwrap_err();
        assert!(err.contains(expected), "{err} does not mention {expected}");
        assert!(!err.contains("private-value"));
        assert_eq!(fs::read(data.join("agents.json")).unwrap(), before);
    }
}

#[test]
fn invalid_existing_catalog_is_not_overwritten() {
    let temp = tempdir().unwrap();
    let config = temp.path().join("source.yaml");
    write(
        &config,
        "agents: {a: {name: A, exe: cmd, transport: stdio}}",
    );
    let saved = temp.path().join("agents.json");
    write(&saved, "broken");
    assert!(storage::import(&config, temp.path()).is_err());
    assert_eq!(fs::read(saved).unwrap(), b"broken");
}

#[test]
fn example_imports() {
    let temp = tempdir().unwrap();
    let example = temp.path().join("sample.yaml");
    write(&example, include_str!("../../examples/agents.example.yaml"));
    let (catalog, count) = storage::import(&example, &temp.path().join("data")).unwrap();
    assert_eq!(count, 1);
    assert_eq!(catalog.agents[0].command, "codex-acp");
}

#[test]
fn independent_processes_keep_disjoint_updates() {
    let temp = tempdir().unwrap();
    let directory = temp.path().join("database");
    let gate = temp.path().join("start");
    let test_path = module_path!().split_once("::").unwrap().1;
    let mut children = Vec::new();
    for id in 0..6 {
        let config = temp.path().join(format!("{id}.yaml"));
        write(
            &config,
            &format!(
                "agents: {{id{id}: {{name: Worker, exe: no-such-program, transport: subprocess}}}}"
            ),
        );
        let child = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("{test_path}::child_import"),
                "--ignored",
            ])
            .env("PYLON_GPUI_DATA_DIR", &directory)
            .env("PYLON_GPUI_TEST_CONFIG", config)
            .env("PYLON_GPUI_TEST_GATE", &gate)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        children.push(child);
    }
    wait_for(|| (0..6).all(|id| temp.path().join(format!("{id}.ready")).exists()));
    fs::write(&gate, "").unwrap();
    for mut child in children {
        assert!(child.wait().unwrap().success());
    }
    let result = storage::load(&directory).unwrap();
    assert_eq!(result.agents.len(), 6);
}

#[test]
#[ignore = "subprocess worker called by independent_processes_keep_disjoint_updates"]
fn child_import() {
    let mut catalog = Catalog::load().unwrap();
    let config = env::var_os("PYLON_GPUI_TEST_CONFIG").unwrap();
    let gate = env::var_os("PYLON_GPUI_TEST_GATE").unwrap();
    assert!(catalog.agents.is_empty());
    fs::write(Path::new(&config).with_extension("ready"), "").unwrap();
    wait_for(|| Path::new(&gate).exists());
    assert_eq!(catalog.import(Path::new(&config)).unwrap(), 1);
    assert!(!catalog.agents.is_empty());
}

fn wait_for(condition: impl Fn() -> bool) {
    let start = std::time::Instant::now();
    while !condition() {
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
