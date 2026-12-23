//! A text of the cluster in the user's own editor (nvim), run in a Kommand terminal: YAML,
//! describe, rollout history and logs read-only, or an edit. `/v1/actions/editor` gives the argv
//! of this same binary, which asks the daemon for the text: Secrets stay masked, and an edit goes
//! through the same dry-run diff, confirmation and policy as in the app (`kubectl edit` has none).
// Handlers return `Response` as the error: the size is irrelevant on this path.
#![allow(clippy::result_large_err)]

use std::io::{BufRead, Write};
use std::net::SocketAddr;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use axum::{
    extract::State,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{
    agent::request,
    objects::valid_input,
    ops::visible,
    policy::{resolve, Mode, Refusal},
    server::{bad_request, AppState},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum What {
    Yaml,
    Describe,
    History,
    Edit,
}

#[derive(Debug, Clone, Deserialize, clap::Args)]
pub struct Object {
    #[arg(long)]
    ctx: String,
    #[arg(long)]
    res: String,
    #[arg(long, default_value = "")]
    #[serde(default)]
    ns: String,
    #[arg(long)]
    name: String,
    #[arg(long, value_enum)]
    what: What,
}

/// This binary, for a terminal to run.
pub fn own_exe() -> String {
    let exe = std::env::current_exe().unwrap_or_else(|_| "kommandd".into());
    exe.to_string_lossy().into_owned()
}

pub async fn argv(
    State(state): State<AppState>,
    Json(o): Json<Object>,
) -> Result<Json<Value>, Response> {
    let policy = resolve(&o.ctx, state.config().clusters.get(&o.ctx));
    if o.what == What::Edit && policy.mode == Mode::ReadOnly {
        return Err(Refusal::ReadOnly.into_response());
    }
    valid_input(&o.ns, &o.name)?;
    if !state.kube.contexts().contains(&o.ctx) {
        return Err(bad_request(format!("Unknown context: {}", o.ctx)).into_response());
    }
    let (what, title) = match o.what {
        What::Yaml => ("yaml", "YAML"),
        What::Describe => ("describe", "Describe"),
        What::History => ("history", "History"),
        What::Edit => ("edit", "Edit"),
    };
    Ok(Json(json!({
        "argv": [own_exe(), "text".to_string(), format!("--ctx={}", o.ctx), format!("--res={}", o.res),
            format!("--ns={}", o.ns), format!("--name={}", o.name), format!("--what={what}")],
        "title": format!("{title} · {} · {}", o.name, o.ctx),
    })))
}

/// $VISUAL, $EDITOR, else nvim, for `sh -c` (as git does: it may be quoted, or start with `env`),
/// and what it takes to keep a cluster's text in this one private file: no undo, swap or backup
/// file. Set before the user's config, for modelines, and again after it, which may turn
/// undo files back on (LazyVim does).
fn editor(
    visual: Option<String>,
    editor: Option<String>,
    read_only: bool,
) -> (String, Vec<String>) {
    let set = |v: Option<String>| v.filter(|v| !v.trim().is_empty());
    let line = set(visual).or(set(editor)).unwrap_or_else(|| "nvim".into());
    let mut args = Vec::new();
    let is_vim = |w: &str| ["nvim", "vim", "vi"].contains(&w.rsplit('/').next().unwrap_or(w));
    if line.split_whitespace().any(is_vim) {
        let quiet = "set nomodeline noundofile nobackup nowritebackup";
        args.extend(["-n", "-i", "NONE", "--cmd", quiet, "-c", quiet].map(String::from));
        if read_only {
            args.push("-R".into());
        }
    }
    (format!("{line} \"$@\""), args)
}

/// A folder only this user reads, gone when dropped, or when a signal ends this program.
struct Private(PathBuf);

static OPEN: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Ctrl-C at a question, or the terminal closed: what was typed goes too.
pub fn remove_open() {
    if let Some(dir) = OPEN.lock().unwrap().take() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

impl Private {
    fn new(home: &Path) -> Result<Self> {
        let root = home.join("kommandd").join("edit");
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&root)?;
        // left by a program killed outright
        for e in std::fs::read_dir(&root)?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let pid = name.split('-').next().unwrap_or_default().to_string();
            let alive = Command::new("/bin/kill")
                .args(["-0", &pid])
                .stderr(std::process::Stdio::null())
                .status();
            if !alive.is_ok_and(|s| s.success()) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let dir = root.join(format!("{}-{nanos}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        *OPEN.lock().unwrap() = Some(dir.clone());
        Ok(Self(dir))
    }

    fn write(&self, name: &str, text: &[u8]) -> Result<PathBuf> {
        let path = self.0.join(name.replace(['/', ':'], "_"));
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)?;
        f.write_all(text)?;
        Ok(path)
    }

    fn open(&self, file: &Path, read_only: bool) -> Result<()> {
        let env = |k| std::env::var(k).ok();
        let (line, args) = editor(env("VISUAL"), env("EDITOR"), read_only);
        let start = std::time::Instant::now();
        let st = Command::new("sh")
            .args(["-c", &line, "sh"])
            .args(&args)
            .arg(file)
            .current_dir(&self.0)
            .status()?;
        if !st.success() {
            println!("The editor stopped with an error ({st}).");
        }
        // one that opens a window and returns (`code` without -w), or that failed
        if !st.success() || start.elapsed() < Duration::from_secs(1) {
            pause("↵ when you are done with the editor")?;
        }
        Ok(())
    }
}

impl Drop for Private {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `kommandd page <titre> -- <commande…>`: the output of a command (logs) in the editor, with what
/// it could not read.
pub fn page(home: &Path, title: &str, command: &[String]) -> Result<()> {
    let (bin, args) = command.split_first().context("empty command")?;
    let out = Command::new(bin)
        .args(args)
        .output()
        .with_context(|| format!("starting {bin}"))?;
    let dir = Private::new(home)?;
    let file = dir.write(&format!("{title}.log"), &paged(&out))?;
    dir.open(&file, true)
}

fn paged(out: &std::process::Output) -> Vec<u8> {
    let mut text = Vec::new();
    if !out.status.success() || !out.stderr.is_empty() {
        text.extend(b"### Incomplete logs:\n");
        text.extend(&out.stderr);
        text.extend(b"\n###\n\n");
    }
    text.extend(&out.stdout);
    text
}

/// Where the daemon answers, and how to ask it.
pub struct Daemon {
    pub addr: SocketAddr,
    pub token: String,
}

impl Daemon {
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<(u16, Value)> {
        let body = body.map(Value::to_string);
        let (code, text) = request(
            self.addr,
            &self.token,
            method,
            path,
            body.as_deref(),
            Duration::from_secs(60),
        )?;
        Ok((code, serde_json::from_slice(&text).unwrap_or_default()))
    }
}

/// `kommandd text …`: the object's text in the editor, or its edit from start to end.
pub fn run(daemon: &Daemon, home: &Path, o: &Object) -> Result<()> {
    let (path, key, ext) = match o.what {
        What::Yaml | What::Edit => ("/v1/object", "yaml", "yaml"),
        What::Describe => ("/v1/describe", "text", "txt"),
        What::History => ("/v1/rollout", "text", "txt"),
    };
    let q = [
        ("ctx", &o.ctx),
        ("res", &o.res),
        ("ns", &o.ns),
        ("name", &o.name),
    ];
    let path = format!("{path}?{}", serde_urlencoded::to_string(q)?);
    let (code, r) = daemon.call("GET", &path, None)?;
    let Some(base) = r[key].as_str().filter(|_| code == 200) else {
        bail!("{}", failure(&r));
    };
    let mut base = base.to_string();
    let dir = Private::new(home)?;
    let file = dir.write(&format!("{}.{ext}", o.name), base.as_bytes())?;
    if o.what != What::Edit {
        return dir.open(&file, true);
    }
    loop {
        dir.open(&file, false)?;
        let yaml = String::from_utf8_lossy(&std::fs::read(&file)?).into_owned();
        if yaml == base {
            println!("Nothing changed.");
            return Ok(());
        }
        // whatever goes wrong, the text typed is kept
        match submit(daemon, o, &base, &yaml).unwrap_or_else(|e| Step::Again(format!("{e:#}"))) {
            Step::Done(message) => {
                println!("{message}");
                return pause("↵ close");
            }
            Step::Again(why) => println!("\n{why}"),
            Step::Conflict(why) => {
                println!("\n{why}");
                if let Ok((200, r)) = daemon.call("GET", &path, None) {
                    base = r[key].as_str().unwrap_or(&base).to_string();
                    println!("\nYour text is kept. On the next try, the diff will also show what it would undo of that change.");
                }
            }
        }
        if ask("↵ edit again · q discard")?.trim() == "q" {
            return Ok(());
        }
    }
}

enum Step {
    Done(String),
    Again(String),
    /// Someone else changed the object meanwhile.
    Conflict(String),
}

fn submit(daemon: &Daemon, o: &Object, base: &str, yaml: &str) -> Result<Step> {
    let body = |dry: bool, confirm: Value| {
        json!({"ctx": o.ctx, "res": o.res, "ns": o.ns, "name": o.name,
        "yaml": yaml, "base": base, "dry_run": dry, "confirm": confirm})
    };
    let send = |b: Value| daemon.call("POST", "/v1/actions/apply", Some(&b));
    let (code, r) = send(body(true, json!({})))?;
    if code == 409 {
        return Ok(Step::Conflict(failure(&r)));
    }
    if code != 200 {
        return Ok(Step::Again(failure(&r)));
    }
    if r["changed"] != true {
        return Ok(Step::Again("No difference for the cluster.".into()));
    }
    for l in visible(r["diff"].as_str().unwrap_or_default(), true).lines() {
        let color = match l.as_bytes().first() {
            Some(b'+') => "\x1b[32m",
            Some(b'-') => "\x1b[31m",
            Some(b'@') => "\x1b[36m",
            _ => "",
        };
        println!("{color}{l}\x1b[0m");
    }
    if let Some(w) = r["warning"].as_str() {
        println!("\n\x1b[33m{}\x1b[0m", visible(w, false));
    }
    // Unconfirmed, a write is always refused: the refusal says what this cluster wants.
    let (code, r) = send(body(false, json!({})))?;
    if code != 412 {
        return Ok(Step::Again(failure(&r)));
    }
    let what = format!("{} {}/{} on {}", o.res, o.ns, o.name, o.ctx);
    let (go, typed) = match r["expect"].as_str() {
        Some(name) => {
            let t = ask(&format!("\nApply to {what}? Type \"{name}\""))?;
            (t.trim() == name, Some(t.trim().to_string()))
        }
        None => (ask(&format!("\nApply to {what}? y/n"))?.trim() == "y", None),
    };
    if !go {
        return Ok(Step::Again("Not applied.".into()));
    }
    let (code, r) = send(body(false, json!({"confirmed": true, "typed": typed})))?;
    Ok(match r["message"].as_str() {
        Some(m) if code == 200 => Step::Done(visible(m, false)),
        _ => Step::Again(failure(&r)),
    })
}

fn failure(r: &Value) -> String {
    let m = r["message"]
        .as_str()
        .unwrap_or("Unexpected answer from kommandd");
    match r["raw"].as_str().filter(|raw| !raw.is_empty() && *raw != m) {
        Some(raw) => visible(&format!("{m}\n{raw}"), false),
        None => visible(m, false),
    }
}

/// An error or an end stays on screen: the terminal closes with the program.
pub fn pause(prompt: &str) -> Result<()> {
    ask(prompt).map(|_| ())
}

fn ask(prompt: &str) -> Result<String> {
    print!("{prompt}: ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line)? == 0 {
        bail!("discarded");
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn the_editor_is_the_user_s() {
        let e = |v: &str, ed: &str, ro| editor(Some(v.into()), Some(ed.into()), ro);
        assert_eq!(
            e("'/My App/subl' -w", "nvim", true),
            ("'/My App/subl' -w \"$@\"".into(), vec![])
        );
        assert!(e("", "env X=1 /opt/bin/nvim", true)
            .1
            .ends_with(&["-R".into()]));
        assert!(!e("", "nvim", false).1.contains(&"-R".to_string()));
        assert!(editor(None, None, false).0.starts_with("nvim "));
    }

    /// With a config that turns undo files on, as LazyVim does. Skipped without nvim (CI).
    #[test]
    fn nvim_writes_the_text_nowhere_else() {
        let t = std::env::temp_dir().join(format!("kommand-nvim-{}", std::process::id()));
        std::fs::create_dir_all(t.join("config/nvim")).unwrap();
        std::fs::write(
            t.join("config/nvim/init.lua"),
            "vim.o.undofile = true; vim.o.backup = true",
        )
        .unwrap();
        let file = t.join("x.yaml");
        std::fs::write(&file, "a: b\n").unwrap();
        let (_, args) = editor(None, None, false);
        let mut c = Command::new("nvim");
        c.args(["--headless"])
            .args(args)
            .args(["-c", "normal Gos3cret", "-c", "wq"])
            .arg(&file);
        for v in ["CONFIG", "STATE", "DATA", "CACHE"] {
            c.env(format!("XDG_{v}_HOME"), t.join(v.to_lowercase()));
        }
        if c.output().is_ok() {
            assert!(std::fs::read_to_string(&file).unwrap().contains("s3cret"));
            let found = Command::new("grep")
                .args(["-rl", "s3cret"])
                .arg(&t)
                .output()
                .unwrap();
            assert_eq!(
                String::from_utf8_lossy(&found.stdout).lines().count(),
                1,
                "{found:?}"
            );
        }
        std::fs::remove_dir_all(t).unwrap();
    }

    #[test]
    fn a_failed_submit_is_an_error_or_a_conflict_to_retry_never_a_success() {
        let ask = |answer: &'static str| {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = l.local_addr().unwrap();
            std::thread::spawn(move || {
                let (mut c, _) = l.accept().unwrap();
                let mut seen = Vec::new();
                let mut buf = [0; 4096];
                while !seen.ends_with(b"}") {
                    let n = c.read(&mut buf).unwrap();
                    seen.extend(&buf[..n]);
                }
                c.write_all(answer.as_bytes()).unwrap();
            });
            let o = Object {
                ctx: "c".into(),
                res: "v1/x".into(),
                ns: String::new(),
                name: "n".into(),
                what: What::Edit,
            };
            submit(
                &Daemon {
                    addr,
                    token: "t".into(),
                },
                &o,
                "a",
                "b",
            )
        };
        assert!(ask("").is_err());
        assert!(ask("HTTP/1.0 200 OK\r\nContent-Le").is_err());
        let conflict = "HTTP/1.0 409 Conflict\r\n\r\n{\"message\":\"m\"}";
        assert!(matches!(ask(conflict), Ok(Step::Conflict(m)) if m == "m"));
        assert!(matches!(
            ask("HTTP/1.0 500 x\r\n\r\nnot json"),
            Ok(Step::Again(_))
        ));
    }

    #[test]
    fn partial_logs_say_so() {
        let sh = |c: &str| paged(&Command::new("sh").args(["-c", c]).output().unwrap());
        assert_eq!(sh("echo a"), b"a\n");
        let t = String::from_utf8(sh("echo a; echo no-b >&2; exit 1")).unwrap();
        assert!(
            t.starts_with("### Incomplete logs:\nno-b") && t.ends_with("a\n"),
            "{t}"
        );
    }

    #[test]
    fn texts_are_private_and_removed_and_print_no_escape() {
        use std::os::unix::fs::PermissionsExt;
        let home = std::env::temp_dir().join(format!("kommand-editor-{}", std::process::id()));
        let dir = Private::new(&home).unwrap();
        let f = dir.write("a/../b.yaml", b"x").unwrap();
        assert_eq!(
            f.parent(),
            Some(dir.0.as_path()),
            "a name can't leave the folder"
        );
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&f), mode(&dir.0)), (0o600, 0o700));
        let kept = dir.0.clone();
        drop(dir);
        assert!(!kept.exists());
        std::fs::remove_dir_all(home).unwrap();
        assert_eq!(
            visible("a\x1b]0;x\x07\tb\n", false),
            "a⟨U+001B⟩]0;x⟨U+0007⟩\tb\n"
        );
    }
}
