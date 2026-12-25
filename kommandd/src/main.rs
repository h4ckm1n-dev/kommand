use std::future::IntoFuture;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use kommandd::{
    agent, config, editor,
    history::History,
    kube::Kube,
    server::{router, AppState},
    setup,
    token::{self, KeychainStore},
    triage::Triage,
};

#[derive(Parser)]
#[command(name = "kommandd", version, about = "Local daemon of Kommand")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Starts the HTTP server (127.0.0.1 only).
    Serve {
        /// Configuration file (default: ~/.config/kommand/kommandd/kommandd.toml).
        #[arg(long)]
        config: Option<PathBuf>,
    },
    /// Manages the launchd agent (~/Library/LaunchAgents).
    Agent {
        #[command(subcommand)]
        action: AgentCmd,
    },
    /// Prepares ~/.config/kommand and the launchd agent, from the Kommand.app this program is in.
    Setup {
        /// Only after an install or an update; what goes wrong is said in a window.
        #[arg(long)]
        if_needed: bool,
        /// Variable launchd gives to kommandd, KEY=VALUE (repeatable): KUBECONFIG and PATH
        /// only. With none, both are asked to your shell.
        #[arg(long = "env", value_name = "KEY=VALUE")]
        env: Vec<String>,
    },
    /// Opens a text of the cluster in the editor ($VISUAL, $EDITOR, else nvim).
    Text(editor::Object),
    /// Opens the output of a command in the editor.
    Page {
        title: String,
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
}

#[derive(Subcommand)]
enum AgentCmd {
    /// Writes the plist and loads the agent.
    Install {
        /// Variable launchd gives to kommandd, KEY=VALUE (repeatable): KUBECONFIG and PATH
        /// only, taken from the login shell by install.sh.
        #[arg(long = "env", value_name = "KEY=VALUE")]
        env: Vec<String>,
    },
    /// Unloads the agent and deletes the plist.
    Uninstall,
    /// launchd state + GET /v1/health.
    Status,
}

fn uid() -> Result<u32> {
    let out = std::process::Command::new("/usr/bin/id")
        .arg("-u")
        .output()
        .context("running /usr/bin/id")?;
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .context("unreadable uid")
}

fn run_setup(if_needed: bool, env: &[String]) -> Result<()> {
    let exe = std::env::current_exe()?.canonicalize()?;
    if setup::passing(&exe) {
        let say = "Move Kommand to the Applications folder, then open it from there.";
        eprintln!("{say}");
        if if_needed {
            setup::tell(say);
        }
        std::process::exit(setup::MOVE_ME);
    }
    let s = setup::Setup {
        resources: setup::resources(&exe)?,
        home: config::default_home(),
        agents_dir: agent::default_agents_dir(),
        uid: uid()?,
        lc: &agent::RealLaunchctl,
    };
    if if_needed && s.is_done() {
        return Ok(());
    }
    let env = if env.is_empty() {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
        setup::login_env(&shell).unwrap_or_else(|partial| {
            if let Some(env) = setup::agent_env(&s.agents_dir) {
                return env; // an update: what worked so far
            }
            let say = "Your shell did not answer in time, so Kommand may not know your KUBECONFIG or PATH. If a cluster is missing, run this in a terminal:\n\n/Applications/Kommand.app/Contents/Resources/bin/kommandd setup --env \"KUBECONFIG=$KUBECONFIG\" --env \"PATH=$PATH\"";
            eprintln!("{say}");
            if if_needed {
                setup::tell(say);
            }
            partial
        })
    } else {
        agent::AgentEnv::parse(env)?
    };
    s.run(&env)
        .context("Kommand could not finish its installation")
}

fn run_agent(action: AgentCmd) -> Result<()> {
    let uid = uid()?;
    let dir = agent::default_agents_dir();
    let lc = agent::RealLaunchctl;
    match action {
        AgentCmd::Install { env } => {
            let env = agent::AgentEnv::parse(&env)?;
            let cfg = config::load(&config::default_path())?;
            let bin = std::env::current_exe()?.canonicalize()?;
            let path = agent::install(&dir, &bin, &cfg.home, &env, uid, &lc)?;
            println!("agent installed: {}", path.display());
        }
        AgentCmd::Uninstall => {
            agent::uninstall(&dir, uid, &lc)?;
            println!("agent uninstalled");
        }
        AgentCmd::Status => {
            let cfg = config::load(&config::default_path())?;
            let (loaded, text) = agent::launchd_status(uid, &lc)?;
            if !loaded {
                println!("launchd: not loaded ({})", agent::LABEL);
                anyhow::bail!("agent not loaded");
            }
            let pick = |k: &str| {
                text.lines()
                    .map(str::trim)
                    .find(|l| l.starts_with(k))
                    .unwrap_or("")
                    .to_string()
            };
            println!("launchd: loaded ({}, {})", pick("state ="), pick("pid ="));
            // The token is only sent to /v1/health; it is never printed or logged.
            let token = token::SecretStore::get(&KeychainStore)?
                .context("token missing from the Keychain: run `kommandd serve` once")?;
            let code = agent::health(cfg.listen, &token)?;
            if code != 200 {
                anyhow::bail!("health: HTTP {code}");
            }
            println!("health: ok ({})", cfg.listen);
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    match Cli::parse().command {
        Cmd::Serve { config: path } => serve(path).await,
        Cmd::Agent { action } => run_agent(action),
        Cmd::Setup { if_needed, env } => {
            let done = run_setup(if_needed, &env);
            if let (true, Err(e)) = (if_needed, &done) {
                setup::tell(&format!("{e:#}"));
            }
            done
        }
        Cmd::Text(o) => in_terminal(|| {
            let cfg = config::load(&config::default_path())?;
            let token = token::SecretStore::get(&KeychainStore)?
                .context("token missing from the Keychain")?;
            let daemon = editor::Daemon {
                addr: cfg.listen,
                token,
            };
            editor::run(&daemon, &cfg.home, &o)
        }),
        Cmd::Page { title, command } => in_terminal(|| {
            let home = config::load(&config::default_path())
                .map_or_else(|_| config::default_home(), |c| c.home);
            editor::page(&home, &title, &command)
        }),
    }
}

/// The terminal closes with this program: an error waits to be read.
fn in_terminal(f: impl FnOnce() -> Result<()>) -> Result<()> {
    tokio::spawn(async {
        use tokio::signal::unix::{signal, SignalKind};
        let on = |k| signal(k).expect("signal handler");
        let (mut hup, mut term) = (on(SignalKind::hangup()), on(SignalKind::terminate()));
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = hup.recv() => {}
            _ = term.recv() => {}
        }
        editor::remove_open();
        std::process::exit(130);
    });
    if let Err(e) = f() {
        println!("{e:#}");
        editor::pause("↵ close").ok();
    }
    Ok(())
}

/// What a request in progress gets to finish once asked to stop.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Resolves when launchd (SIGTERM) or the terminal (ctrl-c) asks us to stop.
async fn shutdown_signal() {
    use tokio::signal::unix::{signal, SignalKind};
    let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
    tracing::info!("stop requested");
}

async fn serve(path: Option<PathBuf>) -> Result<()> {
    let path = path.unwrap_or_else(config::default_path);
    let cfg = config::load(&path);

    // Logs go to a daily file only: never stdout under launchd. A broken config
    // still logs, to the default home.
    let home = cfg
        .as_ref()
        .map(|c| c.home.clone())
        .unwrap_or_else(|_| config::default_home());
    let logs = home.join("kommandd").join("logs");
    let appender = tracing_appender::rolling::daily(&logs, "kommandd.log");
    let (writer, _guard) = tracing_appender::non_blocking(appender);
    tracing_subscriber::fmt()
        .with_writer(writer)
        .with_ansi(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "kommandd=info".into()),
        )
        .init();

    // Any startup failure is logged before exit so it lands in kommandd.log.
    let result = run(cfg, path).await;
    if let Err(e) = &result {
        tracing::error!("kommandd is stopping: {e:#}");
    }
    result
}

/// The history file and the key of its marks. A failure leaves everything else working.
fn open_history(cfg: &config::Config) -> Result<Arc<History>, String> {
    let open = || {
        let (name, key) = token::history()?;
        let dir = cfg.home.join("kommandd").join(name);
        History::open(&dir, key.as_str().as_bytes(), cfg.history.clone())
    };
    open().map_err(|e: anyhow::Error| {
        tracing::error!("history unavailable: {e:#}");
        format!("{e:#}")
    })
}

async fn run(cfg: Result<config::Config>, path: PathBuf) -> Result<()> {
    let cfg = cfg?;
    // `KOMMANDD_TOKEN` only exists in builds with the `test-token` feature.
    let token = match token::token_override() {
        Some(t) => t,
        None => token::load_or_create(&KeychainStore)?,
    };
    let listener = tokio::net::TcpListener::bind(cfg.listen)
        .await
        .with_context(|| format!("can't listen on {}", cfg.listen))?;
    tracing::info!(listen = %cfg.listen, "kommandd started");

    let kube = Kube::from_kubeconfig().unwrap_or_else(|e| {
        tracing::warn!("unreadable kubeconfig, no context: {e:#}");
        Kube::empty()
    });
    let kube = Arc::new(kube);
    kube.warm(); // the first /v1/clusters answers from these probes, not after them
    let history = open_history(&cfg);
    if let Ok(h) = &history {
        h.start();
    }
    let triage = Arc::new(Triage::recorded(history.clone()));
    let (t, k) = (triage.clone(), kube.clone());
    tokio::spawn(async move { t.resume(&k).await });
    let state = AppState {
        token,
        config: config::Live::at(cfg, Some(path)),
        kube,
        tables: Arc::default(),
        triage,
        forwards: Arc::default(),
    };
    let (stop, mut stopping) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        shutdown_signal().await;
        let _ = stop.send(true);
    });
    let mut late = stopping.clone();
    let server = axum::serve(listener, router(state)).with_graceful_shutdown(async move {
        let _ = stopping.wait_for(|s| *s).await;
    });
    // A long poll lasts up to 25 s, but launchd kills after 5 s, which would leave the
    // `kubectl port-forward` children behind: leave on our own before that.
    tokio::select! {
        r = server.into_future() => r?,
        _ = async {
            let _ = late.wait_for(|s| *s).await;
            tokio::time::sleep(SHUTDOWN_GRACE).await;
        } => {}
    }
    if let Ok(h) = history {
        h.flush();
    }
    Ok(())
}
