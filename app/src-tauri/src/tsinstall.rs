//! Installs Tailscale with winget and reports how far along it is.
//!
//! winget only reports progress to a console, so it runs in a hidden one (a pseudoconsole). There
//! it sends its percentage as a terminal progress sequence, which is the same in every language.
//! Everything else it prints is ignored, apart from the download address that marks the start of
//! the Tailscale download. If the percentage is ever missing, setup shows an animated bar instead.

use serde::Serialize;

/// What setup shows while Tailscale installs.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum Step {
    /// winget is starting and looking Tailscale up.
    Preparing,
    Downloading {
        percent: Option<u8>,
    },
    /// The download is done, and Windows hasn't asked for permission yet.
    Downloaded,
    /// Windows' permission prompt is open.
    Permission,
    Installing,
}

/// Where Tailscale's installers are. winget may download its own catalog first, and only what
/// follows this address is Tailscale.
const DOWNLOAD_HOST: &[u8] = b"https://pkgs.tailscale.com/";
/// `ESC ] 9 ; 4 ; state ; percent`, ended by BEL or `ESC \`. State 1 has a percentage, 3 is
/// "busy" and 0 is "nothing to show".
const PROGRESS: &[u8] = b"\x1b]9;4;";
/// More than either of the above needs, to find one that is split between two reads.
const KEEP: usize = 64;

/// Follows winget's output.
#[derive(Default)]
struct Output {
    buf: Vec<u8>,
    download_seen: bool,
    percent: Option<u8>,
    downloaded: bool,
}

impl Output {
    fn feed(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
        if !self.download_seen {
            let Some(at) = find(&self.buf, DOWNLOAD_HOST) else {
                self.keep_last(KEEP);
                return;
            };
            self.download_seen = true;
            self.buf.drain(..at + DOWNLOAD_HOST.len());
        }
        while let Some(at) = find(&self.buf, PROGRESS) {
            let body = &self.buf[at + PROGRESS.len()..];
            let Some(len) = body.iter().position(|b| *b == 0x07 || *b == 0x1b) else {
                if body.len() < KEEP {
                    // The rest of it hasn't arrived yet.
                    self.buf.drain(..at);
                    return;
                }
                break;
            };
            let body = String::from_utf8_lossy(&body[..len]).into_owned();
            self.buf.drain(..at + PROGRESS.len() + len);
            self.progress(&body);
        }
        self.keep_last(KEEP);
    }

    fn progress(&mut self, body: &str) {
        let (state, percent) = body.split_once(';').unwrap_or((body, ""));
        match (state, percent.parse::<u8>()) {
            ("1", Ok(p)) => {
                self.percent = Some(p.min(100));
                self.downloaded = p >= 100;
            }
            // The bar went away after showing a percentage.
            _ => self.downloaded = self.percent.is_some(),
        }
    }

    fn keep_last(&mut self, n: usize) {
        let extra = self.buf.len().saturating_sub(n);
        self.buf.drain(..extra);
    }

    fn step(&self) -> Step {
        match (self.download_seen, self.downloaded) {
            (false, _) => Step::Preparing,
            (true, false) => Step::Downloading {
                percent: self.percent,
            },
            (true, true) => Step::Downloaded,
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Follows the whole install: winget's output, and whether the permission prompt is open.
#[derive(Default)]
struct Tracker {
    output: Output,
    prompted: bool,
    prompt_open: bool,
}

impl Tracker {
    fn prompt(&mut self, open: bool) {
        self.prompt_open = open;
        self.prompted |= open;
    }

    fn step(&self) -> Step {
        match (self.prompt_open, self.prompted) {
            (true, _) => Step::Permission,
            (false, true) => Step::Installing,
            (false, false) => self.output.step(),
        }
    }
}

/// winget's exit code when the installer says the person cancelled it.
const CANCELLED_BY_USER: u32 = 0x8A15_010C;

/// Why the install failed and what to do next. `declined` is set when winget gave up right after
/// the permission prompt closed; its exit code for that depends on the installer.
fn failure(last: Step, code: u32, declined: bool) -> String {
    if declined || code == CANCELLED_BY_USER {
        return "Tailscale wasn't installed because Windows didn't get permission. Select Install to try again, then choose Yes when Windows asks.".into();
    }
    match last {
        Step::Preparing => format!("The Tailscale download couldn't start (code {code:08X}). Check your internet connection and try again, or use the download page, then come back here."),
        Step::Downloading { .. } => format!("The Tailscale download didn't finish (code {code:08X}). Check your internet connection and try again, or use the download page, then come back here."),
        _ => format!("Tailscale was downloaded, but installing it didn't finish (code {code:08X}). Try again, or use the download page, then come back here."),
    }
}

#[cfg(windows)]
pub use windows::install;

#[cfg(not(windows))]
pub fn install(_on_step: impl FnMut(Step)) -> Result<(), String> {
    Err(failure(Step::Preparing, 0, false))
}

#[cfg(windows)]
mod windows {
    use std::fs::File;
    use std::io::Read;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::PathBuf;
    use std::ptr::{null, null_mut};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Console::{
        ClosePseudoConsole, CreatePseudoConsole, COORD, HPCON,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
        InitializeProcThreadAttributeList, UpdateProcThreadAttribute, WaitForSingleObject,
        EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
        STARTF_USESTDHANDLES, STARTUPINFOEXW,
    };

    use super::{failure, Step, Tracker};

    const ARGS: &str = "install --id Tailscale.Tailscale --exact --source winget --silent --accept-source-agreements --accept-package-agreements";
    const TIMEOUT: Duration = Duration::from_secs(15 * 60);
    const TICK_MS: u32 = 200;
    /// A failure this soon after the permission prompt closed means the answer was No. An install
    /// that was allowed to start takes longer than this to fail.
    const DECLINED_WITHIN: Duration = Duration::from_secs(4);

    /// Installs Tailscale, calling `on_step` whenever the step or percentage changes. Blocks until
    /// winget is done.
    pub fn install(mut on_step: impl FnMut(Step)) -> Result<(), String> {
        let winget = winget_path().ok_or(
            "This PC doesn't have winget, which setup uses to install Tailscale. Use the download page instead, then come back here.",
        )?;
        on_step(Step::Preparing);
        let mut child = Child::spawn(&winget, ARGS)
            .map_err(|e| format!("winget couldn't be started ({e}). Use the download page instead, then come back here."))?;

        let mut tracker = Tracker::default();
        let mut shown = Step::Preparing;
        let mut prompt_closed: Option<Instant> = None;
        let started = Instant::now();
        let code = loop {
            let exited = child.wait(TICK_MS);
            for bytes in child.output.try_iter() {
                tracker.output.feed(&bytes);
            }
            let was_open = tracker.prompt_open;
            tracker.prompt(permission_prompt_open());
            if was_open && !tracker.prompt_open {
                prompt_closed = Some(Instant::now());
            }
            let step = tracker.step();
            if step != shown {
                shown = step;
                on_step(step);
            }
            if let Some(code) = exited {
                break code;
            }
            if started.elapsed() > TIMEOUT {
                return Err("Installing Tailscale took too long. Try again, or use the download page, then come back here.".into());
            }
        };
        if code == 0 || ksw_common::tailscale::cli_path().is_some() {
            return Ok(());
        }
        let declined = prompt_closed.is_some_and(|t| t.elapsed() < DECLINED_WITHIN);
        Err(failure(shown, code, declined))
    }

    /// winget's full path: its per-user alias, or wherever PATH has it. Never the current folder.
    fn winget_path() -> Option<PathBuf> {
        let alias = std::env::var_os("LOCALAPPDATA")
            .map(|d| PathBuf::from(d).join(r"Microsoft\WindowsApps"));
        let path = std::env::var_os("PATH").unwrap_or_default();
        alias
            .into_iter()
            .chain(std::env::split_paths(&path))
            .filter(|d| d.is_absolute())
            .map(|d| d.join("winget.exe"))
            // The alias is a link that can't be followed like a normal one, so don't try to.
            .find(|p| p.symlink_metadata().is_ok())
    }

    /// Whether Windows is asking for permission right now: the prompt is a process of its own.
    fn permission_prompt_open() -> bool {
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snapshot == INVALID_HANDLE_VALUE {
                return false;
            }
            let snapshot = OwnedHandle::from_raw_handle(snapshot);
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            let mut more = Process32FirstW(snapshot.as_raw_handle(), &mut entry);
            while more != 0 {
                let name = &entry.szExeFile;
                let len = name.iter().position(|c| *c == 0).unwrap_or(name.len());
                if String::from_utf16_lossy(&name[..len]).eq_ignore_ascii_case("consent.exe") {
                    return true;
                }
                more = Process32NextW(snapshot.as_raw_handle(), &mut entry);
            }
            false
        }
    }

    struct PseudoConsole(HPCON);
    impl Drop for PseudoConsole {
        fn drop(&mut self) {
            // Also ends whatever still runs in it.
            unsafe { ClosePseudoConsole(self.0) }
        }
    }

    /// A program running in a hidden console.
    struct Child {
        // Dropped in this order: the console closes while its output is still being read.
        _console: PseudoConsole,
        process: OwnedHandle,
        output: mpsc::Receiver<Vec<u8>>,
        _input: OwnedHandle,
    }

    impl Child {
        fn spawn(program: &std::path::Path, args: &str) -> std::io::Result<Self> {
            let (input_read, input_write) = pipe()?;
            let (output_read, output_write) = pipe()?;
            // Wide enough that the download address never wraps.
            let size = COORD { X: 400, Y: 50 };
            let mut console: HPCON = 0;
            let hr = unsafe {
                CreatePseudoConsole(
                    size,
                    input_read.as_raw_handle(),
                    output_write.as_raw_handle(),
                    0,
                    &mut console,
                )
            };
            if hr < 0 {
                return Err(std::io::Error::from_raw_os_error(hr));
            }
            let console = PseudoConsole(console);
            // The console has its own copies of these.
            drop((input_read, output_write));

            let (tx, output) = mpsc::channel();
            std::thread::spawn(move || {
                let mut pipe = File::from(output_read);
                let mut buf = [0u8; 4096];
                // Reads to the end even when nobody listens any more: the console can't close
                // while its output is stuck.
                while let Ok(n @ 1..) = pipe.read(&mut buf) {
                    let _ = tx.send(buf[..n].to_vec());
                }
            });
            let process = spawn_in(&console, program, args)?;
            Ok(Self {
                _console: console,
                process,
                output,
                _input: input_write,
            })
        }

        /// Waits up to `ms` for the program to end, and returns its exit code if it did.
        fn wait(&mut self, ms: u32) -> Option<u32> {
            let handle = self.process.as_raw_handle();
            let mut code = 0;
            unsafe {
                (WaitForSingleObject(handle, ms) == WAIT_OBJECT_0
                    && GetExitCodeProcess(handle, &mut code) != 0)
                    .then_some(code)
            }
        }
    }

    fn pipe() -> std::io::Result<(OwnedHandle, OwnedHandle)> {
        let (mut read, mut write): (HANDLE, HANDLE) = (null_mut(), null_mut());
        unsafe {
            if CreatePipe(&mut read, &mut write, null(), 0) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok((
                OwnedHandle::from_raw_handle(read),
                OwnedHandle::from_raw_handle(write),
            ))
        }
    }

    fn spawn_in(
        console: &PseudoConsole,
        program: &std::path::Path,
        args: &str,
    ) -> std::io::Result<OwnedHandle> {
        let application: Vec<u16> = program.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut command_line: Vec<u16> = format!("winget.exe {args}\0").encode_utf16().collect();
        unsafe {
            let mut bytes = 0;
            // The first call only reports the size needed.
            InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut bytes);
            let mut storage = vec![0usize; bytes.div_ceil(std::mem::size_of::<usize>())];
            let attributes = storage.as_mut_ptr().cast();
            if InitializeProcThreadAttributeList(attributes, 1, 0, &mut bytes) == 0 {
                return Err(std::io::Error::last_os_error());
            }
            let mut startup: STARTUPINFOEXW = std::mem::zeroed();
            startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            // With no handles given, the program uses the console's instead of any this app has.
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.lpAttributeList = attributes;
            let mut info: PROCESS_INFORMATION = std::mem::zeroed();
            let ok = UpdateProcThreadAttribute(
                attributes,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                console.0 as *const _,
                std::mem::size_of::<HPCON>(),
                null_mut(),
                null(),
            ) != 0
                && CreateProcessW(
                    application.as_ptr(),
                    command_line.as_mut_ptr(),
                    null(),
                    null(),
                    0,
                    EXTENDED_STARTUPINFO_PRESENT,
                    null(),
                    null(),
                    &startup.StartupInfo,
                    &mut info,
                ) != 0;
            let error = std::io::Error::last_os_error();
            DeleteProcThreadAttributeList(attributes);
            if !ok {
                return Err(error);
            }
            drop(OwnedHandle::from_raw_handle(info.hThread));
            Ok(OwnedHandle::from_raw_handle(info.hProcess))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &[u8] = b"Downloading \x1b[94mhttps://pkgs.tailscale.com/stable/x.msi\x1b[0m\r\n";

    fn downloading(p: u8) -> Step {
        Step::Downloading { percent: Some(p) }
    }

    #[test]
    fn follows_the_download() {
        let mut o = Output::default();
        assert_eq!(o.step(), Step::Preparing);
        // winget's own catalog download isn't Tailscale's.
        o.feed(b"\x1b]9;4;1;80\x1b\\\x1b]9;4;0;0\x1b\\");
        assert_eq!(o.step(), Step::Preparing);
        o.feed(URL);
        assert_eq!(o.step(), Step::Downloading { percent: None });
        o.feed(b"\x1b]9;4;3;0\x1b\\");
        assert_eq!(o.step(), Step::Downloading { percent: None });
        o.feed(b"\r  ###  1.00 MB / 30.0 MB\x1b]9;4;1;3\x07");
        assert_eq!(o.step(), downloading(3));
        o.feed(b"\x1b]9;4;1;57\x1b\\\x1b]9;4;1;58\x1b\\");
        assert_eq!(o.step(), downloading(58));
        o.feed(b"\x1b]9;4;1;100\x1b\\");
        assert_eq!(o.step(), Step::Downloaded);
    }

    #[test]
    fn any_split_between_reads() {
        let mut all = b"\x1b]9;4;1;90\x1b\\".to_vec();
        all.extend_from_slice(URL);
        all.extend_from_slice(b"text\x1b]9;4;1;42\x1b\\ more text");
        for size in 1..all.len() {
            let mut o = Output::default();
            all.chunks(size).for_each(|c| o.feed(c));
            assert_eq!(o.step(), downloading(42), "reads of {size} bytes");
        }
    }

    #[test]
    fn a_second_try_goes_back_to_downloading() {
        let mut o = Output::default();
        o.feed(URL);
        o.feed(b"\x1b]9;4;1;40\x1b\\\x1b]9;4;0;0\x1b\\");
        assert_eq!(o.step(), Step::Downloaded);
        o.feed(b"\x1b]9;4;1;2\x1b\\");
        assert_eq!(o.step(), downloading(2));
    }

    #[test]
    fn follows_the_permission_prompt() {
        let mut t = Tracker::default();
        t.output.feed(URL);
        t.prompt(false);
        assert_eq!(t.step(), Step::Downloading { percent: None });
        t.prompt(true);
        assert_eq!(t.step(), Step::Permission);
        t.prompt(false);
        assert_eq!(t.step(), Step::Installing);
    }

    #[test]
    fn says_why_it_failed() {
        assert!(failure(Step::Installing, 1, true).contains("permission"));
        assert!(failure(Step::Downloaded, CANCELLED_BY_USER, false).contains("permission"));
        assert!(failure(downloading(5), 0x8A150008, false).contains("download didn't finish"));
        assert!(failure(Step::Installing, 1, false).contains("was downloaded"));
    }

    /// Installs Tailscale for real. Run by hand on a Windows PC or runner without it:
    /// `cargo test -p knit-spool-tray -- --ignored --nocapture real_install`
    #[cfg(windows)]
    #[test]
    #[ignore = "installs Tailscale"]
    fn real_install() {
        let started = std::time::Instant::now();
        let mut steps = Vec::new();
        let result = install(|s| {
            println!("{:>6} ms  {s:?}", started.elapsed().as_millis());
            steps.push(s);
        });
        println!("{:>6} ms  {result:?}", started.elapsed().as_millis());
        result.unwrap();
        assert!(steps
            .iter()
            .any(|s| matches!(s, Step::Downloading { percent: Some(1..) })));
        assert!(ksw_common::tailscale::cli_path().is_some());
    }
}
