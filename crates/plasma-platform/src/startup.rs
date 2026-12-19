use crate::interpreters::which;
use plasma_core::{PlasmaError, Result};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitSystem {
    Systemd,
    Upstart,
    SystemV,
    OpenRc,
    Launchd,
    Rcd,
    RcdOpenBsd,
    Smf,
    Windows,
}

impl InitSystem {
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "systemd" | "ubuntu" | "centos" | "arch" | "oracle" | "debian" | "fedora" => {
                Some(Self::Systemd)
            }
            "upstart" | "ubuntu14" | "ubuntu12" => Some(Self::Upstart),
            "systemv" | "amazon" | "centos6" => Some(Self::SystemV),
            "openrc" | "alpine" => Some(Self::OpenRc),
            "launchd" | "macos" | "darwin" => Some(Self::Launchd),
            "rcd" | "freebsd" => Some(Self::Rcd),
            "rcd-openbsd" | "openbsd" => Some(Self::RcdOpenBsd),
            "smf" | "sunos" | "solaris" => Some(Self::Smf),
            "windows" | "win32" | "win" => Some(Self::Windows),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Systemd => "systemd",
            Self::Upstart => "upstart",
            Self::SystemV => "systemv",
            Self::OpenRc => "openrc",
            Self::Launchd => "launchd",
            Self::Rcd => "rcd",
            Self::RcdOpenBsd => "rcd-openbsd",
            Self::Smf => "smf",
            Self::Windows => "windows",
        }
    }
}

#[derive(Debug, Clone)]
pub struct StartupOptions {
    pub plasma_bin: String,
    pub plasma_home: String,
    pub user: String,
    pub service_name: String,
    pub wait_ip: bool,
}

/// auto-detect host init system matching pm2's priority order.
pub fn detect_init_system() -> Option<InitSystem> {
    if cfg!(windows) {
        return Some(InitSystem::Windows);
    }
    if which("systemctl").is_some() {
        Some(InitSystem::Systemd)
    } else if which("update-rc.d").is_some() {
        Some(InitSystem::Upstart)
    } else if which("chkconfig").is_some() {
        Some(InitSystem::SystemV)
    } else if which("rc-update").is_some() {
        Some(InitSystem::OpenRc)
    } else if which("launchctl").is_some() {
        Some(InitSystem::Launchd)
    } else if which("sysrc").is_some() {
        Some(InitSystem::Rcd)
    } else if which("rcctl").is_some() {
        Some(InitSystem::RcdOpenBsd)
    } else if which("svcadm").is_some() {
        Some(InitSystem::Smf)
    } else {
        None
    }
}

/// target unit/script path for an init system.
pub fn startup_target_path(init: InitSystem, opts: &StartupOptions) -> PathBuf {
    match init {
        InitSystem::Systemd => {
            PathBuf::from(format!("/etc/systemd/system/{}.service", opts.service_name))
        }
        InitSystem::Upstart | InitSystem::SystemV => {
            PathBuf::from(format!("/etc/init.d/{}", opts.service_name))
        }
        InitSystem::OpenRc => PathBuf::from("/etc/init.d/plasma"),
        InitSystem::Launchd => {
            let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
            home.join("Library/LaunchAgents")
                .join(format!("dev.plasma.{}.plist", opts.user))
        }
        InitSystem::Rcd => PathBuf::from(format!("/usr/local/etc/rc.d/plasma_{}", opts.user)),
        InitSystem::RcdOpenBsd => PathBuf::from(format!("/etc/rc.d/plasma_{}", opts.user)),
        InitSystem::Smf => std::env::temp_dir().join(format!("plasma_{}.xml", opts.user)),
        InitSystem::Windows => PathBuf::from(&opts.plasma_home).join("plasma-startup.cmd"),
    }
}

/// generate init service script/manifest content.
pub fn generate_startup_script(init: InitSystem, opts: &StartupOptions) -> String {
    let path_env = std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into());
    match init {
        InitSystem::Systemd => {
            let target = if opts.wait_ip {
                "network-online.target"
            } else {
                "network.target"
            };
            format!(
                "[Unit]\n\
                 Description=plasma process manager\n\
                 Documentation=https://grave.lat\n\
                 After={target}\n\n\
                 [Service]\n\
                 Type=forking\n\
                 User={user}\n\
                 LimitNOFILE=infinity\n\
                 LimitNPROC=infinity\n\
                 LimitCORE=infinity\n\
                 Environment=PATH={path_env}\n\
                 Environment=PLASMA_HOME={home}\n\
                 PIDFile={home}/plasma.pid\n\
                 Restart=on-failure\n\
                 ExecStart={bin} resurrect\n\
                 ExecReload={bin} reload all\n\
                 ExecStop={bin} kill\n\n\
                 [Install]\n\
                 WantedBy={wanted}\n",
                user = opts.user,
                home = opts.plasma_home,
                bin = opts.plasma_bin,
                wanted = if opts.wait_ip { "network-online.target" } else { "multi-user.target" },
            )
        }
        InitSystem::Launchd => format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n\
             <dict>\n\
               <key>Label</key><string>dev.plasma.{user}</string>\n\
               <key>ProgramArguments</key>\n\
               <array><string>{bin}</string><string>resurrect</string></array>\n\
               <key>EnvironmentVariables</key>\n\
               <dict>\n\
                 <key>PLASMA_HOME</key><string>{home}</string>\n\
                 <key>PATH</key><string>{path_env}</string>\n\
               </dict>\n\
               <key>RunAtLoad</key><true/>\n\
               <key>KeepAlive</key><false/>\n\
             </dict>\n\
             </plist>\n",
            user = opts.user,
            bin = opts.plasma_bin,
            home = opts.plasma_home,
        ),
        InitSystem::OpenRc => format!(
            "#!/sbin/openrc-run\n\
             name=\"plasma\"\n\
             description=\"plasma process manager\"\n\
             export PLASMA_HOME=\"{home}\"\n\
             start() {{ ebegin \"starting plasma\"; su - \"{user}\" -c \"{bin} resurrect\"; eend $?; }}\n\
             stop() {{ ebegin \"stopping plasma\"; su - \"{user}\" -c \"{bin} save && {bin} kill\"; eend $?; }}\n\
             reload() {{ ebegin \"reloading plasma\"; su - \"{user}\" -c \"{bin} reload all\"; eend $?; }}\n",
            user = opts.user,
            bin = opts.plasma_bin,
            home = opts.plasma_home,
        ),
        InitSystem::Upstart | InitSystem::SystemV => format!(
            "#!/bin/sh\n\
             ### BEGIN INIT INFO\n\
             # Provides:          {svc}\n\
             # Required-Start:    $local_fs $remote_fs\n\
             # Required-Stop:     $local_fs $remote_fs\n\
             # Default-Start:     2 3 4 5\n\
             # Default-Stop:      0 1 6\n\
             # Short-Description: plasma process manager\n\
             ### END INIT INFO\n\
             export PLASMA_HOME=\"{home}\"\n\
             export PATH=\"{path_env}\"\n\
             case \"$1\" in\n\
               start) su - \"{user}\" -c \"{bin} resurrect\" ;;\n\
               stop) su - \"{user}\" -c \"{bin} save && {bin} kill\" ;;\n\
               reload|restart) su - \"{user}\" -c \"{bin} reload all\" ;;\n\
               *) echo \"usage: $0 {{start|stop|reload|restart}}\"; exit 1 ;;\n\
             esac\n",
            svc = opts.service_name,
            user = opts.user,
            bin = opts.plasma_bin,
            home = opts.plasma_home,
        ),
        InitSystem::Rcd => format!(
            "#!/bin/sh\n\
             # PROVIDE: plasma\n\
             # REQUIRE: NETWORKING\n\
             . /etc/rc.subr\n\
             name=\"{svc}\"\n\
             rcvar={svc}_enable\n\
             start_cmd=\"su -m {user} -c 'PLASMA_HOME={home} {bin} resurrect'\"\n\
             stop_cmd=\"su -m {user} -c 'PLASMA_HOME={home} {bin} kill'\"\n\
             load_rc_config $name\n\
             run_rc_command \"$1\"\n",
            svc = opts.service_name,
            user = opts.user,
            bin = opts.plasma_bin,
            home = opts.plasma_home,
        ),
        InitSystem::RcdOpenBsd => format!(
            "#!/bin/ksh\n\
             daemon=\"{bin}\"\n\
             daemon_user=\"{user}\"\n\
             . /etc/rc.d/rc.subr\n\
             rc_cmd $1\n",
            bin = opts.plasma_bin,
            user = opts.user,
        ),
        InitSystem::Smf => format!(
            "<?xml version='1.0'?>\n\
             <!DOCTYPE service_bundle SYSTEM '/usr/share/lib/xml/dtd/service_bundle.dtd.1'>\n\
             <service_bundle type='manifest' name='plasma'>\n\
               <service name='site/{svc}' type='service' version='1'>\n\
                 <exec_method type='method' name='start' exec='{bin} resurrect' timeout_seconds='60'/>\n\
                 <exec_method type='method' name='stop' exec='{bin} kill' timeout_seconds='60'/>\n\
               </service>\n\
             </service_bundle>\n",
            svc = opts.service_name,
            bin = opts.plasma_bin,
        ),
        InitSystem::Windows => format!(
            "@echo off\r\nset PLASMA_HOME={home}\r\n\"{bin}\" resurrect\r\n",
            home = opts.plasma_home,
            bin = opts.plasma_bin,
        ),
    }
}

/// install startup unit/task and return description of actions taken.
pub fn install_startup(init: InitSystem, opts: &StartupOptions) -> Result<String> {
    let script = generate_startup_script(init, opts);
    let target = startup_target_path(init, opts);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&target, &script)?;

    match init {
        InitSystem::Systemd => {
            run_cmd("systemctl", &["daemon-reload"])?;
            run_cmd("systemctl", &["enable", &opts.service_name])?;
            Ok(format!(
                "installed and enabled systemd unit {}",
                target.display()
            ))
        }
        InitSystem::Launchd => {
            run_cmd("launchctl", &["load", "-w", &target.to_string_lossy()])?;
            Ok(format!(
                "installed and loaded launchd agent {}",
                target.display()
            ))
        }
        InitSystem::OpenRc => {
            set_exec(&target);
            run_cmd("rc-update", &["add", "plasma", "default"])?;
            Ok(format!("installed openrc service {}", target.display()))
        }
        InitSystem::Upstart => {
            set_exec(&target);
            run_cmd("update-rc.d", &[&opts.service_name, "defaults"])?;
            Ok(format!(
                "installed upstart init script {}",
                target.display()
            ))
        }
        InitSystem::SystemV => {
            set_exec(&target);
            run_cmd("chkconfig", &["--add", &opts.service_name])?;
            Ok(format!(
                "installed systemv init script {}",
                target.display()
            ))
        }
        InitSystem::Rcd => {
            set_exec(&target);
            run_cmd("sysrc", &[&format!("{}_enable=YES", opts.service_name)])?;
            Ok(format!("installed freebsd rcd script {}", target.display()))
        }
        InitSystem::RcdOpenBsd => {
            set_exec(&target);
            run_cmd("rcctl", &["enable", &opts.service_name])?;
            Ok(format!("installed openbsd rcd script {}", target.display()))
        }
        InitSystem::Smf => {
            run_cmd("svccfg", &["import", &target.to_string_lossy()])?;
            run_cmd("svcadm", &["enable", &opts.service_name])?;
            Ok(format!("imported smf manifest {}", target.display()))
        }
        InitSystem::Windows => {
            let tr = format!("\"{}\"", target.display());
            let _ = run_cmd(
                "schtasks",
                &[
                    "/Create",
                    "/TN",
                    &opts.service_name,
                    "/SC",
                    "ONLOGON",
                    "/TR",
                    &tr,
                    "/F",
                ],
            );
            Ok(format!(
                "wrote windows startup script {} (scheduled task '{}' registered)",
                target.display(),
                opts.service_name
            ))
        }
    }
}

/// remove startup unit/task.
pub fn uninstall_startup(init: InitSystem, opts: &StartupOptions) -> Result<String> {
    let target = startup_target_path(init, opts);
    match init {
        InitSystem::Systemd => {
            let _ = run_cmd("systemctl", &["stop", &opts.service_name]);
            let _ = run_cmd("systemctl", &["disable", &opts.service_name]);
            let _ = std::fs::remove_file(&target);
            let _ = run_cmd("systemctl", &["daemon-reload"]);
        }
        InitSystem::Launchd => {
            let _ = run_cmd("launchctl", &["unload", "-w", &target.to_string_lossy()]);
            let _ = std::fs::remove_file(&target);
        }
        InitSystem::OpenRc => {
            let _ = run_cmd("rc-update", &["delete", "plasma", "default"]);
            let _ = std::fs::remove_file(&target);
        }
        InitSystem::Upstart => {
            let _ = run_cmd("update-rc.d", &["-f", &opts.service_name, "remove"]);
            let _ = std::fs::remove_file(&target);
        }
        InitSystem::SystemV => {
            let _ = run_cmd("chkconfig", &[&opts.service_name, "off"]);
            let _ = std::fs::remove_file(&target);
        }
        InitSystem::Rcd => {
            let _ = run_cmd("sysrc", &[&format!("{}_enable=NO", opts.service_name)]);
            let _ = std::fs::remove_file(&target);
        }
        InitSystem::RcdOpenBsd => {
            let _ = run_cmd("rcctl", &["disable", &opts.service_name]);
            let _ = std::fs::remove_file(&target);
        }
        InitSystem::Smf => {
            let _ = run_cmd("svcadm", &["disable", &opts.service_name]);
            let _ = run_cmd("svccfg", &["delete", "-f", &opts.service_name]);
            let _ = std::fs::remove_file(&target);
        }
        InitSystem::Windows => {
            let _ = run_cmd("schtasks", &["/Delete", "/TN", &opts.service_name, "/F"]);
            let _ = std::fs::remove_file(&target);
        }
    }
    Ok(format!("removed {} startup configuration", init.as_str()))
}

/// systemd `ExecStop=plasma kill` self-kill guard matching pm2 issue #5000.
/// returns true when kill should be skipped because the daemon belongs to a different invocation.
pub fn is_systemd_execstop_self_kill(daemon_invocation_id: Option<&str>) -> bool {
    let service_result = std::env::var("SERVICE_RESULT").ok();
    let inv_id = std::env::var("INVOCATION_ID").ok();
    let main_pid = std::env::var("MAINPID").ok();
    if service_result.is_some() && inv_id.is_some() && main_pid.is_none() {
        return daemon_invocation_id != inv_id.as_deref();
    }
    false
}

fn run_cmd(bin: &str, args: &[&str]) -> Result<()> {
    let status = std::process::Command::new(bin)
        .args(args)
        .status()
        .map_err(|e| PlasmaError::Other(format!("failed to run {bin}: {e}")))?;
    if !status.success() {
        return Err(PlasmaError::Other(format!(
            "{bin} {} exited with {status}",
            args.join(" ")
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn set_exec(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
}
#[cfg(not(unix))]
fn set_exec(_path: &std::path::Path) {}
