//! Keep the action's group and member names intact, even when a member is
//! another group. Only the visible label follows the chain to its current exit.
use super::{Action, Entry, Group, Ui, item};
use std::collections::HashMap;

pub(super) struct GroupMenu<'a> {
    ui: &'a Ui,
    by_name: HashMap<&'a str, &'a Group>,
}

impl<'a> GroupMenu<'a> {
    pub(super) fn new(ui: &'a Ui) -> Self {
        Self {
            ui,
            by_name: ui.groups.iter().map(|g| (g.name.as_str(), g)).collect(),
        }
    }

    pub(super) fn route(&self, group: &Group) -> String {
        let mut path = vec![group.name.as_str()];
        let mut current = group;
        loop {
            if current.kind.eq_ignore_ascii_case("LoadBalance") {
                path.push("负载均衡");
                break;
            }
            let next = current.current.as_str();
            if next.is_empty() {
                path.push("待选择");
                break;
            }
            if path.contains(&next) {
                path.push("循环引用");
                break;
            }
            if path.len() == 8 {
                path.push("…");
                break;
            }
            path.push(next);
            let Some(child) = self.by_name.get(next) else {
                break;
            };
            current = child;
        }
        let mut title = path.join(" → ");
        if group.selectable()
            && self
                .ui
                .settings
                .selections
                .get(&group.name)
                .is_some_and(|saved| saved != &group.current && !group.choices.contains(saved))
        {
            title.push_str("（上次选择暂不可用）");
        }
        match group.kind.as_str() {
            "URLTest" => format!("{title}（自动测速）"),
            "Fallback" => format!("{title}（故障转移）"),
            _ => title,
        }
    }

    pub(super) fn sections(&self) -> Vec<(&'static str, Vec<&'a Group>)> {
        let visible = self.ui.groups.iter().filter(|g| !g.hidden);
        let active = self
            .ui
            .settings
            .routing
            .get(&self.ui.settings.profile_name)
            .is_some_and(|plan| plan.mode != crate::routing::Mode::Original);
        if !active || !visible.clone().any(|g| crate::routing::is_overlay(&g.name)) {
            return vec![("", visible.collect())];
        }
        let mut by_section = HashMap::<_, Vec<_>>::new();
        for group in visible {
            by_section
                .entry(crate::routing::category(&group.name))
                .or_default()
                .push(group);
        }
        let mut sections = Vec::new();
        for title in [
            "通用",
            "自定义",
            "AI",
            "开发与平台",
            "影音",
            "社交",
            "游戏",
            "地区",
            "原配置",
        ] {
            if let Some(groups) = by_section.remove(title) {
                sections.push((title, groups));
            }
        }
        sections
    }

    pub(super) fn entries(&self, expanded: bool) -> Vec<Entry> {
        let mut entries = vec![];
        for (title, groups) in self.sections() {
            let headers = groups.into_iter().map(|group| Entry::Menu {
                title: self.route(group),
                entries: if expanded {
                    self.choices(group)
                } else {
                    Vec::new()
                },
                groups: false,
            });
            if title.is_empty() {
                entries.extend(headers);
            } else {
                entries.push(Entry::Menu {
                    title: title.into(),
                    entries: headers.collect(),
                    groups: false,
                });
            }
        }
        entries
    }

    pub(super) fn choices(&self, group: &Group) -> Vec<Entry> {
        let enabled = self.ui.menu_enabled();
        let testing = self
            .ui
            .testing
            .as_ref()
            .is_some_and(|test| test.group == group.name);
        let label = if testing {
            "正在测试延迟…".to_owned()
        } else if !group.choices.is_empty()
            && group
                .choices
                .iter()
                .all(|name| self.ui.delays.contains_key(name))
        {
            let count = group
                .choices
                .iter()
                .filter(|name| self.ui.delays[*name].is_some())
                .count();
            format!("重新测试 · {count}/{} 通过", group.choices.len())
        } else {
            "测试延迟".to_owned()
        };
        let mut entries = Vec::with_capacity(group.choices.len() + 2);
        entries.push(item(
            &label,
            Some(Action::Delay(group.name.clone())),
            enabled && self.ui.testing.is_none() && !group.choices.is_empty(),
            None,
        ));
        entries.push(Entry::Separator);
        entries.extend(group.choices.iter().map(|choice| {
            Entry::Item {
                title: match self.by_name.get(choice.as_str()) {
                    Some(child) => self.route(child),
                    None => choice.clone(),
                },
                detail: self
                    .ui
                    .delays
                    .get(choice)
                    .map(|delay| delay.map_or_else(|| "失败".into(), |ms| format!("{ms} ms"))),
                action: Some(Action::Select(group.name.clone(), choice.clone())),
                enabled: enabled && group.selectable(),
                checked: Some(&group.current == choice),
            }
        }));
        entries
    }
}
