// A tray app has no console window; command-line use attaches to the caller's console.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod api;
mod config;
mod engine;
mod geo;
mod logging;
#[cfg(target_os = "macos")]
mod privileged;
mod process;
mod routing;
mod subscription;
mod supervisor;
mod ui;
mod update;

use anyhow::{Context, Result, bail};
use std::{
    fs,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(target_os = "macos")]
const TOOLKIT: &str = "native AppKit";
#[cfg(windows)]
const TOOLKIT: &str = "native Win32";
#[cfg(target_os = "linux")]
const TOOLKIT: &str = "GTK 4";

fn entry() -> Result<()> {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    if arguments
        .first()
        .is_some_and(|a| !ui::ARGUMENTS.contains(&a.as_str()))
    {
        console::attach();
    }
    match arguments.first().map(String::as_str) {
        #[cfg(target_os = "macos")]
        Some("--install-tun-helper") if arguments.len() == 2 => {
            privileged::install(arguments[1].parse()?)?
        }
        #[cfg(target_os = "macos")]
        Some("--tun-helper") if arguments.len() == 2 => privileged::serve(arguments[1].parse()?)?,
        #[cfg(target_os = "macos")]
        Some("--tun-helper-smoke") => privileged::smoke()?,
        Some("--version") => println!(
            "FlowBar {} (Rust, {TOOLKIT}, rill)",
            env!("CARGO_PKG_VERSION")
        ),
        #[cfg(unix)]
        Some("--tun-launch") if arguments.len() == 4 => {
            supervisor::root_launch(arguments[1].parse()?, arguments[2].parse()?, &arguments[3])?
        }
        #[cfg(unix)]
        Some("--tun-supervise") if arguments.len() == 4 => {
            supervisor::root_main(arguments[1].parse()?, arguments[2].parse()?, &arguments[3])?
        }
        #[cfg(windows)]
        Some("--tun-launch") if arguments.len() == 3 => {
            supervisor::root_launch(arguments[1].parse()?, Path::new(&arguments[2]))?
        }
        #[cfg(windows)]
        Some("--tun-supervise") if arguments.len() == 3 => {
            supervisor::root_main(arguments[1].parse()?, Path::new(&arguments[2]))?
        }
        Some("--user-supervise") if arguments.len() == 3 => {
            supervisor::user_main(arguments[1].parse()?, &arguments[2])?
        }
        Some("--import") if arguments.len() >= 2 => {
            let settings = config::import_profile(
                Path::new(&arguments[1]),
                arguments.get(2).map(String::as_str),
            )?;
            let summary = config::summary(&fs::read_to_string(config::profile_path(
                &settings.profile_name,
            ))?)?;
            println!(
                "已导入 {}：{} 个节点，{} 个策略组，{} 条规则。",
                settings.profile_name, summary.proxies, summary.groups, summary.rules
            );
        }
        Some("--render") if arguments.len() >= 3 => {
            let mut settings = config::Settings {
                tun: arguments.iter().any(|s| s == "--tun"),
                ..config::Settings::default()
            };
            if arguments[3..].iter().any(|arg| arg == "--enhanced") {
                settings
                    .routing
                    .entry(settings.profile_name.clone())
                    .or_default()
                    .mode = routing::Mode::Enhanced;
            }
            let yaml = config::runtime(
                &fs::read_to_string(&arguments[1])?,
                &settings,
                "flowbar-local-smoke-test-token",
            )?;
            config::private_write(Path::new(&arguments[2]), yaml.as_bytes())?;
            println!("运行配置已生成；TUN={}。", settings.tun);
        }
        Some("--check-update") => match update::check(None)? {
            update::Check::Available(release) => {
                println!("可以更新到 {}：{}", release.version(), release.html_url)
            }
            update::Check::PageOnly(version) => println!(
                "已发布 {version}，暂时无法获取安装包信息。发布页 {}",
                update::release_page(&version)
            ),
            update::Check::Current => println!("已是最新版本（{}）。", update::CURRENT),
            update::Check::Unavailable => bail!(update::UNAVAILABLE),
        },
        Some("--login-status") => println!("{:?}", ui::login_status()),
        Some("--engine-smoke") => engine_smoke()?,
        // The new version after an in-app update, started by the old one.
        #[cfg(not(target_os = "macos"))]
        Some("--updated") if arguments.len() == 3 => {
            update::finish(arguments[1].parse()?, Path::new(&arguments[2]));
            ui::run()?
        }
        Some(value) if value.starts_with("--") && !ui::ARGUMENTS.contains(&value) => {
            bail!("未知参数或参数数量无效")
        }
        _ => ui::run()?,
    }
    Ok(())
}

// rill binds both protocols for the mixed and DNS listeners. A free TCP
// port alone can still be reserved for UDP on Windows.
fn smoke_ports<const N: usize>() -> Result<[u16; N]> {
    let mut ports = [0; N];
    let mut sockets = Vec::with_capacity(N);
    for port in &mut ports {
        let (tcp, udp) = (0..100)
            .find_map(|_| {
                let tcp = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
                let udp = std::net::UdpSocket::bind(tcp.local_addr().ok()?).ok()?;
                Some((tcp, udp))
            })
            .context("找不到同时可用的 TCP 和 UDP 测试端口")?;
        *port = tcp.local_addr()?.port();
        sockets.push((tcp, udp));
    }
    Ok(ports)
}

fn engine_smoke() -> Result<()> {
    let [proxy_port, controller_port, dns_port] = smoke_ports()?;
    let settings = config::Settings {
        tun: false,
        proxy_port,
        controller_port,
        dns_port,
        ..config::Settings::load()
    };
    let (sender, receiver) = std::sync::mpsc::channel();
    let run = engine::start(
        settings,
        Arc::new(move |event| {
            let _ = sender.send(event);
        }),
    )?;
    struct Stop(Arc<engine::Run>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }
    let _cleanup = Stop(run.clone());
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut connected = false;
    loop {
        let event = receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .context("进程管理测试超时")?;
        match event {
            engine::Event::Progress(_, message) => println!("INFO {message}"),
            engine::Event::Ready(_, groups, _) => {
                let live = run.groups()?;
                for (name, choice) in &run.settings.selections {
                    if engine::selectable(&groups, name, choice)
                        && !live.iter().any(|g| g.name == *name && g.current == *choice)
                    {
                        bail!("内核没有恢复已保存的节点选择");
                    }
                }
                println!("PASS Rust engine started, {} strategy groups", groups.len());
                connected = true;
                run.cancel();
            }
            engine::Event::Stopped(_) if connected => {
                println!(
                    "PASS Rust engine stopped and reaped its supervisor/core; TUN stayed disabled"
                );
                return Ok(());
            }
            engine::Event::Failed(_, message) | engine::Event::Error(_, message) => bail!(message),
            engine::Event::Stopped(_) => bail!("内核启动前退出"),
            _ => {}
        }
    }
}

fn main() {
    if let Err(error) = entry() {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}

/// A GUI-subsystem program has no standard output of its own on Windows.
#[cfg(windows)]
mod console {
    use windows_sys::Win32::{
        Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{CreateFileW, FILE_SHARE_WRITE, OPEN_EXISTING},
        System::Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE,
            STD_OUTPUT_HANDLE, SetStdHandle,
        },
    };
    /// Prints to the console of the command prompt that started us, unless output is
    /// already redirected, for example to a pipe of the update check.
    pub fn attach() {
        unsafe {
            let output = GetStdHandle(STD_OUTPUT_HANDLE);
            if !(output.is_null() || output == INVALID_HANDLE_VALUE)
                || AttachConsole(ATTACH_PARENT_PROCESS) == 0
            {
                return;
            }
            let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
            let console = CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            );
            if console != INVALID_HANDLE_VALUE {
                SetStdHandle(STD_OUTPUT_HANDLE, console);
                SetStdHandle(STD_ERROR_HANDLE, console);
            }
        }
    }
}
