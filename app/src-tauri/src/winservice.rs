//! What Windows says about the background service while it doesn't answer, so the app can tell a
//! service that is still on its way from one that needs help, and the "Start service" button.
//!
//! Windows starts the service a few minutes after the PC (delayed automatic start), often later
//! than this app. That is normal, and must not look like a problem.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

/// How long after Windows started, or since the app first missed the service, waiting is normal.
const PATIENCE: Duration = Duration::from_secs(5 * 60);
/// Windows restarts the service 5 seconds after its first crash. Give that a chance.
const RESTARTS_ITSELF: Duration = Duration::from_secs(20);
/// A running service answers at once, unless it is stuck.
const ANSWERS_WITHIN: Duration = Duration::from_secs(60);

/// Why the service doesn't answer, for the window and the tray.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Down {
    /// It should start by itself soon.
    Waiting,
    /// It should have started by now.
    NotStarted,
    /// It ran, or tried to, and stopped with an error.
    Failed,
    /// Someone stopped it.
    Stopped,
    Disabled,
    /// It runs but doesn't answer.
    Stuck,
    NotInstalled,
}

/// The service manager's answer.
#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
enum Info {
    /// Windows wouldn't say.
    Unknown,
    NotInstalled,
    /// Starting or stopping.
    Changing,
    Running,
    Stopped {
        exit_code: u32,
        disabled: bool,
    },
}

/// The exit code of a service that hasn't been started since Windows started.
const NEVER_STARTED: u32 = 1077;

/// `missed`: how long the app has gone without an answer. `uptime`: since Windows started.
fn judge(info: Info, missed: Duration, uptime: Duration) -> Down {
    let within = |t: Duration, limit: Duration, late: Down| {
        if t < limit {
            Down::Waiting
        } else {
            late
        }
    };
    match info {
        Info::NotInstalled => Down::NotInstalled,
        Info::Stopped { disabled: true, .. } => Down::Disabled,
        Info::Stopped {
            exit_code: NEVER_STARTED,
            ..
        } => within(uptime, PATIENCE, Down::NotStarted),
        Info::Stopped { exit_code: 0, .. } => within(missed, RESTARTS_ITSELF, Down::Stopped),
        Info::Stopped { .. } => within(missed, RESTARTS_ITSELF, Down::Failed),
        Info::Running => within(missed, ANSWERS_WITHIN, Down::Stuck),
        Info::Changing | Info::Unknown => within(missed, PATIENCE, Down::NotStarted),
    }
}

/// Since when the service hasn't answered.
#[derive(Default)]
pub struct Missing(Mutex<Option<Instant>>);

impl Missing {
    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Instant>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn answered(&self) {
        *self.lock() = None;
    }

    /// Call when the service didn't answer.
    pub fn why(&self) -> Down {
        let missed = self.lock().get_or_insert_with(Instant::now).elapsed();
        judge(query(), missed, crate::watch::uptime())
    }
}

/// The process id of the running service.
#[cfg(windows)]
pub fn pid() -> Option<u32> {
    imp::with_service(imp::process_status)
        .ok()
        .flatten()
        .filter(|st| st.dwProcessId != 0)
        .map(|st| st.dwProcessId)
}

#[cfg(windows)]
fn query() -> Info {
    use windows_sys::Win32::System::Services::{
        SERVICE_DISABLED, SERVICE_RUNNING, SERVICE_STOPPED,
    };
    const ERROR_SERVICE_DOES_NOT_EXIST: i32 = 1060;
    let found = imp::with_service(|svc| (imp::process_status(svc), imp::start_type(svc)));
    match found {
        Err(e) if e.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST) => Info::NotInstalled,
        Err(_) | Ok((None, _)) => Info::Unknown,
        Ok((Some(st), start_type)) => match st.dwCurrentState {
            SERVICE_RUNNING => Info::Running,
            SERVICE_STOPPED => Info::Stopped {
                exit_code: st.dwWin32ExitCode,
                disabled: start_type == Some(SERVICE_DISABLED),
            },
            _ => Info::Changing,
        },
    }
}

/// Development on other platforms: the service's `console` mode, which nothing starts by itself.
#[cfg(not(windows))]
fn query() -> Info {
    Info::Unknown
}

/// Starts the service through its own program, which Windows runs as administrator after asking
/// for permission. Blocks until the service runs or has failed to.
#[cfg(windows)]
pub fn start() -> Result<(), String> {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;
    const ERROR_CANCELLED: i32 = 1223;
    /// Longer than the service program itself waits.
    const TIMEOUT_MS: u32 = 120_000;

    let exe = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name("knit-spool-service.exe");
    if !exe.exists() {
        return Err(format!(
            "Part of Knit Spool is missing ({}). {REINSTALL}",
            exe.display()
        ));
    }
    let verb = imp::wide("runas".as_ref());
    let file = imp::wide(exe.as_os_str());
    let args = imp::wide("start".as_ref());
    // SAFETY: the strings outlive the call, and the process handle is closed once.
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.lpParameters = args.as_ptr();
        info.nShow = SW_HIDE;
        if ShellExecuteExW(&mut info) == 0 {
            let e = std::io::Error::last_os_error();
            return Err(if e.raw_os_error() == Some(ERROR_CANCELLED) {
                "The service wasn't started, because Windows needs your permission for it. Try again and choose Yes.".into()
            } else {
                format!("Windows couldn't start the service: {e}")
            });
        }
        if info.hProcess.is_null() {
            return Ok(());
        }
        let done = WaitForSingleObject(info.hProcess, TIMEOUT_MS) == WAIT_OBJECT_0;
        let mut code = 1u32;
        let read = GetExitCodeProcess(info.hProcess, &mut code) != 0;
        CloseHandle(info.hProcess);
        if done && read && code == 0 {
            return Ok(());
        }
    }
    Err(format!(
        "The service still didn't start. Restart the PC first. If that doesn't help: {REINSTALL}"
    ))
}

#[cfg(windows)]
const REINSTALL: &str = "Run the Knit Spool installer again. Your settings and messages are kept.";

#[cfg(not(windows))]
pub fn start() -> Result<(), String> {
    Err("Starting the service only works on Windows.".into())
}

#[cfg(windows)]
mod imp {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceConfigW,
        QueryServiceStatusEx, QUERY_SERVICE_CONFIGW, SC_HANDLE, SC_MANAGER_CONNECT,
        SC_STATUS_PROCESS_INFO, SERVICE_QUERY_CONFIG, SERVICE_QUERY_STATUS, SERVICE_STATUS_PROCESS,
    };

    pub fn wide(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }

    pub fn with_service<T>(f: impl FnOnce(SC_HANDLE) -> T) -> std::io::Result<T> {
        let name = wide(ksw_common::SERVICE_NAME.as_ref());
        // SAFETY: both handles are checked, and closed once after `f` is done with them.
        unsafe {
            let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
            if scm.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let svc = OpenServiceW(
                scm,
                name.as_ptr(),
                SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG,
            );
            if svc.is_null() {
                let e = std::io::Error::last_os_error();
                CloseServiceHandle(scm);
                return Err(e);
            }
            let out = f(svc);
            CloseServiceHandle(svc);
            CloseServiceHandle(scm);
            Ok(out)
        }
    }

    pub fn process_status(svc: SC_HANDLE) -> Option<SERVICE_STATUS_PROCESS> {
        // SAFETY: the buffer is a SERVICE_STATUS_PROCESS of the size passed.
        unsafe {
            let mut st: SERVICE_STATUS_PROCESS = std::mem::zeroed();
            let mut needed = 0u32;
            let ok = QueryServiceStatusEx(
                svc,
                SC_STATUS_PROCESS_INFO,
                &mut st as *mut _ as *mut u8,
                std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
                &mut needed,
            );
            (ok != 0).then_some(st)
        }
    }

    pub fn start_type(svc: SC_HANDLE) -> Option<u32> {
        // The most this call can return is 8 KB. u64 keeps the buffer aligned for the struct.
        let mut buf = vec![0u64; 1024];
        let mut needed = 0u32;
        // SAFETY: the buffer is aligned and as large as stated; it is read only after success.
        unsafe {
            let config = buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
            let ok = QueryServiceConfigW(svc, config, (buf.len() * 8) as u32, &mut needed);
            (ok != 0).then(|| (*config).dwStartType)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: fn(u64) -> Duration = Duration::from_secs;

    fn stopped(exit_code: u32) -> Info {
        Info::Stopped {
            exit_code,
            disabled: false,
        }
    }

    #[test]
    fn a_service_windows_has_yet_to_start_is_not_a_problem() {
        assert_eq!(judge(stopped(1077), S(0), S(30)), Down::Waiting);
        assert_eq!(judge(stopped(1077), S(200), S(299)), Down::Waiting);
        // However recently the window was opened.
        assert_eq!(judge(stopped(1077), S(0), S(300)), Down::NotStarted);
        assert_eq!(judge(Info::Changing, S(299), S(9999)), Down::Waiting);
        assert_eq!(judge(Info::Changing, S(300), S(9999)), Down::NotStarted);
    }

    #[test]
    fn real_problems_show_sooner() {
        let disabled = Info::Stopped {
            exit_code: 1077,
            disabled: true,
        };
        assert_eq!(judge(disabled, S(0), S(10)), Down::Disabled);
        assert_eq!(judge(Info::NotInstalled, S(0), S(10)), Down::NotInstalled);
        assert_eq!(judge(stopped(1067), S(5), S(60)), Down::Waiting);
        assert_eq!(judge(stopped(1067), S(20), S(60)), Down::Failed);
        assert_eq!(judge(stopped(0), S(20), S(60)), Down::Stopped);
        assert_eq!(judge(Info::Running, S(10), S(9999)), Down::Waiting);
        assert_eq!(judge(Info::Running, S(60), S(9999)), Down::Stuck);
    }

    #[cfg(windows)]
    #[test]
    fn reads_the_service_manager() {
        // The service isn't installed where the unit tests run.
        assert_eq!(query(), Info::NotInstalled);
        assert_eq!(pid(), None);
    }
}
