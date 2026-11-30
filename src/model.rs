use anyhow::{bail, Context, Result};
use chrono::Utc;
use cron_parser::Schedule;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

pub fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Shell,
    Http,
    Exec,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub kind: TaskKind,
    #[serde(default)]
    pub script: String,
    #[serde(default)]
    pub url: String,
    #[serde(default = "default_method")]
    pub method: String,
    #[serde(default)]
    pub headers: serde_json::Map<String, Value>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
}
fn default_method() -> String {
    "GET".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub name: String,
    /// Standard five-field cron expression: minute hour day-of-month month day-of-week.
    pub cron: String,
    #[serde(default = "default_tz")]
    pub timezone: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub catch_up: bool,
    #[serde(default = "default_retry")]
    pub retries: u32,
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    pub task: Task,
    #[serde(default)]
    pub created_at_ms: i64,
    #[serde(default)]
    pub updated_at_ms: i64,
}
fn default_tz() -> String {
    "UTC".into()
}
fn default_true() -> bool {
    true
}
fn default_retry() -> u32 {
    1
}
fn default_timeout() -> u64 {
    60
}

impl Job {
    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() || self.name.len() > 160 {
            bail!("Job name must be 1..160 characters");
        }
        let _: Schedule = self
            .cron
            .parse()
            .context("Invalid five-field cron schedule")?;
        let _: chrono_tz::Tz = self.timezone.parse().context("Unknown IANA timezone")?;
        if self.retries > 20 {
            bail!("Retries must be 0..20");
        }
        if !(1..=3600).contains(&self.timeout_secs) {
            bail!("Timeout must be 1..3600 seconds");
        }
        match self.task.kind {
            TaskKind::Shell if self.task.script.trim().is_empty() => {
                bail!("Shell script is required")
            }
            TaskKind::Exec if self.task.program.trim().is_empty() => {
                bail!("Executable path is required")
            }
            TaskKind::Http => {
                let u = url::Url::parse(&self.task.url).context("Invalid HTTP URL")?;
                if !["http", "https"].contains(&u.scheme()) {
                    bail!("Only http/https are supported");
                }
                let _: reqwest::Method = self.task.method.parse().context("Invalid HTTP method")?;
                for (k, v) in &self.task.headers {
                    let _: reqwest::header::HeaderName =
                        k.parse().context("Invalid header name")?;
                    if !v.is_string() {
                        bail!("Header values must be strings");
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
    pub fn prepared(mut self, existing: Option<&Job>) -> Result<Self> {
        self.id = existing
            .map(|e| e.id.clone())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        self.created_at_ms = existing.map(|e| e.created_at_ms).unwrap_or_else(now_ms);
        self.updated_at_ms = now_ms();
        self.validate()?;
        Ok(self)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub revision: i64,
    pub updated_at_ms: i64,
    pub jobs: Vec<Job>,
}
impl Default for Manifest {
    fn default() -> Self {
        Self {
            schema_version: 1,
            revision: 0,
            updated_at_ms: 0,
            jobs: vec![],
        }
    }
}
impl Manifest {
    pub fn validate(&self) -> Result<()> {
        if self.schema_version != 1 {
            bail!("Unsupported backup schema version");
        }
        if self.jobs.len() > 5000 {
            bail!("Too many jobs (maximum 5000)");
        }
        let mut ids = std::collections::HashSet::new();
        for job in &self.jobs {
            job.validate()?;
            if !ids.insert(&job.id) {
                bail!("Duplicate job id");
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteProvider {
    Sqlite,
    Postgres,
    Mysql,
    Libsql,
    Mongo,
    Firebase,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteConfig {
    pub provider: RemoteProvider,
    /// Database URL, local remote-state SQLite file path, Firebase RTDB base URL, or libSQL endpoint.
    pub url: String,
    #[serde(default)]
    pub token: String,
    /// MongoDB logical database (required for MongoDB).
    #[serde(default)]
    pub database: String,
    /// Firebase RTDB path, e.g. "mvnxcron".
    #[serde(default = "default_namespace")]
    pub namespace: String,
}
fn default_namespace() -> String {
    "mvnxcron".into()
}
impl RemoteConfig {
    pub fn validate(&self) -> Result<()> {
        if self.url.trim().is_empty() {
            bail!("Remote URL is required");
        }
        match self.provider {
            RemoteProvider::Firebase => {
                let u = url::Url::parse(&self.url)?;
                if u.scheme() != "https" {
                    bail!("Firebase requires HTTPS");
                }
                if self.namespace.is_empty()
                    || !self
                        .namespace
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                {
                    bail!("Invalid Firebase namespace");
                }
            }
            RemoteProvider::Mongo => {
                if self.database.is_empty() {
                    bail!("MongoDB database is required");
                }
                if !self.url.starts_with("mongodb://") && !self.url.starts_with("mongodb+srv://") {
                    bail!("Expected mongodb URL");
                }
            }
            RemoteProvider::Libsql => {
                if !self.url.starts_with("libsql://") && !self.url.starts_with("https://") {
                    bail!("libSQL requires libsql:// or https:// URL");
                }
            }
            RemoteProvider::Sqlite => {
                if !self.url.starts_with("sqlite:") {
                    bail!("SQLite remote needs sqlite:///absolute/path.db or sqlite:relative.db");
                }
            }
            RemoteProvider::Postgres => {
                if !self.url.starts_with("postgres://") && !self.url.starts_with("postgresql://") {
                    bail!("Expected postgres URL");
                }
            }
            RemoteProvider::Mysql => {
                if !self.url.starts_with("mysql://") {
                    bail!("Expected mysql URL");
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub id: String,
    pub job_id: String,
    pub job_name: String,
    pub slot_ms: i64,
    pub trigger: String,
    pub status: String,
    pub attempts: i64,
    pub started_at_ms: i64,
    pub finished_at_ms: Option<i64>,
    pub duration_ms: Option<i64>,
    pub message: String,
}
