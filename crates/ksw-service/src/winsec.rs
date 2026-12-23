//! Windows security helpers: security descriptors from SDDL, locking down the data folder, and
//! hardening the service's configuration.

#![cfg(windows)]

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::process::Command;

use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::PSECURITY_DESCRIPTOR;

pub struct SecurityDescriptor(PSECURITY_DESCRIPTOR);
unsafe impl Send for SecurityDescriptor {}
unsafe impl Sync for SecurityDescriptor {}

impl SecurityDescriptor {
    pub fn from_sddl(sddl: &str) -> std::io::Result<Self> {
        let wide: Vec<u16> = std::ffi::OsStr::new(sddl)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self(sd))
    }

    pub fn as_ptr(&self) -> *mut c_void {
        self.0
    }
}

/// The string SID of the account this process runs as (for the service, `NT SERVICE\KnitSpool`).
pub fn current_user_sid() -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        // TOKEN_USER plus the SID it points to; 256 bytes is far more than any SID needs.
        let mut buf = [0u64; 32];
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut c_void,
            std::mem::size_of_val(&buf) as u32,
            &mut len,
        );
        let err = std::io::Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(err);
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut wide: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut wide) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut n = 0;
        while *wide.add(n) != 0 {
            n += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(wide, n));
        LocalFree(wide as _);
        Ok(sid)
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0 as _) };
    }
}

fn icacls(args: &[&std::ffi::OsStr]) -> std::io::Result<()> {
    let system32 = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| r"C:\Windows".into())
        .join("System32");
    let out = Command::new(system32.join("icacls.exe"))
        .args(args)
        .output()?;
    if !out.status.success() {
        return Err(std::io::Error::other(format!(
            "icacls failed: {}",
            String::from_utf8_lossy(&out.stdout).trim()
        )));
    }
    Ok(())
}

/// Makes `%ProgramData%\KnitSpool` private: owned by Administrators, no inherited entries, and only
/// SYSTEM, Administrators and the service's own account (`NT SERVICE\KnitSpool`) in its ACL.
///
/// ProgramData is writable by every user, so someone could have created this folder first, or
/// left a link in its place, to keep control of what the service reads. A link is removed and
/// ownership is always taken back before the ACL is replaced.
pub fn secure_data_dir(root: &Path) -> std::io::Result<()> {
    if let Ok(meta) = std::fs::symlink_metadata(root) {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            std::fs::remove_dir(root)?;
        }
    }
    std::fs::create_dir_all(root)?;
    let r = root.as_os_str();
    icacls(&[
        r,
        "/setowner".as_ref(),
        "*S-1-5-32-544".as_ref(),
        "/T".as_ref(),
        "/C".as_ref(),
        "/Q".as_ref(),
    ])?;
    icacls(&[
        r,
        "/reset".as_ref(),
        "/T".as_ref(),
        "/C".as_ref(),
        "/Q".as_ref(),
    ])?;
    let service = format!("NT SERVICE\\{}:(OI)(CI)M", ksw_common::SERVICE_NAME);
    icacls(&[
        r,
        "/inheritance:r".as_ref(),
        "/grant:r".as_ref(),
        "*S-1-5-18:(OI)(CI)F".as_ref(),
        "*S-1-5-32-544:(OI)(CI)F".as_ref(),
        service.as_ref(),
        "/Q".as_ref(),
    ])?;
    Ok(())
}

/// Strips the service down to the one privilege it needs (`SeChangeNotifyPrivilege`) and gives it
/// an unrestricted service SID, which the virtual account and the folder ACL rely on.
pub fn harden_service(name: &str) -> std::io::Result<()> {
    use windows_sys::Win32::System::Services::{
        ChangeServiceConfig2W, CloseServiceHandle, OpenSCManagerW, OpenServiceW,
        SC_MANAGER_CONNECT, SERVICE_CHANGE_CONFIG, SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,
        SERVICE_CONFIG_SERVICE_SID_INFO, SERVICE_REQUIRED_PRIVILEGES_INFOW, SERVICE_SID_INFO,
        SERVICE_SID_TYPE_UNRESTRICTED,
    };
    let wname: Vec<u16> = std::ffi::OsStr::new(name)
        .encode_wide()
        .chain(Some(0))
        .collect();
    // A multi-string: the privilege name, then an empty string.
    let privs: Vec<u16> = std::ffi::OsStr::new("SeChangeNotifyPrivilege")
        .encode_wide()
        .chain([0, 0])
        .collect();
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let svc = OpenServiceW(scm, wname.as_ptr(), SERVICE_CHANGE_CONFIG);
        if svc.is_null() {
            let e = std::io::Error::last_os_error();
            CloseServiceHandle(scm);
            return Err(e);
        }
        let mut sid = SERVICE_SID_INFO {
            dwServiceSidType: SERVICE_SID_TYPE_UNRESTRICTED,
        };
        let mut req = SERVICE_REQUIRED_PRIVILEGES_INFOW {
            pmszRequiredPrivileges: privs.as_ptr() as *mut u16,
        };
        let ok1 = ChangeServiceConfig2W(
            svc,
            SERVICE_CONFIG_SERVICE_SID_INFO,
            &mut sid as *mut _ as *const c_void,
        );
        let ok2 = ChangeServiceConfig2W(
            svc,
            SERVICE_CONFIG_REQUIRED_PRIVILEGES_INFO,
            &mut req as *mut _ as *const c_void,
        );
        let e = std::io::Error::last_os_error();
        CloseServiceHandle(svc);
        CloseServiceHandle(scm);
        if ok1 == 0 || ok2 == 0 {
            return Err(e);
        }
    }
    Ok(())
}

pub const FIREWALL_RULE_IN: &str = "Knit Spool - block inbound connections to the spool";
/// Windows asks the person about a program that accepts connections, unless a rule already covers it.
/// The app's window never needs any, so this answers for them.
const FIREWALL_RULE_APP: &str = "Knit Spool - block inbound connections to the app window";
pub const FIREWALL_RULE_OUT: &str = "Knit Spool - block outgoing connections from the spool";

fn netsh(args: &[&std::ffi::OsStr]) -> std::io::Result<std::process::Output> {
    let system32 = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| r"C:\Windows".into())
        .join("System32");
    Command::new(system32.join("netsh.exe")).args(args).output()
}

/// Blocks network connections to and from the bundled Java runtime on every firewall profile. The
/// rules name that one program, so nothing else on the PC is affected.
///
/// The spool is told to listen on loopback only (`SPOOL_BIND`), but releases before that setting
/// existed listen on every interface. Windows Firewall doesn't filter loopback, so Tailscale
/// Funnel still reaches the spool on 127.0.0.1, while nothing on the network can. The spool only ever answers
/// connections, so blocking the ones it would start costs nothing and contains it.
pub fn block_network(java: &Path, app: &Path) -> std::io::Result<()> {
    remove_firewall_rules();
    add_block_rule(FIREWALL_RULE_IN, "dir=in", java)?;
    add_block_rule(FIREWALL_RULE_APP, "dir=in", app)?;
    add_block_rule(FIREWALL_RULE_OUT, "dir=out", java)
}

fn add_block_rule(name: &str, direction: &str, program: &Path) -> std::io::Result<()> {
    let name = format!("name={name}");
    let program = format!("program={}", program.display());
    let out = netsh(&[
        "advfirewall".as_ref(),
        "firewall".as_ref(),
        "add".as_ref(),
        "rule".as_ref(),
        name.as_ref(),
        direction.as_ref(),
        "action=block".as_ref(),
        program.as_ref(),
        "profile=any".as_ref(),
        "enable=yes".as_ref(),
    ])?;
    if !out.status.success() {
        return Err(std::io::Error::other(format!(
            "netsh failed: {}",
            String::from_utf8_lossy(&out.stdout).trim()
        )));
    }
    Ok(())
}

pub fn remove_firewall_rules() {
    for rule in [FIREWALL_RULE_IN, FIREWALL_RULE_APP, FIREWALL_RULE_OUT] {
        let name = format!("name={rule}");
        let _ = netsh(&[
            "advfirewall".as_ref(),
            "firewall".as_ref(),
            "delete".as_ref(),
            "rule".as_ref(),
            name.as_ref(),
        ]);
    }
}
