//! Per-user launchd LaunchAgent for `kommandd serve`.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{bail, Context, Result};

const BOOTSTRAP_TRIES: usize = 20; // 6 s: launchd gives the old job 5 s to stop

pub const LABEL: &str = "dev.kommand.kommandd";
/// launchd gives agents a minimal PATH; kubectl and kubeconfig exec plugins need Homebrew's.
/// Used when `agent install` is given no PATH.
pub const AGENT_PATH: &str = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

/// What launchd passes to kommandd from the user's login shell (launchd itself
/// ignores the shell): `KUBECONFIG` (merged files, `a:b`) and `PATH` (exec auth
/// plugins in gcloud's SDK, asdf/mise shims, ~/.local/bin…). install.sh
/// captures both and passes them as `--env KEY=VALUE`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentEnv {
    pub path: Option<String>,
    pub kubeconfig: Option<String>,
}

impl AgentEnv {
    /// `KEY=VALUE` items; only `KUBECONFIG` and `PATH`. An empty value is
    /// left out (the default applies); a repeated key keeps the last.
    pub fn parse(items: &[String]) -> Result<AgentEnv> {
        let mut env = AgentEnv::default();
        for item in items {
            let Some((key, value)) = item.split_once('=') else {
                bail!("--env {item:?}: expected KEY=VALUE");
            };
            let value = (!value.is_empty()).then(|| value.to_string());
            match key {
                "PATH" => env.path = value,
                "KUBECONFIG" => env.kubeconfig = value,
                _ => bail!("--env {key}: only KUBECONFIG and PATH are accepted"),
            }
        }
        Ok(env)
    }
}

/// Runs `launchctl`; injectable so tests never touch the real launchd.
pub trait Launchctl {
    /// Returns `(success, combined output)`.
    fn run(&self, args: &[String]) -> Result<(bool, String)>;
}

pub struct RealLaunchctl;

impl Launchctl for RealLaunchctl {
    fn run(&self, args: &[String]) -> Result<(bool, String)> {
        let out = Command::new("/bin/launchctl")
            .args(args)
            .output()
            .context("running /bin/launchctl")?;
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        Ok((out.status.success(), text))
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `~/Library/LaunchAgents`.
pub fn default_agents_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("Library")
        .join("LaunchAgents")
}

pub fn plist_path(agents_dir: &Path) -> PathBuf {
    agents_dir.join(format!("{LABEL}.plist"))
}

/// launchd gives 256, too few: each container whose logs are followed holds a connection (`logs::WIDE_STREAMS`).
const MAX_FILES: usize = 8192;

/// The LaunchAgent property list. `bin` is a single `ProgramArguments` entry,
/// so paths with spaces stay intact.
pub fn plist(bin: &Path, home: &Path, env: &AgentEnv) -> String {
    let log = home.join("kommandd").join("logs").join("launchd.err.log");
    let out = home.join("kommandd").join("logs").join("launchd.out.log");
    let mut vars = format!(
        "    <key>PATH</key><string>{}</string>\n",
        xml_escape(env.path.as_deref().unwrap_or(AGENT_PATH))
    );
    if let Some(kc) = &env.kubeconfig {
        vars.push_str(&format!(
            "    <key>KUBECONFIG</key><string>{}</string>\n",
            xml_escape(kc)
        ));
    }
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{bin}</string>
    <string>serve</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>ThrottleInterval</key><integer>5</integer>
  <key>SoftResourceLimits</key>
  <dict>
    <key>NumberOfFiles</key><integer>{MAX_FILES}</integer>
  </dict>
  <key>EnvironmentVariables</key>
  <dict>
{vars}  </dict>
  <key>StandardOutPath</key><string>{out}</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#,
        bin = xml_escape(&bin.to_string_lossy()),
        out = xml_escape(&out.to_string_lossy()),
        log = xml_escape(&log.to_string_lossy()),
    )
}

fn domain(uid: u32) -> String {
    format!("gui/{uid}")
}

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// Write the plist, `bootout` (failure ignored: not loaded yet), then `bootstrap`.
pub fn install(
    agents_dir: &Path,
    bin: &Path,
    home: &Path,
    env: &AgentEnv,
    uid: u32,
    lc: &dyn Launchctl,
) -> Result<PathBuf> {
    std::fs::create_dir_all(agents_dir)
        .with_context(|| format!("creating {}", agents_dir.display()))?;
    std::fs::create_dir_all(home.join("kommandd").join("logs"))
        .context("creating the log folder")?;
    let path = plist_path(agents_dir);
    std::fs::write(&path, plist(bin, home, env))
        .with_context(|| format!("writing {}", path.display()))?;
    let dom = domain(uid);
    let _ = lc.run(&args(&["bootout", &format!("{dom}/{LABEL}")]));
    // `bootout` is asynchronous: an immediate `bootstrap` can fail with EIO (5)
    // while the old job is still being torn down, so retry briefly.
    let mut last = String::new();
    for attempt in 0..BOOTSTRAP_TRIES {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(300));
        }
        let (ok, text) = lc.run(&args(&["bootstrap", &dom, &path.to_string_lossy()]))?;
        if ok {
            return Ok(path);
        }
        last = text;
    }
    bail!("launchctl bootstrap failed: {}", last.trim());
}

/// `bootout` (failure ignored) then remove the plist.
pub fn uninstall(agents_dir: &Path, uid: u32, lc: &dyn Launchctl) -> Result<()> {
    let _ = lc.run(&args(&["bootout", &format!("{}/{LABEL}", domain(uid))]));
    match std::fs::remove_file(plist_path(agents_dir)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).context("deleting the plist"),
    }
}

/// `launchctl print gui/<uid>/<label>`: `(loaded, output)`.
pub fn launchd_status(uid: u32, lc: &dyn Launchctl) -> Result<(bool, String)> {
    lc.run(&args(&["print", &format!("{}/{LABEL}", domain(uid))]))
}

/// `GET /v1/health`: the status code.
pub fn health(addr: SocketAddr, token: &str) -> Result<u16> {
    let t = Duration::from_secs(3);
    request(addr, token, "GET", "/v1/health", None, t).map(|(code, _)| code)
}

/// One request to kommandd over plain HTTP/1.0 on loopback: status and body.
/// The token is only sent, never logged or printed.
pub fn request(
    addr: SocketAddr,
    token: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
    timeout: Duration,
) -> Result<(u16, Vec<u8>)> {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .context("kommandd is not answering: connection refused")?;
    s.set_read_timeout(Some(timeout))?;
    s.set_write_timeout(Some(timeout))?;
    let body = body.unwrap_or_default();
    let head = format!(
        "{method} {path} HTTP/1.0\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes())?;
    s.write_all(body.as_bytes())?;
    let mut buf = Vec::new();
    s.read_to_end(&mut buf)
        .context("kommandd did not answer in time")?;
    let end = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .context("unreadable HTTP response")?;
    let code = String::from_utf8_lossy(&buf[..end])
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .context("unreadable HTTP response")?;
    Ok((code, buf.split_off(end + 4)))
}

/// Records calls instead of running launchctl (tests).
#[cfg(test)]
#[derive(Default)]
pub struct FakeLaunchctl {
    pub calls: std::cell::RefCell<Vec<Vec<String>>>,
    pub fail: Vec<&'static str>,
}

#[cfg(test)]
impl Launchctl for FakeLaunchctl {
    fn run(&self, a: &[String]) -> Result<(bool, String)> {
        self.calls.borrow_mut().push(a.to_vec());
        let ok = !self.fail.contains(&a[0].as_str());
        Ok((ok, if ok { String::new() } else { "boom".into() }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kommandd-agent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn plist_has_required_keys() {
        let p = plist(
            Path::new("/opt/k/kommandd"),
            Path::new("/h/.config/kommand"),
            &AgentEnv::default(),
        );
        assert!(p.contains("<key>KeepAlive</key><true/>"));
        assert!(p.contains("<key>RunAtLoad</key><true/>"));
        assert!(p.contains("<key>ThrottleInterval</key><integer>5</integer>"));
        assert!(p.contains("<key>Label</key><string>dev.kommand.kommandd</string>"));
        assert!(p.contains(
            "<array>\n    <string>/opt/k/kommandd</string>\n    <string>serve</string>\n  </array>"
        ));
        assert!(p.contains("<key>StandardErrorPath</key><string>/h/.config/kommand/kommandd/logs/"));
        assert!(p.contains(&format!("<key>PATH</key><string>{AGENT_PATH}</string>")));
        assert!(p.contains("<key>NumberOfFiles</key><integer>8192</integer>"));
        assert!(!p.contains("<key>HOME</key>"));
        assert!(!p.contains("KUBECONFIG"));
    }

    #[test]
    fn plist_carries_the_login_shell_path_and_kubeconfig() {
        let env = AgentEnv::parse(&[
            "PATH=/Users/a/.local/bin:/opt/gcloud/bin:/usr/bin".into(),
            "KUBECONFIG=/Users/a/.kube/config:/Users/a/.kube/b&c.yaml".into(),
        ])
        .unwrap();
        let p = plist(Path::new("/k"), Path::new("/h"), &env);
        assert!(p.contains(
            "  <dict>\n    <key>PATH</key><string>/Users/a/.local/bin:/opt/gcloud/bin:/usr/bin</string>\n    \
             <key>KUBECONFIG</key><string>/Users/a/.kube/config:/Users/a/.kube/b&amp;c.yaml</string>\n  </dict>"
        ), "{p}");
        assert!(!p.contains(AGENT_PATH));
        // the result is a valid plist: plutil says so
        let f = std::env::temp_dir().join(format!("kommandd-plist-{}.plist", std::process::id()));
        std::fs::write(&f, &p).unwrap();
        let ok = Command::new("/usr/bin/plutil")
            .arg("-lint")
            .arg(&f)
            .output();
        std::fs::remove_file(&f).ok();
        if let Ok(o) = ok {
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stdout));
        }
    }

    #[test]
    fn plist_without_kubeconfig_keeps_the_default_path_when_none_given() {
        let env = AgentEnv::parse(&["KUBECONFIG=".into(), "PATH=".into()]).unwrap();
        assert_eq!(env, AgentEnv::default());
        let p = plist(Path::new("/k"), Path::new("/h"), &env);
        assert!(p.contains(&format!(
            "  <dict>\n    <key>PATH</key><string>{AGENT_PATH}</string>\n  </dict>"
        )));
        assert!(!p.contains("KUBECONFIG"));
    }

    #[test]
    fn env_takes_only_kubeconfig_and_path() {
        assert!(AgentEnv::parse(&["HOME=/x".into()]).is_err());
        assert!(AgentEnv::parse(&["DYLD_INSERT_LIBRARIES=/x".into()]).is_err());
        assert!(AgentEnv::parse(&["PATH".into()]).is_err());
        let e = AgentEnv::parse(&["PATH=/a".into(), "PATH=/b=c".into()]).unwrap();
        assert_eq!(e.path.as_deref(), Some("/b=c"));
    }

    #[test]
    fn plist_keeps_spaces_in_one_argument_and_escapes() {
        let p = plist(
            Path::new("/Apps/My App & Co/kommandd"),
            Path::new("/h"),
            &AgentEnv::default(),
        );
        assert!(p.contains(
            "<string>/Apps/My App &amp; Co/kommandd</string>\n    <string>serve</string>"
        ));
    }

    #[test]
    fn install_writes_plist_boots_out_then_bootstraps() {
        let d = tmp("install");
        let lc = FakeLaunchctl {
            fail: vec!["bootout"],
            ..Default::default()
        };
        let path = install(
            &d.join("LA"),
            Path::new("/bin/k"),
            &d.join("home"),
            &AgentEnv::default(),
            501,
            &lc,
        )
        .unwrap();
        assert_eq!(path, d.join("LA").join("dev.kommand.kommandd.plist"));
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("KeepAlive"));
        let calls = lc.calls.borrow();
        assert_eq!(calls[0], ["bootout", "gui/501/dev.kommand.kommandd"]);
        assert_eq!(calls[1][..2], ["bootstrap", "gui/501"]);
        assert_eq!(calls[1][2], path.to_string_lossy());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn install_fails_when_bootstrap_fails() {
        let d = tmp("installfail");
        let lc = FakeLaunchctl {
            fail: vec!["bootstrap"],
            ..Default::default()
        };
        assert!(install(&d, Path::new("/bin/k"), &d, &AgentEnv::default(), 501, &lc).is_err());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn uninstall_removes_plist_and_tolerates_missing() {
        let d = tmp("uninstall");
        let lc = FakeLaunchctl::default();
        install(&d, Path::new("/bin/k"), &d, &AgentEnv::default(), 501, &lc).unwrap();
        uninstall(&d, 501, &lc).unwrap();
        assert!(!plist_path(&d).exists());
        let lc2 = FakeLaunchctl {
            fail: vec!["bootout"],
            ..Default::default()
        };
        uninstall(&d, 501, &lc2).unwrap();
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn health_reads_status_code() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let h = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut b = [0u8; 512];
            let n = c.read(&mut b).unwrap();
            let req = String::from_utf8_lossy(&b[..n]).into_owned();
            c.write_all(b"HTTP/1.0 200 OK\r\n\r\n{}").unwrap();
            req
        });
        assert_eq!(health(addr, "sekret").unwrap(), 200);
        assert!(h.join().unwrap().contains("Authorization: Bearer sekret"));
    }
}
