//! `kommandd setup`: what Kommand.app needs outside its bundle. The app home gets the mod, the layout, the
//! theme and the first settings, and launchd the daemon of this very bundle. The app runs it when it opens
//! (`--if-needed`: only after an install or an update), `scripts/install.sh` each time.

use std::fs;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::agent::{self, AgentEnv, Launchctl};

const TOML: &str = include_str!("../kommandd.template.toml");
/// The user's shell may ask a question or wait for the network: past this, do without it.
const SHELL_WAIT: Duration = Duration::from_secs(8);

/// The exit code that tells the app not to open.
pub const MOVE_ME: i32 = 3;

pub struct Setup<'a> {
    /// `Kommand.app/Contents/Resources`
    pub resources: PathBuf,
    /// `~/.config/kommand`
    pub home: PathBuf,
    pub agents_dir: PathBuf,
    pub uid: u32,
    pub lc: &'a dyn Launchctl,
}

/// `Contents/Resources`, from the kommandd in its `bin/`.
pub fn resources(exe: &Path) -> Result<PathBuf> {
    let dir = exe.parent().and_then(Path::parent).unwrap_or(exe);
    if !dir.join("home/mods/kommand/mod.json").is_file() {
        bail!("this kommandd is not in Kommand.app: nothing to set up");
    }
    Ok(dir.into())
}

/// launchd keeps the daemon's path: neither the disk image nor the folder macOS runs a download from will last.
pub fn passing(exe: &Path) -> bool {
    let p = exe.to_string_lossy();
    p.contains("/AppTranslocation/") || p.starts_with("/Volumes/Kommand")
}

impl Setup<'_> {
    fn stamp_path(&self) -> PathBuf {
        self.home.join(".installed-from")
    }

    /// Changes with each build and each place.
    fn stamp(&self) -> Result<String> {
        let build = fs::read_to_string(self.resources.join("build-info.txt"))
            .context("reading build-info.txt")?;
        Ok(format!("{}\n{build}", self.resources.display()))
    }

    pub fn is_done(&self) -> bool {
        let done = fs::read_to_string(self.stamp_path()).ok();
        done.is_some() && done == self.stamp().ok() && agent::plist_path(&self.agents_dir).exists()
    }

    pub fn run(&self, env: &AgentEnv) -> Result<()> {
        let (from, home) = (self.resources.join("home"), &self.home);
        for d in ["mods/kommand", "layouts", "themes", "kommandd/logs"] {
            fs::create_dir_all(home.join(d)).with_context(|| format!("creating {d}"))?;
        }
        // herdr writes its type files into the mod: left alone
        let keep = ["--exclude=gpui-kit.d.ts", "--exclude=jsconfig.json"];
        let mod_dir = "mods/kommand/";
        rsync(
            &["--delete", keep[0], keep[1]],
            &from.join(mod_dir),
            &home.join(mod_dir),
        )?;
        rsync(&[], &from.join("themes/"), &home.join("themes/"))?;
        layout(
            &from.join("layouts/kommand.json"),
            &home.join("layouts/kommand.json"),
        )?;
        for f in ["settings.json", "keys.json"] {
            if !home.join(f).exists() {
                fs::copy(from.join(f), home.join(f)).with_context(|| format!("writing {f}"))?;
            }
        }
        let toml = home.join("kommandd/kommandd.toml");
        if !toml.exists() {
            fs::write(&toml, TOML).context("writing kommandd.toml")?;
        }
        // Not worth stopping for: the app sets a broken file aside and starts on our layout anyway
        if let Err(e) = shared(&home.join("shared.json")) {
            eprintln!("warning: {e:#}");
        }
        // No "Updated to …" on the first start: this herdr-app was installed, not updated.
        let notes = home.join("update-notes.json");
        if !notes.exists() {
            let info = fs::read_to_string(self.resources.join("build-info.txt"))?;
            let tag = info.lines().find_map(|l| l.strip_prefix("herdr_app_tag=v"));
            let v = json!({ "last_run": tag.unwrap_or_default(), "presented": [] });
            fs::write(&notes, v.to_string())?;
        }
        let bin = self.resources.join("bin/kommandd");
        agent::install(&self.agents_dir, &bin, home, env, self.uid, self.lc)?;
        fs::write(self.stamp_path(), self.stamp()?)?; // last: what failed is done again
        Ok(())
    }
}

fn rsync(options: &[&str], from: &Path, to: &Path) -> Result<()> {
    let out = Command::new("/usr/bin/rsync")
        .arg("-a")
        .args(options)
        .args([from, to])
        .output()
        .context("running /usr/bin/rsync")?;
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        bail!("copying to {}: {}", to.display(), e.trim());
    }
    Ok(())
}

fn replace(path: &Path, text: &str) -> Result<()> {
    let new = path.with_extension("json.new");
    fs::write(&new, text)?;
    fs::rename(&new, path).with_context(|| format!("writing {}", path.display()))
}

/// Our layout, with the window opacity the user chose.
fn layout(ours: &Path, theirs: &Path) -> Result<()> {
    let text = fs::read_to_string(ours).context("reading the layout")?;
    let mut new: Value = serde_json::from_str(&text)?;
    let kept = fs::read_to_string(theirs)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.get("window_opacity").cloned())
        .filter(|o| o.as_f64().is_some_and(|o| (0.0..=1.0).contains(&o)));
    match kept {
        Some(o) if new.get("window_opacity") != Some(&o) => {
            new["window_opacity"] = o;
            replace(theirs, &serde_json::to_string_pretty(&new)?)
        }
        _ => replace(theirs, &text),
    }
}

/// Shows our layout, without herdr's welcome. Untouched when it already does: a running Kommand owns this file.
fn shared(path: &Path) -> Result<()> {
    let mut v: Value = match fs::read_to_string(path) {
        Ok(t) => serde_json::from_str(&t)
            .with_context(|| format!("{} is not valid JSON: left as is", path.display()))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let was = v.clone();
    let Some(o) = v.as_object_mut() else {
        bail!("{} is not a JSON object: left as is", path.display());
    };
    o.insert("layout".into(), json!("kommand"));
    o.entry("frame.welcomed").or_insert(json!("skipped"));
    if v == was {
        return Ok(());
    }
    replace(path, &serde_json::to_string_pretty(&v)?)
}

/// `PATH` and `KUBECONFIG` as the user's terminal has them: most set them in ~/.zshrc, which only an
/// interactive shell reads. One that fails or hangs: `Err` with what the login shell alone says.
pub fn login_env(shell: &str) -> std::result::Result<AgentEnv, AgentEnv> {
    ask(shell, "-ilc", SHELL_WAIT).ok_or_else(|| ask(shell, "-lc", SHELL_WAIT).unwrap_or_default())
}

/// What the LaunchAgent in place gives to kommandd.
pub fn agent_env(agents_dir: &Path) -> Option<AgentEnv> {
    let read = |key: &str| {
        let out = Command::new("/usr/libexec/PlistBuddy")
            .args(["-c", &format!("Print :EnvironmentVariables:{key}")])
            .arg(agent::plist_path(agents_dir))
            .output()
            .ok()?;
        let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (out.status.success() && !v.is_empty()).then_some(v)
    };
    let path = Some(read("PATH")?);
    let kubeconfig = read("KUBECONFIG");
    Some(AgentEnv { path, kubeconfig })
}

fn ask(shell: &str, flags: &str, wait: Duration) -> Option<AgentEnv> {
    // Between markers: a profile may print anything
    let script = r#"printf '\n@@kommand@@%s@@%s@@kommand@@\n' "$PATH" "$KUBECONFIG""#;
    let mut child = Command::new(shell)
        .args([flags, script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0) // so that a stuck profile goes with all it started
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    // Read apart, a piece at a time: what the profile left running may hold the pipe open
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = out.read(&mut buf) {
            if tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let (end, mut text) = (Instant::now() + wait, Vec::new());
    let found = loop {
        let left = end.saturating_duration_since(Instant::now());
        let Ok(piece) = rx.recv_timeout(left) else {
            break None;
        };
        text.extend(piece);
        if let Some(env) = parse(&String::from_utf8_lossy(&text)) {
            break Some(env);
        }
    };
    if found.is_none() {
        let _ = Command::new("/bin/kill")
            .args(["-9", "--", &format!("-{}", child.id())])
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
    found
}

fn parse(out: &str) -> Option<AgentEnv> {
    let line = out
        .lines()
        .find_map(|l| l.strip_prefix("@@kommand@@")?.strip_suffix("@@kommand@@"))?;
    let (path, kubeconfig) = line.split_once("@@")?;
    let some = |v: &str| (!v.is_empty()).then(|| v.to_string());
    Some(AgentEnv {
        path: some(path),
        kubeconfig: some(kubeconfig),
    })
}

/// In a window: opened from the Finder, nobody reads what is printed.
pub fn tell(message: &str) {
    let script = "on run a\ndisplay dialog (item 1 of a) with title \"Kommand\" buttons {\"OK\"} default button 1 with icon caution\nend run";
    let _ = Command::new("/usr/bin/osascript")
        .args(["-e", script, message])
        .output();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::FakeLaunchctl;
    use std::os::unix::fs::PermissionsExt;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kommandd-setup-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(p: PathBuf, text: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    fn bundle(d: &Path) -> PathBuf {
        let r = d.join("Kommand.app/Contents/Resources");
        put(r.join("build-info.txt"), "herdr_app_tag=v0.1.18\n");
        put(r.join("home/mods/kommand/mod.json"), "{}");
        put(r.join("home/mods/kommand/main.js"), "v1");
        put(
            r.join("home/layouts/kommand.json"),
            r#"{"id": "root", "window_opacity": 0.8}"#,
        );
        put(r.join("home/themes/Catppuccin Mocha.json"), "{}");
        put(r.join("home/settings.json"), "{}");
        put(r.join("home/keys.json"), "{}");
        r
    }

    fn json_of(p: PathBuf) -> Value {
        serde_json::from_str(&fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn a_first_start_then_an_update_keep_what_is_the_users() {
        let d = tmp("run");
        let lc = FakeLaunchctl::default();
        let s = Setup {
            resources: bundle(&d),
            home: d.join("home"),
            agents_dir: d.join("LA"),
            uid: 501,
            lc: &lc,
        };
        let h = &s.home;
        assert!(!s.is_done());
        s.run(&AgentEnv::default()).unwrap();
        assert!(s.is_done());
        assert_eq!(json_of(h.join("shared.json"))["layout"], "kommand");
        assert_eq!(json_of(h.join("update-notes.json"))["last_run"], "0.1.18");
        let plist = fs::read_to_string(agent::plist_path(&s.agents_dir)).unwrap();
        assert!(plist.contains("Kommand.app/Contents/Resources/bin/kommandd</string>"));
        assert!(crate::config::load(&h.join("kommandd/kommandd.toml")).is_ok());

        put(h.join("keys.json"), "mine");
        put(h.join("settings.json"), "mine");
        put(h.join("kommandd/kommandd.toml"), "# mine");
        put(h.join("themes/Mine.json"), "mine");
        put(h.join("mods/other/main.js"), "mine");
        put(h.join("mods/kommand/gpui-kit.d.ts"), "herdr's");
        put(h.join("mods/kommand/gone.js"), "from an older version");
        put(h.join("layouts/kommand.json"), r#"{"window_opacity": 0.5}"#);
        put(h.join("shared.json"), r#"{"layout": "main", "x": 1}"#);
        put(s.resources.join("home/mods/kommand/main.js"), "version 2");
        put(s.resources.join("build-info.txt"), "a new build");
        assert!(!s.is_done());
        s.run(&AgentEnv::default()).unwrap();
        assert!(s.is_done());
        for f in [
            "keys.json",
            "settings.json",
            "themes/Mine.json",
            "mods/other/main.js",
        ] {
            assert_eq!(fs::read_to_string(h.join(f)).unwrap(), "mine", "{f}");
        }
        let read = |f: &str| fs::read_to_string(h.join(f)).unwrap();
        assert_eq!(read("kommandd/kommandd.toml"), "# mine");
        assert_eq!(read("mods/kommand/main.js"), "version 2");
        assert!(h.join("mods/kommand/gpui-kit.d.ts").exists());
        assert!(!h.join("mods/kommand/gone.js").exists());
        let l = json_of(h.join("layouts/kommand.json"));
        assert_eq!(
            (&l["id"], &l["window_opacity"]),
            (&json!("root"), &json!(0.5))
        );
        let sh = json_of(h.join("shared.json"));
        assert_eq!((&sh["layout"], &sh["x"]), (&json!("kommand"), &json!(1)));

        put(h.join("shared.json"), "{broken");
        let env = AgentEnv::parse(&["PATH=/a".into(), "KUBECONFIG=/k&l".into()]).unwrap();
        s.run(&env).unwrap();
        assert_eq!(
            read("shared.json"),
            "{broken",
            "the app sets it aside itself"
        );
        assert_eq!(agent_env(&s.agents_dir), Some(env));

        fs::remove_file(agent::plist_path(&s.agents_dir)).unwrap();
        assert_eq!(agent_env(&s.agents_dir), None);
        assert!(!s.is_done(), "uninstalled, then opened again");
        fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_failure_is_not_marked_as_done() {
        let d = tmp("fails");
        let lc = FakeLaunchctl {
            fail: vec!["bootstrap"],
            ..Default::default()
        };
        let s = Setup {
            resources: bundle(&d),
            home: d.join("home"),
            agents_dir: d.join("LA"),
            uid: 501,
            lc: &lc,
        };
        assert!(s.run(&AgentEnv::default()).is_err());
        assert!(!s.is_done());
        fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_broken_layout_or_opacity_gets_ours_and_a_broken_shared_file_stays() {
        let d = tmp("json");
        let (ours, theirs) = (d.join("ours.json"), d.join("theirs.json"));
        put(ours.clone(), r#"{"window_opacity": 0.8}"#);
        for t in [
            r#"{"window_opacity": "0.9"}"#,
            r#"{"window_opacity": 7}"#,
            "null",
            "{broken",
        ] {
            put(theirs.clone(), t);
            layout(&ours, &theirs).unwrap();
            assert_eq!(json_of(theirs.clone())["window_opacity"], 0.8, "{t}");
        }
        put(theirs.clone(), "{broken");
        assert!(shared(&theirs).is_err());
        assert_eq!(fs::read_to_string(&theirs).unwrap(), "{broken");
        fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn only_an_installed_app_is_set_up() {
        let d = tmp("place");
        let r = bundle(&d);
        assert_eq!(resources(&r.join("bin/kommandd")).unwrap(), r);
        assert!(resources(Path::new("/repo/target/release/kommandd")).is_err());
        fs::remove_dir_all(&d).ok();
        let bin = "Kommand.app/Contents/Resources/bin/kommandd";
        for p in [
            "/private/var/folders/x/T/AppTranslocation/1-2/d",
            "/Volumes/Kommand",
            "/Volumes/Kommand 1",
        ] {
            assert!(passing(&Path::new(p).join(bin)), "{p}");
        }
        for p in [
            "/Applications",
            "/Users/a/Applications",
            "/Volumes/Work/Applications",
        ] {
            assert!(!passing(&Path::new(p).join(bin)), "{p}");
        }
    }

    #[test]
    fn the_shells_values_come_through_its_noise_and_a_stuck_one_is_left() {
        let d = tmp("shell");
        let fake = |body: &str| {
            let f = d.join("sh");
            put(f.clone(), &format!("#!/bin/sh\n{body}\n"));
            fs::set_permissions(&f, fs::Permissions::from_mode(0o755)).unwrap();
            f.to_string_lossy().into_owned()
        };
        let sh = fake("echo hello; PATH=/a:/b KUBECONFIG=/k:/l /bin/sh -c \"$2\"; sleep 30 &");
        let env = ask(&sh, "-lc", Duration::from_secs(5)).unwrap();
        assert_eq!(env.path.as_deref(), Some("/a:/b"));
        assert_eq!(env.kubeconfig.as_deref(), Some("/k:/l"));
        let start = Instant::now();
        let left = d.join("pid");
        let sh = fake(&format!("sleep 30 & echo $! > {}; wait", left.display()));
        assert_eq!(ask(&sh, "-lc", Duration::from_millis(300)), None);
        assert!(start.elapsed() < Duration::from_secs(5));
        let pid = fs::read_to_string(&left).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let alive = Command::new("/bin/kill").args(["-0", pid.trim()]).output();
        assert!(!alive.unwrap().status.success(), "what it started is left");
        assert_eq!(login_env("/nowhere"), Err(AgentEnv::default()));
        fs::remove_dir_all(&d).ok();
    }
}
