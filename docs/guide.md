# 使用说明

## 安装

用安装脚本或 Windows 安装程序最省事：自动选对平台和架构，装到当前用户自己的目录里（应用内更新需要这样），装好后直接打开。以后再运行一次就是更新到最新版。正在运行的 FlowBar 会先被退出，连接会断开。

**macOS 和 Linux**，在终端运行：

```sh
curl -fsSL https://github.com/best-shuke/FlowBar/releases/latest/download/install.sh | sh
```

- macOS 装到 `~/Applications/FlowBar.app`；`/Applications` 里已经有 FlowBar 的话，就更新那一份。用 curl 下载的应用没有隔离标记，Gatekeeper 不会拦。
- Linux 装到 `~/.local/opt/FlowBar`，并在应用菜单里加一个启动器。缺少 GTK 4 时，脚本会提示该装哪个包。

**Windows**：从 [Releases](https://github.com/best-shuke/FlowBar/releases/latest) 下载 `FlowBar-<版本>-windows-x86_64-setup.exe`（ARM 电脑用 `windows-arm64-setup.exe`），双击运行。SmartScreen 提示「Windows 已保护你的电脑」时，点「更多信息 → 仍要运行」。也可以在 PowerShell 里运行下面这行，它会静默运行同一个安装程序，不会出现 SmartScreen 提示：

```powershell
irm https://github.com/best-shuke/FlowBar/releases/latest/download/install.ps1 | iex
```

安装程序装到 `%LOCALAPPDATA%\Programs\FlowBar`，添加开始菜单快捷方式，不需要管理员权限。

### 手动安装

也可以下载压缩包自己解压。FlowBar 要放在自己有写权限的目录里，应用内更新才能替换它。

**macOS**：解压后把 `FlowBar.app` 放进 `~/Applications`。应用只有 ad hoc 签名，用浏览器下载的话，第一次打开会被 Gatekeeper 拦下，到「系统设置 → 隐私与安全性」里允许一下就好。

**Windows**：解压到比如 `%LOCALAPPDATA%\Programs\FlowBar`，运行里面的 `FlowBar.exe`。如果 SmartScreen 提示「Windows 已保护你的电脑」，点「更多信息 → 仍要运行」。

**Linux**：

```sh
mkdir -p ~/.local/opt
tar -xzf FlowBar-<版本>-linux-x86_64.tar.gz -C ~/.local/opt
~/.local/opt/FlowBar/flowbar
```

想让它出现在应用菜单里，可以加一个启动器：

```sh
cat > ~/.local/share/applications/dev.local.FlowBar.desktop <<EOF
[Desktop Entry]
Type=Application
Name=FlowBar
Exec=$HOME/.local/opt/FlowBar/flowbar
Icon=$HOME/.local/opt/FlowBar/flowbar.png
Categories=Network;
EOF
```

### 卸载

macOS 和 Linux 上，卸载前先在设置里关掉「登录时打开」，再退出 FlowBar。

- **macOS**：把 `FlowBar.app` 移到废纸篓。使用过 TUN 后，可在终端移除当前用户的后台服务（会要求管理员密码）：

  ```sh
  sudo launchctl bootout "system/dev.local.FlowBar.tun.$(id -u)"
  sudo rm -f "/Library/LaunchDaemons/dev.local.FlowBar.tun.$(id -u).plist"
  sudo rm -rf "/Library/Application Support/FlowBar/$(id -u)/Helper"
  sudo rm -f "/Library/Application Support/FlowBar/$(id -u)/helper.sock"
  ```
- **Windows**：在「设置 → 应用」里卸载 FlowBar，它会一并移除开始菜单快捷方式和登录启动项。手动安装的直接删掉目录。
- **Linux**：删除 `~/.local/opt/FlowBar` 和 `~/.local/share/applications/dev.local.FlowBar.desktop`。

导入的配置、设置和日志留在用户数据目录里（见[数据存放位置](#数据存放位置)），不需要的话手动删掉。

## 使用

1. 打开 FlowBar，从菜单或设置里导入 YAML 配置，或者粘贴订阅链接（见[订阅](#订阅)）。支持 YAML 锚点和合并键。
2. 点「启动连接」。TUN 模式要管理员权限：macOS 首次连接时授权安装后台服务，后续连接、切换配置和登录后自动连接无需重复输入密码；应用升级后首次连接需授权升级服务。Windows 使用 UAC，Linux 使用 polkit。
3. 连上以后在菜单里选模式、策略组和节点。关掉设置窗口后 FlowBar 仍在后台运行。

启动过程中可点「取消连接」。已连接时，点菜单里的「重新连接」可重新加载配置。启动前 FlowBar 会检查代理、控制接口和已启用的 DNS 端口，发现冲突时会提示具体端口和协议。

另外几点：

- 开 TUN 前先退出其他代理客户端（比如 Clash Verge），否则路由会冲突。
- TUN 默认开启。关掉 TUN 后 FlowBar 不会改系统代理，需要在各个程序里自己填代理地址。
- macOS 后台服务由 launchd 管理，重启后仍可复用；如果系统禁用了后台项目，请在「系统设置 → 通用 → 登录项与扩展」中允许 FlowBar。

默认端口如下，可以在设置里改：

| 用途 | 地址 |
| --- | --- |
| HTTP / SOCKS | `127.0.0.1:17890` |
| 控制接口 | `127.0.0.1:19090` |
| DNS | `127.0.0.1:15353` |

**macOS**：登录时打开用的是系统登录项，第一次开启时系统可能会让你去登录项设置里批准。TUN 模式改的系统 DNS 在断开后会自动恢复。

**Windows**：左键点托盘图标打开设置，右键打开菜单。TUN 用的是 mihomo 自带的 Wintun，不用另装驱动。

**Linux**：托盘基于 StatusNotifierItem，KDE Plasma 和 Xfce 直接能用，GNOME 需要 AppIndicator 扩展（Ubuntu 默认装了）。桌面没有托盘时，设置窗口就是主界面，关掉窗口会退出 FlowBar 并断开连接。TUN 通过 `pkexec` 提权，DNS 由 TUN 劫持，不会改系统的 DNS 设置。

### 订阅

订阅链接是一个返回完整 mihomo YAML 的 `https://` 地址。在菜单「配置 → 从订阅链接导入…」，或设置窗口的「导入配置…」里选「从订阅链接导入…」，粘贴链接即可。FlowBar 下载后检查内容，能解析才保存为一份配置并切换过去，配置名取服务器给的文件名（`Content-Disposition`），没有就用域名。

之后 FlowBar 会自动更新：按服务器的 `profile-update-interval`（小时，1 到 168）更新，没有就每 24 小时一次。启动 10 秒后和之后每小时检查一次是否到期，带上 `ETag`，内容没变时服务器只回 304。也可以在「配置 → 更新订阅」里立刻更新全部订阅。

- 正在使用的配置在连接时被自动更新，不会打断连接，菜单和设置窗口显示「订阅已更新，重新连接后生效」；手动更新时会自动重新连接。
- 下载失败、链接失效（HTTP 401/403/404/410）或内容不是 mihomo YAML 时，保留原来的配置，一小时后再试；手动更新会弹出原因。Base64 节点列表一类的订阅不支持。
- 如果原有的策略组或规则全部消失、节点和节点提供者同时清空，或者策略组和规则数量都降到原来的一半以下，自动更新会保留现有配置，并在菜单中标记「订阅待确认」。点「更新订阅」或重新导入同一链接会显示前后数量，可以保留原配置或备份后替换。这个检查无法识别所有分流变化。
- 每份配置各自记住节点选择，更新或重新导入同一个订阅链接后，仍然可用的选择会保留。手动更新也会应用已经下载、等待重连的版本。
- 订阅内容变更时，FlowBar 会把上一份配置保存在数据目录的 `Backups/Subscriptions/` 下，每个配置名保留一份。要恢复时，停止连接后从这里导入 YAML。备份含有节点凭据，删除配置后仍会保留。
- 在下载期间删除或替换订阅后，旧请求返回的内容会被丢弃。保存设置失败时，FlowBar 会尝试恢复原配置，恢复失败会单独提示。
- 订阅链接只接受 HTTPS，重定向也必须是 HTTPS。请求先直接发出，失败且开着本地代理（非 TUN）时再经代理重试一次。
- 链接保存在 `settings.json`（Unix 权限 0600）。下载时，FlowBar 通过标准输入把链接和 ETag 交给 curl，避免在进程参数和报错中显示密钥。
- 用本地文件替换订阅配置，或删除这份配置，就会停止自动更新。

### 多份配置

每导入一个 YAML 文件或订阅链接就多一份配置，以文件名命名。在菜单的「配置」子菜单或设置窗口的下拉列表里切换。连接开着时切换，FlowBar 会断开后用新配置重新连接，macOS 会复用已授权的后台服务，Windows 和 Linux 会重新请求管理员授权。每份配置各自记住选过的节点。

导入的文件和已有配置同名（不区分大小写）时，可以替换原来的那份，比如订阅更新后；也可以另存为新配置，比如两个机场的文件都叫 `config.yaml`。不再需要的配置在「配置」子菜单里删除，只会删掉 FlowBar 保存的副本。

FlowBar 在运行配置中关闭 mihomo 的 `profile.store-selected`，由 FlowBar 按配置恢复选择，避免内核把一份配置的同名策略组选择带到另一份。若节点提供者暂时没有返回上次选择的节点，菜单会显示「上次选择暂不可用」和内核当前出口。FlowBar 保留该选择，下次连接时再尝试恢复。也可以手动选择其他节点。

几份配置共用 `Data/` 目录。如果两份配置的 file 类型 provider 用了同一个相对路径，后导入的会覆盖先导入的。

### 分流方案

从 0.12.0 起，每份配置都可以单独选择分流方案。新旧配置默认使用「原始规则」。分流方案只在「分流模式 → 规则分流」下生效。连接中修改方案或规则需要确认重连，切换组内节点可以直接生效。

| 分流方案 | 匹配顺序 |
| --- | --- |
| 原始规则 | 使用原配置的规则，暂停自定义规则，保留已保存的选择 |
| 增强分流 | 自定义规则 → 内置服务和通用规则 → 原配置。内置规则可能优先于原有的直连或拦截规则 |
| 自定义分流 | 自定义规则 → 原配置，适合只想增加少数例外的配置 |

#### 给 MESL 分别选择节点

1. 在「分流方案」中选择「增强分流」并确认。连接后打开「策略组与节点」。
2. 在「AI → FB · ChatGPT」选择日本节点，再在「AI → FB · Claude」选择香港节点。YouTube 在「影音」里，GitHub 在「开发与平台」里。原订阅的选择器保留在「原配置」里。
3. 如果想让一批服务共用出口，在服务组选择「FB · 默认代理」，然后在「通用」里设置默认代理。选了具体节点的服务独立生效。选了同一个地区组的服务会一起跟随该地区的选择。
4. 用「分流方案 → 查询域名分流」输入域名或网址，例如 `api.openai.com`。可在空格后附加进程名。查询只在本机匹配规则，不发出网络请求。

增强分流内置 23 个服务组，按域名匹配，无需额外下载规则库。地区组根据配置中静态节点的名称推断，优先复用已有的同名地区组。通过 provider 动态加载的节点可直接在服务组选择。分流不会改变 MESL 的节点 DNS 策略。

「通用」里的国内服务和局域网默认直连。哔哩哔哩也默认直连。「广告过滤」默认使用 PASS 继续匹配后面的规则，选择 REJECT 才会拦截内置的三个广告域名及其子域名。「漏网之鱼」处理最后的 MATCH。原有的 GEOIP,CN,DIRECT 会转到国内服务组。TUN 的代理服务器端口保护仍在分流规则之前。

#### 自定义规则

选择「分流方案 → 自定义规则」。可添加精确域名、域名后缀（包含域名本身和子域名）或进程名。目标填组名，例如「工作」，连接后就能在「策略组与节点 → 自定义」中给这个组选节点。相同组名共用出口。目标也可直接填 DIRECT 或 REJECT。进程规则依赖内核识别进程的能力。

新规则放在最前，同类型同名规则会被替换。点已有规则可以更改目标、移到最前或删除。在原始规则下添加规则会提示保存到自定义分流。方案和规则按配置名保存，订阅更新不会覆盖，删除配置会一并删除。复制其他配置的方案会替换本配置的规则，节点选择仍各自独立。

查询结果是静态预览。连接时使用当前会话的规则和最近一次刷新获得的节点信息，未连接时只显示目标策略。规则集、GEOIP、端口、进程识别和动态负载均衡等因素都可能影响实际出口。内置域名不能覆盖服务的所有第三方资源或直接 IP 连接。

### 策略组和节点延迟

菜单会沿着已选的子组显示当前出口。例如「AI → 主代理 → 日本节点 → 东京 01」表示 AI 跟随主代理，而主代理使用日本节点组。切换「日本节点」会同时影响所有跟随它的策略组。如果只想调整 AI 的出口，直接在 AI 组选择其他节点即可。负载均衡组没有固定出口。自动测速和故障转移组由内核选择，菜单中可以查看成员和测速。

macOS 在展开一个组时才加载它的节点菜单。测速时只刷新当前展开的节点列表，其他列表在下次打开时刷新。标记为 `hidden` 的组不单列，仍可在其他组的选择路径中看到。

连接以后，在「策略组与节点」里打开一个策略组，点最上面的「测试延迟」。内核会通过组里的每个节点访问 `http://www.gstatic.com/generate_204`，节点右边显示从本机经节点访问测试地址的耗时。5 秒内未成功的节点显示「失败」。DNS 解析失败、连接被拒绝和请求超时都可能产生这个结果。

FlowBar 一次只手动测试一个组，避免多个组同时测试相同节点。组内所有成员都有结果后，按钮会显示通过数和总数。同名节点可在不同组共享结果，换出口后会清除旧的组延迟，断开连接后清空全部结果。测试过程中新增的节点要等下次测速才会显示结果。配置中自动测速和故障转移组的定时检查仍由内核执行。

### IPv6

IPv6 默认关闭，不管导入的配置里怎么写：内核不用 IPv6 解析和连接，DNS 也不返回 IPv6 地址，网站都走 IPv4。用 TUN 时还会挡住 IPv6，免得它绕过代理：

- **Linux**：IPv6 全部不可达。
- **Windows**：拦截其他程序的 IPv6 连接，以及不经过 TUN 的 DNS 查询。个别需要直接访问局域网 DNS 的程序（比如虚拟机）可能因此受影响。
- **macOS**：系统不支持这种拦截，但系统 DNS 由 FlowBar 接管，程序拿不到 IPv6 地址。

需要 IPv6 时（比如节点地址是 IPv6），断开连接后在菜单里勾选「使用 IPv6」，内核和 DNS 就都会启用 IPv6，TUN 也会接管 IPv6 流量。没有托盘的 Linux 桌面可以把 `settings.json` 里的 `ipv6` 改成 `true`。

## 更新

「自动检查更新」默认开启：打开 FlowBar 约 10 秒后查一次 GitHub Releases，之后每天查一次。自动检查失败时不会弹窗，一小时后再试。也可以在菜单里点「检查更新…」，或者在命令行运行 `flowbar --check-update`。

FlowBar 先通过 GitHub 的最新正式发布页核对版本。当前版本已是最新时，无需消耗共享出口的匿名 API 配额。发现新版本或发布页无法识别时，再查询 GitHub API。如果发布页确认有新版本，但 API 暂时无法提供安装包信息，手动检查时可以查看发布页或稍后重试。测试分支的构建不会触发正式版更新。

只有本平台安装包的下载地址、大小和 SHA-256 信息齐全且符合预期时，才会提供「安装并重启」。FlowBar 会下载本平台的安装包，核对大小和 SHA-256，确认新版本能在这台机器上运行，然后替换旧版本，断开连接并重新打开。macOS 上还会核对签名、Bundle ID 和版本号。连接开着的时候，下载会走代理。

直接运行 `target/release/flowbar` 时只能检查更新，不能安装。

仓库是私有的，或者还没发过 Release 时，菜单里会显示「更新源不可用」。GitHub 对这两种情况都返回 404，FlowBar 分不出是哪一种。私有部署的话，关掉「自动检查更新」，自己拉代码重新构建就行。

## 数据存放位置

| 平台 | 用户数据 | TUN 运行目录（root 管理） |
| --- | --- | --- |
| macOS | `~/Library/Application Support/FlowBar/` | `/Library/Application Support/FlowBar/<uid>/` |
| Linux | `~/.local/share/flowbar/` | `/var/lib/flowbar/<uid>/` |
| Windows | `%LOCALAPPDATA%\FlowBar\` | 和用户数据相同 |

用户数据目录里有：

| 路径 | 内容 |
| --- | --- |
| `Profiles/` | 导入的配置，每份一个 YAML 副本，原文件不会被改动 |
| `settings.json` | 端口、模式、IPv6、自启、分流方案、自定义规则、节点选择和订阅链接 |
| `Data/` | Geo 数据库、provider 文件和缓存 |
| `Sessions/` | 每次连接的日志和状态，只保留最近 5 次 |

菜单中的「打开日志」打开当前或最后一次会话目录。`session.log` 记录毫秒时间戳、版本、端口、启动进度、授权服务、节点操作、测速结果和完整错误链；`core.log` 使用配置里的 `log-level`（默认 `info`），`validation.log` 记录配置检查，`download.log` 记录数据库下载。TUN 会话里的 `tun-logs` 链接通向管理员运行目录。日志不会主动写入完整配置或控制密钥；内核日志会包含连接目标，分享前请检查。

每个日志文件最多 2 MiB，写满后丢弃较早部分，保留最近约 1 MiB 并继续写入。清理旧会话时会删除对应日志，因此持续运行也不会无限增长。

## 安全

- 控制接口只监听 `127.0.0.1`，每次连接都会生成新的随机密钥。
- 运行时 FlowBar 会统一改写端口，并去掉原配置里额外的 listeners、网页面板、远程控制入口和本地代理认证。
- 运行配置里有节点密码，文件权限是 0600，内核读完就删。macOS 和 Linux 上，TUN 内核由 root 在单独的目录里运行，断开后连内核副本一起删除。
- provider 文件只能用配置目录里的相对路径，绝对路径、跳出目录的路径和符号链接都会被拒绝。
- 安装包只有 ad hoc 签名，没有开发者身份，可信度来自 GitHub 的 HTTPS 和 Release 本身。

## 常见问题

**连接失败怎么办？**

先从菜单打开日志看具体原因。端口被占用就到设置里换一个。配置写错的话，内核在启动前的配置检查阶段就会报出来。

FlowBar 退出或更新后，上一次的内核可能还没停完，有时还会遗留下来，占着端口。下次连接时 FlowBar 会先停掉这样的内核再启动新的，日志里会记下「正在停止上次会话遗留的内核」。

**MESL 节点整组测速失败**

先检查订阅是否过期，尽量使用服务商提供的完整 mihomo 配置。多个节点可能共用同一个入口域名，公共 DNS 查不到入口地址时，整组测速可能在几毫秒内就失败。旧入口在专用 DNS 上也可能已失效，这时需要更新节点列表。

如果 YAML 的 `proxies` 包含 `911-gt2-rs.com` 或 `911-gt3-rs.com` 下的节点，且没有指定上游 DNS、解析策略或回退服务器，FlowBar 会在运行配置中为相应域名添加 [mihomo 节点 DNS 策略](https://wiki.metacubex.one/config/dns/#proxy-server-nameserver-policy)。这些节点通过直连访问 MESL 的 `zone.rlose.com` 和 `radar.rlose.com`，网站和其他节点仍使用原来的默认解析方式。原始文件保持不变，处理记录见 `session.log`。在本地代理模式下，显式设置的 `dns.enable: false` 会保留。

空列表、空策略表和空值按未配置处理。如果已经为对应的 MESL 域名设置了 `proxy-server-nameserver-policy`，却缺少启用它所需的 `proxy-server-nameserver`，FlowBar 会优先用现有的 `nameserver` 补齐基础解析器，保留自定义策略。对于其他自定义 DNS 配置，请检查这两项，避免解析节点的 DNS 请求依赖该节点本身。

**从 rill 版本升级后，or-zgo 配置报 `unknown protocol: muxcool` 或有 XPro 节点**

mihomo 不支持 `smux.protocol: muxcool`。FlowBar 会在运行配置里关闭 VLESS/VMess 节点的这层多路复用，保留节点的普通连接；其他受支持的 smux 设置保持原样。旧版遇到这个错误时，可先删除对应节点里的 `smux` 块。不要直接换成 `smux`、`yamux` 或 `h2mux`，它们需要服务端支持对应协议。

XPro 是旧 rill 内核的扩展，当前内核不能连接这类节点，FlowBar 会跳过它们，并清理策略组里指向已删除节点的引用。原始 YAML 不会被修改，处理详情见 `session.log`。请选一个仍受支持且实际可用的节点；如果配置里的 DNS 写了 `#proxy`，还需要检查 `proxy` 策略组选中的节点，因为 DNS 也依赖它。

**节点能用，但连同一服务器的 SSH 超时**

0.9.1 的 TUN 防回流规则会把代理服务器的整个 IP 设为直连，即使配置要求 SSH 走代理也会被覆盖。当前源码已将自动直连范围缩小到代理服务端口，同一 IP 上的其他端口继续按原配置分流。

服务器 IP 的专用节点或策略组仍存在时，保留配置里的对应路由；如果对应项已被删除或因不受支持而停用，且配置中存在 `proxy` 节点或策略组，则将该 IP 规则改为使用 `proxy`。此回退只针对精确目标 IP（IPv4 `/32`、IPv6 `/128`），不改源地址规则或整个网段的规则，也不会因为节点暂时超时而切换。没有可用的 `proxy` 项时，仍按悬空规则处理并记录日志。原始 YAML 保持不变。

**一直显示「正在下载地理数据库」，或者提示缺少数据库**

配置里用到 `GEOIP`、`GEOSITE` 或 `IP-ASN` 规则时，内核必须先有对应的数据库才能启动。安装包自带 `geoip.metadb` 和 `GeoSite.dat`，第一次连接时直接复制到用户数据目录的 `Data/` 下，不用下载。

其他数据库（`ASN.mmdb`，以及 `geodata-mode: true` 时的 `GeoIP.dat`）由 FlowBar 在连接前下载。这时节点还没启动，只能直连。FlowBar 会先测一遍几个下载源的速度：配置里写了 `geox-url` 且能连上，就优先用它；其余按速度依次是 GitHub 和 jsDelivr 的几个镜像，一个失败就换下一个。每个下载源的结果记在 `Sessions/<会话 ID>/download.log`。下载不完整的文件会被删掉重下，不会一直卡在同一个坏文件上。下载时不会读取终端里设置的代理环境变量。

都下载不下来的话，先停止连接，把其他客户端里现成的数据库复制到用户数据目录的 `Data/` 下，再重新连接。也可以把数据库和 YAML 放在同一个目录，然后重新导入。文件名要对得上：

| 规则 | 数据库文件 |
| --- | --- |
| `GEOIP` | `Country.mmdb`、`geoip.metadb` 或 `geoip.db`；配置了 `geodata-mode: true` 时用 `GeoIP.dat` |
| `GEOSITE` | `GeoSite.dat` |
| `IP-ASN` | `ASN.mmdb` |

mmdb 和 dat 是两种格式，改文件名不能互换。配置检查的完整输出在 `Sessions/<会话 ID>/validation.log`。
