use crate::{
    daemon::App,
    model::{now_ms, Job, RunRecord, TaskKind},
};
use anyhow::{anyhow, bail, Result};
use chrono::{Timelike, Utc};
use cron_parser::Schedule;
use std::time::{Duration, Instant};
use tokio::process::Command;

pub async fn schedule_loop(app: App) {
    // The scheduler never needs a remote connection: local SQLite is authoritative for execution.
    let mut timer = tokio::time::interval(Duration::from_secs(5));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        let jobs = match app.store.jobs() {
            Ok(x) => x,
            Err(e) => {
                tracing::error!(error=%e, "Cannot read local jobs");
                continue;
            }
        };
        for job in jobs {
            if !job.enabled {
                continue;
            }
            let slot = match latest_due(&job) {
                Ok(Some(t)) => t,
                Ok(None) => continue,
                Err(e) => {
                    tracing::warn!(job=%job.name, error=%e, "Invalid schedule");
                    continue;
                }
            };
            if !job.catch_up && now_ms() - slot > 59_000 {
                continue;
            }
            if slot <= app.store.cleared_watermark(&job.id).unwrap_or(0) {
                continue;
            }
            if let Err(e) = dispatch(app.clone(), job, slot, "cron").await {
                tracing::warn!(error=%e, "Dispatch failed");
            }
        }
    }
}

pub fn latest_due(job: &Job) -> Result<Option<i64>> {
    let tz: chrono_tz::Tz = job.timezone.parse()?;
    let schedule: Schedule = job.cron.parse()?;
    let now = Utc::now().with_timezone(&tz);
    let start_of_minute = now
        .with_second(0)
        .and_then(|d| d.with_nanosecond(0))
        .ok_or_else(|| anyhow!("Invalid current time"))?;
    let boundary = start_of_minute + chrono::Duration::minutes(1);
    let prev = schedule.previous_before(&boundary);
    Ok(prev
        .map(|d| d.timestamp_millis())
        .filter(|t| *t >= job.created_at_ms))
}

/// Returns Some(run_id) when a run has been accepted, None if already completed or in-flight.
pub async fn dispatch(app: App, job: Job, slot_ms: i64, trigger: &str) -> Result<Option<String>> {
    // Limit concurrency and do not overlap runs of the same job.
    let permit = match app.capacity.clone().try_acquire_owned() {
        Ok(p) => p,
        Err(_) => return Ok(None),
    };
    {
        let mut active = app.inflight.lock().await;
        if !active.insert(job.id.clone()) {
            return Ok(None);
        }
    }
    let item = match app.store.claim(&job, slot_ms, trigger) {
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
            tracing::error!(run_id=%record.id, error=%e, "Cannot persist run result");
        }
        app.inflight.lock().await.remove(&job.id);
    });
    Ok(Some(id))
}

async fn execute(job: &Job) -> Result<String> {
    match job.task.kind {
        TaskKind::Shell => {
            #[cfg(windows)]
            let mut cmd = {
                let mut c = Command::new("cmd.exe");
                c.arg("/C").arg(&job.task.script);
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
}
