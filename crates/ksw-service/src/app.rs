//! The service's shared state and the spool supervisor: start the spool, watch it, restart it,
//! switch versions with a rollback, and validate settings with the spool's own `check`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ksw_common::config::{spool_env, ConfigFile};
use ksw_common::ipc::{NetworkGuard, SpoolState, Status, UpdateStatus};
use ksw_common::metrics::{self, Metrics};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, watch, Notify};

use crate::logs::{self, RotatingLog};
use crate::paths::Paths;
use crate::platform;
use crate::state::{self, State};

const MAIN_CLASS: &str = "app.getknit.spool.MainKt";
const HEALTH_TIMEOUT: Duration = Duration::from_secs(90);
const METRICS_EVERY: Duration = Duration::from_secs(10);
const PERSIST_EVERY: Duration = Duration::from_secs(300);
const NETWORK_EVERY: Duration = Duration::from_secs(300);
/// How long a new version has to stay up before it counts as working.
const TRIAL: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 45 });
const DB_FILES: [&str; 3] = ["spool.db", "spool.db-wal", "spool.db-shm"];

/// Why a spool update wasn't kept, and what runs instead.
#[derive(Debug)]
pub enum SwitchError {
    /// The new version was never started.
    NotTried(String),
    /// The new version failed. The database was put back and the previous version runs again.
    RolledBack(String),
    /// The new version failed, and `problem` kept the previous one from coming back. The
    /// supervisor keeps trying.
    NotRecovered { reason: String, problem: String },
}

pub struct Live {
    pub spool_state: SpoolState,
    pub message: Option<String>,
    pub version: Option<String>,
    pub started: Option<Instant>,
    pub memory: Option<u64>,
    pub metrics: Option<Metrics>,
    pub update: UpdateStatus,
    pub listening_port: Option<u16>,
    pub network: NetworkGuard,
}

pub enum Cmd {
    Restart,
    Switch {
        version: String,
        /// Dropped without an answer when the spool is stopped, so nothing was installed.
        reply: oneshot::Sender<Result<(), SwitchError>>,
    },
    Shutdown,
}

pub struct App {
    pub paths: Paths,
    pub live: Mutex<Live>,
    pub config: Mutex<ConfigFile>,
    /// Held from reading the settings until the changed ones are saved, so that two changes at once
    /// can't undo each other. (Checking them takes seconds.)
    pub config_change: tokio::sync::Mutex<()>,
    pub state: Mutex<State>,
    pub cmd: mpsc::Sender<Cmd>,
    /// Whether the spool should run. False only after someone stopped it, and never saved.
    pub wanted: watch::Sender<bool>,
    pub check_updates: Notify,
    pub force_update: std::sync::atomic::AtomicBool,
    pub spool_log: RotatingLog,
    pub incidents: crate::incidents::Incidents,
}

impl App {
    pub fn new(paths: Paths, config: ConfigFile, state: State) -> (Arc<Self>, mpsc::Receiver<Cmd>) {
        let (tx, rx) = mpsc::channel(8);
        let spool_log = RotatingLog::new(paths.logs().join("spool.log"), 5 * 1024 * 1024);
        let app = Arc::new(Self {
            live: Mutex::new(Live {
                spool_state: SpoolState::Starting,
                message: None,
                version: state.current.clone(),
                started: None,
                memory: None,
                metrics: None,
                update: UpdateStatus {
                    state: "idle".into(),
                    ..Default::default()
                },
                listening_port: None,
                network: NetworkGuard::Unknown,
            }),
            config: Mutex::new(config),
            config_change: tokio::sync::Mutex::new(()),
            state: Mutex::new(state),
            cmd: tx,
            wanted: watch::Sender::new(true),
            check_updates: Notify::new(),
            force_update: std::sync::atomic::AtomicBool::new(false),
            spool_log,
            incidents: crate::incidents::Incidents::new(&paths.logs()),
            paths,
        });
        (app, rx)
    }

    pub fn set_live(&self, s: SpoolState, message: Option<String>) {
        let mut l = lock(&self.live);
        if s != SpoolState::Running {
            l.listening_port = None;
            l.network = NetworkGuard::Unknown;
        }
        l.spool_state = s;
        l.message = message;
    }

    pub fn status(&self) -> Status {
        let cfg = lock(&self.config).clone();
        let st = lock(&self.state).clone();
        let l = lock(&self.live);
        Status {
            service_version: env!("CARGO_PKG_VERSION").into(),
            spool_state: l.spool_state.clone(),
            message: l.message.clone(),
            spool_version: l.version.clone(),
            port: cfg.settings.port,
            public_host: cfg.settings.public_host.clone(),
            public_port: cfg.settings.public_port,
            public_address: cfg.settings.public_address(),
            public_target: cfg.settings.published_local_port(),
            listening_port: l.listening_port,
            network: l.network,
            setup_complete: cfg.settings.setup_complete,
            max_conversations: cfg.settings.max_conversations,
            uptime_secs: l.started.map(|s| s.elapsed().as_secs()),
            memory_bytes: l.memory,
            metrics: l.metrics.clone(),
            lifetime: st.lifetime,
            update: l.update.clone(),
            rotating_token: cfg.token_next.is_some(),
            stability: self
                .incidents
                .stability(crate::incidents::disk_free(&self.paths.data())),
        }
    }

    pub fn persist_state(&self) {
        if let Err(e) = self.try_persist_state() {
            logs::info(format!("couldn't save state: {e}"));
        }
    }

    fn try_persist_state(&self) -> std::io::Result<()> {
        let st = lock(&self.state).clone();
        state::save_state(&self.paths, &st)
    }

    fn env_for(&self, cfg: &ConfigFile) -> BTreeMap<String, String> {
        spool_env(cfg, &self.paths.data().to_string_lossy())
    }

    fn command(
        &self,
        version_dir: &Path,
        heap_mb: u32,
        env: &BTreeMap<String, String>,
        args: &[&str],
    ) -> Command {
        let tmp = self.paths.tmp();
        let mut cmd = Command::new(self.paths.java());
        cmd.args(java_args(version_dir, &tmp, heap_mb)).args(args);
        // Nothing inherited: a stray SPOOL_* or JAVA_TOOL_OPTIONS on the machine can't reach the spool.
        cmd.env_clear();
        for k in ["SystemRoot", "windir", "SystemDrive"] {
            if let Some(v) = std::env::var_os(k) {
                cmd.env(k, v);
            }
        }
        cmd.env("TEMP", &tmp).env("TMP", &tmp);
        cmd.envs(env);
        cmd.current_dir(version_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd.kill_on_drop(true);
        platform::configure(&mut cmd);
        cmd
    }

    /// Runs `knit-spool check` from `version` against `cfg`: the spool's own validation of every
    /// setting, without binding a port or opening the store.
    pub async fn check_config(&self, version: &str, cfg: &ConfigFile) -> Result<(), String> {
        let dir = self.paths.version_dir(version);
        let env = self.env_for(cfg);
        let mut cmd = self.command(&dir, 64, &env, &["check"]);
        let out = tokio::time::timeout(Duration::from_secs(90), cmd.output())
            .await
            .map_err(|_| "the spool's configuration check timed out".to_string())?
            .map_err(|e| format!("couldn't run the spool's configuration check: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        let err = String::from_utf8_lossy(&out.stderr);
        let reason = err
            .lines()
            .rev()
            .find(|l| !l.starts_with("Picked up ") && !l.trim().is_empty())
            .unwrap_or("the spool refused these settings")
            .to_string();
        Err(reason)
    }
}

pub fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// JVM flags tuned for a small, mostly idle server: a capped heap, the serial collector, the
/// client compiler only, no perf-data file, a class-data-sharing archive for faster starts, and
/// a hard exit on out-of-memory so the supervisor restarts a clean process.
pub fn java_args(version_dir: &Path, tmp: &Path, heap_mb: u32) -> Vec<String> {
    let lib = version_dir.join("lib");
    let cp = format!("{}{}*", lib.display(), std::path::MAIN_SEPARATOR);
    let version = version_dir
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    vec![
        format!("-Xmx{heap_mb}m"),
        "-Xss512k".into(),
        "-XX:+UseSerialGC".into(),
        "-XX:TieredStopAtLevel=1".into(),
        "-XX:ReservedCodeCacheSize=32m".into(),
        "-XX:-UsePerfData".into(),
        "-XX:+ExitOnOutOfMemoryError".into(),
        "-XX:+AutoCreateSharedArchive".into(),
        format!(
            "-XX:SharedArchiveFile={}",
            tmp.join(format!("cds-{version}.jsa")).display()
        ),
        "-Xshare:auto".into(),
        "-Dfile.encoding=UTF-8".into(),
        format!("-Djava.io.tmpdir={}", tmp.display()),
        // sqlite-jdbc unpacks its native library here; a private folder means no other user can
        // plant a DLL for the spool to load.
        format!("-Dorg.sqlite.tmpdir={}", tmp.display()),
        "-cp".into(),
        cp,
        MAIN_CLASS.into(),
    ]
}

struct Running {
    child: Child,
    _job: platform::Job,
    version: String,
    port: u16,
}

impl App {
    async fn start(self: &Arc<Self>, version: &str) -> Result<Running, String> {
        let cfg = lock(&self.config).clone();
        let port = cfg.settings.port;
        let dir = self.paths.version_dir(version);
        if !dir.join("lib").is_dir() {
            return Err(format!("spool {version} is missing from {}", dir.display()));
        }
        if !self.paths.java().exists() {
            return Err(format!(
                "the Java runtime is missing ({})",
                self.paths.java().display()
            ));
        }
        if !port_free(port).await {
            return Err(format!("Port {port} is already in use by another program. Choose another port in Settings."));
        }
        let env = self.env_for(&cfg);
        let mut cmd = self.command(&dir, cfg.settings.heap_mb, &env, &[]);
        let limit = (cfg.settings.heap_mb as u64 * 2 + 320) * 1024 * 1024;
        let job = platform::Job::new(limit)
            .map_err(|e| format!("couldn't create the job object: {e}"))?;
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("couldn't start Java: {e}"))?;
        if let Err(e) = job.assign(&child) {
            let _ = child.kill().await;
            return Err(format!("couldn't contain the spool process: {e}"));
        }
        for pipe in [
            child
                .stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
            child
                .stderr
                .take()
                .map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Send + Unpin>),
        ]
        .into_iter()
        .flatten()
        {
            let app = Arc::clone(self);
            tokio::spawn(async move {
                let mut lines = BufReader::new(pipe).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.starts_with("Picked up ") {
                        app.spool_log.line(&line);
                    }
                }
            });
        }
        {
            let mut l = lock(&self.live);
            l.version = Some(version.to_string());
            l.started = None;
            l.metrics = None;
        }
        lock(&self.state).lifetime.reset_baseline();
        logs::info(format!("started spool {version} (pid {:?})", child.id()));

        let deadline = Instant::now() + HEALTH_TIMEOUT;
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!(
                    "the spool exited during startup ({status}). {}",
                    last_error_line(&self.spool_log)
                ));
            }
            if crate::localhttp::healthy(port).await {
                break;
            }
            if Instant::now() > deadline {
                let _ = child.kill().await;
                return Err("the spool didn't become healthy within 90 seconds".into());
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        if let Err(e) = crate::netguard::verify_listener(port, child.id().unwrap_or(0)) {
            let _ = child.kill().await;
            return Err(e);
        }
        lock(&self.live).started = Some(Instant::now());
        Ok(Running {
            child,
            _job: job,
            version: version.to_string(),
            port,
        })
    }

    /// Marks `run` as the running spool, and checks how it is shielded from the network.
    async fn now_running(&self, run: &Running) {
        self.set_live(SpoolState::Running, None);
        lock(&self.live).listening_port = Some(run.port);
        self.check_network(run).await;
    }

    fn now_stopped(&self) {
        self.set_live(SpoolState::Stopped, None);
        let mut l = lock(&self.live);
        l.started = None;
        l.memory = None;
        l.metrics = None;
    }

    async fn check_network(&self, run: &Running) {
        let (port, java) = (run.port, self.paths.java());
        let now = tokio::task::spawn_blocking(move || crate::netguard::check(port, &java))
            .await
            .unwrap_or_default();
        let before = std::mem::replace(&mut lock(&self.live).network, now);
        if now != before {
            match now {
                NetworkGuard::FirewallOff => self
                    .incidents
                    .note("network: Windows Firewall is off or can't be read"),
                NetworkGuard::RuleMissing => self
                    .incidents
                    .note("network: a Knit Spool firewall rule is missing or was changed"),
                NetworkGuard::Protected | NetworkGuard::Unknown => {}
            }
        }
    }

    async fn poll_metrics(&self, run: &Running) {
        let (port, token) = {
            let c = lock(&self.config);
            (c.settings.port, c.metrics_token.clone())
        };
        let body = crate::localhttp::get(port, &format!("/metrics?k={token}")).await;
        let mem = platform::memory_bytes(&run.child);
        let mut l = lock(&self.live);
        l.memory = mem;
        if let Some(b) = body {
            let m = metrics::parse(&b);
            lock(&self.state).lifetime.observe(&m);
            l.metrics = Some(m);
        }
    }

    /// Copies the database to `backups\<tag>`. None when there is no database yet.
    fn backup_db(&self, tag: &str) -> std::io::Result<Option<PathBuf>> {
        let data = self.paths.data();
        if !data.join("spool.db").exists() {
            return Ok(None);
        }
        let dir = self.paths.backups().join(tag);
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        std::fs::create_dir_all(&dir)?;
        for f in DB_FILES {
            let src = data.join(f);
            if src.exists() {
                copy_synced(&src, &dir.join(f))?;
            }
        }
        Ok(Some(dir))
    }

    /// Puts the backup in `dir` back. Every file is copied beside the database first, so running out
    /// of space changes nothing, and the backup itself always stays: after an error this can simply
    /// be done again.
    fn restore_db(&self, dir: &Path) -> std::io::Result<()> {
        let data = self.paths.data();
        let copy_of = |f: &str| data.join(format!("{f}.restore"));
        for f in DB_FILES {
            if dir.join(f).exists() {
                copy_synced(&dir.join(f), &copy_of(f))?;
            }
        }
        // All of the old ones go before any copy takes its place, so that one database's log never
        // sits beside another's data.
        for f in DB_FILES {
            match std::fs::remove_file(data.join(f)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        for f in DB_FILES {
            if dir.join(f).exists() {
                std::fs::rename(copy_of(f), data.join(f))?;
            }
        }
        Ok(())
    }

    /// Finishes undoing an update that failed or was cut off (by a shutdown, say): until the
    /// database is back, no version may open it.
    fn finish_rollback(&self) -> Result<(), String> {
        let Some(tag) = lock(&self.state).restore_from.clone() else {
            return Ok(());
        };
        let backup = self.paths.backups().join(&tag);
        if !backup.join("spool.db").is_file() {
            // Someone deleted it. Refusing to start for good wouldn't bring it back, so say it once
            // and go on with what is there.
            lock(&self.state).restore_from = None;
            self.persist_state();
            let msg = "the backup of the stored messages is missing, so they were left as the update left them";
            self.incidents.note(msg);
            return Err(msg.into());
        }
        self.restore_db(&backup)
            .map_err(|e| format!("couldn't put the stored messages back after an update: {e}"))?;
        lock(&self.state).restore_from = None;
        // If this isn't saved, the same backup would be put back again later, over newer messages.
        if let Err(e) = self.try_persist_state() {
            lock(&self.state).restore_from = Some(tag);
            return Err(format!("couldn't save that the update was undone: {e}"));
        }
        logs::info(format!("put back the database backup {tag}"));
        Ok(())
    }

    /// Starts the installed version, after undoing an unfinished update.
    async fn start_installed(self: &Arc<Self>, version: &str) -> Result<Running, String> {
        self.finish_rollback()?;
        self.start(version).await
    }

    /// Stops `old`, starts `version` over a backed-up database, and keeps it only if it comes up
    /// healthy and stays up. Otherwise the database and the old version are put back.
    async fn switch(
        self: &Arc<Self>,
        old: Option<Running>,
        version: &str,
    ) -> (Option<Running>, Result<(), SwitchError>) {
        let old_version = old
            .as_ref()
            .map(|r| r.version.clone())
            .or_else(|| lock(&self.state).current.clone());
        self.set_live(
            SpoolState::Updating,
            Some(format!("Installing spool {version}…")),
        );
        if let Some(mut r) = old {
            let _ = r.child.kill().await;
        }
        if let Err(e) = self.prepare_switch(version) {
            let msg = format!("couldn't back up the database: {e}");
            logs::info(format!("update to {version} not installed: {msg}"));
            let back = match &old_version {
                Some(v) => self.start_installed(v).await.ok(),
                None => None,
            };
            return (back, Err(SwitchError::NotTried(msg)));
        }
        let attempt = async {
            let mut run = self.start(version).await?;
            // Stay up for a while before it counts: a version that dies after a minute is a bad one.
            tokio::time::sleep(TRIAL).await;
            match run.child.try_wait() {
                Ok(None) => {}
                _ => {
                    return Err(format!(
                        "spool {version} stopped shortly after starting. {}",
                        last_error_line(&self.spool_log)
                    ))
                }
            }
            if !crate::localhttp::healthy(run.port).await {
                let _ = run.child.kill().await;
                return Err(format!(
                    "spool {version} stopped answering its health check"
                ));
            }
            Ok(run)
        };
        let reason = match attempt.await {
            Ok(run) => {
                {
                    let mut st = lock(&self.state);
                    if st.current.as_deref() != Some(version) {
                        st.previous = st.current.take();
                    }
                    st.current = Some(version.to_string());
                    // Saved together with the version, so a crash leaves both or neither.
                    st.restore_from = None;
                }
                self.persist_state();
                self.prune_versions();
                logs::info(format!("now running spool {version}"));
                return (Some(run), Ok(()));
            }
            Err(e) => e,
        };
        logs::info(format!(
            "update to {version} failed, rolling back: {reason}"
        ));
        {
            let mut st = lock(&self.state);
            if !st.bad_versions.iter().any(|v| v == version) {
                st.bad_versions.push(version.to_string());
            }
        }
        self.persist_state();
        let _ = std::fs::remove_dir_all(self.paths.version_dir(version));
        let back = match &old_version {
            Some(v) => self.start_installed(v).await,
            None => Err("no earlier version is installed".into()),
        };
        match back {
            Ok(run) => {
                self.incidents.note(&format!(
                    "update to spool {version} failed and was rolled back: {reason}"
                ));
                (Some(run), Err(SwitchError::RolledBack(reason)))
            }
            Err(problem) => {
                logs::info(format!("couldn't go back after the update: {problem}"));
                self.incidents.note(&format!(
                    "update to spool {version} failed, and going back failed too: {problem} (update: {reason})"
                ));
                (None, Err(SwitchError::NotRecovered { reason, problem }))
            }
        }
    }

    /// Backs up the database, and records on disk that it has to be put back unless the switch
    /// succeeds. An unfinished rollback comes first: its backup is the good copy.
    fn prepare_switch(&self, version: &str) -> Result<(), String> {
        self.finish_rollback()?;
        let tag = format!("before-{version}");
        if self.backup_db(&tag).map_err(|e| e.to_string())?.is_some() {
            lock(&self.state).restore_from = Some(tag);
            if let Err(e) = self.try_persist_state() {
                lock(&self.state).restore_from = None;
                return Err(e.to_string());
            }
        }
        Ok(())
    }

    /// Keeps the running version and the one before it; removes older ones and their backups.
    fn prune_versions(&self) {
        let (cur, prev) = {
            let st = lock(&self.state);
            (st.current.clone(), st.previous.clone())
        };
        let keep = |name: &str| Some(name) == cur.as_deref() || Some(name) == prev.as_deref();
        if let Ok(rd) = std::fs::read_dir(self.paths.versions()) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if !keep(&name) {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
        if let Ok(rd) = std::fs::read_dir(self.paths.backups()) {
            let mut dirs: Vec<_> = rd.flatten().collect();
            dirs.sort_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
            let n = dirs.len();
            for e in dirs.into_iter().take(n.saturating_sub(1)) {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
}

/// Copies a file and waits until it is on the disk.
fn copy_synced(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::copy(from, to)?;
    std::fs::OpenOptions::new().write(true).open(to)?.sync_all()
}

/// True when nothing listens on the port. Something that answers for 10 seconds is another program.
async fn port_free(port: u16) -> bool {
    for _ in 0..20 {
        let probe = tokio::time::timeout(
            Duration::from_millis(500),
            tokio::net::TcpStream::connect(("127.0.0.1", port)),
        )
        .await;
        match probe {
            Ok(Ok(_)) => tokio::time::sleep(Duration::from_millis(500)).await,
            _ => return true,
        }
    }
    false
}

fn last_error_line(log: &RotatingLog) -> String {
    logs::tail(log.path(), 40)
        .into_iter()
        .rev()
        .find(|l| {
            l.contains("ERROR") || l.contains("invalid configuration") || l.contains("Exception")
        })
        .map(|l| format!("Last error: {l}"))
        .unwrap_or_default()
}

enum Event {
    Exited(Option<std::process::ExitStatus>),
    Retry,
    /// The spool should now run, or stop.
    Wanted,
    Cmd(Option<Cmd>),
    Metrics,
    Persist,
    Network,
}

/// The supervisor: owns the spool process for the service's whole life.
pub async fn supervise(app: Arc<App>, mut rx: mpsc::Receiver<Cmd>) {
    let mut backoff = Duration::from_secs(2);
    let mut running: Option<Running> = None;
    let mut metrics_tick = tokio::time::interval(METRICS_EVERY);
    let mut persist_tick = tokio::time::interval(PERSIST_EVERY);
    let mut network_tick = tokio::time::interval(NETWORK_EVERY);
    let mut wanted = app.wanted.subscribe();
    loop {
        let run_it = *wanted.borrow_and_update();
        if !run_it {
            if let Some(mut r) = running.take() {
                let _ = r.child.kill().await;
                app.persist_state();
                logs::info("spool stopped by request");
            }
            app.now_stopped();
            backoff = Duration::from_secs(2);
        } else if running.is_none() {
            let current = lock(&app.state).current.clone();
            match current {
                None => app.set_live(
                    SpoolState::Failed,
                    Some("No spool version is installed yet.".into()),
                ),
                Some(v) => {
                    app.set_live(SpoolState::Starting, None);
                    // Starting can take a while. Dropping it when a stop is asked for kills the process.
                    let started = tokio::select! {
                        r = app.start_installed(&v) => r,
                        _ = wanted.wait_for(|w| !w) => continue,
                    };
                    match started {
                        Ok(r) => {
                            app.now_running(&r).await;
                            running = Some(r);
                        }
                        Err(e) => {
                            logs::info(format!("spool failed to start: {e}"));
                            app.incidents.note(&format!("spool failed to start: {e}"));
                            app.set_live(SpoolState::Failed, Some(e));
                        }
                    }
                }
            }
        }

        let started_at = Instant::now();
        let idle = run_it && running.is_none();
        // Wait for something to happen: the spool exiting, a command, or a timer.
        let event = {
            let exited = async {
                match running.as_mut() {
                    Some(r) => r.child.wait().await.ok(),
                    None => std::future::pending().await,
                }
            };
            let retry = async {
                if idle {
                    tokio::time::sleep(backoff).await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                status = exited => Event::Exited(status),
                _ = retry => Event::Retry,
                _ = wanted.wait_for(|w| *w != run_it) => Event::Wanted,
                cmd = rx.recv() => Event::Cmd(cmd),
                _ = metrics_tick.tick() => Event::Metrics,
                _ = persist_tick.tick() => Event::Persist,
                _ = network_tick.tick() => Event::Network,
            }
        };
        match event {
            Event::Exited(status) => {
                let msg = format!(
                    "The spool stopped unexpectedly ({}). Restarting… {}",
                    status.map(|s| s.to_string()).unwrap_or_default(),
                    last_error_line(&app.spool_log)
                );
                logs::info(&msg);
                app.incidents.spool_crashed(&format!(
                    "{} {}",
                    status.map(|s| s.to_string()).unwrap_or_default(),
                    last_error_line(&app.spool_log)
                ));
                app.set_live(SpoolState::Restarting, Some(msg));
                running = None;
                lock(&app.live).started = None;
                tokio::select! {
                    _ = tokio::time::sleep(backoff) => {}
                    _ = wanted.wait_for(|w| !w) => {}
                }
                if started_at.elapsed() < Duration::from_secs(600) {
                    backoff = (backoff * 2).min(Duration::from_secs(120));
                } else {
                    backoff = Duration::from_secs(2);
                }
            }
            Event::Retry => {
                backoff = (backoff * 2).min(Duration::from_secs(120));
            }
            Event::Wanted => {}
            Event::Cmd(Some(Cmd::Restart)) => {
                app.set_live(SpoolState::Restarting, None);
                if let Some(mut r) = running.take() {
                    let _ = r.child.kill().await;
                }
                backoff = Duration::from_secs(2);
            }
            // Installing an update runs the new version, so not while the spool is stopped.
            Event::Cmd(Some(Cmd::Switch { .. })) if !run_it => {}
            Event::Cmd(Some(Cmd::Switch { version, reply })) => {
                let (r, result) = app.switch(running.take(), &version).await;
                match &r {
                    Some(run) => app.now_running(run).await,
                    None => app.set_live(SpoolState::Failed, None),
                }
                running = r;
                let _ = reply.send(result);
            }
            Event::Cmd(Some(Cmd::Shutdown)) | Event::Cmd(None) => {
                app.set_live(SpoolState::Stopped, None);
                if let Some(mut r) = running.take() {
                    let _ = r.child.kill().await;
                }
                app.persist_state();
                logs::info("spool stopped");
                return;
            }
            Event::Metrics => {
                if let Some(r) = running.as_ref() {
                    app.poll_metrics(r).await;
                }
            }
            Event::Persist => app.persist_state(),
            Event::Network => {
                if let Some(r) = running.as_ref() {
                    app.check_network(r).await;
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
#[path = "switch_tests.rs"]
mod switch_tests;
