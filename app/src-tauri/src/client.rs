//! The tray's side of the control pipe. On Windows it refuses to talk to a pipe that isn't served
//! by the Knit Spool service process, so another program can't impersonate the service.

use ksw_common::ipc::{Request, Response};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub async fn call(req: &Request) -> Result<serde_json::Value, String> {
    let stream = connect().await?;
    let (r, mut w) = tokio::io::split(stream);
    let mut line = serde_json::to_vec(req).map_err(|e| e.to_string())?;
    line.push(b'\n');
    w.write_all(&line)
        .await
        .map_err(|e| format!("the service closed the connection: {e}"))?;
    let mut reader = BufReader::new(r);
    let mut buf = String::new();
    let read = tokio::time::timeout(
        std::time::Duration::from_secs(120),
        reader.read_line(&mut buf),
    )
    .await
    .map_err(|_| "the service didn't answer in time".to_string())?
    .map_err(|e| e.to_string())?;
    if read == 0 {
        return Err("the service closed the connection".into());
    }
    match serde_json::from_str::<Response>(&buf)
        .map_err(|e| format!("unexpected answer from the service: {e}"))?
    {
        Response::Ok { data } => Ok(data),
        Response::Error { message } => Err(message),
    }
}

#[cfg(windows)]
async fn connect() -> Result<tokio::net::windows::named_pipe::NamedPipeClient, String> {
    use std::os::windows::io::AsRawHandle;
    use tokio::net::windows::named_pipe::ClientOptions;
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;

    const ERROR_PIPE_BUSY: i32 = 231;
    let mut tries = 0;
    let client = loop {
        match ClientOptions::new().open(ksw_common::PIPE_NAME) {
            Ok(c) => break c,
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && tries < 20 => {
                tries += 1;
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(_) => return Err(NOT_RUNNING.into()),
        }
    };
    let mut server_pid = 0u32;
    let ok = unsafe { GetNamedPipeServerProcessId(client.as_raw_handle() as _, &mut server_pid) };
    if ok == 0 || Some(server_pid) != service_pid() {
        return Err("Something other than the Knit Spool service is answering on its pipe, so the app won't talk to it.".into());
    }
    Ok(client)
}

pub const NOT_RUNNING: &str = "The Knit Spool service isn't running.";

/// The process id of the running Knit Spool service, from the service manager.
#[cfg(windows)]
pub fn service_pid() -> Option<u32> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
        SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_STATUS_PROCESS,
    };
    let name: Vec<u16> = std::ffi::OsStr::new(ksw_common::SERVICE_NAME)
        .encode_wide()
        .chain(Some(0))
        .collect();
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return None;
        }
        let svc = OpenServiceW(scm, name.as_ptr(), SERVICE_QUERY_STATUS);
        if svc.is_null() {
            CloseServiceHandle(scm);
            return None;
        }
        let mut st: SERVICE_STATUS_PROCESS = std::mem::zeroed();
        let mut needed = 0u32;
        let ok = QueryServiceStatusEx(
            svc,
            SC_STATUS_PROCESS_INFO,
            &mut st as *mut _ as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        );
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
        (ok != 0 && st.dwProcessId != 0).then_some(st.dwProcessId)
    }
}

/// Development on other platforms: the service's `console` mode listens on a Unix socket.
#[cfg(not(windows))]
async fn connect() -> Result<tokio::net::UnixStream, String> {
    let root =
        std::env::var("KSW_DATA_ROOT").unwrap_or_else(|_| "/var/lib/knit-spool-windows".into());
    tokio::net::UnixStream::connect(std::path::Path::new(&root).join("control.sock"))
        .await
        .map_err(|_| NOT_RUNNING.to_string())
}
