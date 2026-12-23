//! Switching spool versions, against a stand-in for Java: a script that "runs" whatever a version's
//! `lib/behaviour` file says, and answers the health check.

use std::os::unix::fs::PermissionsExt;

use ksw_common::ipc::{Request, Response};

use super::*;
use crate::control::handle;

const FAKE_JAVA: &str = r#"#!/bin/sh
for a in "$@"; do case "$a" in */lib/\*) lib="${a%/\*}";; esac; done
for last in "$@"; do :; done
if [ "$last" = check ]; then sleep 0.3; exit 0; fi
. "$lib/behaviour"
exec python3 -c '
import http.server, os
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        self.send_response(200); self.send_header("Content-Length", "2"); self.end_headers(); self.wfile.write(b"ok")
    def log_message(self, *a): pass
http.server.HTTPServer(("127.0.0.1", int(os.environ["SPOOL_PORT"])), H).serve_forever()'
"#;

/// Changes the database the way a newer version might, then fails.
const BREAKS_DB: &str = r#"echo changed > "$SPOOL_DATA_DIR/spool.db"; echo new > "$SPOOL_DATA_DIR/spool.db-shm"; exit 1"#;

struct Fixture {
    app: Arc<App>,
    root: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("ksw-switch-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths {
            install_dir: root.join("install"),
            root: root.join("data-root"),
        };
        paths.ensure_dirs().unwrap();
        let java = paths.install_dir.join("runtime/bin/java");
        std::fs::create_dir_all(java.parent().unwrap()).unwrap();
        std::fs::write(&java, FAKE_JAVA).unwrap();
        std::fs::set_permissions(&java, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(paths.data().join("spool.db"), "messages").unwrap();
        std::fs::write(paths.data().join("spool.db-wal"), "recent").unwrap();
        let mut config = ConfigFile::new();
        config.settings.port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let state = State {
            current: Some("1.0.0".into()),
            ..Default::default()
        };
        let (app, _) = App::new(paths, config, state);
        let f = Self { app, root };
        f.version("1.0.0", "");
        f
    }

    fn version(&self, v: &str, behaviour: &str) {
        let lib = self.app.paths.version_dir(v).join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("behaviour"), behaviour).unwrap();
    }

    fn db(&self, f: &str) -> Option<String> {
        std::fs::read_to_string(self.app.paths.data().join(f)).ok()
    }

    fn assert_messages_kept(&self) {
        assert_eq!(self.db("spool.db").as_deref(), Some("messages"));
        assert_eq!(self.db("spool.db-wal").as_deref(), Some("recent"));
        assert_eq!(self.db("spool.db-shm"), None);
    }

    /// What is on disk, as the service would find it after a restart.
    fn saved(&self) -> State {
        state::load_state(&self.app.paths)
    }

    async fn update(&self) -> (Option<Running>, Result<(), SwitchError>) {
        let old = self.app.start_installed("1.0.0").await.unwrap();
        self.app.switch(Some(old), "2.0.0").await
    }
}

#[tokio::test]
async fn keeps_a_version_that_works() {
    let f = Fixture::new("works");
    f.version("2.0.0", r#"echo upgraded > "$SPOOL_DATA_DIR/spool.db""#);
    let (run, result) = f.update().await;
    result.unwrap();
    assert_eq!(run.unwrap().version, "2.0.0");
    assert_eq!(f.db("spool.db").as_deref(), Some("upgraded\n"));
    let st = f.saved();
    assert_eq!(st.current.as_deref(), Some("2.0.0"));
    assert_eq!(st.restore_from, None);
}

#[tokio::test]
async fn goes_back_with_the_messages_when_a_version_fails() {
    let f = Fixture::new("fails");
    f.version("2.0.0", BREAKS_DB);
    let (run, result) = f.update().await;
    assert!(matches!(result, Err(SwitchError::RolledBack(_))));
    assert_eq!(run.unwrap().version, "1.0.0");
    f.assert_messages_kept();
    let st = f.saved();
    assert_eq!(st.current.as_deref(), Some("1.0.0"));
    assert_eq!(st.bad_versions, ["2.0.0"]);
    assert_eq!(st.restore_from, None);
}

#[tokio::test]
async fn never_opens_the_database_until_it_is_put_back() {
    let f = Fixture::new("restore");
    // A folder in the way of a database file makes putting it back fail.
    f.version(
        "2.0.0",
        r#"echo changed > "$SPOOL_DATA_DIR/spool.db"; mkdir "$SPOOL_DATA_DIR/spool.db-shm"; exit 1"#,
    );
    let (run, result) = f.update().await;
    assert!(run.is_none());
    assert!(matches!(result, Err(SwitchError::NotRecovered { .. })));
    assert_eq!(f.saved().restore_from.as_deref(), Some("before-2.0.0"));
    assert!(f.app.start_installed("1.0.0").await.is_err());

    // Another update must not replace the good backup with the damaged database.
    f.version("3.0.0", "");
    let (_, result) = f.app.switch(None, "3.0.0").await;
    assert!(matches!(result, Err(SwitchError::NotTried(_))));

    // Once the obstacle is gone, the next try recovers everything.
    std::fs::remove_dir(f.app.paths.data().join("spool.db-shm")).unwrap();
    f.app.start_installed("1.0.0").await.unwrap();
    f.assert_messages_kept();
    assert_eq!(f.saved().restore_from, None);
}

#[tokio::test]
async fn a_missing_backup_leaves_the_database_alone() {
    let f = Fixture::new("missing");
    f.version(
        "2.0.0",
        r#"rm -r "$SPOOL_DATA_DIR/../backups/before-2.0.0"; exit 1"#,
    );
    let (run, result) = f.update().await;
    assert!(run.is_none());
    assert!(matches!(result, Err(SwitchError::NotRecovered { .. })));
    assert_eq!(f.db("spool.db").as_deref(), Some("messages"));
    // It isn't stuck: the next try goes on with the database as it is.
    f.app.start_installed("1.0.0").await.unwrap();
}

#[tokio::test]
async fn says_so_when_the_previous_version_does_not_start_again() {
    let f = Fixture::new("restart");
    f.version("2.0.0", BREAKS_DB);
    let old = f.app.start_installed("1.0.0").await.unwrap();
    f.version("1.0.0", "exit 1");
    let (run, result) = f.app.switch(Some(old), "2.0.0").await;
    assert!(run.is_none());
    assert!(matches!(result, Err(SwitchError::NotRecovered { .. })));
    f.assert_messages_kept();
}

#[tokio::test]
async fn does_not_try_a_version_without_a_backup() {
    let f = Fixture::new("backup");
    f.version("2.0.0", BREAKS_DB);
    std::fs::remove_dir_all(f.app.paths.backups()).unwrap();
    std::fs::write(f.app.paths.backups(), "in the way").unwrap();
    let (run, result) = f.update().await;
    assert!(matches!(result, Err(SwitchError::NotTried(_))));
    assert_eq!(run.unwrap().version, "1.0.0");
    f.assert_messages_kept();
    assert!(f.saved().bad_versions.is_empty());
}

#[tokio::test]
async fn undoes_an_update_that_was_cut_off() {
    let f = Fixture::new("cut-off");
    f.version("2.0.0", r#"echo changed > "$SPOOL_DATA_DIR/spool.db""#);
    let old = f.app.start_installed("1.0.0").await.unwrap();
    // The PC shuts down while the new version is on trial.
    let cut_off =
        tokio::time::timeout(Duration::from_millis(900), f.app.switch(Some(old), "2.0.0"));
    assert!(cut_off.await.is_err());
    assert_eq!(f.db("spool.db").as_deref(), Some("changed\n"));

    let config = lock(&f.app.config).clone();
    let (app, _) = App::new(f.app.paths.clone(), config, f.saved());
    let run = app.start_installed("1.0.0").await.unwrap();
    assert_eq!(run.version, "1.0.0");
    f.assert_messages_kept();
}

#[tokio::test]
async fn changes_at_the_same_time_all_survive() {
    let f = Fixture::new("changes");
    let mut settings = lock(&f.app.config).settings.clone();
    settings.heap_mb = 256;
    let (saved, rotated) = tokio::join!(
        handle(&f.app, Request::SaveSettings { settings }),
        handle(&f.app, Request::RotateToken),
    );
    assert!(matches!(saved, Response::Ok { .. }));
    assert!(matches!(rotated, Response::Ok { .. }));
    let on_disk = state::load_or_create_config(&f.app.paths).unwrap();
    let in_use = lock(&f.app.config).clone();
    for c in [on_disk, in_use] {
        assert_eq!(c.settings.heap_mb, 256);
        assert!(c.token_next.is_some());
    }
}

#[tokio::test]
async fn a_key_is_not_turned_off_during_an_update() {
    let f = Fixture::new("key");
    handle(&f.app, Request::RotateToken).await;
    f.app.set_live(SpoolState::Updating, None);
    let r = handle(&f.app, Request::FinishTokenRotation).await;
    assert!(matches!(r, Response::Error { .. }));
    assert!(lock(&f.app.config).token_next.is_some());
}
