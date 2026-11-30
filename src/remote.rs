//! Remote state adapters. Exactly one document/row is the source of truth.
//! All writes use optimistic revision checking and must come from the CMS mutation path.
use crate::model::{Manifest, RemoteConfig, RemoteProvider};
use anyhow::{anyhow, bail, Context, Result};
use mongodb::{
    bson::{doc, Document},
    Client as MongoClient,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sqlx::{AnyPool, Row};

const SQL_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS mvnx_state (id VARCHAR(32) PRIMARY KEY, revision BIGINT NOT NULL, updated_at_ms BIGINT NOT NULL, payload TEXT NOT NULL)";

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct Head {
    pub revision: i64,
    pub updated_at_ms: i64,
}

pub struct Remote {
    cfg: RemoteConfig,
}
impl Remote {
    pub fn new(cfg: RemoteConfig) -> Result<Self> {
        cfg.validate()?;
        Ok(Self { cfg })
    }

    pub async fn head(&self) -> Result<Head> {
        match self.cfg.provider {
            RemoteProvider::Sqlite => {
                let db = sqlite(&self.cfg.url)?;
                let row: Option<(i64, i64)> = db
                    .query_row(
                        "SELECT revision, updated_at_ms FROM mvnx_state WHERE id='main'",
                        [],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                Ok(row
                    .map(|(revision, updated_at_ms)| Head {
                        revision,
                        updated_at_ms,
                    })
                    .unwrap_or_default())
            }
            RemoteProvider::Postgres | RemoteProvider::Mysql => {
                let pool = sql_pool(&self.cfg.url).await?;
                let row =
                    sqlx::query("SELECT revision, updated_at_ms FROM mvnx_state WHERE id='main'")
                        .fetch_optional(&pool)
                        .await?;
                let result = match row {
                    Some(r) => Head {
                        revision: r.try_get("revision")?,
                        updated_at_ms: r.try_get("updated_at_ms")?,
                    },
                    None => Head::default(),
                };
                pool.close().await;
                Ok(result)
            }
            RemoteProvider::Libsql => {
                let db = libsql_db(&self.cfg).await?;
                let conn = db.connect()?;
                conn.execute(SQL_SCHEMA, ()).await?;
                let mut rows = conn
                    .query(
                        "SELECT revision, updated_at_ms FROM mvnx_state WHERE id='main'",
                        (),
                    )
                    .await?;
                Ok(if let Some(row) = rows.next().await? {
                    Head {
                        revision: row.get(0)?,
                        updated_at_ms: row.get(1)?,
                    }
                } else {
                    Head::default()
                })
            }
            RemoteProvider::Mongo => {
                let col = mongo_collection(&self.cfg).await?;
                let d = col
                    .find_one(doc! {"_id":"main"})
                    .projection(doc! {"revision":1, "updated_at_ms":1})
                    .await?;
                Ok(if let Some(d) = d {
                    Head {
                        revision: d.get_i64("revision")?,
                        updated_at_ms: d.get_i64("updated_at_ms")?,
                    }
                } else {
                    Head::default()
                })
            }
            RemoteProvider::Firebase => {
                let resp = firebase_client(&self.cfg)
                    .get(firebase_endpoint(&self.cfg, true))
                    .send()
                    .await?
                    .error_for_status()?;
                let rev: Option<i64> = resp.json().await?;
                if let Some(revision) = rev {
                    // Metadata is a tiny separate read; full manifest is never downloaded here.
                    let resp = firebase_client(&self.cfg)
                        .get(format!("{}/updated_at_ms.json", firebase_root(&self.cfg)))
                        .send()
                        .await?
                        .error_for_status()?;
                    let updated_at_ms: Option<i64> = resp.json().await?;
                    Ok(Head {
                        revision,
                        updated_at_ms: updated_at_ms.unwrap_or(0),
                    })
                } else {
                    Ok(Head::default())
                }
            }
        }
    }

    pub async fn load(&self) -> Result<Manifest> {
        let payload: Option<String> = match self.cfg.provider {
            RemoteProvider::Sqlite => sqlite(&self.cfg.url)?
                .query_row("SELECT payload FROM mvnx_state WHERE id='main'", [], |r| {
                    r.get(0)
                })
                .optional()?,
            RemoteProvider::Postgres | RemoteProvider::Mysql => {
                let pool = sql_pool(&self.cfg.url).await?;
                let row = sqlx::query("SELECT payload FROM mvnx_state WHERE id='main'")
                    .fetch_optional(&pool)
                    .await?;
                let result = row.map(|r| r.try_get::<String, _>("payload")).transpose()?;
                pool.close().await;
                result
            }
            RemoteProvider::Libsql => {
                let db = libsql_db(&self.cfg).await?;
                let conn = db.connect()?;
                conn.execute(SQL_SCHEMA, ()).await?;
                let mut rows = conn
                    .query("SELECT payload FROM mvnx_state WHERE id='main'", ())
                    .await?;
                if let Some(row) = rows.next().await? {
                    Some(row.get(0)?)
                } else {
                    None
                }
            }
            RemoteProvider::Mongo => {
                let col = mongo_collection(&self.cfg).await?;
                col.find_one(doc! {"_id":"main"})
                    .await?
                    .map(|d| d.get_str("payload").map(str::to_owned))
                    .transpose()?
            }
            RemoteProvider::Firebase => {
                let resp = firebase_client(&self.cfg)
                    .get(firebase_endpoint(&self.cfg, false))
                    .send()
                    .await?
                    .error_for_status()?;
                let obj: Option<Manifest> = resp.json().await?;
                if let Some(manifest) = obj {
                    manifest.validate()?;
                    return Ok(manifest);
                }
                return Ok(Manifest::default());
            }
        };
        let manifest: Manifest = payload
            .map(|p| serde_json::from_str(&p))
            .transpose()?
            .unwrap_or_default();
        manifest.validate()?;
        Ok(manifest)
    }

    /// Compare-and-swap: aborts if another writer has changed the revision.
    pub async fn save(&self, expected_revision: i64, next: &Manifest) -> Result<()> {
        if next.revision != expected_revision + 1 {
            bail!("Invalid revision transition");
        }
        next.validate()?;
        let payload = serde_json::to_string(next)?;
        match self.cfg.provider {
            RemoteProvider::Sqlite => {
                let mut db = sqlite(&self.cfg.url)?;
                let tx = db.transaction()?;
                let affected = tx.execute("UPDATE mvnx_state SET revision=?,updated_at_ms=?,payload=? WHERE id='main' AND revision=?",
                    params![next.revision, next.updated_at_ms, payload, expected_revision])?;
                if affected == 0 {
                    if expected_revision == 0 {
                        tx.execute("INSERT INTO mvnx_state(id,revision,updated_at_ms,payload) VALUES('main',?,?,?)", params![next.revision, next.updated_at_ms, payload])?;
                    } else {
                        bail!("Remote revision conflict");
                    }
                }
                tx.commit()?;
            }
            RemoteProvider::Postgres | RemoteProvider::Mysql => {
                let pool = sql_pool(&self.cfg.url).await?;
                let mut tx = pool.begin().await?;
                let update_sql = if matches!(self.cfg.provider, RemoteProvider::Postgres) {
                    "UPDATE mvnx_state SET revision=$1,updated_at_ms=$2,payload=$3 WHERE id='main' AND revision=$4"
                } else {
                    "UPDATE mvnx_state SET revision=?,updated_at_ms=?,payload=? WHERE id='main' AND revision=?"
                };
                let result = sqlx::query(update_sql)
                    .bind(next.revision)
                    .bind(next.updated_at_ms)
                    .bind(&payload)
                    .bind(expected_revision)
                    .execute(&mut *tx)
                    .await?;
                if result.rows_affected() == 0 {
                    if expected_revision != 0 {
                        bail!("Remote revision conflict");
                    }
                    let insert_sql = if matches!(self.cfg.provider, RemoteProvider::Postgres) {
                        "INSERT INTO mvnx_state(id,revision,updated_at_ms,payload) VALUES('main',$1,$2,$3)"
                    } else {
                        "INSERT INTO mvnx_state(id,revision,updated_at_ms,payload) VALUES('main',?,?,?)"
                    };
                    sqlx::query(insert_sql)
                        .bind(next.revision)
                        .bind(next.updated_at_ms)
                        .bind(&payload)
                        .execute(&mut *tx)
                        .await?;
                }
                tx.commit().await?;
                pool.close().await;
            }
            RemoteProvider::Libsql => {
                let db = libsql_db(&self.cfg).await?;
                let conn = db.connect()?;
                conn.execute(SQL_SCHEMA, ()).await?;
                let affected = conn.execute("UPDATE mvnx_state SET revision=?,updated_at_ms=?,payload=? WHERE id='main' AND revision=?",
                    libsql::params![next.revision, next.updated_at_ms, payload.clone(), expected_revision]).await?;
                if affected == 0 {
                    if expected_revision != 0 {
                        bail!("Remote revision conflict");
                    }
                    conn.execute("INSERT INTO mvnx_state(id,revision,updated_at_ms,payload) VALUES('main',?,?,?)",
                        libsql::params![next.revision, next.updated_at_ms, payload]).await?;
                }
            }
            RemoteProvider::Mongo => {
                let col = mongo_collection(&self.cfg).await?;
                let replacement = doc! {"_id":"main", "revision":next.revision, "updated_at_ms":next.updated_at_ms, "payload":payload};
                let result = col
                    .replace_one(
                        doc! {"_id":"main","revision":expected_revision},
                        replacement.clone(),
                    )
                    .await?;
                if result.matched_count == 0 {
                    if expected_revision != 0 {
                        bail!("Remote revision conflict");
                    }
                    col.insert_one(replacement)
                        .await
                        .context("Remote revision conflict / insert failed")?;
                }
            }
            RemoteProvider::Firebase => {
                // Firebase conditional REST PUT: ETag prevents lost concurrent CMS edits.
                let client = firebase_client(&self.cfg);
                let url = firebase_endpoint(&self.cfg, false);
                let current = client
                    .get(&url)
                    .header("X-Firebase-ETag", "true")
                    .send()
                    .await?
                    .error_for_status()?;
                let tag = current
                    .headers()
                    .get("etag")
                    .ok_or_else(|| anyhow!("Firebase did not return an ETag"))?
                    .to_str()?
                    .to_string();
                let observed: Option<Manifest> = current.json().await?;
                if observed.map(|m| m.revision).unwrap_or(0) != expected_revision {
                    bail!("Remote revision conflict");
                }
                let resp = client
                    .put(url)
                    .header("if-match", tag)
                    .json(next)
                    .send()
                    .await?;
                if resp.status() == reqwest::StatusCode::PRECONDITION_FAILED {
                    bail!("Remote revision conflict");
                }
                resp.error_for_status()?;
            }
        }
        Ok(())
    }
}

fn sqlite(url: &str) -> Result<Connection> {
    let path = url
        .strip_prefix("sqlite://")
        .or_else(|| url.strip_prefix("sqlite:"))
        .context("Invalid SQLite URL")?;
    if path.is_empty() || path == ":memory:" {
        bail!("Remote SQLite must be a persistent file");
    }
    let db =
        Connection::open(path).with_context(|| format!("Opening remote SQLite file: {path}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    db.execute(SQL_SCHEMA, [])?;
    Ok(db)
}
async fn sql_pool(url: &str) -> Result<AnyPool> {
    sqlx::any::install_default_drivers();
    let pool = sqlx::any::AnyPoolOptions::new()
        .max_connections(3)
        .connect(url)
        .await?;
    sqlx::query(SQL_SCHEMA).execute(&pool).await?;
    Ok(pool)
}
async fn libsql_db(cfg: &RemoteConfig) -> Result<libsql::Database> {
    Ok(
        libsql::Builder::new_remote(cfg.url.clone(), cfg.token.clone())
            .build()
            .await?,
    )
}
async fn mongo_collection(cfg: &RemoteConfig) -> Result<mongodb::Collection<Document>> {
    let client = MongoClient::with_uri_str(&cfg.url).await?;
    Ok(client.database(&cfg.database).collection("mvnxcron_state"))
}
fn firebase_root(cfg: &RemoteConfig) -> String {
    format!("{}/{}/state", cfg.url.trim_end_matches('/'), cfg.namespace)
}
fn firebase_endpoint(cfg: &RemoteConfig, revision_only: bool) -> String {
    if revision_only {
        format!("{}/revision.json", firebase_root(cfg))
    } else {
        format!("{}.json", firebase_root(cfg))
    }
}
fn firebase_client(cfg: &RemoteConfig) -> reqwest::Client {
    let mut headers = reqwest::header::HeaderMap::new();
    if !cfg.token.is_empty() {
        if let Ok(value) = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", cfg.token))
        {
            headers.insert(reqwest::header::AUTHORIZATION, value);
        }
    }
    reqwest::Client::builder()
        .default_headers(headers)
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .expect("reqwest client")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::now_ms;

    #[tokio::test]
    async fn sqlite_remote_compare_and_swap() {
        let path =
            std::env::temp_dir().join(format!("mvnxcron-remote-test-{}.db", uuid::Uuid::new_v4()));
        let config = RemoteConfig {
            provider: RemoteProvider::Sqlite,
            url: format!("sqlite://{}", path.display()),
            token: String::new(),
            database: String::new(),
            namespace: "mvnxcron".to_owned(),
        };
        let remote = Remote::new(config).unwrap();
        assert_eq!(remote.head().await.unwrap().revision, 0);
        let first = Manifest {
            revision: 1,
            updated_at_ms: now_ms(),
            ..Manifest::default()
        };
        remote.save(0, &first).await.unwrap();
        assert_eq!(remote.head().await.unwrap().revision, 1);
        assert_eq!(remote.load().await.unwrap().revision, 1);
        assert!(remote.save(0, &first).await.is_err());
        let second = Manifest {
            revision: 2,
            updated_at_ms: now_ms(),
            ..Manifest::default()
        };
        remote.save(1, &second).await.unwrap();
        assert_eq!(remote.load().await.unwrap().revision, 2);
        std::fs::remove_file(path).unwrap();
    }
}
