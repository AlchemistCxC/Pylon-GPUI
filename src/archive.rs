//! Local session identity and incremental transcript storage. SQLite serializes writers across processes.
use rusqlite::{Connection, OptionalExtension, params};
use std::{
    path::{Path, PathBuf},
    sync::{OnceLock, mpsc},
    time::Duration,
};

pub const REVISION_CONFLICT: &str = "本地历史已被另一个窗口修改或删除";

#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub key: String,
    pub agent: String,
    pub identity: Option<String>,
    pub cwd: PathBuf,
    pub remote: Option<String>,
    pub title: String,
    pub draft: String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub role: String,
    pub text: String,
    pub continuation: bool,
}
#[derive(Debug)]
pub struct Patch {
    pub head: Header,
    pub revision: i64,
    pub from: usize,
    pub rows: Vec<Row>,
    pub activity: ActivityPatch,
}
#[derive(Debug, Default)]
pub struct ActivityPatch {
    pub reset: bool,
    pub records: Vec<Detail>,
    pub copied_media: Vec<(String, String)>,
}
#[derive(Debug)]
pub struct Detail {
    pub kind: String,
    pub key: String,
    pub label: String,
    pub payload: std::sync::Arc<String>,
}
impl Detail {
    pub fn json(kind: &str, key: &str, v: &impl serde::Serialize) -> Result<Self, String> {
        Ok(Self {
            kind: kind.into(),
            key: key.into(),
            label: String::new(),
            payload: std::sync::Arc::new(serde_json::to_string(v).map_err(|e| e.to_string())?),
        })
    }
}

fn private_database(root: &Path) -> std::io::Result<PathBuf> {
    let mut dir = std::fs::DirBuilder::new();
    dir.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    dir.create(root)?;
    let db = root.join("history.sqlite3");
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        // Never open and close another descriptor for an existing SQLite database.
        // On Unix that would release the current process's POSIX record locks.
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&db)
        {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        for name in [
            "history.sqlite3",
            "history.sqlite3-wal",
            "history.sqlite3-shm",
        ] {
            let path = root.join(name);
            match path.symlink_metadata() {
                Ok(info) if !info.is_file() => {
                    return Err(std::io::Error::other("invalid history file type"));
                }
                Ok(info) if info.permissions().mode() & 0o077 != 0 => {
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && name != "history.sqlite3" => {
                }
                Err(e) => return Err(e),
            }
        }
    }
    Ok(db)
}
pub fn connect(root: &Path) -> Result<Connection, String> {
    let db = private_database(root).map_err(|e| e.to_string())?;
    let mut conn = Connection::open(db).map_err(|e| e.to_string())?;
    conn.busy_timeout(Duration::from_secs(5))
        .map_err(|e| e.to_string())?;
    conn.pragma_update(None, "foreign_keys", true)
        .map_err(|e| e.to_string())?;
    let mut ver: i64 = conn
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if ver < 4 {
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| e.to_string())?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        ver = tx
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if ver == 0 {
            tx.execute_batch("
            CREATE TABLE chats (id TEXT PRIMARY KEY, agent TEXT NOT NULL, cwd TEXT NOT NULL, remote TEXT, title TEXT NOT NULL, draft TEXT NOT NULL, revision INTEGER NOT NULL, updated INTEGER NOT NULL);
            CREATE INDEX chats_updated ON chats(updated DESC,id);
            CREATE TABLE messages (chat TEXT NOT NULL REFERENCES chats(id) ON DELETE CASCADE, position INTEGER NOT NULL, role TEXT NOT NULL, body TEXT NOT NULL, continuation INTEGER NOT NULL, PRIMARY KEY(chat,position)) WITHOUT ROWID;
        ").map_err(|e|e.to_string())?;
        }
        if ver < 2 {
            tx.execute_batch("CREATE TABLE activity(chat TEXT NOT NULL REFERENCES chats(id) ON DELETE CASCADE,kind TEXT NOT NULL,key TEXT NOT NULL,label TEXT NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(chat,kind,key)) WITHOUT ROWID; PRAGMA user_version=2;").map_err(|e|e.to_string())?;
        }
        if ver < 3 {
            tx.execute_batch("ALTER TABLE chats ADD COLUMN identity TEXT; PRAGMA user_version=3;")
                .map_err(|e| e.to_string())?;
        }
        if ver < 4 {
            tx.execute_batch("
            CREATE TABLE searchable_messages(chat TEXT NOT NULL REFERENCES chats(id) ON DELETE CASCADE,position INTEGER NOT NULL,role TEXT NOT NULL,body TEXT NOT NULL,continuation INTEGER NOT NULL,UNIQUE(chat,position));
            INSERT INTO searchable_messages(chat,position,role,body,continuation) SELECT chat,position,role,body,continuation FROM messages;
            DROP TABLE messages;
            ALTER TABLE searchable_messages RENAME TO messages;
            CREATE VIRTUAL TABLE transcript_fts USING fts5(body,content='messages',content_rowid='rowid',tokenize='trigram');
            INSERT INTO transcript_fts(transcript_fts) VALUES('rebuild');
            CREATE TRIGGER messages_insert AFTER INSERT ON messages BEGIN INSERT INTO transcript_fts(rowid,body) VALUES(new.rowid,new.body); END;
            CREATE TRIGGER messages_delete AFTER DELETE ON messages BEGIN INSERT INTO transcript_fts(transcript_fts,rowid,body) VALUES('delete',old.rowid,old.body); END;
            PRAGMA user_version=4;
          ").map_err(|e|e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
    }
    if ver > 4 {
        return Err(format!("无法读取历史数据库版本 {ver}"));
    }
    Ok(conn)
}
fn write(conn: &mut Connection, p: &Patch) -> Result<(), String> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    let h = &p.head;
    let cwd = h.cwd.to_str().ok_or("工作目录无法表示为 UTF-8")?;
    let changed=if p.revision==0{
        tx.execute("INSERT OR IGNORE INTO chats (id,agent,cwd,remote,title,draft,revision,updated,identity) VALUES (?1,?2,?3,?4,?5,?6,1,unixepoch('subsec')*1000,?7)",
            params![h.key,h.agent,cwd,h.remote,h.title,h.draft,h.identity])
    }else{
        tx.execute("UPDATE chats SET remote=?2,title=?3,draft=?4,revision=revision+1,updated=CAST(unixepoch('subsec')*1000 AS INTEGER) WHERE id=?1 AND revision=?5",
            params![h.key,h.remote,h.title,h.draft,p.revision])
    }.map_err(|e|e.to_string())?;
    if changed != 1 {
        return Err(REVISION_CONFLICT.into());
    }
    if p.from != usize::MAX {
        tx.execute(
            "DELETE FROM messages WHERE chat=?1 AND position>=?2",
            params![h.key, i64::try_from(p.from).map_err(|_| "历史太长")?],
        )
        .map_err(|e| e.to_string())?;
        let mut insert=tx.prepare_cached("INSERT INTO messages(chat,position,role,body,continuation) VALUES (?1,?2,?3,?4,?5)").map_err(|e|e.to_string())?;
        for (ix, row) in p.rows.iter().enumerate() {
            insert
                .execute(params![
                    h.key,
                    i64::try_from(p.from + ix).map_err(|_| "历史太长")?,
                    row.role,
                    row.text,
                    row.continuation
                ])
                .map_err(|e| e.to_string())?;
        }
    }
    if p.activity.reset {
        tx.execute("DELETE FROM activity WHERE chat=?", [&h.key])
            .map_err(|e| e.to_string())?;
    }
    for (source_chat, key) in &p.activity.copied_media {
        tx.execute("INSERT OR REPLACE INTO activity(chat,kind,key,label,payload) SELECT ?1,kind,key,label,payload FROM activity WHERE chat=?2 AND kind='media' AND key=?3",params![h.key,source_chat,key]).map_err(|e|e.to_string())?;
    }
    if !p.activity.records.is_empty() {
        let mut s = tx
            .prepare_cached(
                "INSERT OR REPLACE INTO activity(chat,kind,key,label,payload) VALUES (?,?,?,?,?)",
            )
            .map_err(|e| e.to_string())?;
        for r in &p.activity.records {
            s.execute(params![h.key, r.kind, r.key, r.label, r.payload.as_str()])
                .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())
}
enum Job {
    Save(
        Patch,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        async_channel::Sender<Result<(), String>>,
    ),
    Unlink(
        String,
        String,
        String,
        String,
        Vec<String>,
        async_channel::Sender<Result<(), String>>,
    ),
    Barrier(mpsc::Sender<()>),
}
static WRITER: OnceLock<Result<mpsc::Sender<Job>, String>> = OnceLock::new();
fn unlink_rows(
    conn: &Connection,
    agent: &str,
    cwd: &str,
    id: &str,
    identity: &str,
    open: &[String],
) -> Result<(), String> {
    let exclude = serde_json::to_string(open).map_err(|e| e.to_string())?;
    conn.execute("UPDATE chats SET remote=NULL,revision=revision+1 WHERE agent=?1 AND cwd=?2 AND remote=?3 AND identity=?5 AND id NOT IN (SELECT value FROM json_each(?4))",params![agent,cwd,id,exclude,identity]).map_err(|e|e.to_string())?;
    Ok(())
}
fn writer(root: PathBuf, rx: mpsc::Receiver<Job>) {
    let mut conn = None;
    for job in rx {
        if let Job::Barrier(done) = job {
            let _ = done.send(());
            continue;
        }
        let database = match conn.as_mut() {
            Some(db) => Ok(db),
            None => connect(&root).map(|db| conn.insert(db)),
        };
        match job {
            Job::Save(p, fence, done) => {
                use std::sync::atomic::Ordering;
                let result = database.and_then(|db| {
                    if fence.load(Ordering::Acquire) {
                        Err("之前的历史写入未完成".into())
                    } else {
                        write(db, &p)
                    }
                });
                if result.is_err() {
                    fence.store(true, Ordering::Release);
                }
                let _ = done.try_send(result);
            }
            Job::Unlink(agent, cwd, id, identity, open, done) => {
                let _ = done.try_send(
                    database.and_then(|db| unlink_rows(db, &agent, &cwd, &id, &identity, &open)),
                );
            }
            Job::Barrier(_) => unreachable!(),
        }
    }
}
fn queue() -> Result<&'static mpsc::Sender<Job>, String> {
    WRITER
        .get_or_init(|| {
            let root = crate::model::data_dir()?;
            let (tx, rx) = mpsc::channel();
            std::thread::Builder::new()
                .name("pylon-history".into())
                .spawn(move || writer(root, rx))
                .map_err(|e| e.to_string())?;
            Ok(tx)
        })
        .as_ref()
        .map_err(Clone::clone)
}
pub fn unlink(
    agent: String,
    cwd: &Path,
    id: String,
    identity: String,
    open: Vec<String>,
) -> Result<async_channel::Receiver<Result<(), String>>, String> {
    let (tx, rx) = async_channel::bounded(1);
    queue()?
        .send(Job::Unlink(
            agent,
            cwd.to_str().ok_or("无效路径")?.into(),
            id,
            identity,
            open,
            tx,
        ))
        .map_err(|_| "历史存档已关闭")?;
    Ok(rx)
}
pub fn save(
    p: Patch,
    fence: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<async_channel::Receiver<Result<(), String>>, String> {
    let queue = queue()?;
    let (done, rx) = async_channel::bounded(1);
    queue
        .send(Job::Save(p, fence, done))
        .map_err(|_| "历史写入线程已关闭")?;
    Ok(rx)
}
pub fn flush() {
    if let Some(Ok(tx)) = WRITER.get() {
        let (done, rx) = mpsc::channel();
        if tx.send(Job::Barrier(done)).is_ok() {
            let _ = rx.recv();
        }
    }
}
fn header(r: &rusqlite::Row<'_>) -> rusqlite::Result<Header> {
    Ok(Header {
        key: r.get(0)?,
        agent: r.get(1)?,
        identity: r.get(7)?,
        cwd: PathBuf::from(r.get::<_, String>(2)?),
        remote: r.get(3)?,
        title: r.get(4)?,
        draft: r.get(5)?,
    })
}
pub fn list(filter: &str, offset: usize, body: bool) -> Result<Vec<(Header, i64)>, String> {
    search(&connect(&crate::model::data_dir()?)?, filter, offset, body)
}
fn search(
    conn: &Connection,
    filter: &str,
    offset: usize,
    body: bool,
) -> Result<Vec<(Header, i64)>, String> {
    let offset = i64::try_from(offset).map_err(|_| "页码无效")?;
    let head = "SELECT id,agent,cwd,remote,title,'',revision,identity FROM chats WHERE instr(lower(title||' '||agent||' '||cwd),lower(?1))>0";
    let ordered = " ORDER BY updated DESC,id LIMIT 51 OFFSET ?2";
    let mut args = vec![rusqlite::types::Value::Text(filter.into()), offset.into()];
    let condition = if !body || filter.is_empty() {
        ""
    } else if filter.chars().count() < 3 {
        " OR EXISTS(SELECT 1 FROM messages WHERE chat=chats.id AND instr(lower(body),lower(?1))>0)"
    } else {
        // FTS5 quoted phrases treat punctuation and query operators literally.
        let phrase = format!("\"{}\"", filter.replace('"', "\"\""));
        args.push(rusqlite::types::Value::Text(phrase));
        " OR id IN (SELECT m.chat FROM transcript_fts JOIN messages m ON m.rowid=transcript_fts.rowid WHERE transcript_fts MATCH ?3)"
    };
    let mut statement = conn
        .prepare(&format!("{head}{condition}{ordered}"))
        .map_err(|e| e.to_string())?;
    statement
        .query_map(rusqlite::params_from_iter(args), |r| {
            Ok((header(r)?, r.get(6)?))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())
}

pub(crate) fn contains_snapshot(root: &Path, key: &str) -> Result<bool, String> {
    if !root
        .join("history.sqlite3")
        .try_exists()
        .map_err(|e| e.to_string())?
    {
        return Ok(false);
    }
    connect(root)?
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM chats WHERE id=?1)",
            [key],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())
}
pub(crate) fn import_snapshot(
    root: &Path,
    head: Header,
    rows: Vec<Row>,
    force: bool,
) -> Result<bool, String> {
    if !crate::external_history::is_snapshot(&head.key)
        || head.identity.is_some()
        || head.remote.is_some()
    {
        return Err("无效的外部历史归档标识".into());
    }
    let mut db = connect(root)?;
    let mut patch = Patch {
        head,
        rows,
        revision: 0,
        from: 0,
        activity: Default::default(),
    };
    match write(&mut db, &patch) {
        Ok(()) => Ok(true),
        Err(e) if e == REVISION_CONFLICT && !force => Ok(false),
        Err(e) if e == REVISION_CONFLICT => {
            patch.head.key = format!("{}:copy:{}", patch.head.key, uuid::Uuid::new_v4());
            write(&mut db, &patch)?;
            Ok(true)
        }
        Err(e) => Err(e),
    }
}
pub type Loaded = (Header, i64, Vec<Row>, Vec<Detail>);
pub fn load(key: &str) -> Result<Loaded, String> {
    load_from(&mut connect(&crate::model::data_dir()?)?, key)
}
fn load_from(conn: &mut Connection, key: &str) -> Result<Loaded, String> {
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    let (h, rev) = tx
        .query_row(
            "SELECT id,agent,cwd,remote,title,draft,revision,identity FROM chats WHERE id=?1",
            [key],
            |r| Ok((header(r)?, r.get(6)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .ok_or("记录已删除")?;
    let mut s = tx
        .prepare("SELECT role,body,continuation FROM messages WHERE chat=?1 ORDER BY position")
        .map_err(|e| e.to_string())?;
    let rows = s
        .query_map([key], |r| {
            Ok(Row {
                role: r.get(0)?,
                text: r.get(1)?,
                continuation: r.get(2)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let mut q=tx.prepare("SELECT kind,key,label,CASE WHEN kind='media' THEN '' ELSE payload END FROM activity WHERE chat=? ORDER BY kind,key").map_err(|e|e.to_string())?;
    let details = q
        .query_map([key], |r| {
            Ok(Detail {
                kind: r.get(0)?,
                key: r.get(1)?,
                label: r.get(2)?,
                payload: std::sync::Arc::new(r.get(3)?),
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    Ok((h, rev, rows, details))
}
pub fn media(chat: &str, key: &str, limit: u64) -> Result<String, String> {
    let conn = connect(&crate::model::data_dir()?)?;
    conn.query_row("SELECT payload FROM activity WHERE chat=?1 AND kind='media' AND key=?2 AND length(CAST(payload AS BLOB))<=?3",params![chat,key,limit.min(i64::MAX as u64) as i64],|r|r.get(0)).map_err(|e|e.to_string())
}
pub fn delete(key: &str, rev: i64) -> Result<(), String> {
    let conn = connect(&crate::model::data_dir()?)?;
    if conn
        .execute(
            "DELETE FROM chats WHERE id=?1 AND revision=?2",
            params![key, rev],
        )
        .map_err(|e| e.to_string())?
        == 1
    {
        Ok(())
    } else {
        Err("记录已改动，请刷新列表后重试".into())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tail_replacement_and_conflicts_are_atomic() {
        let root = tempfile::tempdir().unwrap();
        let mut db = connect(root.path()).unwrap();
        let mut p = Patch {
            head: Header {
                key: "1".into(),
                agent: "a".into(),
                identity: Some("test".into()),
                cwd: root.path().into(),
                remote: Some("up".into()),
                title: "n".into(),
                draft: "d".into(),
            },
            revision: 0,
            from: 0,
            activity: Default::default(),
            rows: vec![Row {
                role: "user".into(),
                text: "old".into(),
                continuation: false,
            }],
        };
        write(&mut db, &p).unwrap();
        assert!(write(&mut db, &p).is_err());
        p.revision = 1;
        p.from = 1;
        p.rows[0].text = "reply".into();
        write(&mut db, &p).unwrap();
        assert_eq!(
            db.query_row("select count(*) from messages", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
        p.revision = 2;
        p.from = 1;
        p.rows.clear();
        write(&mut db, &p).unwrap();
        assert_eq!(
            db.query_row("select body from messages", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "old"
        );
    }

    #[test]
    fn imported_snapshots_are_searchable_repeatable_and_read_only() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let h = Header {
            key: "external:claude-code:fixture".into(),
            title: "demo".into(),
            agent: "cli".into(),
            cwd: root.into(),
            remote: None,
            identity: None,
            draft: String::new(),
        };
        let rows = vec![Row {
            role: "user".into(),
            text: "回读正文里的 费用A quoted phrase".into(),
            continuation: false,
        }];
        assert!(!contains_snapshot(root, &h.key).unwrap());
        assert!(import_snapshot(root, h.clone(), rows.clone(), false).unwrap());
        assert!(!import_snapshot(root, h.clone(), rows.clone(), false).unwrap());
        assert!(import_snapshot(root, h, rows, true).unwrap());
        let db = connect(root).unwrap();
        for term in ["费用", "正文里", "TED PHR", "费用A"] {
            assert_eq!(search(&db, term, 0, true).unwrap().len(), 2);
        }
        assert!(search(&db, "正文里", 0, false).unwrap().is_empty());
        db.execute("DELETE FROM chats", []).unwrap();
        assert!(search(&db, "正文里", 0, true).unwrap().is_empty());
    }
    #[cfg(unix)]
    #[test]
    fn history_first_creates_private_files() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("history");
        let _db = connect(&dir).unwrap();
        for path in [dir.clone(), dir.join("history.sqlite3")] {
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
    }

    #[test]
    fn conflicting_tabs_can_keep_independent_transcripts_and_lazy_media() {
        let tmp = tempfile::tempdir().unwrap();
        let mut a = connect(tmp.path()).unwrap();
        let mut b = connect(tmp.path()).unwrap();
        let header = Header {
            key: "original".into(),
            title: "old".into(),
            agent: "agent".into(),
            identity: Some("one".into()),
            cwd: tmp.path().into(),
            remote: Some("r".into()),
            draft: String::new(),
        };
        let line = |v: &str| Row {
            role: "user".into(),
            text: v.into(),
            continuation: false,
        };
        let mut first = Patch {
            head: header,
            revision: 0,
            rows: vec![line("parent")],
            from: 0,
            activity: ActivityPatch {
                records: vec![Detail {
                    kind: "media".into(),
                    key: "clip".into(),
                    label: "[]".into(),
                    payload: std::sync::Arc::new("YWJj".into()),
                }],
                ..Default::default()
            },
        };
        write(&mut a, &first).unwrap();
        first.revision = 1;
        first.from = 1;
        first.rows = vec![line("A")];
        first.activity = Default::default();
        write(&mut a, &first).unwrap();
        first.rows = vec![line("B")];
        assert_eq!(write(&mut b, &first).unwrap_err(), REVISION_CONFLICT);
        first.head.key = "copy".into();
        first.revision = 0;
        first.from = 0;
        first.rows = vec![line("parent"), line("B")];
        first
            .activity
            .copied_media
            .push(("original".into(), "clip".into()));
        write(&mut b, &first).unwrap();
        for (key, expected) in [("original", "A"), ("copy", "B")] {
            let (_, _, rows, media) = load_from(&mut a, key).unwrap();
            assert_eq!(rows.last().unwrap().text, expected);
            assert!(media[0].payload.is_empty());
            assert_eq!(
                a.query_row("SELECT payload FROM activity WHERE chat=?", [key], |r| {
                    r.get::<_, String>(0)
                })
                .unwrap(),
                "YWJj"
            );
        }
        unlink_rows(&a, "agent", tmp.path().to_str().unwrap(), "r", "other", &[]).unwrap();
        assert!(load_from(&mut a, "original").unwrap().0.remote.is_some());
        unlink_rows(&a, "agent", tmp.path().to_str().unwrap(), "r", "one", &[]).unwrap();
        assert!(load_from(&mut a, "original").unwrap().0.remote.is_none());
    }

    #[test]
    fn replay_replaces_activity_and_preserves_drafts_after_restart() {
        let root = tempfile::tempdir().unwrap();
        let mut db = connect(root.path()).unwrap();
        let head = Header {
            key: "session".into(),
            agent: "fixture".into(),
            identity: Some("test".into()),
            cwd: root.path().into(),
            remote: Some("up".into()),
            title: "old".into(),
            draft: "unsent".into(),
        };
        let mut p = Patch {
            head: head.clone(),
            revision: 0,
            from: 0,
            rows: vec![Row {
                role: "user".into(),
                text: "first".into(),
                continuation: false,
            }],
            activity: ActivityPatch {
                reset: false,
                copied_media: vec![],
                records: vec![Detail::json("tool", "id", &"old").unwrap()],
            },
        };
        write(&mut db, &p).unwrap();
        p.revision = 1;
        p.from = usize::MAX;
        p.rows.clear();
        p.activity = ActivityPatch {
            reset: true,
            copied_media: vec![],
            records: vec![Detail::json("plan", "", &vec!["new"]).unwrap()],
        };
        write(&mut db, &p).unwrap();
        drop(db);
        let mut again = connect(root.path()).unwrap();
        let (header, revision, rows, details) = load_from(&mut again, "session").unwrap();
        assert_eq!(header, head);
        assert_eq!(revision, 2);
        assert_eq!(rows[0].text, "first");
        assert_eq!(details.len(), 1);
        assert_eq!(details[0].kind, "plan");
        again
            .execute("DELETE FROM chats WHERE id='session'", [])
            .unwrap();
        assert!(load_from(&mut again, "session").is_err());
        for table in ["activity", "messages"] {
            assert_eq!(
                again
                    .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
    }
}
