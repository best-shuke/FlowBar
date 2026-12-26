//! Native tray actions for local, per-profile routing overrides.
use super::{Action, App, Entry, Phase, Shell, Ui, item};
use crate::{
    config,
    routing::{self, Kind, Mode, Plan, Rule},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::fs;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Command {
    Set(Mode),
    Add(Kind),
    Delete(usize),
    First(usize),
    Retarget(usize),
    Copy(String),
    Preview,
}

fn label(mode: Mode) -> &'static str {
    match mode {
        Mode::Original => "原始规则",
        Mode::Enhanced => "增强分流",
        Mode::Custom => "自定义分流",
    }
}

fn submenu(title: String, entries: Vec<Entry>) -> Entry {
    Entry::Menu {
        title,
        entries,
        groups: false,
    }
}

pub(super) fn menu(ui: &Ui) -> Entry {
    let settings = &ui.settings;
    let plan = active_plan(ui);
    let enabled = ui.menu_enabled();
    let command = |title: &str, cmd| item(title, Some(Action::Routing(cmd)), enabled, None);
    let mut entries = vec![];
    if settings.mode != "rule" {
        entries.push(item("切换到「规则分流」后生效", None, false, None));
    }
    for mode in [Mode::Original, Mode::Enhanced, Mode::Custom] {
        entries.push(item(
            label(mode),
            Some(Action::Routing(Command::Set(mode))),
            enabled,
            Some(plan.mode == mode),
        ));
    }
    let mut rules = vec![
        command("添加域名后缀…", Command::Add(Kind::Suffix)),
        command("添加精确域名…", Command::Add(Kind::Domain)),
        command("添加进程名…", Command::Add(Kind::Process)),
    ];
    if !plan.rules.is_empty() {
        rules.push(Entry::Separator);
    }
    for (i, rule) in plan.rules.iter().enumerate() {
        let mut actions = vec![command("更改目标…", Command::Retarget(i))];
        if i > 0 {
            actions.push(command("移到最前", Command::First(i)));
        }
        actions.push(command("删除规则…", Command::Delete(i)));
        rules.push(submenu(
            format!(
                "{} · {} {} → {}",
                i + 1,
                rule.kind.code(),
                rule.value,
                rule.target
            ),
            actions,
        ));
    }
    entries.push(Entry::Separator);
    entries.push(submenu(format!("自定义规则 · {}", plan.rules.len()), rules));
    let copies: Vec<_> = ui
        .profiles
        .iter()
        .filter(|name| **name != settings.profile_name && settings.routing.contains_key(*name))
        .map(|name| command(name, Command::Copy(name.clone())))
        .collect();
    if !copies.is_empty() {
        entries.push(submenu("复制其他配置的方案".into(), copies));
    }
    entries.push(command("查询域名分流…", Command::Preview));
    submenu(format!("分流方案 · {}", label(plan.mode)), entries)
}

fn ask_target(shell: &dyn Shell) -> Option<String> {
    shell.ask_text(
        "选择分流目标",
        "输入自定义组名，同名规则共用节点选择。也可输入 DIRECT 直连或 REJECT 拦截。",
        "工作",
    )
}

fn active_plan(ui: &Ui) -> Plan {
    ui.settings
        .routing
        .get(&ui.settings.profile_name)
        .cloned()
        .unwrap_or_default()
}

impl App {
    pub(super) fn routing(&self, shell: &dyn Shell, command: Command) -> Result<()> {
        let (profile, previous, running) = {
            let ui = self.ui.borrow();
            ensure!(
                ui.menu_enabled() && ui.profiles.contains(&ui.settings.profile_name),
                "配置暂不可用。"
            );
            (
                ui.settings.profile_name.clone(),
                active_plan(&ui),
                ui.phase == Phase::Running,
            )
        };
        let mut plan = previous.clone();
        let mut change = String::new();
        match command {
            Command::Preview => {
                let Some(input) = shell.ask_text(
                    "查询域名分流",
                    "输入域名或网址，可在空格后附加进程名。本地静态预览，不访问目标网站。",
                    "api.openai.com",
                ) else {
                    return Ok(());
                };
                let (raw, process) = input
                    .trim()
                    .split_once(' ')
                    .map_or((input.trim(), None), |(raw, name)| (raw, Some(name.trim())));
                let host = routing::domain(raw)?;
                let result = {
                    let ui = self.ui.borrow();
                    ensure!(
                        ui.settings.profile_name == profile,
                        "配置已切换，请重新查询。"
                    );
                    if ui.phase == Phase::Running {
                        let rules = ui
                            .run
                            .as_ref()
                            .and_then(|run| run.rules.get())
                            .context("当前规则暂不可用。")?;
                        format!(
                            "{}\n依据当前连接的规则和最近一次节点状态，未模拟 TUN 端口保护。",
                            routing::describe(rules, &host, process, &ui.settings.mode, &ui.groups)
                        )
                    } else {
                        let yaml = fs::read_to_string(config::profile_path(&profile))?;
                        let runtime = config::render(&yaml, &ui.settings, "preview")?;
                        format!(
                            "{}\n尚未连接，只显示目标策略。",
                            routing::describe(
                                &runtime.rules,
                                &host,
                                process,
                                &ui.settings.mode,
                                &[]
                            )
                        )
                    }
                };
                shell.alert("分流预览", &result, &["确定"]);
                return Ok(());
            }
            Command::Set(mode) => plan.mode = mode,
            Command::Copy(name) => {
                change = format!(
                    "用「{name}」的方案和自定义规则替换当前方案，保留当前配置的节点选择。\n"
                );
                plan = self
                    .ui
                    .borrow()
                    .settings
                    .routing
                    .get(&name)
                    .cloned()
                    .context("来源方案已删除。")?;
            }
            Command::Add(kind) => {
                let (message, hint) = match kind {
                    Kind::Domain => ("仅匹配该域名。也可以粘贴网址。", "api.example.com"),
                    Kind::Suffix => ("匹配域名及其所有子域名。", "example.com"),
                    Kind::Process => ("输入完整进程名。需要内核能识别该进程。", "Firefox"),
                };
                let Some(value) = shell.ask_text("添加分流规则", message, hint) else {
                    return Ok(());
                };
                let Some(target) = ask_target(shell) else {
                    return Ok(());
                };
                let rule = Rule::new(kind, &value, &target)?;
                plan.rules
                    .retain(|old| old.kind != kind || !old.value.eq_ignore_ascii_case(&rule.value));
                change = format!(
                    "将 {} → {} 放在首位，同类同名规则会被替换。\n",
                    rule.value, rule.target
                );
                plan.rules.insert(0, rule);
                if plan.mode == Mode::Original {
                    plan.mode = Mode::Custom;
                }
            }
            Command::Delete(i) | Command::First(i) | Command::Retarget(i) => {
                let rule = plan.rules.get_mut(i).context("规则已变更。")?;
                match command {
                    Command::Retarget(_) => {
                        let Some(target) = ask_target(shell) else {
                            return Ok(());
                        };
                        *rule = Rule::new(rule.kind, &rule.value, &target)?;
                        change = format!("将 {} 的目标改为 {}。\n", rule.value, rule.target);
                    }
                    Command::First(_) => {
                        change = format!("将 {} 移到最前。\n", rule.value);
                        let rule = plan.rules.remove(i);
                        plan.rules.insert(0, rule);
                    }
                    _ => {
                        change = format!("删除规则 {} → {}。\n", rule.value, rule.target);
                        plan.rules.remove(i);
                    }
                }
            }
        }
        if plan == previous {
            return Ok(());
        }
        let detail = match plan.mode {
            Mode::Original => "仅使用原配置规则。已保存的自定义规则暂停生效。",
            Mode::Enhanced => {
                "依次匹配自定义规则、内置服务、原配置。服务规则可覆盖原有拦截或直连。连接后在「策略组与节点」中选择出口。"
            }
            Mode::Custom => {
                "优先匹配自定义规则，随后使用原配置。连接后可在「策略组与节点」中选择出口。"
            }
        };
        let action = if running { "应用并重连" } else { "保存" };
        let title = format!(
            "{} · {}（{} 条自定义规则）",
            profile,
            label(plan.mode),
            plan.rules.len()
        );
        if shell.alert(&title, &format!("{change}{detail}"), &[action, "取消"]) != 0 {
            return Ok(());
        }
        {
            // A modal prompt can deliver subscription and engine events. Merge with
            // the latest settings only if this is still the same plan and session state.
            let mut ui = self.ui.borrow_mut();
            ensure!(
                ui.menu_enabled()
                    && ui.settings.profile_name == profile
                    && active_plan(&ui) == previous
                    && running == (ui.phase == Phase::Running),
                "连接或方案已变化，请重试。"
            );
            let mut settings = ui.settings.clone();
            let original = plan.mode == Mode::Original;
            settings.routing.insert(profile.clone(), plan);
            if !original {
                let yaml = fs::read_to_string(config::profile_path(&profile))?;
                config::render(&yaml, &settings, "preflight")?;
            }
            settings.save()?;
            ui.settings = settings;
            ui.reconnect = running;
        }
        if running {
            self.connect(shell)?;
        }
        Ok(())
    }
}
