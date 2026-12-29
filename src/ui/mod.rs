//! State and behaviour shared by the native front ends: an AppKit menu bar app on macOS,
//! a Win32 tray app on Windows and a GTK app with a StatusNotifierItem on Linux. Each front
//! end implements [`Shell`] and forwards its menu and window actions to [`App`].

mod groups;
#[cfg(not(target_os = "macos"))]
mod icon;
mod plans;
use groups::GroupMenu;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
use linux as sys;
#[cfg(target_os = "macos")]
use macos as sys;
#[cfg(windows)]
use windows as sys;

use crate::{
    api::Group,
    config::{self, Settings},
    engine::{self, Emit, Event, Run},
    subscription::{self, Download, Subscription},
    update::{self, Release},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    thread,
    time::{Duration, SystemTime},
};

pub use sys::run;

const UPDATE_INTERVAL: Duration = Duration::from_secs(24 * 3600);
/// Arguments the interface itself understands.
pub const ARGUMENTS: &[&str] = &[
    "--show-settings",
    "--snapshot",
    "--no-autoconnect",
    "--ui-smoke",
    "--autostart",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Stopped,
    Starting,
    Running,
    Stopping,
    Failed,
}
pub enum Update {
    Idle,
    Unavailable,
    Checking,
    Available(Release),
    Downloading(Release),
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Action {
    Connect,
    Reconnect,
    Settings,
    Import,
    /// Asks whether to import a file or a subscription link, for the settings window.
    ImportChoice,
    /// Imports a profile from a subscription link the user enters.
    Subscribe,
    /// Downloads every subscription again now.
    UpdateSubscriptions,
    Reveal,
    Quit,
    Tun,
    Ipv6,
    Auto,
    Login,
    Logs,
    Data,
    CheckUpdate,
    InstallUpdate,
    AutoUpdate,
    Mode(String),
    Routing(plans::Command),
    Select(String, String),
    /// Makes another imported profile active.
    Profile(String),
    RemoveProfile,
    /// Tests the latency of a group's members.
    Delay(String),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Login {
    Disabled,
    Enabled,
    /// macOS only: registered, but waiting for approval in System Settings.
    RequiresApproval,
}
pub fn login_status() -> Login {
    sys::login_status()
}

/// A status menu entry. Items with `checked: None` are plain commands; the others show
/// whether an option or a choice is selected.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Item {
        title: String,
        /// Text at the right edge, such as a node's latency.
        detail: Option<String>,
        action: Option<Action>,
        enabled: bool,
        checked: Option<bool>,
    },
    Menu {
        title: String,
        entries: Vec<Entry>,
        /// The 策略组与节点 submenu, which a front end may refresh while it is open.
        #[cfg_attr(target_os = "linux", allow(dead_code))]
        groups: bool,
    },
    Separator,
}
fn item(title: &str, action: Option<Action>, enabled: bool, checked: Option<bool>) -> Entry {
    Entry::Item {
        title: title.into(),
        detail: None,
        action,
        enabled,
        checked,
    }
}

/// What the settings window shows.
pub struct View {
    pub imported: bool,
    /// The settings window's profile list, the active profile's position in it, and whether
    /// another one can be chosen now. Without profiles it holds a disabled placeholder.
    pub profiles: Vec<String>,
    pub profile_index: Option<usize>,
    pub switchable: bool,
    pub stats: String,
    /// Import, TUN and the ports can change only while stopped.
    pub editable: bool,
    pub tun: bool,
    pub tun_hint: &'static str,
    pub ports: [u16; 3],
    #[cfg_attr(windows, allow(dead_code))]
    pub ports_hint: Option<&'static str>,
    pub login: Login,
    pub auto_connect: bool,
    pub login_hint: &'static str,
    pub auto_update: bool,
    pub update_title: String,
    pub update_enabled: bool,
    pub phase: Phase,
    pub message: String,
    pub logs: bool,
    pub start_title: &'static str,
    pub start_enabled: bool,
}
/// Values entered in the settings window.
pub struct Form {
    pub tun: bool,
    pub auto_connect: bool,
    pub auto_update: bool,
    pub ports: Vec<String>,
}

/// What a front end provides. Methods run on the UI thread and must not hold a borrow of
/// the front end's own state while calling back into [`App`], which may show a modal alert.
pub trait Shell {
    /// Shows the state in the status item and, when open, in the settings window.
    fn render(&self);
    /// Opens the settings window if needed and brings it to the front.
    fn show_settings(&self);
    fn close_settings(&self);
    fn settings_open(&self) -> bool;
    /// The settings window's values, while it is open.
    fn form(&self) -> Option<Form>;
    fn choose_profile(&self) -> Option<PathBuf>;
    /// Asks for one line of text, such as a subscription link; `None` when cancelled.
    fn ask_text(&self, title: &str, message: &str, placeholder: &str) -> Option<String>;
    /// Shows a modal message and returns the index of the clicked button; without
    /// buttons it offers a single OK. A dismissed alert returns `buttons.len()`.
    fn alert(&self, title: &str, message: &str, buttons: &[&str]) -> usize;
    /// The groups or their latencies changed while the status menu may be open; the status
    /// item's menu shows them, but the settings window does not.
    fn groups_changed(&self) {}
    /// Exercise the native latency control in the isolated UI smoke test.
    fn smoke_delay(&self, _group: &str) -> bool {
        false
    }
    /// Check the native widgets during the isolated cross-platform UI smoke test.
    fn verify_smoke_render(&self) {}
    /// Sends [`update::Event::Due`] after ten seconds and then hourly.
    fn schedule_updates(&self);
    fn snapshot(&self, _path: &Path) {}
    fn quit(&self);
}

struct DelayTest {
    group: String,
    revision: u64,
    members: std::collections::HashSet<String>,
}

pub struct Ui {
    pub settings: Settings,
    pub phase: Phase,
    pub message: String,
    pub groups: Vec<Group>,
    /// Imported profile names, read at launch and after an import or removal.
    pub profiles: Vec<String>,
    /// Latencies from the last tests, in milliseconds; `None` for a node that failed.
    pub delays: HashMap<String, Option<u16>>,
    /// Only one group test at a time: several groups can share hundreds of nodes.
    testing: Option<DelayTest>,
    /// A new subscription link is downloading.
    subscribing: bool,
    /// Profiles whose subscription is downloading.
    updating: HashMap<String, uuid::Uuid>,
    /// The active profile's subscription brought a new copy that the running connection
    /// does not use yet.
    stale: bool,
    /// Connect again once the connection has stopped, after switching profiles.
    reconnect: bool,
    pub run: Option<Arc<Run>>,
    log: Option<PathBuf>,
    /// Profile counts, parsed when the settings window opens and after an import, not on every render.
    summary: Option<String>,
    refreshing: bool,
    /// Discard a refresh that started before a successful selection or latency test.
    group_revision: u64,
    pub operation: bool,
    update: Update,
    /// Version an automatic check has already offered in this launch.
    announced: Option<String>,
    checked: Option<SystemTime>,
    smoke_step: Option<u8>,
}
impl Ui {
    /// Menu actions are available while no connection change or menu operation is pending.
    fn menu_enabled(&self) -> bool {
        !matches!(self.phase, Phase::Starting | Phase::Stopping) && !self.operation
    }
    fn connection_button(&self) -> (&'static str, bool) {
        match self.phase {
            Phase::Starting => ("取消连接", true),
            Phase::Stopping => ("正在停止…", false),
            Phase::Running => ("停止连接", !self.operation),
            _ => (
                "启动连接",
                !self.subscribing && self.profiles.contains(&self.settings.profile_name),
            ),
        }
    }

    fn replace_groups(&mut self, groups: Vec<Group>) {
        self.group_revision += 1;
        // Provider updates may remove nodes, or change the exit behind a group.
        let members: std::collections::HashSet<_> =
            groups.iter().flat_map(|g| &g.choices).collect();
        self.delays.retain(|name, _| members.contains(name));
        for group in self.groups.iter().chain(&groups) {
            self.delays.remove(&group.name);
        }
        self.groups = groups;
    }

    fn record_delays(&mut self, test: DelayTest, delays: std::collections::BTreeMap<String, u16>) {
        let selection_changed = test.revision != self.group_revision;
        let Some(target) = self.groups.iter().find(|g| g.name == test.group) else {
            return;
        };
        for choice in &target.choices {
            if !test.members.contains(choice)
                || (selection_changed && self.groups.iter().any(|g| &g.name == choice))
            {
                continue;
            }
            self.delays
                .insert(choice.clone(), delays.get(choice).copied());
        }
    }

    fn selection_changed(&mut self, group: String, choice: String) {
        self.group_revision += 1;
        self.operation = false;
        if let Some(item) = self.groups.iter_mut().find(|g| g.name == group) {
            item.current.clone_from(&choice);
        }
        self.settings.selections.insert(group, choice);
        // A selector can be an option in any number of parent groups. Their old
        // measurements may now describe a different exit. Keep node measurements.
        for item in &self.groups {
            self.delays.remove(&item.name);
        }
    }

    /// Forgets the state of a connection that has ended.
    fn end_run(&mut self) {
        self.log = self.run.as_ref().map(|r| r.log());
        self.run = None;
        self.groups.clear();
        self.delays.clear();
        self.testing = None;
        self.refreshing = false;
        self.operation = false;
        self.stale = false;
    }
}
impl Default for Ui {
    fn default() -> Self {
        Self {
            settings: Settings::load(),
            phase: Phase::Stopped,
            message: "已停止".into(),
            groups: vec![],
            profiles: config::profiles(),
            delays: HashMap::new(),
            testing: None,
            subscribing: false,
            updating: HashMap::new(),
            stale: false,
            reconnect: false,
            run: None,
            log: None,
            summary: None,
            refreshing: false,
            group_revision: 0,
            operation: false,
            update: Update::Idle,
            announced: None,
            checked: None,
            smoke_step: std::env::args().any(|a| a == "--ui-smoke").then_some(0),
        }
    }
}

pub struct App {
    summaries: RefCell<HashMap<String, (ProfileStamp, config::Summary)>>,
    pub ui: RefCell<Ui>,
    receiver: mpsc::Receiver<Event>,
    pub emit: Emit,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    committing: Cell<bool>,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    reset_ports: Cell<bool>,
}
impl App {
    /// `wake` runs on the sending thread and must schedule [`App::drain`] on the UI thread.
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (sender, receiver) = mpsc::channel();
        let emit: Emit = Arc::new(move |event| {
            if sender.send(event).is_ok() {
                wake();
            }
        });
        Self {
            ui: RefCell::new(Ui::default()),
            summaries: RefCell::default(),
            receiver,
            emit,
            committing: Cell::new(false),
            reset_ports: Cell::new(false),
        }
    }
    /// Runs once the front end has created its status item.
    pub fn launch(&self, shell: &dyn Shell) {
        shell.render();
        let arguments: Vec<_> = std::env::args().collect();
        if arguments.iter().any(|a| a == "--ui-smoke") {
            shell.show_settings();
            let check = (|| -> Result<()> {
                if std::env::var_os("FLOWBAR_TEST_LOGIN").is_some() {
                    login_roundtrip()?;
                }
                self.act(shell, Action::Auto)?;
                self.act(shell, Action::Auto)?;
                self.act(shell, Action::Tun)?;
                self.act(shell, Action::Tun)?;
                ensure!(!self.ui.borrow().settings.tun, "UI 测试必须保持 TUN 关闭");
                self.connect(shell)?;
                // Cancel before the UI can receive Ready, then start a new session.
                self.ui.borrow_mut().reconnect = true;
                self.connect(shell)
            })();
            if let Err(error) = check {
                eprintln!("FAIL Rust UI smoke: {error:#}");
                std::process::exit(1);
            }
            return;
        }
        let snapshot = arguments.iter().position(|a| a == "--snapshot");
        if snapshot.is_some()
            || arguments.iter().any(|a| a == "--show-settings")
            || !config::profile_path(&self.ui.borrow().settings.profile_name).exists()
        {
            shell.show_settings();
        }
        if let Some(path) = snapshot.and_then(|index| arguments.get(index + 1)) {
            shell.snapshot(Path::new(path));
        }
        if snapshot.is_none() {
            shell.schedule_updates();
        }
        let auto_connect = self.ui.borrow().settings.auto_connect;
        if auto_connect
            && snapshot.is_none()
            && self.ui.borrow().connection_button().1
            && !arguments.iter().any(|a| a == "--no-autoconnect")
        {
            if let Err(error) = self.connect(shell) {
                self.error(shell, &error.to_string());
            }
        }
    }
    /// Stops the connection when the app quits.
    pub fn stop(&self) {
        if let Some(run) = &self.ui.borrow().run {
            run.cancel();
        }
    }
    pub fn stopped(&self) -> bool {
        matches!(self.ui.borrow().phase, Phase::Stopped | Phase::Failed)
    }
    /// Reloads profiles and counts when the settings window opens or regains focus.
    pub fn load_summary(&self) {
        let mut ui = self.ui.borrow_mut();
        ui.profiles = config::profiles();
        self.summaries
            .borrow_mut()
            .retain(|name, _| ui.profiles.contains(name));
        ui.summary = self
            .profile_summary(&ui.settings.profile_name)
            .map(|s| s.to_string());
    }
    /// Whether the settings window should overwrite its port fields even while one is being
    /// edited, after a failed save. Only that window's render may take it.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn take_reset_ports(&self) -> bool {
        self.reset_ports.take()
    }

    /// Runs an action and shows its error, if any.
    pub fn perform(&self, shell: &dyn Shell, action: Action) {
        if let Some(run) = &self.ui.borrow().run {
            run.diagnostic(format!("UI action: {action:?}"));
        }
        if let Err(error) = self.act(shell, action) {
            self.error(shell, &error.to_string());
            shell.render();
        }
    }
    pub fn act(&self, shell: &dyn Shell, action: Action) -> Result<()> {
        match action {
            Action::Connect => self.connect(shell)?,
            Action::Reconnect => {
                if self.ui.borrow().phase == Phase::Running {
                    self.ui.borrow_mut().reconnect = true;
                    self.connect(shell)?;
                }
            }
            Action::Settings => shell.show_settings(),
            Action::Import => self.import(shell)?,
            Action::ImportChoice => {
                ensure!(self.stopped(), "请先停止连接，再导入配置。");
                match shell.alert(
                    "导入配置",
                    "可以导入本机的 rill / mihomo YAML 文件，或者粘贴订阅链接。订阅会自动更新。",
                    &["选择 YAML 文件…", "从订阅链接导入…", "取消"],
                ) {
                    0 => self.import(shell)?,
                    1 => self.subscribe(shell)?,
                    _ => {}
                }
            }
            Action::Subscribe => self.subscribe(shell)?,
            Action::UpdateSubscriptions => self.update_subscriptions(shell, true),
            Action::Reveal => {
                let path = config::profile_path(&self.ui.borrow().settings.profile_name);
                sys::open(&path, true)
            }
            Action::Quit => shell.quit(),
            Action::Login => sys::toggle_login()?,
            Action::Logs => {
                let ui = self.ui.borrow();
                let path = ui.run.as_ref().map(|r| r.log()).or_else(|| ui.log.clone());
                if let Some(path) = path {
                    if path.exists() {
                        sys::open(&path, false);
                    }
                }
            }
            Action::Data => {
                config::private_dir(&config::home())?;
                sys::open(&config::home(), false);
            }
            Action::CheckUpdate => self.check_update(shell, true),
            Action::InstallUpdate => {
                let release = match &self.ui.borrow().update {
                    Update::Available(release) => Some(release.clone()),
                    _ => None,
                };
                if let Some(release) = release {
                    self.offer_update(shell, &release);
                }
            }
            Action::Tun | Action::Ipv6 | Action::Auto | Action::AutoUpdate => {
                if matches!(action, Action::Tun | Action::Ipv6) {
                    ensure!(self.stopped(), "请先停止连接，再修改网络设置。");
                }
                let mut updated = self.ui.borrow().settings.clone();
                match action {
                    Action::Tun => updated.tun = !updated.tun,
                    Action::Ipv6 => updated.ipv6 = !updated.ipv6,
                    Action::Auto => updated.auto_connect = !updated.auto_connect,
                    _ => updated.auto_update = !updated.auto_update,
                }
                updated.save()?;
                self.ui.borrow_mut().settings = updated;
            }
            Action::Routing(command) => self.routing(shell, command)?,
            Action::Mode(mode) => {
                ensure!(self.ui.borrow().menu_enabled(), "连接正在处理中。");
                let run = self.ui.borrow().run.clone();
                if let Some(run) = run {
                    let emit = self.emit.clone();
                    self.ui.borrow_mut().operation = true;
                    thread::spawn(move || {
                        match run
                            .api
                            .request("PATCH", "/configs", Some(json!({"mode":mode})))
                        {
                            Ok(_) => emit(Event::Mode(run.id.clone(), mode)),
                            Err(e) => emit(Event::Error(run.id.clone(), e.to_string())),
                        }
                    });
                } else {
                    let mut settings = self.ui.borrow().settings.clone();
                    settings.mode = mode;
                    settings.save()?;
                    self.ui.borrow_mut().settings = settings;
                }
            }
            Action::Select(group, choice) => {
                {
                    let ui = self.ui.borrow();
                    if !ui.menu_enabled()
                        || ui.phase != Phase::Running
                        || !engine::selectable(&ui.groups, &group, &choice)
                    {
                        return Ok(());
                    }
                }
                let run = self.ui.borrow().run.clone();
                if let Some(run) = run {
                    let emit = self.emit.clone();
                    self.ui.borrow_mut().operation = true;
                    thread::spawn(move || match run.api.select(&group, &choice) {
                        Ok(()) => emit(Event::Selection(run.id.clone(), group, choice)),
                        Err(error) => emit(Event::Error(run.id.clone(), error.to_string())),
                    });
                }
            }
            Action::Profile(name) => self.switch_profile(shell, &name)?,
            Action::RemoveProfile => self.remove_profile(shell)?,
            Action::Delay(group) => {
                let run = {
                    let mut ui = self.ui.borrow_mut();
                    match ui.run.clone() {
                        Some(run)
                            if ui.phase == Phase::Running
                                && ui.menu_enabled()
                                && ui.testing.is_none() =>
                        {
                            let Some(target) = ui.groups.iter().find(|g| g.name == group) else {
                                return Ok(());
                            };
                            ui.testing = Some(DelayTest {
                                group: group.clone(),
                                revision: ui.group_revision,
                                members: target.choices.iter().cloned().collect(),
                            });
                            Some(run)
                        }
                        _ => None,
                    }
                };
                if let Some(run) = run {
                    shell.groups_changed();
                    let emit = self.emit.clone();
                    thread::spawn(move || {
                        let started = std::time::Instant::now();
                        run.diagnostic(format!("latency test started: group={group:?}"));
                        let local;
                        let url = if std::env::args().any(|arg| arg == "--ui-smoke") {
                            local = format!("http://127.0.0.1:{}/version", run.api.port);
                            &local
                        } else {
                            crate::api::DELAY_URL
                        };
                        let delays = run.api.group_delay(&group, url).map_err(|e| e.to_string());
                        let result = delays.as_ref().map(|values| values.len());
                        run.diagnostic(format!(
                            "latency test finished in {} ms: group={group:?} passed={result:?}",
                            started.elapsed().as_millis()
                        ));
                        emit(Event::Delays(run.id.clone(), group, delays));
                    });
                }
            }
        }
        shell.render();
        Ok(())
    }
    /// Makes another imported profile active; a running connection restarts with it.
    fn switch_profile(&self, shell: &dyn Shell, name: &str) -> Result<()> {
        let running = {
            let ui = self.ui.borrow();
            ensure!(ui.menu_enabled(), "连接正在处理中。");
            if ui.settings.profile_name == name || !ui.profiles.iter().any(|p| p == name) {
                return Ok(());
            }
            ui.phase == Phase::Running
        };
        let summary = self
            .profile_summary(name)
            .context("配置已删除或内容无效，已保留当前连接。")?;
        let mut settings = self.ui.borrow().settings.clone();
        settings.switch_profile(name);
        settings.save()?;
        {
            let mut ui = self.ui.borrow_mut();
            ui.summary = Some(summary.to_string());
            ui.settings = settings;
            ui.reconnect = running;
        }
        if running {
            self.connect(shell)?;
        }
        Ok(())
    }
    fn remove_profile(&self, shell: &dyn Shell) -> Result<()> {
        ensure!(self.stopped(), "请先停止连接，再删除配置。");
        let name = self.ui.borrow().settings.profile_name.clone();
        let choice = shell.alert(
            &format!("删除配置「{name}」？"),
            "将删除 FlowBar 保存的副本、分流方案和节点选择。原来的 YAML 文件不受影响。",
            &["删除", "取消"],
        );
        if choice != 0 {
            return Ok(());
        }
        let mut settings = self.ui.borrow().settings.clone();
        settings.remove_profile()?;
        let mut ui = self.ui.borrow_mut();
        ui.updating.remove(&name);
        ui.profiles = config::profiles();
        ui.summary = self
            .profile_summary(&settings.profile_name)
            .map(|s| s.to_string());
        ui.settings = settings;
        Ok(())
    }
    pub fn connect(&self, shell: &dyn Shell) -> Result<()> {
        if !self.stopped() {
            if self.ui.borrow().phase == Phase::Stopping {
                return Ok(());
            }
            let mut ui = self.ui.borrow_mut();
            if let Some(run) = &ui.run {
                run.cancel();
            }
            ui.phase = Phase::Stopping;
            ui.message = "正在停止…".into();
        } else {
            ensure!(!self.ui.borrow().subscribing, "正在下载订阅，请稍候。");
            self.save_options(shell)?;
            let settings = self.ui.borrow().settings.clone();
            let run = engine::start(settings, self.emit.clone())?;
            let mut ui = self.ui.borrow_mut();
            ui.run = Some(run);
            ui.phase = Phase::Starting;
            ui.message = "正在检查配置…".into();
        }
        shell.groups_changed();
        shell.render();
        Ok(())
    }
    /// Fetches the groups for a status menu that is about to open.
    pub fn refresh_groups(&self) {
        let (run, revision) = {
            let mut ui = self.ui.borrow_mut();
            if ui.phase != Phase::Running || ui.refreshing || ui.operation {
                return;
            }
            let Some(run) = ui.run.clone() else { return };
            ui.refreshing = true;
            (run, ui.group_revision)
        };
        let emit = self.emit.clone();
        thread::spawn(move || {
            let groups = run.groups().unwrap_or_else(|error| {
                run.diagnostic(format!("refresh groups failed: {error:#}"));
                Vec::new()
            });
            emit(Event::Groups(run.id.clone(), revision, groups));
        });
    }
    pub fn drain(&self, shell: &dyn Shell) {
        let events: Vec<_> = self.receiver.try_iter().collect();
        let mut changed = false;
        let mut groups_changed = false;
        let mut refresh = false;
        let mut errors = vec![];
        let mut notices = vec![];
        let mut page_only = None;
        let (mut offer, mut staged, mut due, mut restart) = (None, None, false, false);
        let mut downloads = vec![];
        for event in events {
            let current = self.ui.borrow().run.as_ref().map(|r| r.id.clone());
            let mut error = None;
            let mut handled = true;
            {
                let mut ui = self.ui.borrow_mut();
                match event {
                    Event::Progress(id, message)
                        if current.as_deref() == Some(&id) && ui.phase == Phase::Starting =>
                    {
                        ui.message = message
                    }
                    Event::Ready(id, groups, obsolete)
                        if current.as_deref() == Some(&id) && ui.phase == Phase::Starting =>
                    {
                        if !obsolete.is_empty() {
                            for name in obsolete {
                                ui.settings.selections.remove(&name);
                            }
                            error = ui.settings.save().err();
                        }
                        ui.groups = groups;
                        groups_changed = true;
                        ui.phase = Phase::Running;
                        ui.message = if ui.settings.tun {
                            "TUN 已连接"
                        } else {
                            "本地代理已启动"
                        }
                        .into();
                    }
                    Event::Stopped(id) if current.as_deref() == Some(&id) => {
                        ui.end_run();
                        groups_changed = true;
                        ui.phase = Phase::Stopped;
                        ui.message = "已停止".into();
                        restart = std::mem::take(&mut ui.reconnect);
                    }
                    Event::Failed(id, message) if current.as_deref() == Some(&id) => {
                        ui.end_run();
                        groups_changed = true;
                        ui.reconnect = false;
                        ui.phase = Phase::Failed;
                        // Keep the tray menu and two-line footer short; recovery steps
                        // and paths belong in a dialog and the saved error log.
                        if let Some((summary, _)) = message.split_once('\n') {
                            ui.message = summary.into();
                            notices.push(message);
                        } else {
                            ui.message = message;
                        }
                    }
                    Event::Groups(id, revision, groups)
                        if current.as_deref() == Some(&id) && ui.phase == Phase::Running =>
                    {
                        ui.refreshing = false;
                        // Only the menu shows groups; it may already be open.
                        handled = false;
                        if revision != ui.group_revision {
                            refresh = true;
                        } else if !ui.operation && !groups.is_empty() && groups != ui.groups {
                            ui.replace_groups(groups);
                            groups_changed = true;
                        }
                    }
                    Event::Mode(id, mode)
                        if current.as_deref() == Some(&id) && ui.phase == Phase::Running =>
                    {
                        ui.operation = false;
                        ui.settings.mode = mode;
                        error = ui.settings.save().err();
                    }
                    Event::Selection(id, group, choice)
                        if current.as_deref() == Some(&id) && ui.phase == Phase::Running =>
                    {
                        ui.selection_changed(group, choice);
                        groups_changed = true;
                        error = ui.settings.save().err();
                        refresh = true;
                    }
                    Event::Delays(id, group, delays)
                        if current.as_deref() == Some(&id) && ui.phase == Phase::Running =>
                    {
                        if ui.testing.as_ref().is_none_or(|test| test.group != group) {
                            continue;
                        }
                        let Some(test) = ui.testing.take() else {
                            continue;
                        };
                        refresh = true;
                        match delays {
                            // A failed node gets a result too, replacing an older delay.
                            Ok(delays) => ui.record_delays(test, delays),
                            Err(message) => {
                                error = Some(anyhow::anyhow!("测试延迟失败：{message}"))
                            }
                        }
                        ui.group_revision += 1;
                        // Only the menu shows latencies; it may already be open.
                        handled = false;
                        groups_changed = true;
                    }
                    Event::Error(id, message)
                        if current.as_deref() == Some(&id) && ui.phase == Phase::Running =>
                    {
                        ui.operation = false;
                        error = Some(anyhow::anyhow!(message));
                    }
                    Event::Update(update::Event::Due) => {
                        handled = false;
                        due = true;
                    }
                    // Saving a download may ask about a name, so it runs after this batch.
                    Event::Subscription(event) => {
                        handled = false;
                        downloads.push(event);
                    }
                    Event::Update(update::Event::Checked(manual, result)) => {
                        ui.update = Update::Idle;
                        match result {
                            Ok(update::Check::Available(release)) => {
                                ui.checked = Some(SystemTime::now());
                                if manual || ui.announced.as_deref() != Some(release.version()) {
                                    ui.announced = Some(release.version().into());
                                    offer = Some(release.clone());
                                }
                                ui.update = Update::Available(release);
                            }
                            Ok(update::Check::PageOnly(version)) => {
                                // Keep automatic checks quiet and retry for metadata next hour.
                                ui.checked = None;
                                if manual {
                                    page_only = Some(version);
                                }
                            }
                            Ok(update::Check::Current) => {
                                ui.checked = Some(SystemTime::now());
                                if manual {
                                    notices.push(format!("已是最新版本（{}）。", update::CURRENT));
                                }
                            }
                            Ok(update::Check::Unavailable) => {
                                ui.update = Update::Unavailable;
                                if manual {
                                    notices.push(update::UNAVAILABLE.into());
                                }
                            }
                            Err(message) if manual => {
                                error = Some(anyhow::anyhow!("检查更新失败：{message}"))
                            }
                            // A failed automatic check retries on the next hourly tick.
                            Err(_) => {}
                        }
                    }
                    Event::Update(update::Event::Staged(result)) => {
                        if let Update::Downloading(release) =
                            std::mem::replace(&mut ui.update, Update::Idle)
                        {
                            ui.update = Update::Available(release);
                        }
                        match result {
                            Ok(staging) => staged = Some(staging),
                            Err(message) => error = Some(anyhow::anyhow!("更新失败：{message}")),
                        }
                    }
                    _ => handled = false,
                }
            }
            changed |= handled;
            errors.extend(error);
        }
        if refresh {
            self.refresh_groups();
        }
        if changed {
            shell.render();
        }
        if groups_changed {
            shell.groups_changed();
        }
        if restart {
            errors.extend(self.connect(shell).err());
        }
        // Alerts run a modal loop that can re-enter drain; showing them mid-batch would
        // apply this batch's older events after newer ones.
        for error in errors {
            self.error(shell, &error.to_string());
        }
        for notice in notices {
            shell.alert("FlowBar", &notice, &[]);
        }
        if let Some(version) = page_only {
            let choice = shell.alert(
                &format!("FlowBar {version} 已发布"),
                "暂时无法获取安装包信息。可以稍后重新检查更新，或查看 GitHub 正式发布页。",
                &["稍后", "查看发布页"],
            );
            if choice == 1 {
                sys::open_url(&update::release_page(&version));
            }
        }
        if let Some(release) = offer {
            self.offer_update(shell, &release);
        }
        if let Some(staging) = staged {
            self.install_update(shell, &staging);
        }
        for event in downloads {
            self.finish_download(shell, event);
        }
        if due {
            self.update_due(shell);
            self.update_subscriptions(shell, false);
        }
        self.advance_smoke(shell);
    }
    fn advance_smoke(&self, shell: &dyn Shell) {
        const GROUP: &str = "策略 / 测试";
        if self.ui.borrow().smoke_step.is_some() {
            shell.verify_smoke_render();
        }
        let (step, action) = {
            let ui = self.ui.borrow();
            let Some(step) = ui.smoke_step else {
                return;
            };
            if ui.phase == Phase::Failed {
                eprintln!("FAIL Rust UI smoke: {}", ui.message);
                std::process::exit(1);
            }
            let idle = !ui.operation;
            let running = ui.phase == Phase::Running && idle;
            let selection = ui.settings.selections.get(GROUP).map(String::as_str);
            // The test home holds two profiles.
            let other = || {
                ui.profiles
                    .iter()
                    .find(|name| **name != ui.settings.profile_name)
                    .map(|name| Action::Profile(name.clone()))
            };
            let action = match step {
                0 if running => Some(Action::Mode("global".into())),
                1 if ui.settings.mode == "global" && idle => Some(Action::Mode("rule".into())),
                2 if ui.settings.mode == "rule" && idle => {
                    Some(Action::Select(GROUP.into(), "REJECT".into()))
                }
                3 if selection == Some("REJECT") && idle => {
                    Some(Action::Select(GROUP.into(), "DIRECT".into()))
                }
                4 if selection == Some("DIRECT") && idle => Some(Action::Delay(GROUP.into())),
                // Each choice has a result, a delay or a failure, whether or not it passed.
                5 if ui.testing.is_none() && ui.delays.len() == 2 => other(),
                // The other profile has no node choices of its own yet.
                6 if running && ui.settings.selections.is_empty() => {
                    assert!(
                        ui.groups
                            .iter()
                            .any(|g| g.name == GROUP && g.current == "REJECT"),
                        "another profile inherited a selector from the shared core cache"
                    );
                    other()
                }
                7 if running && selection == Some("DIRECT") => Some(Action::Reconnect),
                8 if running
                    && selection == Some("DIRECT")
                    && ui
                        .groups
                        .iter()
                        .any(|g| g.name == GROUP && g.current == "DIRECT") =>
                {
                    Some(Action::Connect)
                }
                9 | 10 if ui.phase == Phase::Stopped => other(),
                11 if ui.phase == Phase::Stopped => Some(Action::Quit),
                _ => None,
            };
            (step, action)
        };
        let Some(action) = action else {
            return;
        };
        self.ui.borrow_mut().smoke_step = Some(step + 1);
        if action == Action::Quit {
            println!(
                "PASS native Rust UI: cancel startup, reconnect, restore selection, settings toggles, mode changes, node selection, latency test, profile switching, window close/reopen, core stop"
            );
            shell.quit();
            return;
        }
        if action == Action::Connect {
            shell.close_settings();
            assert!(!shell.settings_open());
            shell.show_settings();
        }
        if let Action::Delay(group) = &action {
            if shell.smoke_delay(group) {
                return;
            }
        }
        if let Err(error) = self.act(shell, action) {
            eprintln!("FAIL Rust UI smoke: {error:#}");
            std::process::exit(1);
        }
        // Switching a stopped profile is synchronous and emits no worker event.
        if self.stopped() {
            self.advance_smoke(shell);
        }
    }
    pub fn save_options(&self, shell: &dyn Shell) -> Result<()> {
        let mut updated = self.ui.borrow().settings.clone();
        if let Some(form) = shell.form() {
            updated.auto_connect = form.auto_connect;
            updated.auto_update = form.auto_update;
            if self.stopped() {
                updated.tun = form.tun;
                let ports = form
                    .ports
                    .iter()
                    .map(|port| port.trim().parse::<u16>())
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .ok()
                    .filter(|ports| ports.len() == 3)
                    .context("端口须为 1024–65535 之间的整数。")?;
                updated.proxy_port = ports[0];
                updated.controller_port = ports[1];
                updated.dns_port = ports[2];
            }
        }
        updated.save()?;
        self.ui.borrow_mut().settings = updated;
        shell.render();
        Ok(())
    }
    /// Saves the settings window after a field loses focus. The failure alert takes focus
    /// from the field, so a failed save resets the fields instead of failing again.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn commit(&self, shell: &dyn Shell) {
        if self.committing.replace(true) {
            return;
        }
        if let Err(error) = self.save_options(shell) {
            self.error(shell, &error.to_string());
            self.reset_ports.set(true);
            shell.render();
        }
        self.committing.set(false);
    }
    /// The name for a newly imported profile; when one with the same name exists, the user
    /// replaces it, picks a numbered name, or cancels with `None`.
    fn profile_name_for(&self, shell: &dyn Shell, name: &str, hint: &str) -> Option<String> {
        // Profile names are file names, which may ignore case.
        let profiles = self.ui.borrow().profiles.clone();
        let existing = |name: &str| {
            profiles
                .iter()
                .find(|p| p.to_lowercase() == name.to_lowercase())
                .cloned()
        };
        let Some(current) = existing(name) else {
            return Some(name.into());
        };
        let choice = shell.alert(
            &format!("已有名为「{current}」的配置"),
            hint,
            &["替换", "另存为新配置", "取消"],
        );
        match choice {
            // Replace the existing copy under its own spelling, or a case-sensitive
            // file system would keep both and others would show the old name.
            0 => Some(current),
            1 => (2..)
                .map(|number| {
                    let suffix = format!(" {number}");
                    let mut stem = name.to_owned();
                    while stem.len() + suffix.len() > config::PROFILE_NAME_BYTES {
                        stem.pop();
                    }
                    format!("{stem}{suffix}")
                })
                .find(|name| existing(name).is_none()),
            _ => None,
        }
    }
    fn import(&self, shell: &dyn Shell) -> Result<()> {
        ensure!(self.stopped(), "请先停止连接，再导入配置。");
        if let Some(path) = shell.choose_profile() {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let Some(name) = self.profile_name_for(
                shell,
                &config::profile_name(&stem),
                "可以用这个文件替换它（如果它是订阅，会停止自动更新），或者另存为新配置。",
            ) else {
                return Ok(());
            };
            let settings = config::import_profile(&path, Some(&name))?;
            let mut ui = self.ui.borrow_mut();
            ui.updating.remove(&name);
            ui.profiles = config::profiles();
            ui.summary = self
                .profile_summary(&settings.profile_name)
                .map(|s| s.to_string());
            ui.settings = settings;
        }
        shell.render();
        Ok(())
    }
    /// Asks for a subscription link and downloads it in the background.
    fn subscribe(&self, shell: &dyn Shell) -> Result<()> {
        ensure!(self.stopped(), "请先停止连接，再导入配置。");
        ensure!(!self.ui.borrow().subscribing, "正在下载订阅，请稍候。");
        let Some(url) = shell.ask_text(
            "从订阅链接导入",
            "粘贴以 https:// 开头的订阅链接。FlowBar 会下载其中的 rill / mihomo 配置，之后按服务器建议的间隔（默认每天）自动更新。",
            "https://",
        ) else {
            return Ok(());
        };
        let url = subscription::normalize(&url)?;
        self.ui.borrow_mut().subscribing = true;
        shell.render();
        let emit = self.emit.clone();
        thread::spawn(move || {
            let result = subscription::fetch(&url, None, None).map_err(|e| format!("{e:#}"));
            emit(Event::Subscription(subscription::Event::Imported(
                url, result,
            )));
        });
        Ok(())
    }
    /// Downloads the subscriptions that are due, or all of them on request.
    fn update_subscriptions(&self, shell: &dyn Shell, manual: bool) {
        let proxy = self.update_proxy();
        let now = subscription::now();
        let jobs: Vec<_> = {
            let mut ui = self.ui.borrow_mut();
            let Ui {
                settings,
                profiles,
                updating,
                ..
            } = &mut *ui;
            let jobs: Vec<_> = settings
                .subscriptions
                .iter()
                .filter(|(name, subscription)| {
                    profiles.contains(name)
                        && !updating.contains_key(*name)
                        && (manual || subscription.due(now))
                })
                .map(|(name, subscription)| {
                    // A manual update downloads in full, in case the saved copy was edited.
                    let etag = (!manual).then(|| subscription.etag.clone()).flatten();
                    (
                        uuid::Uuid::new_v4(),
                        name.clone(),
                        subscription.url.clone(),
                        etag,
                    )
                })
                .collect();
            updating.extend(jobs.iter().map(|(id, name, _, _)| (name.clone(), *id)));
            jobs
        };
        if jobs.is_empty() {
            return;
        }
        shell.render();
        // Cap concurrent curl processes and response buffers for large profile lists.
        let workers = jobs.len().min(3);
        let jobs = Arc::new(std::sync::Mutex::new(jobs.into_iter()));
        for _ in 0..workers {
            let emit = self.emit.clone();
            let jobs = jobs.clone();
            thread::spawn(move || {
                loop {
                    let next = jobs.lock().unwrap().next();
                    let Some((id, name, url, etag)) = next else {
                        break;
                    };
                    let result = subscription::fetch(&url, etag.as_deref(), proxy)
                        .map_err(|e| format!("{e:#}"));
                    emit(Event::Subscription(subscription::Event::Updated {
                        id,
                        name,
                        url,
                        manual,
                        result,
                    }));
                }
            });
        }
    }
    fn finish_download(&self, shell: &dyn Shell, event: subscription::Event) {
        let result = match event {
            subscription::Event::Imported(url, result) => {
                self.ui.borrow_mut().subscribing = false;
                match result {
                    Ok(download) => self.add_subscription(shell, url, download),
                    Err(message) => Err(anyhow::anyhow!("导入订阅失败：{message}")),
                }
            }
            subscription::Event::Updated {
                id,
                name,
                url,
                manual,
                result,
            } => {
                // A reimport of the same link also supersedes a pending request.
                if self.ui.borrow().updating.get(&name) != Some(&id) {
                    return;
                }
                if self
                    .ui
                    .borrow()
                    .settings
                    .subscriptions
                    .get(&name)
                    .is_none_or(|entry| entry.url != url)
                {
                    self.ui.borrow_mut().updating.remove(&name);
                    shell.render();
                    return;
                }
                let warning = result
                    .as_ref()
                    .ok()
                    .and_then(|download| self.review_change(&name, download));
                let approved = !manual
                    || warning
                        .as_deref()
                        .is_none_or(|reason| self.confirm_change(shell, &name, reason));
                // A modal alert can deliver new events, including a reimport.
                if self.ui.borrow().updating.get(&name) != Some(&id) {
                    return;
                }
                self.ui.borrow_mut().updating.remove(&name);
                if !approved {
                    shell.render();
                    return;
                }
                if !manual && warning.is_some() {
                    self.hold_update(&name, &url)
                } else {
                    self.subscription_updated(shell, &name, &url, manual, result)
                }
            }
        };
        shell.render();
        if let Err(error) = result {
            self.error(shell, &error.to_string());
            shell.render();
        }
    }
    /// Saves a new subscription's first download as a profile and makes it active.
    fn add_subscription(&self, shell: &dyn Shell, url: String, download: Download) -> Result<()> {
        let yaml = download.yaml.as_deref().context("服务器没有返回配置。")?;
        // A connection may have started while the profile downloaded.
        ensure!(self.stopped(), "请先停止连接，再导入配置。");
        let known = self
            .ui
            .borrow()
            .settings
            .subscriptions
            .iter()
            .find(|(name, subscription)| {
                subscription.url == url && self.ui.borrow().profiles.contains(name)
            })
            .map(|(name, _)| name.clone());
        // The same link again refreshes its profile; another one needs a free name.
        let same_link = known.is_some();
        let name = match known {
            Some(name) => name,
            None => {
                let Some(name) = self.profile_name_for(
                    shell,
                    &subscription::suggested_name(&download, &url),
                    "可以用这个订阅替换它，或者另存为新配置。",
                ) else {
                    return Ok(());
                };
                name
            }
        };
        let mut settings = self.ui.borrow().settings.clone();
        if same_link {
            if let Some(warning) = self.review_change(&name, &download) {
                if !self.confirm_change(shell, &name, &warning) {
                    return Ok(());
                }
                settings = self.ui.borrow().settings.clone();
                ensure!(
                    self.stopped()
                        && settings
                            .subscriptions
                            .get(&name)
                            .is_some_and(|s| s.url == url),
                    "配置或连接已变更，请重新导入。"
                );
            }
        }
        let mut entry = Subscription::new(url);
        entry.checked(&download, subscription::now());
        let interval = entry.interval;
        settings.subscriptions.insert(name.clone(), entry);
        settings.switch_profile(&name);
        // Reimporting the same link is a refresh. The next start will drop stale choices.
        if !same_link {
            settings.selections.clear();
            settings.mode = "rule".into();
        }
        settings.save_profile_change(&name, Some(yaml), true)?;
        self.remember_summary(&name, download.summary);
        {
            let mut ui = self.ui.borrow_mut();
            ui.updating.remove(&name);
            ui.profiles = config::profiles();
            ui.summary = Some(download.summary.to_string());
            ui.settings = settings;
        }
        shell.render();
        let stats = self.ui.borrow().summary.clone().unwrap_or_default();
        shell.alert(
            &format!("已导入订阅「{name}」"),
            &format!("{stats}。\n\n每 {interval} 小时自动更新一次，也可以在菜单「配置 → 更新订阅」中手动更新。"),
            &[],
        );
        Ok(())
    }
    // Leave the saved ETag, last successful check and selection untouched.
    fn hold_update(&self, name: &str, url: &str) -> Result<()> {
        let mut settings = self.ui.borrow().settings.clone();
        if let Some(entry) = settings
            .subscriptions
            .get_mut(name)
            .filter(|e| e.url == url)
        {
            entry.review_required = true;
            entry.failed = subscription::now();
            entry.error = None;
            settings.save()?;
            self.ui.borrow_mut().settings = settings;
        }
        Ok(())
    }
    fn subscription_updated(
        &self,
        shell: &dyn Shell,
        name: &str,
        url: &str,
        manual: bool,
        result: Result<Download, String>,
    ) -> Result<()> {
        let now = subscription::now();
        let mut settings = self.ui.borrow().settings.clone();
        // The profile may have been removed, or replaced by another link, meanwhile.
        let Some(entry) = settings
            .subscriptions
            .get_mut(name)
            .filter(|entry| entry.url == url)
        else {
            return Ok(());
        };
        let download = match result {
            Ok(download) => download,
            Err(message) => {
                entry.error = Some(message.clone());
                entry.failed = now;
                settings.save()?;
                self.ui.borrow_mut().settings = settings;
                ensure!(!manual, "更新订阅「{name}」失败：{message}");
                return Ok(());
            }
        };
        entry.checked(&download, now);
        let changed = if let Some(yaml) = download.yaml.as_deref() {
            let changed = settings.save_profile_change(name, Some(yaml), true)?;
            self.remember_summary(name, download.summary);
            changed
        } else {
            settings.save()?;
            false
        };
        let (active, running) = {
            let mut ui = self.ui.borrow_mut();
            ui.settings = settings;
            let active = ui.settings.profile_name == name;
            if changed && active {
                ui.summary = Some(download.summary.to_string());
            }
            // A connection that is still starting may already have read the old copy.
            (active, !matches!(ui.phase, Phase::Stopped | Phase::Failed))
        };
        let mut reconnecting = false;
        let pending = active && running && (changed || self.ui.borrow().stale);
        if pending {
            let ready = {
                let ui = self.ui.borrow();
                ui.phase == Phase::Running && ui.menu_enabled()
            };
            if manual && ready {
                // Restart with the new copy, as switching profiles does.
                self.ui.borrow_mut().reconnect = true;
                self.connect(shell)?;
                reconnecting = true;
            } else {
                // An automatic update does not interrupt the connection.
                self.ui.borrow_mut().stale = true;
            }
        }
        if manual {
            let text = if reconnecting {
                "正在重新连接以使用已下载的新配置。"
            } else if pending {
                "已下载新配置，重新连接后生效。"
            } else if changed {
                "已下载新配置。"
            } else {
                "配置没有变化。"
            };
            shell.alert(&format!("订阅「{name}」已更新"), text, &[]);
        }
        Ok(())
    }
    /// Local proxy for update requests while it runs; TUN already routes them.
    fn update_proxy(&self) -> Option<u16> {
        let ui = self.ui.borrow();
        ui.run
            .as_ref()
            .filter(|run| ui.phase == Phase::Running && !run.settings.tun)
            .map(|run| run.settings.proxy_port)
    }
    fn update_due(&self, shell: &dyn Shell) {
        let due = {
            let ui = self.ui.borrow();
            ui.settings.auto_update
                && matches!(ui.update, Update::Idle)
                && ui.checked.is_none_or(|time| {
                    time.elapsed()
                        .map_or(true, |elapsed| elapsed >= UPDATE_INTERVAL)
                })
        };
        if due {
            self.check_update(shell, false);
        }
    }
    fn check_update(&self, shell: &dyn Shell, manual: bool) {
        let proxy = self.update_proxy();
        {
            let mut ui = self.ui.borrow_mut();
            if !matches!(ui.update, Update::Idle | Update::Unavailable) {
                return;
            }
            ui.update = Update::Checking;
        }
        shell.render();
        let emit = self.emit.clone();
        thread::spawn(move || {
            let result = update::check(proxy).map_err(|e| format!("{e:#}"));
            emit(Event::Update(update::Event::Checked(manual, result)));
        });
    }
    fn offer_update(&self, shell: &dyn Shell, release: &Release) {
        let body = release.body.as_deref().unwrap_or_default().trim();
        let mut notes: String = body.chars().take(600).collect();
        if notes.len() < body.len() {
            notes.push('…');
        }
        let choice = shell.alert(
            &format!("FlowBar {} 已发布", release.version()),
            format!(
                "当前版本 {}。安装时会断开连接，完成后自动重新打开 FlowBar。\n\n{notes}",
                update::CURRENT
            )
            .trim_end(),
            &["安装并重启", "稍后", "查看发布页"],
        );
        match choice {
            0 => self.download_update(shell),
            2 if release.html_url.starts_with("https://github.com/") => {
                sys::open_url(&release.html_url)
            }
            _ => {}
        }
    }
    fn download_update(&self, shell: &dyn Shell) {
        let proxy = self.update_proxy();
        let release = {
            let mut ui = self.ui.borrow_mut();
            let Update::Available(release) = &ui.update else {
                return;
            };
            let release = release.clone();
            ui.update = Update::Downloading(release.clone());
            release
        };
        shell.render();
        let emit = self.emit.clone();
        thread::spawn(move || {
            let result = update::stage(&release, proxy).map_err(|e| format!("{e:#}"));
            emit(Event::Update(update::Event::Staged(result)));
        });
    }
    fn install_update(&self, shell: &dyn Shell, staging: &Path) {
        match update::install(staging) {
            // Quitting stops the connection; the relaunch waits for this process to exit.
            Ok(()) => shell.quit(),
            Err(error) => self.error(shell, &format!("更新失败：{error:#}")),
        }
    }
    pub fn error(&self, shell: &dyn Shell, message: &str) {
        if let Some(run) = &self.ui.borrow().run {
            run.diagnostic(format!("UI error: {message}"));
        }
        shell.alert("FlowBar", message, &[]);
    }

    /// The status menu, built just before it opens. Reading the login item touches the
    /// disk, so callers that also build a [`View`] pass its value.
    pub fn menu(&self, login: Login) -> Vec<Entry> {
        let ui = self.ui.borrow();
        let enabled = ui.menu_enabled();
        let stopped = matches!(ui.phase, Phase::Stopped | Phase::Failed);
        let active = ui.profiles.contains(&ui.settings.profile_name);
        let mut profiles: Vec<_> = ui
            .profiles
            .iter()
            .map(|name| {
                let label = if ui
                    .settings
                    .subscriptions
                    .get(name)
                    .is_some_and(|s| s.review_required)
                {
                    format!("{name}（订阅待确认）")
                } else {
                    name.clone()
                };
                item(
                    &label,
                    Some(Action::Profile(name.clone())),
                    enabled,
                    Some(*name == ui.settings.profile_name),
                )
            })
            .collect();
        if !profiles.is_empty() {
            profiles.push(Entry::Separator);
        }
        profiles.push(item("导入 YAML…", Some(Action::Import), stopped, None));
        profiles.push(item(
            if ui.subscribing {
                "正在下载订阅…"
            } else {
                "从订阅链接导入…"
            },
            Some(Action::Subscribe),
            stopped && !ui.subscribing,
            None,
        ));
        let subscribed = ui
            .settings
            .subscriptions
            .keys()
            .any(|name| ui.profiles.contains(name));
        if subscribed {
            profiles.push(item(
                if ui.updating.is_empty() {
                    "更新订阅"
                } else {
                    "正在更新订阅…"
                },
                Some(Action::UpdateSubscriptions),
                ui.updating.is_empty() && enabled,
                None,
            ));
        }
        if let Some(status) = subscription_status(&ui) {
            profiles.push(item(&status, None, false, None));
        }
        if active {
            profiles.push(item(
                "删除当前配置…",
                Some(Action::RemoveProfile),
                stopped,
                None,
            ));
        }
        let (connect_title, connect_enabled) = ui.connection_button();
        let mut entries = vec![
            item(&format!("FlowBar · {}", ui.message), None, false, None),
            Entry::Menu {
                title: if active {
                    format!("配置：{}", ui.settings.profile_name)
                } else {
                    "配置".into()
                },
                entries: profiles,
                groups: false,
            },
            Entry::Separator,
            item(connect_title, Some(Action::Connect), connect_enabled, None),
            Entry::Menu {
                title: "分流模式".into(),
                entries: [
                    ("规则分流", "rule"),
                    ("全局代理", "global"),
                    ("全部直连", "direct"),
                ]
                .into_iter()
                .map(|(title, mode)| {
                    item(
                        title,
                        Some(Action::Mode(mode.into())),
                        enabled,
                        Some(ui.settings.mode == mode),
                    )
                })
                .collect(),
                groups: false,
            },
        ];
        if ui.phase == Phase::Running {
            entries.insert(4, item("重新连接", Some(Action::Reconnect), enabled, None));
        }
        if active {
            entries.push(plans::menu(&ui));
        }
        if ui.groups.iter().any(|g| !g.hidden) {
            entries.push(Entry::Menu {
                title: "策略组与节点".into(),
                entries: GroupMenu::new(&ui).entries(cfg!(target_os = "linux")),
                groups: true,
            });
        }
        let (title, action) = update_entry(&ui.update);
        let available = action.is_some();
        entries.extend([
            Entry::Separator,
            item(
                "使用 TUN",
                Some(Action::Tun),
                stopped,
                Some(ui.settings.tun),
            ),
            item(
                "使用 IPv6",
                Some(Action::Ipv6),
                stopped,
                Some(ui.settings.ipv6),
            ),
            item(
                "打开后自动连接",
                Some(Action::Auto),
                true,
                Some(ui.settings.auto_connect),
            ),
            item(
                if login == Login::RequiresApproval {
                    "登录时打开（等待系统批准）"
                } else {
                    "登录时打开 FlowBar"
                },
                Some(Action::Login),
                true,
                Some(login == Login::Enabled),
            ),
            Entry::Separator,
            item("设置…", Some(Action::Settings), true, None),
            item(
                "打开运行日志",
                Some(Action::Logs),
                ui.run.is_some() || ui.log.is_some(),
                None,
            ),
            item("打开数据目录", Some(Action::Data), true, None),
            Entry::Separator,
            item(&title, action, available, None),
            item(
                "自动检查更新",
                Some(Action::AutoUpdate),
                true,
                Some(ui.settings.auto_update),
            ),
            Entry::Separator,
            item("退出 FlowBar", Some(Action::Quit), true, None),
        ]);
        entries
    }
    pub fn view(&self) -> View {
        let ui = self.ui.borrow();
        let (start_title, start_enabled) = ui.connection_button();
        let stopped = matches!(ui.phase, Phase::Stopped | Phase::Failed);
        let imported = ui.summary.is_some();
        let login = sys::login_status();
        let (update_title, update_action) = update_entry(&ui.update);
        let (profiles, profile_index) = if ui.profiles.is_empty() {
            (vec!["尚未导入配置".into()], Some(0))
        } else {
            let index = ui
                .profiles
                .iter()
                .position(|p| *p == ui.settings.profile_name);
            (ui.profiles.clone(), index)
        };
        View {
            imported,
            switchable: !ui.profiles.is_empty() && ui.menu_enabled(),
            profiles,
            profile_index,
            stats: match (&ui.summary, subscription_status(&ui)) {
                (Some(summary), Some(status)) => format!("{summary} · {status}"),
                (Some(summary), None) => summary.clone(),
                (None, _) => "导入 rill / mihomo YAML 配置或订阅链接后即可连接。".into(),
            },
            editable: stopped,
            tun: ui.settings.tun,
            tun_hint: if ui.settings.tun {
                if cfg!(target_os = "macos") {
                    "接管所有应用的流量；首次安装或升级后台服务时授权，之后连接无需重复输入密码。"
                } else {
                    "接管所有应用的流量；连接时需要管理员授权。"
                }
            } else {
                "只开放下方的本地 HTTP/SOCKS 端口，不修改系统代理，需在应用中手动指定。"
            },
            ports: [
                ui.settings.proxy_port,
                ui.settings.controller_port,
                ui.settings.dns_port,
            ],
            ports_hint: (!stopped).then_some("停止连接后可修改端口。"),
            login,
            auto_connect: ui.settings.auto_connect,
            login_hint: if login == Login::RequiresApproval {
                "需要在「系统设置 → 通用 → 登录项」中允许 FlowBar。"
            } else {
                sys::LOGIN_HINT
            },
            auto_update: ui.settings.auto_update,
            update_title,
            update_enabled: update_action.is_some(),
            phase: ui.phase,
            message: ui.message.clone(),
            logs: ui.run.is_some() || ui.log.is_some(),
            start_title,
            start_enabled,
        }
    }
    /// The update entry's action in the menu and settings window.
    pub fn update_action(&self) -> Option<Action> {
        update_entry(&self.ui.borrow().update).1
    }
    #[cfg(windows)]
    pub fn group_entries(&self) -> Vec<Entry> {
        GroupMenu::new(&self.ui.borrow()).entries(true)
    }
}

/// Menu and settings window text for the update state, and the action it offers.
fn update_entry(update: &Update) -> (String, Option<Action>) {
    match update {
        Update::Idle => ("检查更新…".into(), Some(Action::CheckUpdate)),
        Update::Unavailable => ("更新源不可用，重试…".into(), Some(Action::CheckUpdate)),
        Update::Checking => ("正在检查更新…".into(), None),
        Update::Available(release) => (
            format!("安装更新 {}…", release.version()),
            Some(Action::InstallUpdate),
        ),
        Update::Downloading(release) => (format!("正在下载 {}…", release.version()), None),
    }
}
/// The active profile's subscription state, for the menu and the settings window.
fn subscription_status(ui: &Ui) -> Option<String> {
    let name = &ui.settings.profile_name;
    let entry = ui.settings.subscriptions.get(name)?;
    if !ui.profiles.contains(name) {
        return None;
    }
    Some(if ui.updating.contains_key(name) {
        "订阅更新中…".into()
    } else if entry.review_required {
        "订阅内容减少，点「更新订阅」确认".into()
    } else if ui.stale {
        "订阅已更新，重新连接后生效".into()
    } else if entry.error.is_some() {
        format!(
            "订阅更新失败（{}），稍后重试",
            subscription::ago(entry.failed, subscription::now())
        )
    } else {
        format!(
            "订阅 {}更新",
            subscription::ago(entry.updated, subscription::now())
        )
    })
}
/// Only keep aggregate counts, never a second copy of node credentials.
/// Atomic replacement changes the file identity even for same-size downloads.
#[derive(PartialEq, Eq)]
struct ProfileStamp {
    modified: SystemTime,
    len: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(windows)]
    identity: (u32, u32, u32),
}

impl ProfileStamp {
    fn read(file: &fs::File) -> Option<Self> {
        let meta = file.metadata().ok()?;
        Some(Self {
            modified: meta.modified().ok()?,
            len: meta.len(),
            #[cfg(unix)]
            inode: std::os::unix::fs::MetadataExt::ino(&meta),
            #[cfg(windows)]
            identity: Self::file_id(file)?,
        })
    }

    // An atomic replacement on Windows can preserve both creation and write
    // times. Use the volume and file index from the same handle as the YAML.
    #[cfg(windows)]
    fn file_id(file: &fs::File) -> Option<(u32, u32, u32)> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the file owns the handle for this call and info is writable.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || (info.nFileIndexHigh == 0 && info.nFileIndexLow == 0)
        {
            return None;
        }
        Some((
            info.dwVolumeSerialNumber,
            info.nFileIndexHigh,
            info.nFileIndexLow,
        ))
    }
}

impl App {
    // A successful download has already been parsed by a worker.
    fn remember_summary(&self, name: &str, summary: config::Summary) {
        if let Some(stamp) = fs::File::open(config::profile_path(name))
            .ok()
            .and_then(|file| ProfileStamp::read(&file))
        {
            self.summaries
                .borrow_mut()
                .insert(name.into(), (stamp, summary));
        }
    }
    fn profile_summary(&self, name: &str) -> Option<config::Summary> {
        let file = fs::File::open(config::profile_path(name)).ok()?;
        let stamp = ProfileStamp::read(&file);
        if let Some((cached, counts)) = self.summaries.borrow().get(name) {
            if Some(cached) == stamp.as_ref() {
                return Some(*counts);
            }
        }
        let summary = config::summary(&std::io::read_to_string(file).ok()?).ok()?;
        if let Some(stamp) = stamp {
            self.summaries
                .borrow_mut()
                .insert(name.into(), (stamp, summary));
        }
        Some(summary)
    }

    fn review_change(&self, name: &str, download: &Download) -> Option<String> {
        download.yaml.as_ref()?;
        let old = self.profile_summary(name)?;
        old.needs_review(download.summary).then(|| format!(
            "原配置  {old}\n新配置  {}\n\n订阅可能只返回了部分内容。替换后，分流规则或节点选择可能失效。",
            download.summary))
    }
    fn confirm_change(&self, shell: &dyn Shell, name: &str, warning: &str) -> bool {
        shell.alert(
            &format!("订阅「{name}」内容大幅减少"),
            warning,
            &["保留原配置", "备份并替换"],
        ) == 1
    }
}

/// Registers and removes the login item; runs in the UI test's isolated environment.
#[cfg(target_os = "macos")]
fn login_roundtrip() -> Result<()> {
    macos::login_roundtrip()
}
#[cfg(not(target_os = "macos"))]
fn login_roundtrip() -> Result<()> {
    // Every FlowBar copy shares one entry, and the Windows registry is not isolated.
    ensure!(!sys::login_entry(), "已有 FlowBar 登录项，测试不会覆盖它");
    struct Remove;
    impl Drop for Remove {
        fn drop(&mut self) {
            if sys::login_entry() {
                let _ = sys::remove_login();
            }
        }
    }
    let _cleanup = Remove;
    sys::toggle_login()?;
    let registered = login_status();
    sys::toggle_login()?;
    ensure!(registered == Login::Enabled, "登录项注册失败");
    ensure!(login_status() == Login::Disabled, "登录项撤销失败");
    println!("PASS login item registration/unregistration");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// A front end that records alerts and answers them from a script.
    #[derive(Default)]
    struct Mock {
        inputs: RefCell<VecDeque<String>>,
        messages: RefCell<Vec<String>>,
        answers: RefCell<VecDeque<usize>>,
        alerts: RefCell<Vec<String>>,
    }
    impl Shell for Mock {
        fn render(&self) {}
        fn show_settings(&self) {}
        fn close_settings(&self) {}
        fn settings_open(&self) -> bool {
            false
        }
        fn form(&self) -> Option<Form> {
            None
        }
        fn choose_profile(&self) -> Option<PathBuf> {
            None
        }
        fn ask_text(&self, _: &str, _: &str, _: &str) -> Option<String> {
            self.inputs.borrow_mut().pop_front()
        }
        fn alert(&self, title: &str, message: &str, buttons: &[&str]) -> usize {
            self.messages.borrow_mut().push(message.into());
            self.alerts.borrow_mut().push(title.into());
            self.answers
                .borrow_mut()
                .pop_front()
                .unwrap_or(buttons.len())
        }
        fn schedule_updates(&self) {}
        fn quit(&self) {}
    }
    impl Mock {
        fn take_alerts(&self) -> Vec<String> {
            std::mem::take(&mut self.alerts.borrow_mut())
        }
    }
    fn profile(nodes: &[&str]) -> String {
        let mut yaml = String::from("proxies:\n");
        for node in nodes {
            yaml.push_str(&format!("  - {{name: {node}, type: direct}}\n"));
        }
        yaml + "rules:\n  - MATCH,DIRECT\n"
    }
    fn download(yaml: Option<String>, etag: &str) -> Download {
        Download {
            summary: yaml
                .as_deref()
                .map(|v| config::summary(v).unwrap())
                .unwrap_or_default(),
            yaml,
            name: Some("zgo-or".into()),
            interval: Some(12),
            etag: Some(etag.into()),
        }
    }

    fn group(name: &str, current: &str, choices: &[&str]) -> Group {
        Group {
            name: name.into(),
            current: current.into(),
            choices: choices.iter().copied().map(String::from).collect(),
            kind: "Selector".into(),
            hidden: false,
        }
    }

    #[test]
    fn nested_groups_show_the_exit_but_actions_target_the_immediate_member() {
        let temp = tempfile::tempdir().unwrap();
        config::TEST_HOME.with(|home| *home.borrow_mut() = Some(temp.path().into()));
        let mut ui = Ui::default();
        config::TEST_HOME.with(|home| *home.borrow_mut() = None);
        ui.groups = vec![
            group("AI", "MESL", &["MESL", "DIRECT"]),
            group("MESL", "日本", &["日本"]),
            group("日本", "东京", &["东京", "大阪"]),
        ];
        ui.groups[1].hidden = true;
        ui.delays.insert("东京".into(), Some(111));
        ui.delays.insert("大阪".into(), None);
        ui.delays.insert("MESL".into(), Some(110));
        let menu = GroupMenu::new(&ui);
        let headers = menu.entries(false);
        assert_eq!(headers.len(), 2);
        assert!(matches!(&headers[0], Entry::Menu { title, entries, .. }
            if title == "AI → MESL → 日本 → 东京" && entries.is_empty()));
        let entries = menu.choices(&ui.groups[0]);
        assert!(
            matches!(&entries[2], Entry::Item { title, checked: Some(true), action: Some(Action::Select(g, c)), .. }
            if title == "MESL → 日本 → 东京" && g == "AI" && c == "MESL")
        );
        let entries = menu.choices(&ui.groups[2]);
        assert!(matches!(&entries[0], Entry::Item {title, ..} if title.contains("1/2")));
        ui.selection_changed("日本".into(), "大阪".into());
        assert!(!ui.delays.contains_key("MESL"));
        assert_eq!(ui.delays["东京"], Some(111));
        assert_eq!(ui.groups[2].current, "大阪");
        ui.groups[2].choices = vec!["东京".into()];
        ui.groups[2].current = "东京".into();
        let entries = GroupMenu::new(&ui).entries(false);
        assert!(
            matches!(&entries[1], Entry::Menu { title, .. } if title.contains("上次选择暂不可用"))
        );
        ui.groups[2].current = "AI".into();
        let entries = GroupMenu::new(&ui).entries(true);
        assert!(matches!(&entries[0], Entry::Menu { title, .. } if title.contains("循环引用")));
    }

    #[test]
    fn refreshed_members_are_not_mislabeled_by_an_older_test() {
        let temp = tempfile::tempdir().unwrap();
        config::TEST_HOME.with(|home| *home.borrow_mut() = Some(temp.path().into()));
        let mut ui = Ui::default();
        config::TEST_HOME.with(|home| *home.borrow_mut() = None);
        ui.groups = vec![
            group("AI", "MESL", &["MESL", "A", "B"]),
            group("MESL", "A", &["A"]),
        ];
        ui.delays.insert("B".into(), Some(90));
        ui.delays.insert("MESL".into(), Some(120));
        let test = DelayTest {
            group: "AI".into(),
            revision: ui.group_revision,
            members: ui.groups[0].choices.iter().cloned().collect(),
        };
        ui.replace_groups(vec![
            group("AI", "MESL", &["MESL", "A", "C"]),
            group("MESL", "C", &["C"]),
        ]);
        assert!(ui.delays.is_empty());
        assert_ne!(test.revision, ui.group_revision);
        ui.record_delays(test, [("A".into(), 99), ("MESL".into(), 250)].into());
        assert_eq!(ui.delays, [("A".into(), Some(99))].into());
    }

    #[test]
    fn disconnected_session_errors_do_not_clear_an_operation_or_show_a_dialog() {
        let temp = tempfile::tempdir().unwrap();
        config::TEST_HOME.with(|home| *home.borrow_mut() = Some(temp.path().into()));
        let app = App::new(|| {});
        let shell = Mock::default();
        app.ui.borrow_mut().operation = true;
        (app.emit)(Event::Error("old".into(), "stale".into()));
        app.drain(&shell);
        assert!(app.ui.borrow().operation);
        assert!(shell.take_alerts().is_empty());
        assert!(!app.ui.borrow().connection_button().1);
        app.ui.borrow_mut().phase = Phase::Starting;
        assert_eq!(app.ui.borrow().connection_button(), ("取消连接", true));
        app.connect(&shell).unwrap();
        assert_eq!(app.ui.borrow().connection_button(), ("正在停止…", false));
        config::TEST_HOME.with(|home| *home.borrow_mut() = None);
    }

    #[test]
    fn shorter_subscription_is_held_until_explicitly_accepted() {
        let temp = tempfile::tempdir().unwrap();
        config::TEST_HOME.with(|home| *home.borrow_mut() = Some(temp.path().into()));
        let app = App::new(|| {});
        let shell = Mock::default();
        let link = "https://example.invalid/sub";
        let make = |groups: usize, rules: usize| {
            let mut yaml = "proxies: [{name: node, type: direct}]\nproxy-groups:\n".to_string();
            for index in 0..groups {
                yaml.push_str(&format!(
                    "  - {{name: g{index}, type: select, proxies: [node]}}\n"
                ));
            }
            yaml.push_str("rules:\n");
            for index in 0..rules {
                yaml.push_str(&format!("  - DOMAIN,app{index}.invalid,g0\n"));
            }
            yaml
        };
        let full = make(31, 3491);
        let small = make(10, 2);
        app.add_subscription(&shell, link.into(), download(Some(full.clone()), "v1"))
            .unwrap();
        shell.take_alerts();
        let path = config::profile_path("zgo-or");
        let backup = config::home().join("Backups/Subscriptions/zgo-or.yaml");
        let apply = |manual| {
            let id = uuid::Uuid::new_v4();
            app.ui.borrow_mut().updating.insert("zgo-or".into(), id);
            app.finish_download(
                &shell,
                subscription::Event::Updated {
                    id,
                    name: "zgo-or".into(),
                    url: link.into(),
                    manual,
                    result: Ok(download(Some(small.clone()), "v2")),
                },
            );
        };
        apply(false);
        assert!(shell.take_alerts().is_empty());
        let saved = Settings::load();
        let entry = &saved.subscriptions["zgo-or"];
        assert!(entry.review_required && !entry.due(subscription::now()));
        assert_eq!(entry.etag.as_deref(), Some("v1"));
        assert!(
            subscription_status(&app.ui.borrow())
                .unwrap()
                .contains("确认")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), full);
        assert!(!backup.exists());
        shell.answers.borrow_mut().push_back(0);
        apply(true);
        assert_eq!(shell.take_alerts(), ["订阅「zgo-or」内容大幅减少"]);
        assert_eq!(fs::read_to_string(&path).unwrap(), full);
        // A reimport of the same link must not bypass review either.
        app.add_subscription(&shell, link.into(), download(Some(small.clone()), "v2"))
            .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), full);
        shell.answers.borrow_mut().push_back(1);
        apply(true);
        assert_eq!(fs::read_to_string(&path).unwrap(), small);
        assert_eq!(fs::read_to_string(backup).unwrap(), full);
        let accepted = Settings::load();
        assert!(!accepted.subscriptions["zgo-or"].review_required);
        assert_eq!(accepted.subscriptions["zgo-or"].etag.as_deref(), Some("v2"));
        assert_eq!(app.profile_summary("zgo-or").unwrap().groups, 10);
        config::TEST_HOME.with(|home| *home.borrow_mut() = None);
    }

    #[test]
    fn cached_counts_follow_replacement_and_removal() {
        let temp = tempfile::tempdir().unwrap();
        config::TEST_HOME.with(|home| *home.borrow_mut() = Some(temp.path().into()));
        let app = App::new(|| {});
        let source = "proxies: []\nrules: ['MATCH,DIRECT']";
        let next = "proxies: []\nrules: []";
        config::store_profile("test", source).unwrap();
        let path = config::profile_path("test");
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        assert_eq!(app.profile_summary("test").unwrap().rules, 1);
        config::store_profile("test", &format!("{next:width$}", width = source.len())).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        assert_eq!(app.profile_summary("test").unwrap().rules, 0);
        fs::remove_file(config::profile_path("test")).unwrap();
        assert!(app.profile_summary("test").is_none());
        config::TEST_HOME.with(|home| *home.borrow_mut() = None);
    }

    #[test]
    fn page_only_update_is_retryable_and_never_offers_installation() {
        let temp = tempfile::tempdir().unwrap();
        config::TEST_HOME.with(|home| *home.borrow_mut() = Some(temp.path().into()));
        let app = App::new(|| {});
        config::TEST_HOME.with(|home| *home.borrow_mut() = None);
        let shell = Mock::default();
        for manual in [false, true] {
            app.ui.borrow_mut().update = Update::Checking;
            (app.emit)(Event::Update(update::Event::Checked(
                manual,
                Ok(update::Check::PageOnly("999.0.0".into())),
            )));
            app.drain(&shell);
            assert!(matches!(app.ui.borrow().update, Update::Idle));
            assert_eq!(
                update_entry(&app.ui.borrow().update).1,
                Some(Action::CheckUpdate)
            );
            if manual {
                assert_eq!(shell.take_alerts(), ["FlowBar 999.0.0 已发布"]);
            } else {
                assert!(shell.take_alerts().is_empty());
            }
        }
    }

    #[test]
    fn routing_actions_are_confirmed_per_profile_and_do_not_change_the_yaml() {
        use crate::routing::{Kind, Mode};
        use plans::Command;
        let temp = tempfile::tempdir().unwrap();
        config::TEST_HOME.with(|home| *home.borrow_mut() = Some(temp.path().into()));
        let source = profile(&["HK01", "JP01"]);
        for profile in ["one", "two"] {
            config::store_profile(profile, &source).unwrap();
        }
        Settings {
            profile_name: "one".into(),
            ..Settings::default()
        }
        .save()
        .unwrap();
        let app = App::new(|| {});
        let shell = Mock::default();
        let edit = |cmd, inputs: &[&str]| {
            shell
                .inputs
                .borrow_mut()
                .extend(inputs.iter().map(|s| s.to_string()));
            shell.answers.borrow_mut().push_back(0);
            app.act(&shell, Action::Routing(cmd)).unwrap();
        };
        // A closed dialog must not trigger a save or restart.
        app.act(&shell, Action::Routing(Command::Set(Mode::Enhanced)))
            .unwrap();
        assert!(Settings::load().routing.is_empty());
        edit(Command::Add(Kind::Suffix), &["example.com", "工作"]);
        assert_eq!(Settings::load().routing["one"].mode, Mode::Custom);
        edit(Command::Add(Kind::Domain), &["api.example.com", "DIRECT"]);
        edit(Command::Retarget(0), &["测试"]);
        edit(Command::First(1), &[]);
        edit(Command::Set(Mode::Enhanced), &[]);
        let original = Settings::load().routing["one"].clone();
        assert_eq!(original.rules[0].target, "工作");
        assert_eq!(original.rules[1].target, "测试");
        shell
            .inputs
            .borrow_mut()
            .push_back("https://api.example.com/?private".into());
        app.act(&shell, Action::Routing(Command::Preview)).unwrap();
        let message = shell.messages.borrow().last().unwrap().clone();
        assert!(message.contains("FB · 自定 · 工作") && !message.contains("private"));
        app.act(&shell, Action::Profile("two".into())).unwrap();
        assert!(!Settings::load().routing.contains_key("two"));
        edit(Command::Copy("one".into()), &[]);
        assert_eq!(Settings::load().routing["two"], original);
        edit(Command::Delete(0), &[]);
        assert_eq!(Settings::load().routing["two"].rules.len(), 1);
        assert_eq!(Settings::load().routing["one"], original);
        shell.answers.borrow_mut().push_back(0);
        app.act(&shell, Action::RemoveProfile).unwrap();
        assert!(!Settings::load().routing.contains_key("two"));
        edit(Command::Set(Mode::Original), &[]);
        assert_eq!(Settings::load().routing["one"].rules, original.rules);
        assert_eq!(
            fs::read_to_string(config::profile_path("one")).unwrap(),
            source
        );
        config::TEST_HOME.with(|home| *home.borrow_mut() = None);
    }

    #[test]
    fn imports_and_updates_subscriptions() {
        let temporary = tempfile::tempdir().unwrap();
        config::TEST_HOME.with(|home| *home.borrow_mut() = Some(temporary.path().into()));
        let app = App::new(|| {});
        let shell = Mock::default();
        let link = "https://sub.example.com/sub/first".to_string();
        let imported = |url: &str, result| {
            app.finish_download(&shell, subscription::Event::Imported(url.into(), result))
        };
        let updated = |url: &str, manual, result| {
            let id = uuid::Uuid::new_v4();
            app.ui.borrow_mut().updating.insert("zgo-or".into(), id);
            app.finish_download(
                &shell,
                subscription::Event::Updated {
                    id,
                    name: "zgo-or".into(),
                    url: url.into(),
                    manual,
                    result,
                },
            )
        };
        let saved = |name: &str| fs::read_to_string(config::profile_path(name)).unwrap();

        // The first download becomes the active profile, named after the server's file.
        imported(&link, Ok(download(Some(profile(&["a"])), "\"1\"")));
        assert_eq!(shell.take_alerts(), ["已导入订阅「zgo-or」"]);
        {
            let ui = app.ui.borrow();
            assert_eq!(ui.settings.profile_name, "zgo-or");
            assert_eq!(ui.profiles, ["zgo-or"]);
            let entry = &ui.settings.subscriptions["zgo-or"];
            assert_eq!((entry.url.as_str(), entry.interval), (link.as_str(), 12));
            assert_eq!(entry.etag.as_deref(), Some("\"1\""));
            assert!(subscription_status(&ui).unwrap().starts_with("订阅 刚刚"));
        }
        assert_eq!(saved("zgo-or"), profile(&["a"]));
        assert_eq!(Settings::load().subscriptions.len(), 1, "saved to disk");
        let menu = app.menu(Login::Disabled);
        let Some(Entry::Menu { entries, .. }) = menu
            .iter()
            .find(|entry| matches!(entry, Entry::Menu { title, .. } if title == "配置：zgo-or"))
        else {
            panic!("the profile submenu is missing");
        };
        let titles: Vec<_> = entries
            .iter()
            .filter_map(|entry| match entry {
                Entry::Item { title, action, .. } => Some((title.as_str(), action.clone())),
                _ => None,
            })
            .collect();
        assert!(titles.contains(&("从订阅链接导入…", Some(Action::Subscribe))));
        assert!(titles.contains(&("更新订阅", Some(Action::UpdateSubscriptions))));
        assert!(titles.contains(&("订阅 刚刚更新", None)));

        shell
            .inputs
            .borrow_mut()
            .extend(["example.com".into(), "工作".into()]);
        shell.answers.borrow_mut().push_back(0);
        app.act(
            &shell,
            Action::Routing(plans::Command::Add(crate::routing::Kind::Suffix)),
        )
        .unwrap();
        shell.take_alerts();
        let local_plan = Settings::load().routing["zgo-or"].clone();

        // Another link with the same file name asks, and can be kept as a second profile.
        shell.answers.borrow_mut().push_back(1);
        imported(
            "https://other.example.com/x",
            Ok(download(Some(profile(&["b"])), "\"x\"")),
        );
        assert_eq!(
            shell.take_alerts(),
            ["已有名为「zgo-or」的配置", "已导入订阅「zgo-or 2」"]
        );
        assert_eq!(app.ui.borrow().profiles, ["zgo-or", "zgo-or 2"]);
        let superseded = uuid::Uuid::new_v4();
        app.ui
            .borrow_mut()
            .updating
            .insert("zgo-or".into(), superseded);
        // The same link again refreshes its own profile without asking.
        app.ui
            .borrow_mut()
            .settings
            .profile_selections
            .insert("zgo-or".into(), [("choice".into(), "a".into())].into());
        imported(&link, Ok(download(Some(profile(&["a"])), "\"1\"")));
        assert_eq!(shell.take_alerts(), ["已导入订阅「zgo-or」"]);
        assert_eq!(app.ui.borrow().profiles.len(), 2);
        assert_eq!(app.ui.borrow().settings.selections["choice"], "a");

        app.finish_download(
            &shell,
            subscription::Event::Updated {
                id: superseded,
                name: "zgo-or".into(),
                url: link.clone(),
                manual: false,
                result: Ok(download(Some(profile(&["outdated"])), "old")),
            },
        );
        assert_eq!(saved("zgo-or"), profile(&["a"]));
        assert!(app.ui.borrow().updating.is_empty());

        // An automatic update saves new content quietly and keeps the node choices.
        app.ui
            .borrow_mut()
            .settings
            .selections
            .insert("proxy".into(), "a".into());
        updated(
            &link,
            false,
            Ok(download(Some(profile(&["a", "c"])), "\"2\"")),
        );
        assert!(shell.take_alerts().is_empty());
        assert_eq!(saved("zgo-or"), profile(&["a", "c"]));
        assert_eq!(app.ui.borrow().settings.selections["proxy"], "a");
        assert_eq!(Settings::load().routing["zgo-or"], local_plan);
        assert_eq!(
            app.ui.borrow().settings.subscriptions["zgo-or"]
                .etag
                .as_deref(),
            Some("\"2\"")
        );
        // An unchanged profile keeps its copy and reports so when asked for.
        updated(&link, true, Ok(download(None, "\"2\"")));
        assert_eq!(shell.take_alerts(), ["订阅「zgo-or」已更新"]);
        assert_eq!(saved("zgo-or"), profile(&["a", "c"]));

        assert_eq!(
            fs::read_to_string(temporary.path().join("Backups/Subscriptions/zgo-or.yaml")).unwrap(),
            profile(&["a"])
        );
        // A failed automatic update is recorded for a later retry; a manual one is reported.
        updated(&link, false, Err("HTTP 404".into()));
        assert!(shell.take_alerts().is_empty());
        {
            let ui = app.ui.borrow();
            let entry = &ui.settings.subscriptions["zgo-or"];
            assert!(entry.error.is_some() && entry.failed > 0);
            assert!(!entry.due(subscription::now()));
            assert!(subscription_status(&ui).unwrap().contains("失败"));
        }
        updated(&link, true, Err("HTTP 404".into()));
        assert_eq!(shell.take_alerts(), ["FlowBar"]);
        assert_eq!(saved("zgo-or"), profile(&["a", "c"]));
        // A result for a link the profile no longer uses is dropped.
        updated(
            "https://old.example.com/x",
            true,
            Ok(download(Some(profile(&["z"])), "\"z\"")),
        );
        assert!(shell.take_alerts().is_empty());
        assert_eq!(saved("zgo-or"), profile(&["a", "c"]));

        // Content that is not a profile never reaches the saved copy.
        imported(&link, Err("订阅内容不是可用的 rill / mihomo 配置".into()));
        assert_eq!(shell.take_alerts(), ["FlowBar"]);
        assert_eq!(saved("zgo-or"), profile(&["a", "c"]));

        // Removing a profile, or replacing it with a local file, ends its subscription.
        app.act(&shell, Action::Profile("zgo-or 2".into())).unwrap();
        shell.answers.borrow_mut().push_back(0);
        app.act(&shell, Action::RemoveProfile).unwrap();
        let file = temporary.path().join("zgo-or.yaml");
        fs::write(&file, profile(&["local"])).unwrap();
        let settings = config::import_profile(&file, Some("zgo-or")).unwrap();
        assert!(settings.subscriptions.is_empty());
        assert_eq!(config::profiles(), ["zgo-or"]);
        config::TEST_HOME.with(|home| *home.borrow_mut() = None);
    }
}
