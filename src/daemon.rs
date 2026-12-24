use crate::{
    api,
    model::{Manifest, RemoteConfig},
    remote::Remote,
    scheduler,
    store::{Paths, Store},
};
use anyhow::{anyhow, bail, Context as _, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use rand::RngCore;
use sha2::Digest;
use std::{
    collections::HashSet,
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::{watch, Mutex, RwLock, Semaphore};

#[derive(Clone)]
pub struct App {
    pub paths: Paths,
    pub store: Store,
    pub token: Arc<RwLock<Option<String>>>,
    pub control_secret: String,
    pub mutation: Arc<Mutex<()>>,
    pub sync_state: Arc<RwLock<SyncState>>,
    pub inflight: Arc<Mutex<HashSet<String>>>,
    pub capacity: Arc<Semaphore>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct SyncState {
    pub last_check_ms: Option<i64>,
    pub last_success_ms: Option<i64>,
    pub last_error: Option<String>,
}

impl App {
    pub fn new(paths: Paths, max_parallel: usize) -> Result<Self> {
        let store = Store::open(&paths)?;
        let control_secret = paths.control_secret()?;
        Ok(Self {
            paths,
            store,
            control_secret,
            token: Arc::new(RwLock::new(None)),
            mutation: Arc::new(Mutex::new(())),
            sync_state: Arc::new(RwLock::new(SyncState::default())),
            inflight: Arc::new(Mutex::new(HashSet::new())),
            capacity: Arc::new(Semaphore::new(max_parallel)),
        })
    }
    pub async fn rotate_token(&self) -> String {
        let mut bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        let token = URL_SAFE_NO_PAD.encode(bytes);
        *self.token.write().await = Some(token.clone());
        token
    }
    pub async fn revoke_token(&self) {
        *self.token.write().await = None;
    }
    pub fn remote_identity(&self) -> Result<String> {
        let cfg = self
            .paths
            .remote_config()?
            .context("Remote not configured")?;
        let identity = format!(
            "{:?}|{}|{}|{}",
            cfg.provider, cfg.url, cfg.database, cfg.namespace
        );
        Ok(format!("{:x}", sha2::Sha256::digest(identity.as_bytes())))
    }
    pub async fn remote(&self) -> Result<Remote> {
        let cfg: RemoteConfig = self
            .paths
            .remote_config()?
            .context("Remote is not configured: mvnxcron remote set --from-stdin")?;
        Remote::new(cfg)
    }
    pub async fn sync_once(&self, force: bool) -> Result<bool> {
        let _lock = self.mutation.lock().await;
        let result = self.sync_once_locked(force).await;
        let mut state = self.sync_state.write().await;
        state.last_check_ms = Some(crate::model::now_ms());
        match &result {
            Ok(_) => {
                state.last_error = None;
                state.last_success_ms = state.last_check_ms;
            }
            Err(e) => {
                let mut message = format!("{e:#}");
                if let Ok(Some(cfg)) = self.paths.remote_config() {
                    if !cfg.url.is_empty() {
                        message = message.replace(&cfg.url, "[remote-url]");
                    }
                    if !cfg.token.is_empty() {
                        message = message.replace(&cfg.token, "[redacted]");
                    }
                }
                state.last_error = Some(message);
            }
        }
        result
    }
    async fn sync_once_locked(&self, force: bool) -> Result<bool> {
        if self.paths.remote_config()?.is_none() {
            bail!("Remote is not configured");
        }
        let remote = self.remote().await?;
        let head = remote.head().await?;
        let local = self.store.snapshot()?;
        let identity = self.remote_identity()?;
        let old_identity = self.store.get_meta("remote_identity")?;
        if !force
            && head.revision == local.revision
            && old_identity.as_deref() == Some(identity.as_str())
        {
            return Ok(false);
        }
        let manifest = remote.load().await?;
        if head.revision != manifest.revision {
            bail!("Inconsistent remote revision during read; retry later");
        }
        self.store.save_manifest(&manifest)?;
        self.store.set_meta("remote_identity", &identity)?;
        tracing::info!(
            revision = manifest.revision,
            jobs = manifest.jobs.len(),
            "Applied remote configuration snapshot"
        );
        Ok(true)
    }
    /// Only call this method from an authenticated CMS mutation/restore handler.
    pub async fn update_manifest<F>(&self, edit: F) -> Result<Manifest>
    where
        F: FnOnce(&mut Manifest) -> Result<()>,
    {
        let _guard = self.mutation.lock().await;
        let remote = self.remote().await?;
        let mut manifest = remote.load().await?;
        let old_rev = manifest.revision;
        edit(&mut manifest)?;
        manifest.validate()?;
        manifest.revision = old_rev + 1;
        manifest.updated_at_ms = crate::model::now_ms();
        remote.save(old_rev, &manifest).await?;
        // If the local cache update fails, the next poll can still recover from remote.
        self.store.save_manifest(&manifest)?;
        self.store
            .set_meta("remote_identity", &self.remote_identity()?)?;
        Ok(manifest)
    }
}

pub fn listen_addr(
    bind: &str,
    port: u16,
    interval: u64,
    max_parallel: usize,
) -> Result<SocketAddr> {
    if port < 10000 {
        bail!("Port must be a five-digit value (10000..65535)");
    }
    if interval < 30 {
        bail!("Remote polling interval must be at least 30 seconds");
    }
    if max_parallel == 0 || max_parallel > 64 {
        bail!("max-parallel must be 1..64");
    }
    format!("{bind}:{port}")
        .parse()
        .context("Invalid bind address")
}

pub async fn run(
    paths: Paths,
    bind: String,
    port: u16,
    interval: u64,
    delay: u64,
    max_parallel: usize,
    no_remote_sync: bool,
) -> Result<()> {
    let addr = listen_addr(&bind, port, interval, max_parallel)?;
    if !addr.ip().is_loopback() {
        tracing::warn!("CMS exposed on a non-loopback address. Use an HTTPS reverse proxy and firewall; bearer tokens otherwise traverse unencrypted networks.");
    }
    paths.ensure()?;
    // Hold an exclusive cross-process lock for the full daemon lifetime.
    // Without this a second daemon on another port could violate token exclusivity.
    let lock_path = paths.root.join("daemon.lock");
    #[cfg(unix)]
    let lock_file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&lock_path)?
    };
    #[cfg(not(unix))]
    let lock_file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&lock_path)?;
    fs2::FileExt::try_lock_exclusive(&lock_file)
        .context("Another mvnxcron daemon already holds the data-directory lock")?;
    let app = App::new(paths.clone(), max_parallel)?;
    let cached_jobs = app.store.jobs()?;
    tracing::info!(
        db = %paths.local_db().display(),
        jobs = cached_jobs.len(),
        enabled = cached_jobs.iter().filter(|j| j.enabled).count(),
        catch_up = cached_jobs.iter().filter(|j| j.enabled && j.catch_up).count(),
        max_parallel,
        remote_sync_enabled = !no_remote_sync,
        initial_sync_delay_secs = delay,
        "Loaded cached cron jobs at daemon startup"
    );
    if cached_jobs.is_empty() {
        tracing::warn!(
            "No jobs in local SQLite at startup; scheduled execution requires a successful remote sync or manual job creation"
        );
    }
    // Binding before writing the port file avoids a stale advertised daemon port.
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .context("Cannot bind CMS listener (already running?)")?;
    crate::store::write_private(&paths.port_file(), port.to_string().as_bytes())?;
    // Release missed-run recovery only after a SUCCESSFUL remote sync, so the
    // local cache has the remote's latest enabled/disabled/deleted job states.
    // A failed attempt does not release catch-up; the poller keeps retrying.
    let first_sync_done = if !no_remote_sync {
        let (first_sync_tx, first_sync_rx) = watch::channel(None::<Instant>);
        let poller = app.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(delay)).await;
            let mut first_sync_successful = false;
            loop {
                match poller.sync_once(false).await {
                    Ok(_) if !first_sync_successful => {
                        // sync_once returns Ok(false) when revisions already match;
                        // that also confirms the remote state is current.
                        first_sync_tx.send_replace(Some(Instant::now()));
                        first_sync_successful = true;
                        tracing::info!(
                            "First remote sync succeeded; missed-run recovery will wait another 10 seconds"
                        );
                    }
                    Ok(_) => {}
                    Err(e) => {
                        tracing::warn!(error=%e,
                            "Remote sync check failed; missed-run recovery remains paused until a successful sync (on-time jobs can still run from SQLite)"
                        );
                    }
                }
                tokio::time::sleep(Duration::from_secs(interval)).await;
            }
        });
        Some(first_sync_rx)
    } else {
        tracing::info!(
            "Background remote sync disabled (--no-remote-sync); serving cached jobs only"
        );
        None
    };
    let scheduler_app = app.clone();
    tokio::spawn(async move {
        scheduler::schedule_loop(scheduler_app, first_sync_done).await;
    });
    tracing::info!(addr = %addr, "mvnxcron daemon started; cached jobs are immediately available");
    let router = api::router(app);
    let result = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await;
    let _ = std::fs::remove_file(paths.port_file());
    result.map_err(|e| anyhow!(e))
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn rotating_token_revokes_previous() {
        let paths = Paths {
            root: std::env::temp_dir()
                .join(format!("mvnxcron-token-test-{}", uuid::Uuid::new_v4())),
            local_db_override: None,
        };
        let app = App::new(paths.clone(), 2).unwrap();
        let first = app.rotate_token().await;
        let second = app.rotate_token().await;
        assert_ne!(first, second);
        assert_eq!(app.token.read().await.as_deref(), Some(second.as_str()));
        app.revoke_token().await;
        assert!(app.token.read().await.is_none());
        drop(app);
        std::fs::remove_dir_all(paths.root).unwrap();
    }
}
