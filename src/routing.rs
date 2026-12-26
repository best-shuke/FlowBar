//! Local routing plans are applied to a repaired, disposable runtime copy only.
use crate::config::name_of;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_yaml_ng::{Mapping, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    #[default]
    Original,
    Enhanced,
    Custom,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Plan {
    pub mode: Mode,
    pub rules: Vec<Rule>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
pub enum Kind {
    Domain,
    Suffix,
    Process,
}

impl Kind {
    pub fn code(self) -> &'static str {
        match self {
            Self::Domain => "DOMAIN",
            Self::Suffix => "DOMAIN-SUFFIX",
            Self::Process => "PROCESS-NAME",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Rule {
    pub kind: Kind,
    pub value: String,
    pub target: String,
}

pub fn domain(input: &str) -> Result<String> {
    let raw = input.trim();
    let host = if let Some((scheme, url)) = raw.split_once("://") {
        ensure!(
            matches!(scheme.to_ascii_lowercase().as_str(), "https" | "http"),
            "仅支持 HTTP 或 HTTPS 网址。"
        );
        let authority = url.split(['/', '?', '#']).next().unwrap_or_default();
        if let Some((host, port)) = authority.split_once(':') {
            ensure!(port.parse::<u16>().is_ok(), "网址端口无效。");
            host
        } else {
            authority
        }
    } else {
        raw
    };
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    ensure!(
        host.len() <= 253
            && host.parse::<std::net::IpAddr>().is_err()
            && host.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }),
        "请输入有效域名，例如 example.com。国际化域名请用 Punycode。"
    );
    Ok(host)
}

fn text_field(raw: &str) -> Result<String> {
    let text = raw.trim();
    ensure!(
        !text.is_empty()
            && text.chars().count() <= 80
            && !text.contains([',', '(', ')', '*', '/', '\\'])
            && !text.contains(char::is_control),
        "请使用 1 到 80 个字符，避免逗号、括号、斜线、通配符和控制字符。"
    );
    Ok(text.into())
}

impl Rule {
    pub fn new(kind: Kind, value: &str, target: &str) -> Result<Self> {
        let value = if kind == Kind::Process {
            text_field(value)?
        } else {
            domain(value)?
        };
        let target = text_field(target)?;
        Ok(Self {
            kind,
            value,
            target,
        })
    }

    fn policy(&self) -> String {
        match self.target.as_str() {
            "DIRECT" | "REJECT" => self.target.clone(),
            name => format!("FB · 自定 · {name}"),
        }
    }
}

const DEFAULT: &str = "FB · 默认代理";
const DOMESTIC: &str = "FB · 国内服务";
const FALLBACK: &str = "FB · 漏网之鱼";
const LAN: &str = "FB · 局域网";
const ADS: &str = "FB · 广告过滤";
// Order matters: specific hosts precede broader parent domains.
const SERVICES: &[(&str, &str, &str)] = &[
    (
        "AI",
        "ChatGPT",
        "chatgpt.com openai.com oaistatic.com oaiusercontent.com",
    ),
    (
        "AI",
        "Claude",
        "claude.ai claude.com anthropic.com claudeusercontent.com",
    ),
    (
        "AI",
        "Gemini",
        "gemini.google.com aistudio.google.com generativelanguage.googleapis.com ai.google.dev",
    ),
    (
        "AI",
        "AI 编程",
        "cursor.com cursor.sh cursorapi.com githubcopilot.com copilot.microsoft.com copilot-proxy.githubusercontent.com windsurf.com codeium.com",
    ),
    (
        "AI",
        "其他 AI",
        "perplexity.ai poe.com grok.com x.ai mistral.ai huggingface.co",
    ),
    (
        "影音",
        "YouTube",
        "youtube.com youtu.be ytimg.com googlevideo.com youtube-nocookie.com youtubei.googleapis.com yt3.ggpht.com",
    ),
    (
        "影音",
        "Netflix",
        "netflix.com netflix.net nflxvideo.net nflximg.net nflxso.net nflxext.com",
    ),
    (
        "影音",
        "Disney+",
        "disneyplus.com dssott.com bamgrid.com disney-plus.net",
    ),
    ("影音", "Spotify", "spotify.com scdn.co spotifycdn.com"),
    (
        "影音",
        "TikTok",
        "tiktok.com tiktokcdn.com tiktokv.com byteoversea.com",
    ),
    (
        "影音",
        "哔哩哔哩",
        "bilibili.com bilivideo.com hdslb.com biliapi.net b23.tv",
    ),
    (
        "开发与平台",
        "GitHub",
        "github.com github.io githubassets.com githubusercontent.com githubapp.com ghcr.io",
    ),
    ("开发与平台", "Docker", "docker.com docker.io dockerhub.com"),
    (
        "开发与平台",
        "Microsoft",
        "microsoft.com microsoftonline.com office.com live.com windowsupdate.com outlook.com bing.com",
    ),
    (
        "开发与平台",
        "Apple",
        "apple.com icloud.com apple-cloudkit.com mzstatic.com",
    ),
    (
        "开发与平台",
        "Google",
        "google.com googleapis.com googleusercontent.com google.co.jp google.com.hk gstatic.com google.dev",
    ),
    (
        "社交",
        "Telegram",
        "telegram.org t.me telegram.me telegram-cdn.org telegra.ph",
    ),
    (
        "社交",
        "Discord",
        "discord.com discord.gg discordapp.net discordapp.com discord.media",
    ),
    ("社交", "X / Twitter", "x.com twitter.com twimg.com t.co"),
    ("社交", "Instagram", "instagram.com cdninstagram.com"),
    ("社交", "WhatsApp", "whatsapp.com whatsapp.net wa.me"),
    (
        "游戏",
        "Steam",
        "steampowered.com steamcommunity.com steamstatic.com steamcontent.com",
    ),
    (
        "游戏",
        "其他游戏",
        "epicgames.com riotgames.com battle.net blizzard.com xbox.com nintendo.com",
    ),
];

pub fn is_overlay(name: &str) -> bool {
    name.starts_with("FB · ")
}

pub fn category(name: &str) -> &'static str {
    match name {
        DEFAULT | DOMESTIC | FALLBACK | LAN | ADS => "通用",
        _ if name.starts_with("FB · 自定 · ") => "自定义",
        _ if name.starts_with("FB · 地区 · ") => "地区",
        _ => SERVICES
            .iter()
            .find(|(_, label, _)| Some(*label) == name.strip_prefix("FB · "))
            .map_or("原配置", |(category, _, _)| category),
    }
}

fn region(name: &str) -> &'static str {
    let upper = name.to_ascii_uppercase();
    for (code, label, flag, city) in [
        ("HK", "香港", "🇭🇰", "HONG KONG"),
        ("SG", "新加坡", "🇸🇬", "SINGAPORE"),
        ("JP", "日本", "🇯🇵", "TOKYO"),
        ("US", "美国", "🇺🇸", "UNITED STATES"),
        ("TW", "台湾", "🇹🇼", "TAIPEI"),
    ] {
        if name.contains(label)
            || name.contains(flag)
            || upper.contains(city)
            || upper
                .split(|c: char| !c.is_ascii_alphabetic())
                .any(|part| part == code)
        {
            return label;
        }
    }
    "其他地区"
}

fn selector(name: &str, members: &[String], providers: bool) -> Value {
    let mut seen = HashSet::new();
    let choices = members
        .iter()
        .filter(|name| seen.insert(*name))
        .cloned()
        .map(Value::String)
        .collect();
    let mut group = Mapping::new();
    group.insert("name".into(), name.into());
    group.insert("type".into(), "select".into());
    group.insert("proxies".into(), Value::Sequence(choices));
    if providers {
        group.insert("include-all-providers".into(), true.into());
    }
    Value::Mapping(group)
}

pub fn apply(map: &mut Mapping, plan: &Plan) -> Result<()> {
    if plan.mode == Mode::Original || (plan.mode == Mode::Custom && plan.rules.is_empty()) {
        return Ok(());
    }
    let list = |key: &str| {
        map.get(key)
            .and_then(Value::as_sequence)
            .into_iter()
            .flatten()
            .filter_map(|v| name_of(&v["name"]))
            .collect::<Vec<_>>()
    };
    let nodes = list("proxies");
    let source = list("proxy-groups");
    let providers = map
        .get("proxy-providers")
        .and_then(Value::as_mapping)
        .is_some_and(|p| !p.is_empty());
    ensure!(
        !source.iter().chain(&nodes).any(|n| is_overlay(n)),
        "配置中已有以 FB · 开头的节点或组，请使用原始分流或先解决名称冲突。"
    );
    let mut rules = vec![];
    let mut custom = BTreeSet::new();
    for rule in &plan.rules {
        ensure!(
            Rule::new(rule.kind, &rule.value, &rule.target)? == *rule,
            "自定义规则格式无效。"
        );
        let target = rule.policy();
        if is_overlay(&target) {
            custom.insert(target.clone());
        }
        rules.push(Value::String(format!(
            "{},{},{target}",
            rule.kind.code(),
            rule.value
        )));
    }
    if plan.rules.iter().any(|rule| rule.kind == Kind::Process) {
        map.insert("find-process-mode".into(), "strict".into());
    }
    let mut original = map
        .remove("rules")
        .and_then(|v| match v {
            Value::Sequence(items) => Some(items),
            _ => None,
        })
        .unwrap_or_default();
    let mut groups = vec![];
    let mut choices = vec![];
    let enhanced = plan.mode == Mode::Enhanced;
    if enhanced || !custom.is_empty() {
        let tail = original.iter().filter_map(Value::as_str).find_map(|line| {
            let (kind, target) = line.split_once(',')?;
            kind.trim()
                .eq_ignore_ascii_case("MATCH")
                .then_some(target.trim())
        });
        let preferred = tail
            .filter(|n| {
                matches!(*n, "REJECT" | "REJECT-DROP")
                    || source.iter().chain(&nodes).any(|s| s == n)
            })
            .or_else(|| {
                ["节点选择", "MESL", "proxy"]
                    .into_iter()
                    .find(|n| source.iter().any(|s| s == n))
            })
            .or_else(|| source.first().or(nodes.first()).map(String::as_str))
            .unwrap_or("DIRECT");
        choices.push(preferred.into());
        let mut regions = BTreeMap::<_, Vec<String>>::new();
        for node in &nodes {
            regions.entry(region(node)).or_default().push(node.clone());
        }
        for (label, members) in regions {
            let existing = format!("{label}节点");
            if source.contains(&existing) {
                choices.push(existing);
                continue;
            }
            let name = format!("FB · 地区 · {label}");
            groups.push(selector(&name, &members, false));
            choices.push(name);
        }
        choices.extend_from_slice(&source);
        choices.extend(["DIRECT".into(), "REJECT".into()]);
        choices.extend(nodes);
        ensure!(
            choices
                .len()
                .saturating_mul(custom.len() + if enhanced { SERVICES.len() + 4 } else { 1 })
                <= 250_000,
            "分流组和节点数量过多，请精简配置。"
        );
        groups.push(selector(DEFAULT, &choices, providers));
        choices.insert(0, DEFAULT.into());
        for name in custom {
            groups.push(selector(&name, &choices, providers));
        }
    }
    if enhanced {
        enhance(&mut groups, &mut rules, &mut original, choices, providers);
    }
    rules.extend(original);
    map.insert("rules".into(), Value::Sequence(rules));
    if !groups.is_empty() {
        if map.get("proxy-groups").is_none_or(Value::is_null) {
            map.insert("proxy-groups".into(), Value::Sequence(vec![]));
        }
        map.get_mut("proxy-groups")
            .and_then(Value::as_sequence_mut)
            .context("配置中策略组格式无效。")?
            .extend(groups);
    }
    Ok(())
}

fn enhance(
    groups: &mut Vec<Value>,
    rules: &mut Vec<Value>,
    original: &mut Vec<Value>,
    mut choices: Vec<String>,
    providers: bool,
) {
    for &(_, label, domains) in SERVICES {
        let name = format!("FB · {label}");
        let mut options = choices.clone();
        if label == "哔哩哔哩" {
            options.insert(0, "DIRECT".into());
        }
        groups.push(selector(&name, &options, providers));
        for domain in domains.split_ascii_whitespace() {
            rules.push(format!("DOMAIN-SUFFIX,{domain},{name}").into());
        }
    }
    groups.push(selector(LAN, &["DIRECT".into(), "REJECT".into()], false));
    for suffix in ["localhost", "local", "home.arpa"] {
        rules.push(format!("DOMAIN-SUFFIX,{suffix},{LAN}").into());
    }
    for network in [
        "127.0.0.0/8",
        "10.0.0.0/8",
        "172.16.0.0/12",
        "192.168.0.0/16",
        "169.254.0.0/16",
        "::1/128",
        "fc00::/7",
        "fe80::/10",
    ] {
        let kind = if network.contains(':') {
            "IP-CIDR6"
        } else {
            "IP-CIDR"
        };
        rules.push(format!("{kind},{network},{LAN},no-resolve").into());
    }
    let mut domestic = choices.clone();
    domestic.insert(0, "DIRECT".into());
    groups.push(selector(DOMESTIC, &domestic, providers));
    rules.push(format!("DOMAIN-SUFFIX,cn,{DOMESTIC}").into());
    // PASS lets mihomo continue through the original rules until blocking is opted into.
    groups.push(selector(
        ADS,
        &["PASS".into(), "REJECT".into(), "DIRECT".into()],
        false,
    ));
    for host in [
        "doubleclick.net",
        "googlesyndication.com",
        "googleadservices.com",
    ] {
        rules.push(format!("DOMAIN-SUFFIX,{host},{ADS}").into());
    }
    let mut fallback = false;
    for raw in original.iter_mut() {
        let Some(line) = raw.as_str() else { continue };
        let parts = line.split(',').map(str::trim).collect::<Vec<_>>();
        if let [kind, target] = parts.as_slice() {
            if kind.eq_ignore_ascii_case("MATCH") && !fallback {
                let mut options = choices.clone();
                if crate::config::BUILTIN_POLICIES.contains(target) {
                    options.insert(0, (*target).into());
                }
                groups.push(selector(FALLBACK, &options, providers));
                *raw = format!("MATCH,{FALLBACK}").into();
                fallback = true;
            }
        } else if matches!(
            parts.as_slice(),
            ["GEOIP", "CN", "DIRECT"] | ["GEOIP", "CN", "DIRECT", "no-resolve"]
        ) {
            *raw = line.replacen("DIRECT", DOMESTIC, 1).into();
        }
    }
    if !fallback {
        choices.insert(0, "DIRECT".into());
        groups.push(selector(FALLBACK, &choices, providers));
        original.push(format!("MATCH,{FALLBACK}").into());
    }
}

/// Only evaluate predicates with sufficient local information. An earlier rule
/// requiring the resolver, process metadata or a provider makes a hit tentative.
struct Hit<'a> {
    pub rule: &'a str,
    pub target: &'a str,
    pub uncertain: bool,
}

fn lookup<'a>(
    rules: &'a [String],
    host: &str,
    process: Option<&str>,
    ads: &str,
) -> Option<Hit<'a>> {
    let mut uncertain = false;
    for line in rules {
        let mut fields = line.split(',').map(str::trim);
        let kind = fields.next()?.to_ascii_uppercase();
        let Some(value) = fields.next() else {
            uncertain = true;
            continue;
        };
        let target = if kind == "MATCH" {
            value
        } else {
            let Some(target) = fields.next() else {
                uncertain = true;
                continue;
            };
            target
        };
        let matches = match kind.as_str() {
            "DOMAIN" => host.eq_ignore_ascii_case(value),
            "DOMAIN-SUFFIX" => {
                let suffix = value.to_ascii_lowercase();
                host == suffix
                    || host
                        .strip_suffix(&suffix)
                        .is_some_and(|prefix| prefix.ends_with('.'))
            }
            "DOMAIN-KEYWORD" => host.contains(&value.to_ascii_lowercase()),
            "PROCESS-NAME" if process.is_some() => {
                process.is_some_and(|name| name.eq_ignore_ascii_case(value))
            }
            "MATCH" => true,
            "IP-CIDR" | "IP-CIDR6" if target == LAN => false,
            _ => {
                uncertain = true;
                continue;
            }
        };
        if matches {
            if target == "PASS" || (target == ADS && ads == "PASS") {
                continue;
            }
            return Some(Hit {
                rule: line,
                target,
                uncertain,
            });
        }
    }
    None
}

pub fn describe(
    rules: &[String],
    host: &str,
    process: Option<&str>,
    mode: &str,
    groups: &[crate::api::Group],
) -> String {
    let current = |name: &str| groups.iter().find(|g| g.name == name);
    let ads = current(ADS).map(|g| g.current.as_str()).unwrap_or("PASS");
    let (rule, mut target, uncertain) = match mode {
        "direct" => ("全部直连", "DIRECT", false),
        "global" => ("全局代理", "GLOBAL", false),
        _ => match lookup(rules, host, process, ads) {
            Some(hit) => (hit.rule, hit.target, hit.uncertain),
            None => return format!("{host}\n没有可静态匹配的规则。实际结果由内核决定。"),
        },
    };
    let mut path = vec![target];
    while let Some(group) = current(target) {
        target = &group.current;
        if target.is_empty() || group.kind == "LoadBalance" {
            path.push("由内核动态选择");
            break;
        }
        if path.contains(&target) || path.len() >= 16 {
            path.push("…");
            break;
        }
        path.push(target);
    }
    let hint = if uncertain {
        "\n前面还有动态规则或未知进程条件，实际出口可能不同。"
    } else {
        ""
    };
    format!("{host}\n{rule}\n{}{}", path.join(" → "), hint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::Group,
        config::{self, Settings},
    };

    const MESL: &str = "proxies:
  - {name: HK01, type: http, server: hk.911-gt2-rs.com, port: 443}
  - {name: JP02, type: http, server: jp.911-gt3-rs.com, port: 443}
proxy-groups:
  - {name: 节点选择, type: select, proxies: [香港节点, JP02]}
  - {name: 香港节点, type: select, proxies: [HK01]}
rules: ['GEOIP,CN,DIRECT', 'MATCH,节点选择']
";
    fn settings(mode: Mode, rules: Vec<Rule>) -> Settings {
        let mut settings = Settings::default();
        settings
            .routing
            .insert(settings.profile_name.clone(), Plan { mode, rules });
        settings
    }

    #[test]
    fn original_is_reversible_and_enhanced_keeps_dns_and_tun_guards() {
        let custom = vec![Rule::new(Kind::Suffix, "example.com", "工作").unwrap()];
        let base = config::render(MESL, &Settings::default(), "test").unwrap();
        let mut prefs = settings(Mode::Original, custom);
        let original = config::render(MESL, &prefs, "test").unwrap();
        assert_eq!(original.yaml, base.yaml);
        prefs.routing.get_mut(&prefs.profile_name).unwrap().mode = Mode::Enhanced;
        let runtime = config::render(MESL, &prefs, "test").unwrap();
        let root = config::parse(&runtime.yaml).unwrap();
        let base = config::parse(&base.yaml).unwrap();
        for field in ["dns", "proxies", "tun"] {
            assert_eq!(root[field], base[field]);
        }
        assert_eq!(root["rules"][0], base["rules"][0]);
        assert_eq!(root["rules"][1], base["rules"][1]);
        assert_eq!(
            runtime.rules[0],
            "DOMAIN-SUFFIX,example.com,FB · 自定 · 工作"
        );
        assert_eq!(runtime.rules.last().unwrap(), "MATCH,FB · 漏网之鱼");
        assert!(runtime.rules.contains(&"GEOIP,CN,FB · 国内服务".to_owned()));
        let groups = root["proxy-groups"].as_sequence().unwrap();
        let choices = |name: &str| {
            groups
                .iter()
                .find(|g| g["name"].as_str() == Some(name))
                .unwrap()["proxies"]
                .as_sequence()
                .unwrap()
        };
        assert_eq!(choices(DEFAULT)[0].as_str(), Some("节点选择"));
        assert_eq!(choices(FALLBACK)[0].as_str(), Some(DEFAULT));
        let names: Vec<_> = choices("FB · ChatGPT")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(names.iter().filter(|n| **n == "香港节点").count(), 1);
        for member in [
            "JP02",
            "HK01",
            "FB · 地区 · 日本",
            DEFAULT,
            "DIRECT",
            "REJECT",
        ] {
            assert!(names.contains(&member));
        }
        assert!(!runtime.groups.iter().any(|g| g == "FB · 地区 · 香港"));
    }

    #[test]
    fn all_service_domains_reach_their_own_selector_and_respect_label_boundaries() {
        let runtime = config::render(MESL, &settings(Mode::Enhanced, vec![]), "test").unwrap();
        let check = |host: &str| lookup(&runtime.rules, host, None, "PASS").unwrap().target;
        for &(section, label, domains) in SERVICES {
            let policy = format!("FB · {label}");
            assert_eq!(category(&policy), section);
            assert!(runtime.groups.contains(&policy));
            for domain in domains.split_ascii_whitespace() {
                assert_eq!(check(domain), policy, "{domain}");
                assert_eq!(check(&format!("api.{domain}")), policy);
            }
        }
        for domain in [
            "notopenai.com",
            "openai.com.attacker.net",
            "doubleclick.net",
        ] {
            assert_eq!(check(domain), FALLBACK);
        }
        assert_eq!(check("printer.local"), LAN);
        assert_eq!(check("example.cn"), DOMESTIC);
        assert_eq!(
            lookup(&runtime.rules, "ad.doubleclick.net", None, "REJECT")
                .unwrap()
                .target,
            ADS
        );
        assert!(
            lookup(&runtime.rules, "example.net", None, "PASS")
                .unwrap()
                .uncertain
        );
    }

    #[test]
    fn custom_rules_share_a_selector_and_precede_builtins() {
        let rules = vec![
            Rule::new(Kind::Process, "Example App", "工作").unwrap(),
            Rule::new(Kind::Domain, "HTTPS://API.OpenAI.com:443/api?a=1", "DIRECT").unwrap(),
            Rule::new(Kind::Suffix, "openai.com.", "工作").unwrap(),
        ];
        for mode in [Mode::Enhanced, Mode::Custom] {
            let r = config::render(MESL, &settings(mode, rules.clone()), "test").unwrap();
            assert_eq!(
                r.groups.iter().filter(|g| *g == "FB · 自定 · 工作").count(),
                1
            );
            assert_eq!(
                r.groups.iter().any(|g| g == "FB · ChatGPT"),
                mode == Mode::Enhanced
            );
            assert_eq!(
                lookup(&r.rules, "api.openai.com", Some("example app"), "PASS")
                    .unwrap()
                    .target,
                "FB · 自定 · 工作"
            );
            assert_eq!(
                lookup(&r.rules, "api.openai.com", Some("other"), "PASS")
                    .unwrap()
                    .target,
                "DIRECT"
            );
            assert!(
                lookup(&r.rules, "api.openai.com", None, "PASS")
                    .unwrap()
                    .uncertain
            );
            assert_eq!(
                lookup(&r.rules, "a.api.openai.com", None, "PASS")
                    .unwrap()
                    .target,
                "FB · 自定 · 工作"
            );
        }
    }

    #[test]
    fn rejects_bad_fields_and_namespace_collisions() {
        for input in [
            "*.com",
            "x..y",
            ".example.net",
            "https://user@example.org/",
            "x,y",
            "127.0.0.1",
            "a\nb",
        ] {
            assert!(domain(input).is_err(), "{input}");
        }
        for input in ["", "x,REJECT", "new\nrule", "foo/*"] {
            assert!(Rule::new(Kind::Process, input, "工作").is_err());
            assert!(Rule::new(Kind::Suffix, "example.org", input).is_err());
        }
        let collision = MESL.replace("香港节点", "FB · ChatGPT");
        assert!(config::render(&collision, &settings(Mode::Enhanced, vec![]), "test").is_err());
        assert!(config::render(&collision, &Settings::default(), "test").is_ok());
    }

    #[test]
    fn preview_follows_current_groups_and_respects_core_mode() {
        let group = |name: &str, current: &str| Group {
            name: name.into(),
            current: current.into(),
            choices: vec![],
            kind: "Selector".into(),
            hidden: false,
        };
        let groups = [
            group("GLOBAL", "JP"),
            group("AI", "地区"),
            group("地区", "HK"),
        ];
        let rules = [
            "RULE-SET,blocked,REJECT".into(),
            "DOMAIN-KEYWORD,example,AI".into(),
        ];
        let preview = |mode| describe(&rules, "example.org", None, mode, &groups);
        assert!(preview("rule").contains("AI → 地区 → HK"));
        assert!(preview("rule").contains("实际出口可能不同"));
        assert!(preview("global").contains("GLOBAL → JP"));
        assert!(preview("direct").ends_with("DIRECT"));
    }
}
