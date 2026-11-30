use crate::model::{now_ms, Job, Manifest, RemoteConfig, RunRecord};
use anyhow::{anyhow, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub struct Paths {
    pub root: PathBuf,
}
impl Paths {
    pub fn new(override_path: Option<PathBuf>) -> Result<Self> {
        let root = if let Some(p) = override_path {
            p
        } else if let Ok(v) = std::env::var("MVNXCRON_DATA_DIR") {
            PathBuf::from(v)
        } else if cfg!(windows) {
            PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into()))
                .join("mvnxcron")
        } else if let Ok(v) = std::env::var("XDG_STATE_HOME") {
            PathBuf::from(v).join("mvnxcron")
        } else {
            PathBuf::from(std::env::var("HOME").context("HOME not set; use --data-dir")?)
                .join(".local/state/mvnxcron")
        };
        Ok(Self { root })
    }
    pub fn ensure(&self) -> Result<()> {
        fs::create_dir_all(&self.root)?;
        restrict_dir(&self.root)?;
        Ok(())
    }
    pub fn local_db(&self) -> PathBuf {
        self.root.join("cache.sqlite3")
    }
    pub fn secret_file(&self) -> PathBuf {
        self.root.join("remote.secret.json")
    }
    pub fn control_file(&self) -> PathBuf {
        self.root.join("control.secret")
    }
    pub fn port_file(&self) -> PathBuf {
        self.root.join("port")
    }
    pub fn save_secret(&self, c: &RemoteConfig) -> Result<()> {
        self.ensure()?;
        write_private(&self.secret_file(), &serde_json::to_vec_pretty(c)?)
    }
    pub fn remote_config(&self) -> Result<Option<RemoteConfig>> {
        match fs::read(self.secret_file()) {
            Ok(bytes) => Ok(Some(
                serde_json::from_slice(&bytes).context("Invalid remote.secret.json")?,
            )),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    pub fn control_secret(&self) -> Result<String> {
        self.ensure()?;
        if !self.control_file().exists() {
            let mut random = [0u8; 32];
            rand::rngs::OsRng.fill_bytes(&mut random);
            write_private(
                &self.control_file(),
                URL_SAFE_NO_PAD.encode(random).as_bytes(),
            )?;
        }
        Ok(fs::read_to_string(self.control_file())?.trim().to_owned())
    }
    pub fn current_port(&self) -> Result<u16> {
        let s = fs::read_to_string(self.port_file())
            .context("Daemon port file not found. Is it running?")?;
        Ok(s.trim().parse()?)
    }
}

pub fn write_private(path: &Path, value: &[u8]) -> Result<()> {
    let tmp = path.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        std::io::Write::write_all(&mut file, value)?;
        file.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        fs::write(&tmp, value)?;
    }
    #[cfg(windows)]
    if path.exists() {
        fs::remove_file(path)?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}
fn restrict_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

#[derive(Clone)]
pub struct Store {
    db: Arc<Mutex<Connection>>,
}
impl Store {
    pub fn open(paths: &Paths) -> Result<Self> {
        paths.ensure()?;
        let conn = Connection::open(paths.local_db())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(paths.local_db(), fs::Permissions::from_mode(0o600))?;
        }
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;
        CREATE TABLE IF NOT EXISTS jobs (id TEXT PRIMARY KEY, doc TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS runs (
            id TEXT PRIMARY KEY,
            job_id TEXT NOT NULL,
            job_name TEXT NOT NULL,
            slot_ms INTEGER NOT NULL,
            trigger TEXT NOT NULL,
            status TEXT NOT NULL,
            attempts INTEGER NOT NULL DEFAULT 0,
            started_at_ms INTEGER NOT NULL,
            finished_at_ms INTEGER,
            duration_ms INTEGER,
            message TEXT NOT NULL DEFAULT '',
            UNIQUE(job_id, slot_ms, trigger)
        );
        CREATE INDEX IF NOT EXISTS runs_idx ON runs(started_at_ms DESC);
        CREATE INDEX IF NOT EXISTS runs_job_idx ON runs(job_id, started_at_ms DESC);
        UPDATE runs SET status='interrupted', finished_at_ms=strftime('%s','now')*1000,
            message='Daemon stopped before the attempt finished' WHERE status='running';",
        )?;
        Ok(Self {
            db: Arc::new(Mutex::new(conn)),
        })
    }
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.db.lock().map_err(|_| anyhow!("SQLite mutex poisoned"))
    }
    pub fn jobs(&self) -> Result<Vec<Job>> {
        let db = self.lock()?;
        let mut stmt = db.prepare("SELECT doc FROM jobs ORDER BY id")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect()
    }
    pub fn job(&self, id: &str) -> Result<Option<Job>> {
        let db = self.lock()?;
        let doc: Option<String> = db
            .query_row("SELECT doc FROM jobs WHERE id=?", [id], |r| r.get(0))
            .optional()?;
        doc.map(|d| serde_json::from_str(&d).map_err(Into::into))
            .transpose()
    }
    pub fn get_meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .lock()?
            .query_row("SELECT value FROM meta WHERE key=?", [key], |r| r.get(0))
            .optional()?)
    }
    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.lock()?.execute("INSERT INTO meta(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, value])?;
        Ok(())
    }
    pub fn save_manifest(&self, manifest: &Manifest) -> Result<()> {
        manifest.validate()?;
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        tx.execute("DELETE FROM jobs", [])?;
        for job in &manifest.jobs {
            tx.execute(
                "INSERT INTO jobs(id,doc) VALUES (?,?)",
                params![job.id, serde_json::to_string(job)?],
            )?;
        }
        tx.execute("INSERT INTO meta(key,value) VALUES('remote_revision',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [manifest.revision.to_string()])?;
        tx.execute("INSERT INTO meta(key,value) VALUES('remote_updated_at_ms',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [manifest.updated_at_ms.to_string()])?;
        tx.commit()?;
        Ok(())
    }
    pub fn snapshot(&self) -> Result<Manifest> {
        Ok(Manifest {
            schema_version: 1,
            revision: self
                .get_meta("remote_revision")?
                .and_then(|x| x.parse().ok())
                .unwrap_or(0),
            updated_at_ms: self
                .get_meta("remote_updated_at_ms")?
                .and_then(|x| x.parse().ok())
                .unwrap_or(0),
            jobs: self.jobs()?,
        })
    }
    pub fn claim(&self, job: &Job, slot_ms: i64, trigger: &str) -> Result<Option<RunRecord>> {
        let item = RunRecord {
            id: uuid::Uuid::new_v4().to_string(),
            job_id: job.id.clone(),
            job_name: job.name.clone(),
            slot_ms,
            trigger: trigger.to_owned(),
            status: "running".into(),
            attempts: 0,
            started_at_ms: now_ms(),
            finished_at_ms: None,
            duration_ms: None,
            message: String::new(),
        };
        let inserted = self.lock()?.execute(
            "INSERT OR IGNORE INTO runs(id, job_id, job_name, slot_ms, trigger, status, attempts, started_at_ms, message)
            VALUES(?,?,?,?,?,?,?,?,?)",
            params![item.id, item.job_id, item.job_name, item.slot_ms, item.trigger, item.status, item.attempts, item.started_at_ms, item.message])?;
        Ok((inserted == 1).then_some(item))
    }
    pub fn finish(&self, record: &RunRecord) -> Result<()> {
        self.lock()?.execute("UPDATE runs SET status=?,attempts=?,finished_at_ms=?,duration_ms=?,message=? WHERE id=?",
            params![record.status, record.attempts, record.finished_at_ms, record.duration_ms, record.message, record.id])?;
        Ok(())
    }
    pub fn runs(&self, limit: usize, job: Option<&str>) -> Result<Vec<RunRecord>> {
        let db = self.lock()?;
        let limit = limit.clamp(1, 500) as i64;
        let read = |r: &rusqlite::Row<'_>| -> rusqlite::Result<RunRecord> {
            Ok(RunRecord {
                id: r.get(0)?,
                job_id: r.get(1)?,
                job_name: r.get(2)?,
                slot_ms: r.get(3)?,
                trigger: r.get(4)?,
                status: r.get(5)?,
                attempts: r.get(6)?,
                started_at_ms: r.get(7)?,
                finished_at_ms: r.get(8)?,
                duration_ms: r.get(9)?,
                message: r.get(10)?,
            })
        };
        let query = "SELECT id, job_id, job_name, slot_ms, trigger, status, attempts, started_at_ms, finished_at_ms, duration_ms, message FROM runs";
        if let Some(id) = job {
            let mut stmt = db.prepare(&format!(
                "{query} WHERE job_id=? ORDER BY started_at_ms DESC LIMIT ?"
            ))?;
            let result = stmt
                .query_map(params![id, limit], read)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(result)
        } else {
            let mut stmt = db.prepare(&format!("{query} ORDER BY started_at_ms DESC LIMIT ?"))?;
            let result = stmt
                .query_map([limit], read)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(result)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn store_roundtrip() {
        let p = Paths {
            root: std::env::temp_dir().join(format!("mvnxcron-test-{}", uuid::Uuid::new_v4())),
        };
        let s = Store::open(&p).unwrap();
        assert_eq!(s.snapshot().unwrap().revision, 0);
        s.save_manifest(&Manifest {
            revision: 3,
            updated_at_ms: 9,
            ..Default::default()
        })
        .unwrap();
        assert_eq!(s.snapshot().unwrap().revision, 3);
        drop(s);
        fs::remove_dir_all(&p.root).unwrap();
    }
}
