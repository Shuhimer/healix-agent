//! Registration with the operating system's service manager, which supervises
//! the daemon independently of the daemon itself.
use anyhow::{Context, Result, bail};
use healix_core::brand;
use serde::Serialize;
use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub exe: PathBuf,
    /// Machine-wide service instead of a per-user one (Linux).
    pub system: bool,
    /// Value for `<PREFIX>_HOME`, if not the default location.
    pub home: Option<PathBuf>,
    /// Account to run as. Default: root or LocalSystem for machine-wide.
    pub account: Option<String>,
    pub start: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServiceStatus {
    pub manager: String,
    pub installed: bool,
    pub running: bool,
    pub detail: String,
}

/// Generated unit file; separate from installation so it can be inspected.
pub fn systemd_unit(o: &InstallOptions) -> String {
    let q = |p: &std::path::Path| {
        format!("\"{}\"", p.display().to_string().replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%"))
    };
    let mut env = String::new();
    if let Some(h) = &o.home {
        env =
            format!("Environment={}\n", format!("\"{}={}\"", brand::env_name("HOME"), h.display()).replace('%', "%%"));
    }
    let user = match &o.account {
        Some(u) if o.system => format!("User={u}\n"),
        _ => String::new(),
    };
    let env_file = o
        .home
        .as_ref()
        .map(|h| {
            let f = |p: std::path::PathBuf| format!("EnvironmentFile=-{}\n", p.display());
            f(h.join("environment")) + &f(h.join("config").join("environment"))
        })
        .unwrap_or_default();
    format!(
        "[Unit]
Description={desc}
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=600
StartLimitBurst=10

[Service]
Type=notify
ExecStart={exe} daemon run
{env}{env_file}{user}Restart=on-failure
RestartSec=5
WatchdogSec=120
TimeoutStopSec=30
KillMode=mixed
UMask=0077

[Install]
WantedBy={target}
",
        desc = brand::SERVICE_DESCRIPTION,
        exe = q(&o.exe),
        target = if o.system { "multi-user.target" } else { "default.target" },
    )
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::process::Command;

    fn unit_name() -> String {
        format!("{}.service", brand::BIN_NAME)
    }

    fn unit_path(system: bool) -> Result<PathBuf> {
        if system {
            return Ok(PathBuf::from("/etc/systemd/system").join(unit_name()));
        }
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .context("HOME is not set")?;
        Ok(base.join("systemd/user").join(unit_name()))
    }

    pub fn available() -> Result<String> {
        if !std::path::Path::new("/run/systemd/system").exists() {
            bail!(
                "systemd is not running here; use `{} daemon start`, or `daemon run` under another supervisor",
                brand::BIN_NAME
            );
        }
        Ok("systemd".into())
    }

    fn systemctl(system: bool, args: &[&str]) -> Result<String> {
        let mut c = Command::new("systemctl");
        if !system {
            c.arg("--user");
        }
        let o = c.args(args).output().context("running systemctl")?;
        let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        if !o.status.success() {
            bail!("systemctl {}: {}", args.join(" "), text.trim());
        }
        Ok(text.trim().to_string())
    }

    pub fn install(o: &InstallOptions) -> Result<String> {
        available()?;
        if o.system && !crate::sys::is_privileged() {
            bail!("a machine-wide service needs root; run with sudo, or omit --system");
        }
        let path = unit_path(o.system)?;
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(&path, systemd_unit(o)).with_context(|| format!("writing {}", path.display()))?;
        systemctl(o.system, &["daemon-reload"])?;
        systemctl(o.system, &["enable", &unit_name()])?;
        if o.start {
            systemctl(o.system, &["restart", &unit_name()])?;
        }
        Ok(path.display().to_string())
    }

    pub fn uninstall(system: bool) -> Result<()> {
        let path = unit_path(system)?;
        if !path.exists() {
            bail!("the service is not installed ({})", path.display());
        }
        systemctl(system, &["disable", "--now", &unit_name()])?;
        std::fs::remove_file(&path)?;
        systemctl(system, &["daemon-reload"])?;
        Ok(())
    }

    pub fn start(system: bool) -> Result<()> {
        systemctl(system, &["start", &unit_name()]).map(|_| ())
    }
    pub fn stop(system: bool) -> Result<()> {
        systemctl(system, &["stop", &unit_name()]).map(|_| ())
    }

    pub fn status(system: bool) -> Result<ServiceStatus> {
        let installed = unit_path(system)?.exists();
        let manager = match available() {
            Ok(m) => m,
            Err(e) => {
                return Ok(ServiceStatus { manager: "none".into(), installed, running: false, detail: e.to_string() });
            }
        };
        let detail = systemctl(system, &["is-active", &unit_name()]).unwrap_or_else(|e| e.to_string());
        Ok(ServiceStatus { manager, installed, running: detail == "active", detail })
    }

    pub fn dispatch(_: fn(CancellationToken) -> i32) -> Result<()> {
        bail!("`service run` is only used by the Windows Service Control Manager")
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::ffi::{OsStr, OsString};
    use std::sync::OnceLock;
    use std::time::Duration;
    use windows_service::service::{
        Service, ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept,
        ServiceErrorControl, ServiceExitCode, ServiceFailureActions, ServiceFailureResetPeriod, ServiceInfo,
        ServiceStartType, ServiceState, ServiceType,
    };
    use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

    static MAIN: OnceLock<fn(CancellationToken) -> i32> = OnceLock::new();

    pub fn available() -> Result<String> {
        ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
            .context("connecting to the Service Control Manager")?;
        Ok("Windows Service Control Manager".into())
    }

    fn open(access: ServiceAccess) -> Result<Service> {
        let m = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
        m.open_service(brand::BIN_NAME, access)
            .context("opening the service (is it installed, and is this an elevated prompt?)")
    }

    pub fn install(o: &InstallOptions) -> Result<String> {
        let m = ServiceManager::local_computer(
            None::<&str>,
            ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE,
        )
        .context("installing a service requires an elevated prompt")?;
        let mut args: Vec<OsString> = vec!["service".into(), "run".into()];
        if let Some(h) = &o.home {
            args.extend(["--home".into(), h.as_os_str().to_owned()]);
        }
        let info = ServiceInfo {
            name: brand::BIN_NAME.into(),
            display_name: brand::DISPLAY_NAME.into(),
            service_type: ServiceType::OWN_PROCESS,
            start_type: ServiceStartType::AutoStart,
            error_control: ServiceErrorControl::Normal,
            executable_path: o.exe.clone(),
            launch_arguments: args,
            dependencies: vec![],
            account_name: o.account.as_ref().map(OsString::from),
            account_password: None,
        };
        let access = ServiceAccess::CHANGE_CONFIG | ServiceAccess::START | ServiceAccess::QUERY_STATUS;
        // An upgrade changes the existing registration in place.
        let svc = match m.open_service(brand::BIN_NAME, access) {
            Ok(s) => {
                s.change_config(&info)?;
                s
            }
            Err(_) => m.create_service(&info, access)?,
        };
        svc.set_description(brand::SERVICE_DESCRIPTION)?;
        let restart = |s| ServiceAction { action_type: ServiceActionType::Restart, delay: Duration::from_secs(s) };
        svc.update_failure_actions(ServiceFailureActions {
            reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(3600)),
            reboot_msg: None,
            command: None,
            actions: Some(vec![restart(5), restart(30), restart(120)]),
        })?;
        svc.set_failure_actions_on_non_crash_failures(true)?;
        if o.start && svc.query_status()?.current_state == ServiceState::Stopped {
            svc.start(&[] as &[&OsStr])?;
        }
        Ok(brand::BIN_NAME.into())
    }

    pub fn uninstall(_system: bool) -> Result<()> {
        let s = open(ServiceAccess::STOP | ServiceAccess::QUERY_STATUS | ServiceAccess::DELETE)?;
        stop_and_wait(&s)?;
        s.delete()?;
        Ok(())
    }

    fn stop_and_wait(s: &Service) -> Result<()> {
        if s.query_status()?.current_state != ServiceState::Stopped {
            s.stop()?;
            for _ in 0..60 {
                if s.query_status()?.current_state == ServiceState::Stopped {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            bail!("the service did not stop within 30 s");
        }
        Ok(())
    }

    pub fn start(_system: bool) -> Result<()> {
        Ok(open(ServiceAccess::START)?.start(&[] as &[&OsStr])?)
    }
    pub fn stop(_system: bool) -> Result<()> {
        stop_and_wait(&open(ServiceAccess::STOP | ServiceAccess::QUERY_STATUS)?)
    }

    pub fn status(_system: bool) -> Result<ServiceStatus> {
        let manager = available()?;
        Ok(match open(ServiceAccess::QUERY_STATUS) {
            Ok(s) => {
                let st = s.query_status()?.current_state;
                ServiceStatus {
                    manager,
                    installed: true,
                    running: st == ServiceState::Running,
                    detail: format!("{st:?}"),
                }
            }
            Err(e) => ServiceStatus { manager, installed: false, running: false, detail: format!("{e:#}") },
        })
    }

    windows_service::define_windows_service!(ffi_main, service_main);

    /// Hand control to the service manager; returns when the service stops.
    pub fn dispatch(main: fn(CancellationToken) -> i32) -> Result<()> {
        let _ = MAIN.set(main);
        windows_service::service_dispatcher::start(brand::BIN_NAME, ffi_main)
            .context("not started by the Service Control Manager")
    }

    fn service_main(_args: Vec<OsString>) {
        let stop = CancellationToken::new();
        let on_stop = stop.clone();
        let handler = move |c| match c {
            ServiceControl::Stop | ServiceControl::Shutdown | ServiceControl::Preshutdown => {
                on_stop.cancel();
                ServiceControlHandlerResult::NoError
            }
            ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
            _ => ServiceControlHandlerResult::NotImplemented,
        };
        let Ok(status) = service_control_handler::register(brand::BIN_NAME, handler) else { return };
        let report = |state, code| {
            let accepts = if state == ServiceState::Running {
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
            } else {
                ServiceControlAccept::empty()
            };
            let _ = status.set_service_status(ServiceStatus_ {
                service_type: ServiceType::OWN_PROCESS,
                current_state: state,
                controls_accepted: accepts,
                exit_code: if code == 0 {
                    ServiceExitCode::Win32(0)
                } else {
                    ServiceExitCode::ServiceSpecific(code as u32)
                },
                checkpoint: 0,
                wait_hint: Duration::from_secs(30),
                process_id: None,
            });
        };
        report(ServiceState::Running, 0);
        let code = MAIN.get().map_or(1, |f| f(stop));
        report(ServiceState::Stopped, code);
    }
    use windows_service::service::ServiceStatus as ServiceStatus_;
}

pub use imp::{available, dispatch, install, start, status, stop, uninstall};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_file_quotes_paths() {
        let u = systemd_unit(&InstallOptions {
            exe: "/opt/my tools/healix".into(),
            system: true,
            home: Some("/var/lib/healix".into()),
            account: Some("ops".into()),
            start: false,
        });
        assert!(u.contains("ExecStart=\"/opt/my tools/healix\" daemon run\n"));
        assert!(
            u.contains("User=ops\n")
                && u.contains("HEALIX_HOME=/var/lib/healix")
                && u.contains("WantedBy=multi-user.target")
        );
    }
}
