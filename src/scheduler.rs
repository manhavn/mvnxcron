use crate::{
    daemon::App,
    model::{now_ms, Job, RunRecord, TaskKind},
};
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, Datelike, Timelike, Utc};
use cron_parser::Schedule;
use std::time::{Duration, Instant};
use tokio::{
    process::Command,
    sync::{watch, OwnedSemaphorePermit},
};

const STARTUP_CATCH_UP_DELAY: Duration = Duration::from_secs(30);
const FIRST_SYNC_SETTLE_DELAY: Duration = Duration::from_secs(10);

pub async fn schedule_loop(app: App, first_sync_done: Option<watch::Receiver<Option<Instant>>>) {
    // On-time jobs may run immediately. Missed-run recovery requires BOTH the
    // 30-second startup minimum and 10 seconds after the first SUCCESSFUL
    // remote sync. Failed syncs keep recovery paused; --no-remote-sync instead
    // uses only the startup minimum. Each scan uses current SQLite job states.
    let recover_at = Instant::now() + STARTUP_CATCH_UP_DELAY;
    let mut recovery_announced = false;
    let mut timer = tokio::time::interval(Duration::from_secs(5));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        let now = Utc::now();
        let first_done = first_sync_done.as_ref().map(|rx| *rx.borrow());
        let recover_missed = missed_recovery_ready(recover_at, first_done, Instant::now());
        if recover_missed && !recovery_announced {
            tracing::info!("Missed-schedule recovery enabled");
            recovery_announced = true;
        }
        let jobs = match app.store.jobs() {
            Ok(x) => x,
            Err(e) => {
                tracing::error!(error=%e, "Cannot read local jobs");
                continue;
            }
        };
        if jobs.is_empty() {
            tracing::debug!("Local SQLite currently contains no jobs to schedule");
        }
        for job in jobs {
            if !job.enabled {
                continue;
            }
            let slot = match latest_due_at(&job, now, recover_missed) {
                Ok(Some(t)) => t,
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!(job=%job.name, error=%e, "Invalid schedule");
                    continue;
                }
            };
            let cleared_at = match app.store.cleared_watermark(&job.id) {
                Ok(value) => value,
                Err(e) => {
                    tracing::error!(job = %job.name, error = %e, "Cannot check cron history watermark");
                    continue;
                }
            };
            if slot <= cleared_at {
                continue;
            }
            if let Err(e) = dispatch(app.clone(), job, slot, "cron").await {
                tracing::warn!(error=%e, "Dispatch failed");
            }
        }
    }
}

/// `first_sync_done` is None if background sync is disabled; otherwise it is
/// Some(None) until a sync succeeds, then Some(Some(completion time)).
/// Use the later of the startup minimum and the 10-second post-sync delay.
fn missed_recovery_ready(
    recover_at: Instant,
    first_sync_done: Option<Option<Instant>>,
    now: Instant,
) -> bool {
    if now < recover_at {
        return false;
    }
    match first_sync_done {
        None => true,
        Some(None) => false,
        Some(Some(done)) => now >= done + FIRST_SYNC_SETTLE_DELAY,
    }
}

/// Returns the latest eligible scheduled minute. Newly created jobs may catch up
/// a slot earlier than creation, but only in the same local calendar cycle.
fn latest_due_at(job: &Job, now_utc: DateTime<Utc>, recover_missed: bool) -> Result<Option<i64>> {
    let tz: chrono_tz::Tz = job.timezone.parse()?;
    let schedule: Schedule = job.cron.parse()?;
    let now = now_utc.with_timezone(&tz);
    let start_of_minute = now
        .with_second(0)
        .and_then(|d| d.with_nanosecond(0))
        .ok_or_else(|| anyhow!("Invalid current time"))?;
    let boundary = start_of_minute + chrono::Duration::minutes(1);
    let Some(slot) = schedule
        .previous_before(&boundary)
        .map(|d| d.timestamp_millis())
    else {
        return Ok(None);
    };

    if job.created_at_ms > now_utc.timestamp_millis() {
        return Ok(None);
    }
    if !job.catch_up || !recover_missed {
        // During the initial 30 seconds, even catch-up jobs only run on-time.
        return Ok(
            (slot >= job.created_at_ms && now_utc.timestamp_millis() - slot <= 59_000)
                .then_some(slot),
        );
    }
    if slot >= job.created_at_ms || created_in_slot_cycle(job, slot, tz)? {
        Ok(Some(slot))
    } else {
        Ok(None)
    }
}

/// A job created after its scheduled minute can still run that minute once.
/// Calendar boundaries stop a newly created job from replaying an unrelated
/// earlier day/week/month/year when the current cycle has not yet been due.
fn created_in_slot_cycle(job: &Job, slot_ms: i64, tz: chrono_tz::Tz) -> Result<bool> {
    let fields: Vec<_> = job.cron.split_whitespace().collect();
    if fields.len() != 5 {
        bail!("Expected a five-field cron expression");
    }
    let created = DateTime::<Utc>::from_timestamp_millis(job.created_at_ms)
        .ok_or_else(|| anyhow!("Invalid job creation timestamp"))?
        .with_timezone(&tz);
    let slot = DateTime::<Utc>::from_timestamp_millis(slot_ms)
        .ok_or_else(|| anyhow!("Invalid scheduled timestamp"))?
        .with_timezone(&tz);

    let same_year = created.year() == slot.year();
    let same_month = same_year && created.month() == slot.month();
    let same_day = same_month && created.day() == slot.day();
    let same_hour = same_day && created.hour() == slot.hour();

    Ok(if fields[2] != "*" && fields[3] != "*" {
        // A fixed day in a selected month: the current annual cycle.
        same_year
    } else if fields[2] != "*" {
        // Day-of-month schedules: current month.
        same_month
    } else if fields[4] != "*" {
        // Day-of-week schedules: current ISO week.
        created.iso_week() == slot.iso_week()
    } else if fields[1] != "*" {
        // Fixed-hour schedules: current local day.
        same_day
    } else if fields[0] != "*" {
        // Every-hour schedules: current local hour.
        same_hour
    } else {
        // Every-minute schedules: current local minute.
        same_hour && created.minute() == slot.minute()
    })
}

/// Returns Some(run_id) when a run is accepted immediately. Scheduled jobs
/// wait in a bounded (one entry per job) queue if parallel capacity is full.
/// Manual runs return None immediately when the limit has been reached.
pub async fn dispatch(app: App, job: Job, slot_ms: i64, trigger: &str) -> Result<Option<String>> {
    let scheduled = trigger == "cron";
    // Manual requests must respond quickly. Cron dispatches reserve one pending
    // entry per job and may wait asynchronously for execution capacity.
    let permit = match app.capacity.clone().try_acquire_owned() {
        Ok(p) => Some(p),
        Err(_) if scheduled => None,
        Err(_) => return Ok(None),
    };
    {
        let mut active = app.inflight.lock().await;
        if !active.insert(job.id.clone()) {
            return Ok(None);
        }
    }
    let Some(permit) = permit else {
        tracing::info!(job = %job.name, slot_ms, "Cron job queued: parallel execution limit reached");
        tokio::spawn(async move {
            // Do not claim the slot before a permit is available. The remote may
            // disable, delete, or edit the job while it is queued. A fresh SQLite
            // check after capacity becomes available prevents stale execution.
            let capacity = app.capacity.clone().acquire_owned().await;
            match capacity {
                Ok(permit) => match app.store.claim_current_scheduled(&job, slot_ms) {
                    Ok(Some(item)) => {
                        tracing::info!(job = %job.name, slot_ms, "Queued cron job started");
                        spawn_execution(app, job, item, permit);
                        return;
                    }
                    Ok(None) => {
                        tracing::debug!(job = %job.name, slot_ms, "Queued cron job no longer eligible or already claimed");
                    }
                    Err(e) => {
                        tracing::error!(job = %job.name, slot_ms, error = %e, "Failed to claim queued cron job");
                    }
                },
                Err(e) => {
                    tracing::error!(job = %job.name, error = %e, "Cannot acquire cron execution capacity");
                }
            }
            app.inflight.lock().await.remove(&job.id);
        });
        return Ok(None);
    };

    // Recheck in SQLite after the scheduler loaded its job list so a concurrent
    // sync cannot dispatch a deleted, disabled, or modified job.
    let claim = if scheduled {
        app.store.claim_current_scheduled(&job, slot_ms)
    } else {
        app.store.claim(&job, slot_ms, trigger)
    };
    let item = match claim {
        Ok(Some(item)) => item,
        Ok(None) => {
            app.inflight.lock().await.remove(&job.id);
            return Ok(None);
        }
        Err(e) => {
            app.inflight.lock().await.remove(&job.id);
            return Err(e);
        }
    };
    let id = item.id.clone();
    tracing::info!(job = %job.name, trigger, slot_ms, run_id = %id, "Job dispatched");
    spawn_execution(app, job, item, permit);
    Ok(Some(id))
}

fn spawn_execution(app: App, job: Job, item: RunRecord, permit: OwnedSemaphorePermit) {
    tokio::spawn(async move {
        let _permit = permit;
        let mut record: RunRecord = item;
        let clock = Instant::now();
        let mut attempts = Vec::<String>::new();
        for n in 0..=job.retries {
            record.attempts += 1;
            let attempt =
                tokio::time::timeout(Duration::from_secs(job.timeout_secs), execute(&job)).await;
            match attempt {
                Ok(Ok(detail)) => {
                    attempts.push(format!("Attempt {}: {}", n + 1, detail));
                    record.status = "success".to_owned();
                    break;
                }
                Ok(Err(e)) => attempts.push(format!("Attempt {} failed: {e:#}", n + 1)),
                Err(_) => attempts.push(format!(
                    "Attempt {} exceeded {}s timeout",
                    n + 1,
                    job.timeout_secs
                )),
            }
            if n < job.retries {
                tokio::time::sleep(Duration::from_secs(2_u64.pow(n.min(5)))).await;
            }
        }
        if record.status != "success" {
            record.status = "failed".to_owned();
        }
        record.message = truncate(attempts.join("\n"), 16_384);
        record.finished_at_ms = Some(now_ms());
        record.duration_ms = Some(clock.elapsed().as_millis() as i64);
        if let Err(e) = app.store.finish(&record) {
            tracing::error!(run_id = %record.id, error = %e, "Cannot persist run result");
        }
        tracing::info!(job = %job.name, run_id = %record.id, status = %record.status, duration_ms = ?record.duration_ms, "Job finished");
        app.inflight.lock().await.remove(&job.id);
    });
}

async fn execute(job: &Job) -> Result<String> {
    match job.task.kind {
        TaskKind::Shell => {
            #[cfg(windows)]
            let mut cmd = {
                use std::os::windows::process::CommandExt;
                let mut c = Command::new("cmd.exe");
                // cmd.exe parses its own command string, not C runtime argv.
                // /S strips exactly the outer quotes; keep inner quotes literal.
                c.args(["/D", "/S", "/C"]);
                c.as_std_mut().raw_arg(format!("\"{}\"", job.task.script));
                c
            };
            #[cfg(not(windows))]
            let mut cmd = {
                let mut c = Command::new("/bin/sh");
                c.arg("-c").arg(&job.task.script);
                c
            };
            run_process(&mut cmd).await
        }
        TaskKind::Exec => {
            let mut cmd = Command::new(&job.task.program);
            cmd.args(&job.task.args);
            run_process(&mut cmd).await
        }
        TaskKind::Http => {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(job.timeout_secs))
                .build()?;
            let method: reqwest::Method = job.task.method.parse()?;
            let mut request = client.request(method, &job.task.url);
            for (name, value) in &job.task.headers {
                if let Some(s) = value.as_str() {
                    request = request.header(name, s);
                }
            }
            if !job.task.body.is_empty() {
                request = request.body(job.task.body.clone());
            }
            let response = request.send().await?;
            let status = response.status();
            let bytes = response.bytes().await?;
            let preview = truncate(String::from_utf8_lossy(&bytes).to_string(), 2048);
            if !status.is_success() {
                bail!("HTTP {}: {}", status, preview);
            }
            Ok(format!("HTTP {}: {}", status, preview))
        }
    }
}

async fn run_process(command: &mut Command) -> Result<String> {
    command.kill_on_drop(true);
    let output = command.output().await?;
    let stdout = truncate(String::from_utf8_lossy(&output.stdout).into_owned(), 2048);
    let stderr = truncate(String::from_utf8_lossy(&output.stderr).into_owned(), 2048);
    if !output.status.success() {
        bail!(
            "Exit {} | stdout: {} | stderr: {}",
            output.status,
            stdout,
            stderr
        );
    }
    Ok(format!(
        "Exit {} | stdout: {} | stderr: {}",
        output.status, stdout, stderr
    ))
}
fn truncate(s: String, limit: usize) -> String {
    if s.len() <= limit {
        return s;
    }
    let cutoff = s
        .char_indices()
        .map(|(i, _)| i)
        .take_while(|i| *i <= limit)
        .last()
        .unwrap_or(0);
    format!("{} [truncated]", &s[..cutoff])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn job_validation_rejects_invalid_cron() {
        let j = Job {
            id: "x".into(),
            name: "A".into(),
            group: String::new(),
            cron: "25 99 * * *".into(),
            timezone: "UTC".into(),
            enabled: true,
            catch_up: false,
            retries: 1,
            timeout_secs: 60,
            created_at_ms: 0,
            updated_at_ms: 0,
            task: crate::model::Task {
                kind: TaskKind::Shell,
                script: "true".into(),
                url: String::new(),
                method: "GET".into(),
                headers: Default::default(),
                body: String::new(),
                program: String::new(),
                args: vec![],
            },
        };
        assert!(j.validate().is_err());
    }

    fn utc_at(value: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(value)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn sample_job(cron: &str, created_at: &str, catch_up: bool, timezone: &str) -> Job {
        Job {
            id: "test".into(),
            name: "Test".into(),
            group: String::new(),
            cron: cron.into(),
            timezone: timezone.into(),
            enabled: true,
            catch_up,
            retries: 0,
            timeout_secs: 60,
            created_at_ms: utc_at(created_at).timestamp_millis(),
            updated_at_ms: utc_at(created_at).timestamp_millis(),
            task: crate::model::Task {
                kind: TaskKind::Shell,
                script: "true".into(),
                url: String::new(),
                method: "GET".into(),
                headers: Default::default(),
                body: String::new(),
                program: String::new(),
                args: vec![],
            },
        }
    }

    #[test]
    fn missed_run_waits_for_first_sync_completion_and_ten_seconds() {
        let started = Instant::now();
        let recover_at = started + STARTUP_CATCH_UP_DELAY;
        let finished = started + Duration::from_secs(34);

        // 30 seconds alone is not sufficient while the first sync is still running.
        assert!(!missed_recovery_ready(
            recover_at,
            Some(None),
            started + Duration::from_secs(100)
        ));
        assert!(!missed_recovery_ready(
            recover_at,
            Some(Some(finished)),
            started + Duration::from_secs(43)
        ));
        assert!(missed_recovery_ready(
            recover_at,
            Some(Some(finished)),
            started + Duration::from_secs(44)
        ));
    }

    #[test]
    fn missed_run_waits_at_least_thirty_seconds_even_if_sync_is_early() {
        let started = Instant::now();
        let recover_at = started + STARTUP_CATCH_UP_DELAY;
        let finished = started + Duration::from_secs(3);
        assert!(!missed_recovery_ready(
            recover_at,
            Some(Some(finished)),
            started + Duration::from_secs(29)
        ));
        assert!(missed_recovery_ready(
            recover_at,
            Some(Some(finished)),
            started + Duration::from_secs(30)
        ));
    }

    #[test]
    fn offline_mode_uses_thirty_second_minimum_without_sync() {
        let started = Instant::now();
        let recover_at = started + STARTUP_CATCH_UP_DELAY;
        assert!(!missed_recovery_ready(
            recover_at,
            None,
            started + Duration::from_secs(29)
        ));
        assert!(missed_recovery_ready(
            recover_at,
            None,
            started + Duration::from_secs(30)
        ));
    }

    #[test]
    fn newly_created_daily_job_catches_up_only_after_startup_delay() {
        // 05:00 and 07:00 are Asia/Bangkok local times, not UTC.
        let job = sample_job("0 5 * * *", "2026-11-30T00:00:00Z", true, "Asia/Bangkok");
        let now = utc_at("2026-11-30T01:00:00Z");
        assert_eq!(latest_due_at(&job, now, false).unwrap(), None);
        assert_eq!(
            latest_due_at(&job, now, true).unwrap(),
            Some(utc_at("2026-11-29T22:00:00Z").timestamp_millis())
        );
    }

    #[test]
    fn new_job_before_todays_run_does_not_run_yesterdays_cycle() {
        let job = sample_job("0 5 * * *", "2026-11-30T04:00:00Z", true, "UTC");
        assert_eq!(
            latest_due_at(&job, utc_at("2026-11-30T04:30:00Z"), true).unwrap(),
            None
        );
    }

    #[test]
    fn disabled_catch_up_does_not_run_a_job_created_after_the_slot() {
        let job = sample_job("0 5 * * *", "2026-11-30T07:00:00Z", false, "UTC");
        assert_eq!(
            latest_due_at(&job, utc_at("2026-11-30T08:00:00Z"), true).unwrap(),
            None
        );
    }

    #[test]
    fn existing_jobs_can_recover_latest_due_even_after_days_offline() {
        let job = sample_job("0 5 * * *", "2026-11-01T00:00:00Z", true, "UTC");
        assert_eq!(
            latest_due_at(&job, utc_at("2026-11-30T08:00:00Z"), true).unwrap(),
            Some(utc_at("2026-11-30T05:00:00Z").timestamp_millis())
        );
    }

    #[test]
    fn weekly_monthly_annual_and_hourly_cycles_allow_new_job_recovery() {
        let cases = [
            ("0 9 * * 1", "2026-11-30T10:00:00Z", "2026-11-30T09:00:00Z"),
            ("0 5 1 * *", "2026-11-15T07:00:00Z", "2026-11-01T05:00:00Z"),
            ("0 5 1 1 *", "2026-02-15T07:00:00Z", "2026-01-01T05:00:00Z"),
            ("0 * * * *", "2026-11-30T10:20:00Z", "2026-11-30T10:00:00Z"),
        ];
        for (cron, created, due) in cases {
            let job = sample_job(cron, created, true, "UTC");
            let now = utc_at(created) + chrono::Duration::minutes(1);
            assert_eq!(
                latest_due_at(&job, now, true).unwrap(),
                Some(utc_at(due).timestamp_millis()),
                "Failed for cron: {cron}"
            );
        }
    }

    #[test]
    fn on_time_run_is_available_during_initial_30_seconds() {
        let job = sample_job("0 5 * * *", "2026-11-29T00:00:00Z", true, "UTC");
        let now = utc_at("2026-11-30T05:00:20Z");
        assert_eq!(
            latest_due_at(&job, now, false).unwrap(),
            Some(utc_at("2026-11-30T05:00:00Z").timestamp_millis())
        );
    }

    #[tokio::test]
    async fn scheduled_job_waits_for_busy_parallel_capacity() {
        let root = std::env::temp_dir().join(format!("mvnxcron-capacity-{}", uuid::Uuid::new_v4()));
        let app = App::new(crate::store::Paths::new(Some(root.clone())).unwrap(), 1).unwrap();
        let job = sample_job("* * * * *", "2026-11-01T00:00:00Z", false, "UTC");
        let mut manifest = crate::model::Manifest::default();
        manifest.jobs.push(job.clone());
        app.store.save_manifest(&manifest).unwrap();

        let occupied = app.capacity.clone().acquire_owned().await.unwrap();
        let slot = utc_at("2026-11-30T05:00:00Z").timestamp_millis();
        // This slot is reserved in the in-memory queue rather than dropped.
        assert!(dispatch(app.clone(), job.clone(), slot, "cron")
            .await
            .unwrap()
            .is_none());
        assert!(app.store.runs(10, None).unwrap().is_empty());
        assert!(app.inflight.lock().await.contains(&job.id));
        drop(occupied);

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let history = app.store.runs(10, None).unwrap();
                if history.first().is_some_and(|r| r.status == "success") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("queued cron job should execute after capacity is released");
        assert_eq!(app.store.runs(10, None).unwrap().len(), 1);
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn queued_cron_rechecks_enabled_before_claiming() {
        let root =
            std::env::temp_dir().join(format!("mvnxcron-queued-disabled-{}", uuid::Uuid::new_v4()));
        let app = App::new(crate::store::Paths::new(Some(root.clone())).unwrap(), 1).unwrap();
        let job = sample_job("* * * * *", "2026-11-01T00:00:00Z", true, "UTC");
        let mut manifest = crate::model::Manifest::default();
        manifest.jobs.push(job.clone());
        app.store.save_manifest(&manifest).unwrap();

        let occupied = app.capacity.clone().acquire_owned().await.unwrap();
        let slot = utc_at("2026-11-30T05:00:00Z").timestamp_millis();
        assert!(dispatch(app.clone(), job.clone(), slot, "cron")
            .await
            .unwrap()
            .is_none());
        manifest.jobs[0].enabled = false;
        app.store.save_manifest(&manifest).unwrap();
        drop(occupied);

        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if !app.inflight.lock().await.contains(&job.id) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("queued job should exit after it was disabled");
        assert!(app.store.runs(10, None).unwrap().is_empty());
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
