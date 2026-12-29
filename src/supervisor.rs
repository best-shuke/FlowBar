use crate::{api::Api, config, process};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
#[cfg(unix)]
use std::io;
#[cfg(unix)]
use std::{
    ffi::CStr,
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::Ordering,
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

#[cfg(windows)]
pub const CORE: &str = "rill.exe";
#[cfg(not(windows))]
pub const CORE: &str = "rill";
/// The core FlowBar 0.9 to 0.12 ran. A session one of them started can outlive the update,
/// so its core still counts as one.
#[cfg(windows)]
pub(crate) const LEGACY_CORE: &str = "mihomo.exe";
#[cfg(not(windows))]
pub(crate) const LEGACY_CORE: &str = "mihomo";
/// Root-owned TUN sessions and their data cache, one directory per user ID.
#[cfg(target_os = "macos")]
const ROOT_BASE: &str = "/Library/Application Support/FlowBar";
#[cfg(target_os = "linux")]
const ROOT_BASE: &str = "/var/lib/flowbar";
#[cfg(target_os = "macos")]
const ROOT_HOME: &str = "/var/root";
#[cfg(target_os = "linux")]
const ROOT_HOME: &str = "/root";

#[derive(Clone, Serialize, Deserialize)]
pub struct Status {
    pub state: String,
    pub core_pid: Option<u32>,
    /// The FlowBar that started the session. FlowBar 0.7.0 and earlier did not record it.
    #[serde(default)]
    pub parent: Option<u32>,
}
#[cfg(unix)]
pub fn root_session(uid: u32, id: &str) -> PathBuf {
    PathBuf::from(format!("{ROOT_BASE}/{uid}/Sessions/{id}"))
}
/// Where a TUN session reports its status: a root-owned directory on macOS and Linux. The
/// elevated Windows supervisor runs as the same user, so it uses the session's own stage.
#[cfg(unix)]
pub fn tun_session(_stage: &Path, id: &str) -> PathBuf {
    root_session(unsafe { libc::getuid() }, id)
}
#[cfg(windows)]
pub fn tun_session(stage: &Path, _id: &str) -> PathBuf {
    stage.to_path_buf()
}
pub fn status(path: &Path, state: &str, pid: Option<u32>, parent: u32) -> Result<()> {
    config::atomic_write(
        &path.join("status.json"),
        &serde_json::to_vec(&Status {
            state: state.into(),
            core_pid: pid,
            parent: Some(parent),
        })?,
        0o644,
    )
}
pub fn read_status(path: &Path) -> Option<Status> {
    serde_json::from_slice(&fs::read(path.join("status.json")).ok()?).ok()
}
/// A session still owns its directories while its core process is alive.
pub fn running(path: &Path) -> bool {
    read_status(path).is_some_and(|s| s.state == "running" && s.core_pid.is_some_and(is_core))
}
/// The program a process runs.
#[cfg(target_os = "macos")]
pub(crate) fn executable(pid: u32) -> io::Result<PathBuf> {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let mut buffer = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    let length =
        unsafe { libc::proc_pidpath(pid as i32, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    if length <= 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsStr::from_bytes(&buffer[..length as usize])))
}
#[cfg(target_os = "linux")]
pub(crate) fn executable(pid: u32) -> io::Result<PathBuf> {
    fs::read_link(format!("/proc/{pid}/exe"))
}
/// After a crash or reboot the recorded PID can belong to any process, so it must still be a core.
#[cfg(unix)]
fn is_core(pid: u32) -> bool {
    match executable(pid) {
        Ok(path) => path.file_name().is_some_and(|name| {
            // Linux marks a program removed since it started, such as the previous version's
            // core after an update.
            let name = name.to_string_lossy();
            let name = name.strip_suffix(" (deleted)").unwrap_or(&name);
            name == CORE || name == LEGACY_CORE
        }),
        // Keep the session if the process exists but its path is hidden from us.
        Err(error) => error.kind() == io::ErrorKind::PermissionDenied,
    }
}
/// Whether a process runs the core copy in a root session directory, which only root writes.
/// A PID that a reboot gave to another program, even another rill, never matches.
#[cfg(unix)]
fn runs_session_core(pid: u32, session: &Path) -> bool {
    let Ok(running) = executable(pid).and_then(fs::metadata) else {
        return false;
    };
    [CORE, LEGACY_CORE].into_iter().any(|name| {
        fs::symlink_metadata(session.join(name))
            .is_ok_and(|copy| (copy.dev(), copy.ino()) == (running.dev(), running.ino()))
    })
}
#[cfg(windows)]
fn is_core(pid: u32) -> bool {
    use std::os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_ACCESS_DENIED, GetLastError},
        System::Threading::{
            OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
    };
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return unsafe { GetLastError() } == ERROR_ACCESS_DENIED;
    }
    let process = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as u32;
    if unsafe {
        QueryFullProcessImageNameW(
            process.as_raw_handle(),
            PROCESS_NAME_WIN32,
            buffer.as_mut_ptr(),
            &mut length,
        )
    } == 0
    {
        return false;
    }
    let path = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length as usize]));
    path.file_name().is_some_and(|name| {
        name.eq_ignore_ascii_case(CORE) || name.eq_ignore_ascii_case(LEGACY_CORE)
    })
}
/// The bundled files: Contents/Resources of the app on macOS, the executable's directory elsewhere.
pub fn resources() -> Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let directory = executable.parent();
    #[cfg(target_os = "macos")]
    let directory = directory
        .and_then(Path::parent)
        .map(|c| c.join("Resources"));
    Ok(directory.context("应用包路径无效")?.to_path_buf())
}
pub fn core() -> Result<PathBuf> {
    Ok(resources()?.join(CORE))
}

#[cfg(unix)]
fn root_paths(uid: u32, id: &str) -> Result<(PathBuf, PathBuf, PathBuf)> {
    ensure!(
        unsafe { libc::geteuid() } == 0 && uid > 0,
        "TUN 需要管理员权限。"
    );
    ensure!(Uuid::parse_str(id)?.to_string() == id, "会话编号无效");
    // pkexec reports who asked for the authorization.
    #[cfg(target_os = "linux")]
    if let Ok(caller) = std::env::var("PKEXEC_UID") {
        ensure!(caller == uid.to_string(), "授权用户与会话用户不符");
    }
    let account = unsafe { libc::getpwuid(uid) };
    ensure!(!account.is_null(), "找不到用户账户");
    let user_home = PathBuf::from(unsafe { CStr::from_ptr((*account).pw_dir) }.to_str()?);
    let user_data = user_home.join(config::DATA_DIR);
    let base = PathBuf::from(format!("{ROOT_BASE}/{uid}"));
    let session = root_session(uid, id);
    for dir in [
        base.parent().unwrap(),
        &base,
        &base.join("Sessions"),
        &session,
    ] {
        root_directory(dir, 0o711)?;
    }
    let cache = base.join("Data");
    root_directory(&cache, 0o700)?;
    Ok((user_data, session, cache))
}

#[cfg(unix)]
fn root_log(session: &Path, name: &str, uid: u32) -> Result<fs::File> {
    let log = fs::OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(session.join(name))?;
    ensure!(
        unsafe { libc::fchown(log.as_raw_fd(), uid, !0) } == 0,
        "无法设置日志文件权限"
    );
    Ok(log)
}

/// A foreground authorization command returns only after the detached supervisor
/// has made the core ready. Early errors remain visible to the authorization tool and the GUI.
#[cfg(unix)]
pub fn root_launch(parent: u32, uid: u32, id: &str) -> Result<()> {
    ensure!(parent > 1, "父进程无效");
    let (_, session, _) = root_paths(uid, id)?;
    let log = root_log(&session, "bootstrap.log", uid)?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--tun-supervise")
        .arg(parent.to_string())
        .arg(uid.to_string())
        .arg(id)
        .current_dir("/")
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    wait_ready(process::spawn_detached(&mut command)?, &session)
}
/// The elevated launcher gets the stage directory instead of a user ID: an administrator
/// who authorizes a standard user's request runs it under a different profile.
#[cfg(windows)]
pub fn root_launch(parent: u32, stage: &Path) -> Result<()> {
    let stage = elevated_stage(stage)?;
    let log = fs::File::create_new(stage.join("bootstrap.log"))?;
    let mut command = Command::new(std::env::current_exe()?);
    command
        .arg("--tun-supervise")
        .arg(parent.to_string())
        .arg(stage)
        .current_dir(stage)
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    wait_ready(process::spawn_detached(&mut command)?, stage)
}
fn wait_ready(mut child: process::ManagedChild, session: &Path) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(45);
    loop {
        if read_status(session).is_some_and(|s| s.state == "running") {
            child.detach();
            return Ok(());
        }
        if read_status(session).is_some_and(|s| s.state == "failed")
            || child.0.try_wait()?.is_some()
        {
            let detail = ["core.log", "bootstrap.log"]
                .into_iter()
                .filter_map(|name| crate::logging::tail(&session.join(name), 32768).ok())
                .collect::<Vec<_>>()
                .join("\n");
            anyhow::bail!("管理员内核启动失败：{}", detail.trim());
        }
        ensure!(
            Instant::now() < deadline,
            "管理员内核启动超时，请查看启动日志。"
        );
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(unix)]
pub fn root_main(parent: u32, uid: u32, id: &str) -> Result<()> {
    let (user_data, session, cache) = root_paths(uid, id)?;
    let sessions = session.parent().unwrap();
    let mut log = root_log(&session, "core.log", uid)?;
    stop_leftovers(sessions, id, parent, &mut log, runs_session_core);
    config::prune_sessions(sessions, |other| {
        other == id || running(&sessions.join(other))
    });
    let stage = user_data.join("Sessions").join(id);
    let core = session.join(CORE);
    let root_config = session.join("config.yaml");
    struct Cleanup(PathBuf, PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
            let _ = fs::remove_file(&self.1);
        }
    }
    let _cleanup = Cleanup(core.clone(), root_config.clone());
    let result = (|| {
        let mut source = open_regular(&stage.join("config.yaml"), Some(uid))?;
        let mut bytes = String::new();
        io::Read::read_to_string(&mut source, &mut bytes)?;
        config::private_write(&root_config, bytes.as_bytes())?;
        copy_regular(&self::core()?, &core, None)?;
        fs::set_permissions(&core, fs::Permissions::from_mode(0o700))?;
        copy_data(&user_data.join("Data"), &cache, uid)?;
        run_core(
            &core,
            &root_config,
            &cache,
            &stage,
            &session,
            parent,
            &log,
            true,
            bytes,
        )
    })();
    if let Err(ref error) = result {
        let _ = writeln!(log, "FlowBar: {error:#}");
        let _ = status(&session, "failed", None, parent);
    }
    result
}
/// Runs the core from the user's own stage and data, with the elevated token.
#[cfg(windows)]
pub fn root_main(parent: u32, stage: &Path) -> Result<()> {
    let stage = elevated_stage(stage)?;
    let home = stage.parent().and_then(Path::parent).unwrap();
    stage_main(parent, stage, &home.join("Data"), true)
}
/// Accepts only `<data>/Sessions/<uuid>`, from an elevated process.
#[cfg(windows)]
fn elevated_stage(stage: &Path) -> Result<&Path> {
    use windows_sys::Win32::{
        Foundation::HANDLE,
        Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };
    let elevated = unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut length = 0;
        let ok = OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0
            && GetTokenInformation(
                token,
                TokenElevation,
                (&raw mut elevation).cast(),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut length,
            ) != 0;
        if !token.is_null() {
            windows_sys::Win32::Foundation::CloseHandle(token);
        }
        ok && elevation.TokenIsElevated != 0
    };
    ensure!(elevated, "TUN 需要管理员权限。");
    let id = stage
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    ensure!(
        stage.is_absolute()
            && Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id)
            && stage.parent().and_then(Path::file_name) == Some(std::ffi::OsStr::new("Sessions"))
            && fs::symlink_metadata(stage).is_ok_and(|m| m.is_dir()),
        "会话目录无效"
    );
    Ok(stage)
}

pub fn user_main(parent: u32, id: &str) -> Result<()> {
    #[cfg(unix)]
    ensure!(
        unsafe { libc::geteuid() } != 0,
        "普通模式请使用普通用户运行"
    );
    ensure!(Uuid::parse_str(id)?.to_string() == id, "会话编号无效");
    let stage = config::home().join("Sessions").join(id);
    stage_main(parent, &stage, &config::home().join("Data"), false)
}
/// Runs the core from a session stage, which then serves as the session directory too.
fn stage_main(parent: u32, stage: &Path, data: &Path, elevated: bool) -> Result<()> {
    let mut options = fs::OpenOptions::new();
    options.create_new(true).read(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut log = options.open(stage.join("core.log"))?;
    let id = stage
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    stop_leftovers(stage.parent().unwrap(), id, parent, &mut log, |pid, _| {
        is_core(pid)
    });
    let config = stage.join("config.yaml");
    let result = (|| {
        let yaml = fs::read_to_string(&config)?;
        run_core(
            &core()?,
            &config,
            data,
            stage,
            stage,
            parent,
            &log,
            elevated,
            yaml,
        )
    })();
    if let Err(ref error) = result {
        let _ = fs::remove_file(&config);
        let _ = writeln!(log, "FlowBar: {error:#}");
        let _ = status(stage, "failed", None, parent);
    }
    result
}

/// A core that an earlier session left running holds the ports and the data directory, so the
/// new one fails with "Address already in use". After an update or a quick restart its
/// supervisor may still be stopping it, and a killed supervisor leaves its core behind.
/// FlowBar runs one session at a time, so a core is left over when its FlowBar is this one, has
/// exited, or is a version that did not record itself. The session of another FlowBar that is
/// still running, such as the app during the engine smoke test, is kept.
fn stop_leftovers(
    sessions: &Path,
    id: &str,
    parent: u32,
    log: &mut fs::File,
    is_session_core: impl Fn(u32, &Path) -> bool,
) {
    let cores: Vec<u32> = fs::read_dir(sessions)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name() != id)
        .filter_map(|entry| {
            let session = entry.path();
            let status = read_status(&session).filter(|s| s.state == "running")?;
            let pid = status.core_pid?;
            let left = status
                .parent
                .is_none_or(|owner| owner == parent || !process::alive(owner));
            (left && is_session_core(pid, &session)).then_some(pid)
        })
        .collect();
    for &pid in &cores {
        let _ = writeln!(log, "正在停止上次会话遗留的内核（PID {pid}）…");
        process::terminate(pid);
    }
    // The time a supervisor gives its own core to stop.
    let deadline = Instant::now() + Duration::from_secs(5);
    for &pid in &cores {
        if !process::wait_exit(pid, deadline.saturating_duration_since(Instant::now())) {
            process::kill(pid);
            if !process::wait_exit(pid, Duration::from_secs(2)) {
                let _ = writeln!(log, "无法停止遗留的内核（PID {pid}）。");
            }
        }
    }
}

/// A TCP connection to an unrelated listener must never count as a ready proxy.
/// Check after stopping our previous core. A test bind on TCP would also reject
/// a recently closed socket in TIME_WAIT on some systems.
fn check_port(label: &str, port: u16, udp: bool) -> Result<()> {
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    ensure!(
        std::net::TcpStream::connect_timeout(&address, Duration::from_millis(150)).is_err(),
        "{label}端口 {port}（TCP）已被占用，请在设置里更换端口。"
    );
    if udp {
        std::net::UdpSocket::bind(address)
            .with_context(|| format!("{label}端口 {port}（UDP）不可用，请在设置里更换端口。"))?;
    }
    Ok(())
}

fn controller_ready(state: &serde_json::Value, tun: bool) -> bool {
    state["tun"]["enable"].as_bool() == Some(tun)
}

#[allow(clippy::too_many_arguments)]
fn run_core(
    core: &Path,
    config_file: &Path,
    cache: &Path,
    stage: &Path,
    session: &Path,
    parent: u32,
    log: &fs::File,
    elevated: bool,
    yaml: String,
) -> Result<()> {
    let parsed = config::parse(&yaml)?;
    drop(yaml);
    let tun = parsed["tun"]["enable"].as_bool() == Some(true);
    ensure!(!tun || elevated, "TUN 需要管理员权限。");
    let port: u16 = parsed["external-controller"]
        .as_str()
        .context("控制端口缺失")?
        .rsplit(':')
        .next()
        .unwrap()
        .parse()?;
    let secret = parsed["secret"]
        .as_str()
        .context("控制密钥缺失")?
        .to_owned();
    let api = Api { port, secret };
    // Wait for both listeners before reporting success.
    let mixed = parsed["mixed-port"]
        .as_u64()
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port > 0)
        .map(|port| std::net::SocketAddr::from(([127, 0, 0, 1], port)));
    check_port("控制", port, false)?;
    if let Some(address) = mixed {
        check_port("代理", address.port(), true)?;
    }
    let dns_port = (parsed["dns"]["enable"].as_bool() == Some(true))
        .then(|| config::dns_port(&parsed))
        .transpose()?;
    if let Some(port) = dns_port {
        check_port("DNS", port, true)?;
    }
    let listening = || {
        mixed.is_none_or(|address| {
            std::net::TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_ok()
        })
    };
    // The root core keeps root's home; every other core gets its own data directory.
    #[cfg(unix)]
    let home = if tun { Path::new(ROOT_HOME) } else { cache };
    #[cfg(windows)]
    let home = cache;
    // rill reads this file on startup even with profile.store-selected=false.
    // Replace stale choices before any traffic flows, also in the root cache.
    let choices: std::collections::BTreeMap<String, String> = parsed
        .get(config::SELECTIONS)
        .cloned()
        .map(serde_yaml_ng::from_value)
        .transpose()?
        .unwrap_or_default();
    config::private_write(
        &cache.join("selector-cache.json"),
        &serde_json::to_vec(&choices)?,
    )?;
    // Do not keep the entire profile (including credentials) in the long-lived supervisor.
    drop(parsed);
    drop(choices);
    let controllers = session.join("controllers");
    let mut command = Command::new(core);
    process::clean_env(&mut command)
        .args([
            "--no-external-plugins",
            "-d",
            cache.to_str().context("数据目录编码无效")?,
            "-f",
            config_file.to_str().context("配置路径编码无效")?,
        ])
        .current_dir(cache)
        .env("HOME", home)
        .env("RILL_RUNTIME_DIR", &controllers)
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log.try_clone()?));
    #[cfg(target_os = "macos")]
    let mut dns = None;
    let mut controller_file = None;
    let result = process::supervise(
        command,
        parent,
        &stage.join("stop"),
        Some(log),
        |child, cancelled| {
            let pid = child.id();
            controller_file = Some(controllers.join(format!("{pid}.json")));
            let deadline = Instant::now() + Duration::from_secs(if tun { 30 } else { 15 });
            loop {
                if let Some(status) = child.try_wait()? {
                    anyhow::bail!("内核在启动时退出（{status}）");
                }
                ensure!(
                    !cancelled.load(Ordering::SeqCst)
                        && !stage.join("stop").exists()
                        && process::alive(parent),
                    "连接已取消"
                );
                // rill binds the API before creating the TUN device. It can
                // roll TUN back after a failure while the mixed port stays up.
                if api
                    .request("GET", "/configs", None)
                    .is_ok_and(|state| controller_ready(&state, tun))
                    && listening()
                {
                    break;
                }
                if Instant::now() >= deadline {
                    ensure!(!tun, "TUN 未就绪，请检查设备权限、路由冲突和内核日志。");
                    anyhow::bail!("内核启动超时，请检查端口或配置。");
                }
                thread::sleep(Duration::from_millis(50));
            }
            // The core has loaded the config; drop the copy holding credentials and the secret.
            let _ = fs::remove_file(config_file);
            // macOS sends DNS to the core's listener; elsewhere the TUN's DNS hijack covers it.
            #[cfg(target_os = "macos")]
            if tun {
                dns = Some(SessionDns::new(
                    session.file_name().unwrap().to_str().unwrap(),
                    dns_port.context("TUN 需要启用 DNS")?,
                )?);
            }
            status(session, "running", Some(pid), parent)
        },
    );
    // A forced exit skips rill's cleanup of its controller credentials.
    if let Some(path) = controller_file {
        let _ = fs::remove_file(path.with_extension("tmp"));
        let _ = fs::remove_file(path);
    }
    result?;
    #[cfg(target_os = "macos")]
    drop(dns);
    status(session, "stopped", None, parent)?;
    Ok(())
}

#[cfg(unix)]
pub(crate) fn root_directory(path: &Path, mode: u32) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => ensure!(
            metadata.uid() == 0 && metadata.is_dir(),
            "TUN 目录的所有权或类型无效：{}",
            path.display()
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => fs::create_dir(path)?,
        Err(error) => return Err(error.into()),
    }
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(())
}
#[cfg(unix)]
fn open_regular(path: &Path, owner: Option<u32>) -> Result<fs::File> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file() && owner.is_none_or(|uid| metadata.uid() == uid),
        "文件类型或所有权无效：{}",
        path.display()
    );
    Ok(file)
}
#[cfg(unix)]
fn copy_regular(source: &Path, target: &Path, owner: Option<u32>) -> Result<()> {
    let mut input = open_regular(source, owner)?;
    let temporary = target.with_file_name(format!(".copy-{}", Uuid::new_v4()));
    let result = (|| {
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        io::copy(&mut input, &mut output)?;
        // Keep the source age so the core refreshes providers on their real schedule.
        output.set_modified(input.metadata()?.modified()?)?;
        fs::rename(&temporary, target)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}
#[cfg(unix)]
fn copy_data(source: &Path, destination: &Path, owner: u32) -> Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)?;
        ensure!(
            !metadata.file_type().is_symlink() && metadata.uid() == owner,
            "数据目录存在符号链接或所有权不符。"
        );
        let target = destination.join(entry.file_name());
        if metadata.is_dir() {
            root_directory(&target, 0o700)?;
            copy_data(&path, &target, owner)?;
        } else {
            // The status change time moves whenever a file is written or replaced, even when
            // its mtime is preserved or set back. Keep a root copy written after the source
            // last changed: either our copy or the root core's own refresh of it.
            let unchanged = fs::symlink_metadata(&target).ok().is_some_and(|dest| {
                dest.is_file()
                    && dest.uid() == 0
                    && (metadata.ctime(), metadata.ctime_nsec())
                        <= (dest.ctime(), dest.ctime_nsec())
            });
            if !unchanged {
                copy_regular(&path, &target, Some(owner))?;
            }
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
use macos_dns::SessionDns;
#[cfg(target_os = "macos")]
mod macos_dns {
    use anyhow::{Result, ensure};
    use core_foundation::{
        array::CFArray,
        base::{CFRelease, TCFType},
        boolean::CFBoolean,
        dictionary::CFDictionary,
        number::CFNumber,
        string::CFString,
    };
    use std::{ffi::c_void, ptr};

    type DynamicStore = *const c_void;
    #[link(name = "SystemConfiguration", kind = "framework")]
    unsafe extern "C" {
        static kSCDynamicStoreUseSessionKeys: *const c_void;
        fn SCDynamicStoreCreateWithOptions(
            allocator: *const c_void,
            name: *const c_void,
            options: *const c_void,
            callback: *const c_void,
            context: *mut c_void,
        ) -> DynamicStore;
        fn SCDynamicStoreSetValue(
            store: DynamicStore,
            key: *const c_void,
            value: *const c_void,
        ) -> u8;
        fn SCDynamicStoreRemoveValue(store: DynamicStore, key: *const c_void) -> u8;
    }
    pub struct SessionDns {
        store: DynamicStore,
        key: CFString,
    }
    impl SessionDns {
        pub fn new(id: &str, port: u16) -> Result<Self> {
            let session_key =
                unsafe { CFString::wrap_under_get_rule(kSCDynamicStoreUseSessionKeys.cast()) };
            let options = CFDictionary::from_CFType_pairs(&[(
                session_key.as_CFType(),
                CFBoolean::true_value().as_CFType(),
            )]);
            let name = CFString::new("FlowBar Rust TUN DNS");
            let store = unsafe {
                SCDynamicStoreCreateWithOptions(
                    ptr::null(),
                    name.as_CFTypeRef(),
                    options.as_CFTypeRef(),
                    ptr::null(),
                    ptr::null_mut(),
                )
            };
            ensure!(!store.is_null(), "无法创建临时 DNS 会话");
            let result = Self {
                store,
                key: CFString::new(&format!("State:/Network/Service/FlowBar-{id}/DNS")),
            };
            let addresses = CFArray::from_CFTypes(&[CFString::new("127.0.0.1")]);
            let domains = CFArray::from_CFTypes(&[CFString::new("")]);
            let orders = CFArray::from_CFTypes(&[CFNumber::from(1)]);
            let values = [
                ("ServerAddresses", addresses.as_CFType()),
                ("ServerPort", CFNumber::from(i32::from(port)).as_CFType()),
                ("SupplementalMatchDomains", domains.as_CFType()),
                ("SupplementalMatchOrders", orders.as_CFType()),
                (
                    "SupplementalMatchDomainsNoSearch",
                    CFNumber::from(1).as_CFType(),
                ),
                ("SearchOrder", CFNumber::from(1).as_CFType()),
            ];
            let pairs: Vec<_> = values
                .into_iter()
                .map(|(key, value)| (CFString::new(key).as_CFType(), value))
                .collect();
            let dictionary = CFDictionary::from_CFType_pairs(&pairs);
            ensure!(
                unsafe {
                    SCDynamicStoreSetValue(
                        store,
                        result.key.as_CFTypeRef(),
                        dictionary.as_CFTypeRef(),
                    )
                } != 0,
                "无法设置临时 TUN DNS"
            );
            Ok(result)
        }
    }
    impl Drop for SessionDns {
        fn drop(&mut self) {
            unsafe {
                SCDynamicStoreRemoveValue(self.store, self.key.as_CFTypeRef());
                CFRelease(self.store);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn controller_availability_alone_does_not_mean_tun_is_running() {
        use serde_json::json;
        let off = json!({"tun":{"enable":false}});
        let on = json!({"tun":{"enable":true}});
        assert!(!controller_ready(&json!({}), true));
        assert!(!controller_ready(&off, true));
        assert!(controller_ready(&off, false));
        assert!(controller_ready(&on, true));
        assert!(!controller_ready(&on, false));
    }

    fn sleeper(program: &Path) -> process::ManagedChild {
        let mut command = Command::new(program);
        #[cfg(unix)]
        command.arg("30");
        #[cfg(windows)]
        command.args(["-n", "30", "127.0.0.1"]);
        process::ManagedChild::new(command.stdout(Stdio::null()).spawn().unwrap())
    }
    #[cfg(unix)]
    const SLEEP: &str = "/bin/sleep";
    #[cfg(windows)]
    const SLEEP: &str = "ping";
    /// A process that another thread reaps, as a supervisor reaps its core.
    fn reaped() -> u32 {
        let mut child = sleeper(Path::new(SLEEP));
        let pid = child.0.id();
        thread::spawn(move || {
            let _ = child.0.wait();
        });
        pid
    }

    #[test]
    fn rejects_ports_owned_by_another_listener() {
        let tcp = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = tcp.local_addr().unwrap().port();
        let message = check_port("代理", port, true).unwrap_err().to_string();
        assert!(message.contains("TCP") && message.contains(&port.to_string()));
        let udp = std::net::UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let port = udp.local_addr().unwrap().port();
        assert!(
            check_port("DNS", port, true)
                .unwrap_err()
                .to_string()
                .contains("UDP")
        );
    }

    #[test]
    fn stops_cores_left_by_this_or_an_exited_flowbar() {
        let sessions = tempfile::tempdir().unwrap();
        let ours = std::process::id();
        let other = sleeper(Path::new(SLEEP));
        let exited = {
            let mut child = sleeper(Path::new(SLEEP));
            child.stop();
            child.0.id()
        };
        let session = |name: &str, state: &str, parent: Option<u32>| {
            let path = sessions.path().join(name);
            fs::create_dir(&path).unwrap();
            let pid = reaped();
            let status = Status {
                state: state.into(),
                core_pid: Some(pid),
                parent,
            };
            fs::write(
                path.join("status.json"),
                serde_json::to_vec(&status).unwrap(),
            )
            .unwrap();
            pid
        };
        let left = [
            // Written by FlowBar 0.7.0 or earlier.
            session("legacy", "running", None),
            session("same", "running", Some(ours)),
            session("exited", "running", Some(exited)),
        ];
        let kept = [
            session("current", "running", Some(ours)),
            session("other", "running", Some(other.0.id())),
            session("stopped", "stopped", None),
        ];
        let logs = tempfile::tempdir().unwrap();
        let mut log = fs::File::create(logs.path().join("core.log")).unwrap();
        stop_leftovers(sessions.path(), "current", ours, &mut log, |_, _| true);
        assert!(left.iter().all(|&pid| !process::alive(pid)));
        assert!(kept.iter().all(|&pid| process::alive(pid)));
        let text = fs::read_to_string(logs.path().join("core.log")).unwrap();
        assert!(left.iter().all(|pid| text.contains(&format!("PID {pid}"))));
        for pid in kept {
            process::kill(pid);
            assert!(process::wait_exit(pid, Duration::from_secs(5)));
        }
        // An unrelated process is never stopped.
        let session = sessions.path().join("legacy");
        let pid = reaped();
        status(&session, "running", Some(pid), exited).unwrap();
        stop_leftovers(sessions.path(), "current", ours, &mut log, |_, _| false);
        assert!(process::alive(pid));
        process::kill(pid);
    }

    #[cfg(unix)]
    #[test]
    fn recognises_a_session_core_even_after_its_program_is_removed() {
        let session = tempfile::tempdir().unwrap();
        let copy = session.path().join(CORE);
        fs::copy(SLEEP, &copy).unwrap();
        let mut core = sleeper(&copy);
        let pid = core.0.id();
        assert!(is_core(pid) && runs_session_core(pid, session.path()));
        assert!(!runs_session_core(pid, tempfile::tempdir().unwrap().path()));
        let mut other = sleeper(Path::new(SLEEP));
        assert!(!is_core(other.0.id()) && !runs_session_core(other.0.id(), session.path()));
        other.stop();
        fs::remove_file(&copy).unwrap();
        #[cfg(target_os = "linux")]
        assert!(is_core(pid));
        assert!(!runs_session_core(pid, session.path()));
        core.stop();
    }
}
