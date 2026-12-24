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
    pub local_db_override: Option<PathBuf>,
}
impl Paths {
    pub fn new(override_path: Option<PathBuf>) -> Result<Self> {
        let root = if let Some(p) = override_path {
            p
        } else if let Ok(v) = std::env::var("MVNXCRON_DATA_DIR") {
            PathBuf::from(v)
        } else if cfg!(windows) {
            PathBuf::from(
                std::env::var_os("LOCALAPPDATA")
                    .filter(|v| !v.is_empty())
                    .context("LOCALAPPDATA not set; use --data-dir")?,
            )
            .join("mvnxcron")
        } else if let Ok(v) = std::env::var("XDG_STATE_HOME") {
            PathBuf::from(v).join("mvnxcron")
        } else {
            PathBuf::from(std::env::var("HOME").context("HOME not set; use --data-dir")?)
                .join(".local/state/mvnxcron")
        };
        Ok(Self {
            root,
            local_db_override: None,
        })
    }
    pub fn with_local_db(mut self, local_db: Option<PathBuf>) -> Self {
        self.local_db_override = local_db;
        self
    }
    pub fn ensure(&self) -> Result<()> {
        fs::create_dir_all(&self.root)?;
        restrict_dir(&self.root)?;
        Ok(())
    }
    pub fn local_db(&self) -> PathBuf {
        self.local_db_override
            .clone()
            .unwrap_or_else(|| self.root.join("cache.sqlite3"))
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
    // std::fs::rename replaces an existing file on Windows too. Don't remove
    // the last good secret/port file before the replacement succeeds.
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(tmp);
        return Err(error.into());
    }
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
        let db_path = paths.local_db();
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() && parent != paths.root {
                fs::create_dir_all(parent)?;
                restrict_dir(parent)?;
            }
        }
        let conn = Connection::open(&db_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&db_path, fs::Permissions::from_mode(0o600))?;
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
        let db = self.lock()?;
        Self::insert_claim(&db, job, slot_ms, trigger)
    }

    /// Claim a scheduled run only if the job remains enabled and unchanged in
    /// the local database. This lookup and insertion share the SQLite mutex,
    /// preventing a remote sync from disabling or replacing the job between them.
    pub fn claim_current_scheduled(&self, job: &Job, slot_ms: i64) -> Result<Option<RunRecord>> {
        if !job.enabled {
            return Ok(None);
        }
        let db = self.lock()?;
        let current_doc: Option<String> = db
            .query_row("SELECT doc FROM jobs WHERE id=?", [job.id.as_str()], |r| {
                r.get(0)
            })
            .optional()?;
        let expected_doc = serde_json::to_string(job)?;
        if current_doc.as_deref() != Some(expected_doc.as_str()) {
            // Disabled, deleted, or edited after the scheduler loaded its list.
            return Ok(None);
        }
        Self::insert_claim(&db, job, slot_ms, "cron")
    }

    fn insert_claim(
        db: &Connection,
        job: &Job,
        slot_ms: i64,
        trigger: &str,
    ) -> Result<Option<RunRecord>> {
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
        let inserted = db.execute(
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
    pub fn cleared_watermark(&self, job_id: &str) -> Result<i64> {
        let global = self
            .get_meta("runs_cleared_at_ms")?
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        let per_job = self
            .get_meta(&format!("runs_cleared_at_ms:{job_id}"))?
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        Ok(global.max(per_job))
    }
    pub fn clear_runs(&self, job_id: Option<&str>) -> Result<usize> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let deleted = match job_id {
            Some(id) => {
                let count = tx.execute(
                    "DELETE FROM runs WHERE job_id=? AND status != 'running'",
                    [id],
                )?;
                advance_meta_max(&tx, &format!("runs_cleared_at_ms:{id}"), now_ms())?;
                count
            }
            None => {
                let count = tx.execute("DELETE FROM runs WHERE status != 'running'", [])?;
                advance_meta_max(&tx, "runs_cleared_at_ms", now_ms())?;
                count
            }
        };
        tx.commit()?;
        Ok(deleted)
    }
    pub fn delete_run(&self, run_id: &str) -> Result<bool> {
        let mut db = self.lock()?;
        let tx = db.transaction()?;
        let row: Option<(String, i64, String, String)> = tx
            .query_row(
                "SELECT job_id, slot_ms, trigger, status FROM runs WHERE id=?",
                [run_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((job_id, slot_ms, trigger, status)) = row else {
            return Ok(false);
        };
        if status == "running" {
            return Ok(false);
        }
        let deleted = tx.execute(
            "DELETE FROM runs WHERE id=? AND status != 'running'",
            [run_id],
        )?;
        if deleted == 1 && trigger == "cron" {
            advance_meta_max(&tx, &format!("runs_cleared_at_ms:{job_id}"), slot_ms)?;
        }
        tx.commit()?;
        Ok(deleted == 1)
    }
}

fn advance_meta_max(tx: &rusqlite::Transaction<'_>, key: &str, candidate: i64) -> Result<()> {
    let existing: i64 = tx
        .query_row("SELECT value FROM meta WHERE key=?", [key], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
        .and_then(|s| s.parse::<i64>().ok())
        .unwrap_or(0);
    let next = existing.max(candidate);
    tx.execute(
        "INSERT INTO meta(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, next.to_string()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn store_roundtrip() {
        let p = Paths {
            root: std::env::temp_dir().join(format!("mvnxcron-test-{}", uuid::Uuid::new_v4())),
            local_db_override: None,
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

    fn make_test_job(id: &str, name: &str) -> Job {
        Job {
            id: id.into(),
            name: name.into(),
            group: String::new(),
            cron: "* * * * *".into(),
            timezone: "UTC".into(),
            enabled: true,
            catch_up: false,
            retries: 1,
            timeout_secs: 30,
            created_at_ms: 1,
            updated_at_ms: 1,
            task: crate::model::Task {
                kind: crate::model::TaskKind::Shell,
                script: "echo ok".into(),
                url: String::new(),
                method: "GET".into(),
                headers: serde_json::Map::new(),
                body: String::new(),
                program: String::new(),
                args: vec![],
            },
        }
    }

    #[test]
    fn scheduled_claim_requires_job_still_enabled_after_sync() {
        let p = Paths {
            root: std::env::temp_dir().join(format!(
                "mvnxcron-sync-enabled-test-{}",
                uuid::Uuid::new_v4()
            )),
            local_db_override: None,
        };
        let s = Store::open(&p).unwrap();
        let mut original = make_test_job("job-a", "Job A");
        original.catch_up = true;
        let save = |job: Option<Job>, revision| {
            s.save_manifest(&Manifest {
                revision,
                updated_at_ms: revision,
                jobs: job.into_iter().collect(),
                ..Default::default()
            })
            .unwrap();
        };

        save(Some(original.clone()), 1);
        let mut disabled = original.clone();
        disabled.enabled = false;
        disabled.updated_at_ms = 2;
        save(Some(disabled), 2);
        assert!(s
            .claim_current_scheduled(&original, 1_000)
            .unwrap()
            .is_none());
        assert!(s
            .claim_current_scheduled(&original, 2_000)
            .unwrap()
            .is_none());

        save(None, 3);
        assert!(s
            .claim_current_scheduled(&original, 3_000)
            .unwrap()
            .is_none());

        let mut changed = original.clone();
        changed.cron = "0 5 * * *".into();
        changed.updated_at_ms = 4;
        save(Some(changed), 4);
        assert!(s
            .claim_current_scheduled(&original, 4_000)
            .unwrap()
            .is_none());

        save(Some(original.clone()), 5);
        assert!(s
            .claim_current_scheduled(&original, 5_000)
            .unwrap()
            .is_some());
        assert!(s
            .claim_current_scheduled(&original, 5_000)
            .unwrap()
            .is_none());

        drop(s);
        fs::remove_dir_all(&p.root).unwrap();
    }

    #[test]
    fn clear_and_delete_runs_respect_running_and_watermarks() {
        let p = Paths {
            root: std::env::temp_dir().join(format!("mvnxcron-runs-test-{}", uuid::Uuid::new_v4())),
            local_db_override: None,
        };
        let s = Store::open(&p).unwrap();
        let job_a = make_test_job("job-a", "Job A");
        let job_b = make_test_job("job-b", "Job B");

        let mut r_a1 = s.claim(&job_a, 1_000, "cron").unwrap().unwrap();
        r_a1.status = "success".into();
        r_a1.finished_at_ms = Some(1_100);
        s.finish(&r_a1).unwrap();

        let mut r_a2 = s.claim(&job_a, 2_000, "manual").unwrap().unwrap();
        r_a2.status = "failed".into();
        r_a2.finished_at_ms = Some(2_100);
        s.finish(&r_a2).unwrap();

        let mut r_b1 = s.claim(&job_b, 3_000, "cron").unwrap().unwrap();
        r_b1.status = "success".into();
        r_b1.finished_at_ms = Some(3_100);
        s.finish(&r_b1).unwrap();

        let r_b_running = s.claim(&job_b, 4_000, "cron").unwrap().unwrap();

        // Running entry cannot be deleted individually.
        assert!(!s.delete_run(&r_b_running.id).unwrap());

        // Finished cron entry can be deleted and advances per-job watermark.
        assert!(s.delete_run(&r_a1.id).unwrap());
        assert_eq!(s.cleared_watermark("job-a").unwrap(), 1_000);
        assert_eq!(s.cleared_watermark("job-b").unwrap(), 0);

        // Clearing by job only deletes finished runs for that job.
        assert_eq!(s.clear_runs(Some("job-a")).unwrap(), 1);
        assert_eq!(s.runs(10, Some("job-a")).unwrap().len(), 0);
        assert_eq!(s.runs(10, Some("job-b")).unwrap().len(), 2);
        assert!(s.cleared_watermark("job-a").unwrap() >= 1_000);

        // Clearing all deletes remaining finished runs while keeping running ones.
        assert_eq!(s.clear_runs(None).unwrap(), 1);
        let remaining = s.runs(10, None).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, r_b_running.id);
        assert!(s.cleared_watermark("job-b").unwrap() > 0);

        drop(s);
        fs::remove_dir_all(&p.root).unwrap();
    }
}
