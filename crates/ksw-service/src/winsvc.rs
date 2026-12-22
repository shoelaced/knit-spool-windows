//! The Windows service: registration (install/uninstall/stop) and the service entry point.

#![cfg(windows)]

use std::ffi::{OsStr, OsString};
use std::time::Duration;

use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept,
    ServiceErrorControl, ServiceExitCode, ServiceFailureActions, ServiceFailureResetPeriod,
    ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_service::{define_windows_service, service_dispatcher};

use ksw_common::{SERVICE_DESCRIPTION, SERVICE_DISPLAY_NAME, SERVICE_NAME};

define_windows_service!(ffi_service_main, service_main);

pub fn dispatch() -> windows_service::Result<()> {
    service_dispatcher::start(SERVICE_NAME, ffi_service_main)
}

fn service_main(_args: Vec<OsString>) {
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(_) => return,
    };
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let stop_tx = std::sync::Mutex::new(Some(stop_tx));
    let handler = move |event| match event {
        ServiceControl::Stop | ServiceControl::Shutdown | ServiceControl::Preshutdown => {
            if let Some(tx) = stop_tx.lock().ok().and_then(|mut g| g.take()) {
                let _ = tx.send(());
            }
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    };
    let Ok(status) = service_control_handler::register(SERVICE_NAME, handler) else {
        return;
    };
    let set = |state: ServiceState, accept: ServiceControlAccept, code: u32, wait: Duration| {
        let _ = status.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: accept,
            exit_code: ServiceExitCode::Win32(code),
            checkpoint: 0,
            wait_hint: wait,
            process_id: None,
        });
    };
    set(
        ServiceState::StartPending,
        ServiceControlAccept::empty(),
        0,
        Duration::from_secs(10),
    );
    let result = rt.block_on(async {
        let running = || {
            set(
                ServiceState::Running,
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
                0,
                Duration::ZERO,
            )
        };
        crate::run_host(running, async {
            let _ = stop_rx.await;
        })
        .await
    });
    set(
        ServiceState::StopPending,
        ServiceControlAccept::empty(),
        0,
        Duration::from_secs(15),
    );
    rt.shutdown_timeout(Duration::from_secs(5));
    set(
        ServiceState::Stopped,
        ServiceControlAccept::empty(),
        if result.is_ok() { 0 } else { 1 },
        Duration::ZERO,
    );
}

/// Creates or updates the service: delayed automatic start, its own virtual account, restarted by
/// Windows if the host itself ever crashes.
pub fn register() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let manager = ServiceManager::local_computer(
        None::<&str>,
        ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
    )
    .map_err(|e| format!("couldn't open the service manager (run as administrator): {e}"))?;
    let info = ServiceInfo {
        name: OsString::from(SERVICE_NAME),
        display_name: OsString::from(SERVICE_DISPLAY_NAME),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe,
        launch_arguments: vec![OsString::from("run")],
        dependencies: vec![],
        account_name: Some(OsString::from(format!("NT SERVICE\\{SERVICE_NAME}"))),
        account_password: None,
    };
    let access = ServiceAccess::QUERY_STATUS
        | ServiceAccess::CHANGE_CONFIG
        | ServiceAccess::START
        | ServiceAccess::STOP;
    let service = match manager.open_service(SERVICE_NAME, access) {
        Ok(s) => {
            s.change_config(&info)
                .map_err(|e| format!("couldn't update the service: {e}"))?;
            s
        }
        Err(_) => manager
            .create_service(&info, access)
            .map_err(|e| format!("couldn't create the service: {e}"))?,
    };
    service
        .set_description(SERVICE_DESCRIPTION)
        .map_err(|e| e.to_string())?;
    service
        .set_delayed_auto_start(true)
        .map_err(|e| e.to_string())?;
    service
        .update_failure_actions(ServiceFailureActions {
            reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 3600)),
            reboot_msg: None,
            command: None,
            actions: Some(vec![
                ServiceAction {
                    action_type: ServiceActionType::Restart,
                    delay: Duration::from_secs(5),
                },
                ServiceAction {
                    action_type: ServiceActionType::Restart,
                    delay: Duration::from_secs(30),
                },
                ServiceAction {
                    action_type: ServiceActionType::Restart,
                    delay: Duration::from_secs(120),
                },
            ]),
        })
        .map_err(|e| e.to_string())?;
    service
        .set_failure_actions_on_non_crash_failures(true)
        .map_err(|e| e.to_string())?;
    crate::winsec::harden_service(SERVICE_NAME)
        .map_err(|e| format!("couldn't restrict the service's privileges: {e}"))?;
    Ok(())
}

pub fn start() -> Result<(), String> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| e.to_string())?;
    let s = manager
        .open_service(
            SERVICE_NAME,
            ServiceAccess::START | ServiceAccess::QUERY_STATUS,
        )
        .map_err(|e| e.to_string())?;
    if s.query_status().map_err(|e| e.to_string())?.current_state == ServiceState::Stopped {
        s.start(&[] as &[&OsStr])
            .map_err(|e| format!("couldn't start the service: {e}"))?;
    }
    Ok(())
}

/// Gets a service that is stopped, disabled or stuck running again, and waits up to 60 seconds.
pub fn repair_and_start() -> Result<(), String> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| e.to_string())?;
    let s = manager
        .open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS)
        .map_err(|e| format!("the service isn't installed: {e}"))?;
    let state = || {
        s.query_status()
            .map(|st| st.current_state)
            .map_err(|e| e.to_string())
    };
    // One that is starting by itself only needs the wait below.
    if state()? != ServiceState::StartPending {
        stop()?;
        // Puts back automatic start, in case someone turned the service off.
        register()?;
        start()?;
    }
    for _ in 0..120 {
        match state()? {
            ServiceState::Running => return Ok(()),
            ServiceState::Stopped => return Err("the service stopped again".into()),
            _ => std::thread::sleep(Duration::from_millis(500)),
        }
    }
    Err("the service didn't start within 60 seconds".into())
}

/// Stops the service and waits up to 30 seconds for it to finish.
pub fn stop() -> Result<(), String> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| e.to_string())?;
    let Ok(s) = manager.open_service(
        SERVICE_NAME,
        ServiceAccess::STOP | ServiceAccess::QUERY_STATUS,
    ) else {
        return Ok(());
    };
    if s.query_status().map_err(|e| e.to_string())?.current_state != ServiceState::Stopped {
        let _ = s.stop();
    }
    for _ in 0..60 {
        if s.query_status()
            .map(|st| st.current_state == ServiceState::Stopped)
            .unwrap_or(true)
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Err("the service didn't stop within 30 seconds".into())
}

pub fn unregister() -> Result<(), String> {
    stop()?;
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(|e| e.to_string())?;
    if let Ok(s) = manager.open_service(SERVICE_NAME, ServiceAccess::DELETE) {
        s.delete()
            .map_err(|e| format!("couldn't remove the service: {e}"))?;
    }
    Ok(())
}
