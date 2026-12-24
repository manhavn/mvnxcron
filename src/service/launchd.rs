use super::{unix_uid, Operation, Startup};
use anyhow::{bail, ensure, Context, Result};
use std::{
    fs, io,
    path::PathBuf,
    process::{Command, Stdio},
};

const LABEL: &str = "com.github.manhavn.mvnxcron";
const LAUNCHCTL: &str = "/bin/launchctl";

fn plist_string(xml: &mut String, value: &str) -> Result<()> {
    xml.push_str("<string>");
    for c in value.chars() {
        match c {
            '&' => xml.push_str("&amp;"),
            '<' => xml.push_str("&lt;"),
            '>' => xml.push_str("&gt;"),
            '"' => xml.push_str("&quot;"),
            '\'' => xml.push_str("&apos;"),
            // A literal CR would be normalized to LF by an XML reader.
            '\r' => xml.push_str("&#13;"),
            '\n' | '\t' => xml.push(c),
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {
                bail!("Invalid XML character in launchd configuration: {c:?}")
            }
            _ => xml.push(c),
        }
    }
    xml.push_str("</string>\n");
    Ok(())
}

fn plist(startup: &Startup) -> Result<String> {
    let mut xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
<key>Label</key><string>{LABEL}</string>
<key>RunAtLoad</key><true/>
<key>KeepAlive</key><true/>
<key>Umask</key><integer>63</integer>
"#
    );
    if let Some(user) = &startup.user {
        xml.push_str("<key>UserName</key>");
        plist_string(&mut xml, user)?;
    }
    xml.push_str("<key>ProgramArguments</key>\n<array>\n");
    plist_string(
        &mut xml,
        startup
            .exe
            .to_str()
            .context("launchd requires a UTF-8 executable path")?,
    )?;
    for arg in &startup.args {
        plist_string(&mut xml, arg)?;
    }
    xml.push_str("</array>\n</dict>\n</plist>\n");
    Ok(xml)
}

struct Job {
    domain: String,
    path: PathBuf,
}

impl Job {
    fn resolve(system: bool) -> Result<Self> {
        if system {
            Ok(Self {
                domain: "system".into(),
                path: PathBuf::from("/Library/LaunchDaemons").join(format!("{LABEL}.plist")),
            })
        } else {
            let home = std::env::var("HOME").context("HOME is missing or not UTF-8")?;
            Self::agent(unix_uid(None)?, home.into())
        }
    }

    fn agent(uid: u32, home: PathBuf) -> Result<Self> {
        ensure!(
            uid != 0,
            "Manage a login agent as the logged-in user, without sudo"
        );
        ensure!(home.is_absolute(), "HOME must be an absolute path");
        Ok(Self {
            domain: format!("gui/{uid}"),
            path: home
                .join("Library/LaunchAgents")
                .join(format!("{LABEL}.plist")),
        })
    }

    fn target(&self) -> String {
        format!("{}/{LABEL}", self.domain)
    }

    fn bootstrap(&self) -> Result<()> {
        let path = self
            .path
            .to_str()
            .context("launchd requires a UTF-8 plist path")?;
        launchctl(&["bootstrap", &self.domain, path])
    }
}

fn launchctl(args: &[&str]) -> Result<()> {
    let status = Command::new(LAUNCHCTL)
        .args(args)
        .status()
        .context("Could not execute launchctl")?;
    ensure!(status.success(), "launchctl {args:?} failed ({status})");
    Ok(())
}

fn loaded(target: &str, show: bool) -> Result<bool> {
    let output = Command::new(LAUNCHCTL)
        .args(["print", target])
        .stdout(if show {
            Stdio::inherit()
        } else {
            Stdio::null()
        })
        .output()
        .context("Could not execute launchctl print")?;
    match output.status.code() {
        Some(0) => Ok(true),
        // Service not found. A missing GUI domain or a permissions error is not a stopped job.
        Some(113) => Ok(false),
        _ => bail!(
            "launchctl print {target} failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
}

pub(super) fn install(startup: &Startup) -> Result<()> {
    let system = startup.user.is_some();
    if system {
        ensure!(
            unix_uid(None)? == 0,
            "Use sudo to install a system LaunchDaemon"
        );
    }
    let job = Job::resolve(system)?;
    let target = job.target();
    let xml = plist(startup)?;
    let was_loaded = loaded(&target, false)?;
    fs::create_dir_all(job.path.parent().unwrap())?;
    crate::store::write_private(&job.path, xml.as_bytes())
        .with_context(|| format!("Could not install {}", job.path.display()))?;
    if was_loaded {
        launchctl(&["bootout", &target])?;
    }
    launchctl(&["enable", &target])?;
    job.bootstrap()
}

pub(super) fn manage(system: bool, op: Operation) -> Result<()> {
    let job = Job::resolve(system)?;
    let target = job.target();
    let is_loaded = loaded(&target, op == Operation::Status)?;
    if !is_loaded && op != Operation::Remove {
        ensure!(
            job.path.try_exists()?,
            "Service not installed: {}",
            job.path.display()
        );
    }
    match op {
        Operation::Start | Operation::Restart if !is_loaded => job.bootstrap()?,
        Operation::Start => launchctl(&["kickstart", &target])?,
        Operation::Restart => launchctl(&["kickstart", "-k", &target])?,
        Operation::Status => {
            if !is_loaded {
                println!("{target} is installed but stopped");
            }
        }
        Operation::Stop | Operation::Remove => {
            // Unload the job so KeepAlive cannot relaunch it. Do not persist a disable override.
            if is_loaded {
                launchctl(&["bootout", &target])?;
            }
            if op == Operation::Remove {
                match fs::remove_file(&job.path) {
                    Ok(()) => (),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    Err(e) => {
                        return Err(e)
                            .with_context(|| format!("Could not remove {}", job.path.display()))
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn startup() -> Startup {
        Startup {
            exe: "/Applications/My & Tools/mvnxcron".into(),
            args: vec![
                "--data-dir".into(),
                "/Users/me/đ <'\"> $HOME & $(id)".into(),
                String::new(),
            ],
            user: None,
            root: "/Users/me".into(),
        }
    }

    #[test]
    fn agent_keeps_each_argument_literal_and_separate() {
        let job = Job::agent(502, "/Users/me".into()).unwrap();
        assert_eq!(job.target(), format!("gui/502/{LABEL}"));
        assert_eq!(
            job.path,
            PathBuf::from(format!("/Users/me/Library/LaunchAgents/{LABEL}.plist"))
        );
        let xml = plist(&startup()).unwrap();
        assert!(!xml.contains("UserName"));
        assert!(xml.contains(concat!(
            "<key>ProgramArguments</key>\n<array>\n",
            "<string>/Applications/My &amp; Tools/mvnxcron</string>\n",
            "<string>--data-dir</string>\n",
            "<string>/Users/me/đ &lt;&apos;&quot;&gt; $HOME &amp; $(id)</string>\n",
            "<string></string>\n</array>"
        )));
    }

    #[test]
    fn daemon_runs_as_the_service_account_at_boot() {
        let job = Job::resolve(true).unwrap();
        assert_eq!(job.target(), format!("system/{LABEL}"));
        assert_eq!(
            job.path,
            PathBuf::from(format!("/Library/LaunchDaemons/{LABEL}.plist"))
        );
        let mut spec = startup();
        spec.user = Some("_scheduler".into());
        let xml = plist(&spec).unwrap();
        assert!(xml.contains("<key>UserName</key><string>_scheduler</string>"));
        assert!(xml.contains("<key>RunAtLoad</key><true/>"));
        assert!(xml.contains("<key>KeepAlive</key><true/>"));
    }

    #[test]
    fn rejects_invalid_agent_locations_and_unrepresentable_arguments() {
        assert!(Job::agent(0, "/var/root".into()).is_err());
        assert!(Job::agent(502, "relative".into()).is_err());
        let mut spec = startup();
        spec.args.push("a\rb\nc".into());
        assert!(plist(&spec)
            .unwrap()
            .contains("<string>a&#13;b\nc</string>"));
        spec.args.push("invalid\u{1b}".into());
        assert!(plist(&spec).is_err());
    }
}
