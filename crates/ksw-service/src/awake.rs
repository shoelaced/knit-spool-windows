//! Keeps the PC from falling asleep by itself while the spool runs, if the person wants that. Only
//! while the PC is plugged in, so it never drains a battery. No Windows setting is changed: this
//! is a request to Windows that ends with the spool, the setting or this process. The screen still
//! turns off, and sleep that someone chooses (the lid, the power button, the Start menu) still works.

use std::sync::Arc;
use std::time::Duration;

use ksw_common::config::Settings;
use ksw_common::ipc::SpoolState;

use crate::app::{lock, App};
use crate::logs;

const EVERY: Duration = Duration::from_secs(15);

/// Before setup is finished the person hasn't seen the switch yet, so nothing happens until then.
fn wanted(s: &Settings, spool: &SpoolState, plugged_in: bool) -> bool {
    s.keep_awake
        && s.setup_complete
        && plugged_in
        && !matches!(spool, SpoolState::Stopped | SpoolState::Failed)
}

pub async fn run(app: Arc<App>) {
    let mut held: Option<imp::Request> = None;
    let mut refused = false;
    loop {
        let settings = lock(&app.config).settings.clone();
        let spool = lock(&app.live).spool_state.clone();
        if wanted(&settings, &spool, imp::plugged_in()) {
            // Windows ends a request when someone puts the PC to sleep, so ask again each time. The
            // new one starts before the old one ends.
            match imp::Request::new() {
                Ok(r) => {
                    if held.replace(r).is_none() {
                        logs::info("keeping the PC awake while the spool runs");
                    }
                    refused = false;
                }
                Err(e) if !refused => {
                    refused = true;
                    logs::info(format!("couldn't keep the PC awake: {e}"));
                }
                Err(_) => {}
            }
        } else if held.take().is_some() {
            logs::info("no longer keeping the PC awake");
        }
        tokio::time::sleep(EVERY).await;
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Power::{
        GetSystemPowerStatus, PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired,
        PowerSetRequest, SYSTEM_POWER_STATUS,
    };
    use windows_sys::Win32::System::Threading::{
        POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
    };

    const POWER_REQUEST_CONTEXT_VERSION: u32 = 0;

    /// The PC stays awake for as long as this exists.
    pub struct Request(HANDLE);

    // SAFETY: a kernel handle, which any thread may use and close.
    unsafe impl Send for Request {}

    impl Request {
        pub fn new() -> std::io::Result<Self> {
            // Shown by `powercfg /requests`.
            let mut reason: Vec<u16> = "The Knit spool is running"
                .encode_utf16()
                .chain(Some(0))
                .collect();
            let context = REASON_CONTEXT {
                Version: POWER_REQUEST_CONTEXT_VERSION,
                Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
                Reason: REASON_CONTEXT_0 {
                    SimpleReasonString: reason.as_mut_ptr(),
                },
            };
            // SAFETY: `context` and the text it points to outlive the call, which copies them.
            let handle = unsafe { PowerCreateRequest(&context) };
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error());
            }
            let request = Self(handle);
            // SAFETY: a valid handle, owned by `request`.
            if unsafe { PowerSetRequest(handle, PowerRequestSystemRequired) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(request)
        }
    }

    impl Drop for Request {
        fn drop(&mut self) {
            // SAFETY: the handle is valid until it is closed here.
            unsafe {
                PowerClearRequest(self.0, PowerRequestSystemRequired);
                CloseHandle(self.0);
            }
        }
    }

    /// False only when Windows says the PC runs on a battery. A PC without one may not say.
    pub fn plugged_in() -> bool {
        // SAFETY: a plain struct that the call fills in.
        unsafe {
            let mut s: SYSTEM_POWER_STATUS = std::mem::zeroed();
            GetSystemPowerStatus(&mut s) != 0 && s.ACLineStatus != 0
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub struct Request;
    impl Request {
        pub fn new() -> std::io::Result<Self> {
            Ok(Self)
        }
    }
    pub fn plugged_in() -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plugged_in_with_the_spool_running_and_the_switch_on() {
        let on = Settings {
            keep_awake: true,
            setup_complete: true,
            ..Default::default()
        };
        assert!(wanted(&on, &SpoolState::Running, true));
        assert!(wanted(&on, &SpoolState::Updating, true));
        assert!(!wanted(&on, &SpoolState::Running, false));
        assert!(!wanted(&on, &SpoolState::Stopped, true));
        assert!(!wanted(&on, &SpoolState::Failed, true));
        let off = Settings {
            keep_awake: false,
            ..on.clone()
        };
        assert!(!wanted(&off, &SpoolState::Running, true));
        let unfinished = Settings {
            setup_complete: false,
            ..on
        };
        assert!(!wanted(&unfinished, &SpoolState::Running, true));
    }
}
