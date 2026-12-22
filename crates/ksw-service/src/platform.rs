//! What differs between Windows and the test platform for the spool process: window-less, lower
//! priority, tied to a job object that kills it if the service dies, and its memory use.

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION, JOB_OBJECT_LIMIT_JOB_MEMORY,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, CREATE_NO_WINDOW};

    pub fn configure(cmd: &mut tokio::process::Command) {
        cmd.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }

    /// A job object holding the spool. Closing it (when the service exits for any reason, even a
    /// crash) terminates the spool, so no orphaned Java process keeps the port or the database.
    pub struct Job(HANDLE);
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}

    impl Job {
        pub fn new(memory_limit_bytes: u64) -> std::io::Result<Self> {
            unsafe {
                let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if h.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                    | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION
                    | JOB_OBJECT_LIMIT_JOB_MEMORY;
                info.JobMemoryLimit = memory_limit_bytes as usize;
                let ok = SetInformationJobObject(
                    h,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                );
                if ok == 0 {
                    let e = std::io::Error::last_os_error();
                    CloseHandle(h);
                    return Err(e);
                }
                Ok(Self(h))
            }
        }

        pub fn assign(&self, child: &tokio::process::Child) -> std::io::Result<()> {
            let Some(ph) = child.raw_handle() else {
                return Err(std::io::Error::other("the process has already exited"));
            };
            if unsafe { AssignProcessToJobObject(self.0, ph as HANDLE) } == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    pub fn memory_bytes(child: &tokio::process::Child) -> Option<u64> {
        let ph = child.raw_handle()?;
        unsafe {
            let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            if GetProcessMemoryInfo(ph as HANDLE, &mut c, c.cb) == 0 {
                return None;
            }
            Some(c.WorkingSetSize as u64)
        }
    }
}

#[cfg(not(windows))]
mod imp {
    pub fn configure(_cmd: &mut tokio::process::Command) {}

    pub struct Job;
    impl Job {
        pub fn new(_memory_limit_bytes: u64) -> std::io::Result<Self> {
            Ok(Self)
        }
        pub fn assign(&self, _child: &tokio::process::Child) -> std::io::Result<()> {
            Ok(())
        }
    }

    pub fn memory_bytes(child: &tokio::process::Child) -> Option<u64> {
        let pid = child.id()?;
        let statm = std::fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
        let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
        Some(pages * 4096)
    }
}

pub use imp::*;
