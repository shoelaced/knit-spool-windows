//! Checks how the running spool is exposed on this PC's own networks: that the listener on its port
//! really is the spool, whether it is limited to this PC, and, when it isn't, that Windows Firewall
//! is on with the app's rules in place.

use std::path::Path;

use ksw_common::ipc::NetworkGuard;

/// Confirms that process `pid`, and nothing else, answers on this PC's own address at `port`.
/// Publishing relies on this: a program that isn't the spool must never end up public.
#[cfg(windows)]
pub fn verify_listener(port: u16, pid: u32) -> Result<(), String> {
    let all = imp::listeners(port)
        .map_err(|e| format!("couldn't check which program is using port {port}: {e}"))?;
    let mut local = all
        .iter()
        .filter(|l| l.addr.is_loopback() || l.addr.is_unspecified())
        .peekable();
    if local.peek().is_none() || local.any(|l| l.pid != pid) {
        return Err(format!(
            "Port {port} is already in use by another program. Choose another port in Settings."
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn verify_listener(_port: u16, _pid: u32) -> Result<(), String> {
    Ok(())
}

/// Blocking (COM calls); run it off the async threads.
#[cfg(windows)]
pub fn check(port: u16, java: &Path) -> NetworkGuard {
    let loopback_only = match imp::listeners(port) {
        Ok(l) if !l.is_empty() => l.iter().all(|x| x.addr.is_loopback()),
        _ => return NetworkGuard::Unknown,
    };
    let firewall = imp::firewall(java);
    match firewall {
        // Nothing but this PC can connect, whatever the firewall does.
        Ok(f) if loopback_only && f.on && !f.outbound_rule => NetworkGuard::RuleMissing,
        _ if loopback_only => NetworkGuard::Protected,
        // The firewall service is stopped, or replaced by something this can't see into.
        Err(_) => NetworkGuard::FirewallOff,
        Ok(f) if !f.on => NetworkGuard::FirewallOff,
        Ok(f) if !f.inbound_rule || !f.outbound_rule => NetworkGuard::RuleMissing,
        Ok(_) => NetworkGuard::Protected,
    }
}

#[cfg(not(windows))]
pub fn check(_port: u16, _java: &Path) -> NetworkGuard {
    NetworkGuard::Unknown
}

#[cfg(windows)]
mod imp {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use std::path::Path;

    use windows::core::BSTR;
    use windows::Win32::NetworkManagement::WindowsFirewall::{
        INetFwPolicy2, INetFwRules, NetFwPolicy2, NET_FW_ACTION_BLOCK, NET_FW_PROFILE_TYPE2,
        NET_FW_RULE_DIRECTION, NET_FW_RULE_DIR_IN, NET_FW_RULE_DIR_OUT,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCP6TABLE_OWNER_PID, MIB_TCPROW_OWNER_PID,
        MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};

    use crate::winsec::{FIREWALL_RULE_IN, FIREWALL_RULE_OUT};

    pub struct Listener {
        pub addr: IpAddr,
        pub pid: u32,
    }

    /// Every program listening on TCP `port`, on IPv4 and IPv6.
    pub fn listeners(port: u16) -> std::io::Result<Vec<Listener>> {
        let mut out = Vec::new();
        // The port is in network byte order in the low 16 bits.
        let port_of = |raw: u32| u16::from_be(raw as u16);
        let v4 = table(AF_INET as u32)?;
        // SAFETY: the buffer was filled by GetExtendedTcpTable for this table type, is aligned for
        // u64, and holds `dwNumEntries` rows after the header.
        unsafe {
            let t = v4.as_ptr() as *const MIB_TCPTABLE_OWNER_PID;
            let rows = std::ptr::addr_of!((*t).table) as *const MIB_TCPROW_OWNER_PID;
            for i in 0..(*t).dwNumEntries as usize {
                let r = &*rows.add(i);
                if port_of(r.dwLocalPort) == port {
                    out.push(Listener {
                        addr: Ipv4Addr::from(r.dwLocalAddr.to_ne_bytes()).into(),
                        pid: r.dwOwningPid,
                    });
                }
            }
        }
        // A PC with IPv6 removed has no such table.
        let Ok(v6) = table(AF_INET6 as u32) else {
            return Ok(out);
        };
        // SAFETY: as above, for the IPv6 table type.
        unsafe {
            let t = v6.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID;
            let rows = std::ptr::addr_of!((*t).table) as *const MIB_TCP6ROW_OWNER_PID;
            for i in 0..(*t).dwNumEntries as usize {
                let r = &*rows.add(i);
                if port_of(r.dwLocalPort) == port {
                    out.push(Listener {
                        addr: Ipv6Addr::from(r.ucLocalAddr).into(),
                        pid: r.dwOwningPid,
                    });
                }
            }
        }
        Ok(out)
    }

    fn table(family: u32) -> std::io::Result<Vec<u64>> {
        let mut size = 16 * 1024u32;
        // The table can grow between calls; a few tries are plenty.
        for _ in 0..5 {
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            // SAFETY: `buf` holds at least `size` bytes.
            let e = unsafe {
                GetExtendedTcpTable(
                    buf.as_mut_ptr() as *mut _,
                    &mut size,
                    0,
                    family,
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            };
            match e {
                NO_ERROR => return Ok(buf),
                ERROR_INSUFFICIENT_BUFFER => continue,
                e => return Err(std::io::Error::from_raw_os_error(e as i32)),
            }
        }
        Err(std::io::Error::other("the connection table kept changing"))
    }

    pub struct Firewall {
        /// On for every network this PC is connected to now.
        pub on: bool,
        pub inbound_rule: bool,
        pub outbound_rule: bool,
    }

    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            // SAFETY: pairs with the successful CoInitializeEx in `firewall`.
            unsafe { CoUninitialize() };
        }
    }

    pub fn firewall(java: &Path) -> windows::core::Result<Firewall> {
        // SAFETY: plain COM calls on interfaces owned by this function, on an initialized thread.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let _com = Com;
            let policy: INetFwPolicy2 =
                CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)?;
            let active = policy.CurrentProfileTypes()?;
            let mut on = true;
            for bit in [1, 2, 4] {
                if active & bit != 0 {
                    on &= policy
                        .get_FirewallEnabled(NET_FW_PROFILE_TYPE2(bit))?
                        .as_bool();
                }
            }
            let rules = policy.Rules()?;
            Ok(Firewall {
                on,
                inbound_rule: rule_ok(&rules, FIREWALL_RULE_IN, NET_FW_RULE_DIR_IN, active, java),
                outbound_rule: rule_ok(
                    &rules,
                    FIREWALL_RULE_OUT,
                    NET_FW_RULE_DIR_OUT,
                    active,
                    java,
                ),
            })
        }
    }

    unsafe fn rule_ok(
        rules: &INetFwRules,
        name: &str,
        direction: NET_FW_RULE_DIRECTION,
        active: i32,
        java: &Path,
    ) -> bool {
        let check = || -> windows::core::Result<bool> {
            let r = rules.Item(&BSTR::from(name))?;
            Ok(r.Enabled()?.as_bool()
                && r.Direction()? == direction
                && r.Action()? == NET_FW_ACTION_BLOCK
                && r.Profiles()? & active == active
                && r.ApplicationName()?
                    .to_string()
                    .eq_ignore_ascii_case(&java.display().to_string()))
        };
        check().unwrap_or(false)
    }
}
