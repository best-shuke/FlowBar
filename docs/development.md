# 开发

## 从源码构建

需要 Rust 1.85 以上、Python 3，以及一个和本机系统、架构对应的 [mihomo](https://github.com/MetaCubeX/mihomo) 可执行文件，构建时会把它打进安装包。仓库里不包含 mihomo 二进制和 Geo 数据。可以用 `./scripts/fetch-mihomo.sh <版本> <平台，如 darwin-arm64> <sha256> <输出文件>` 下载并校验 mihomo 的 Release。

**macOS**（另需 Xcode Command Line Tools）：

```sh
git clone https://github.com/best-shuke/FlowBar.git
cd FlowBar
./scripts/build.sh /path/to/mihomo
cp -R dist/FlowBar.app ~/Applications/
```

不传路径时，脚本会依次查找已安装的 FlowBar 自带的内核、Clash Verge 的内核和 PATH 里的 mihomo。

想像 Release 一样内置地理数据库，先运行 `./scripts/fetch-geo.sh /path/to/geo`，再把这个目录作为第二个参数传给构建脚本，Windows 上用 `-Geo` 参数。不传的话，安装包里没有数据库，第一次连接时由 FlowBar 下载。

**Windows**（另需带 Windows SDK 的 Visual Studio 生成工具），在 PowerShell 里：

```powershell
git clone https://github.com/best-shuke/FlowBar.git
cd FlowBar
.\scripts\build-windows.ps1 -Core C:\path\to\mihomo.exe
```

生成的程序在 `dist\FlowBar`。构建 ARM64 版加上 `-Target aarch64-pc-windows-msvc`。

想再打成安装程序，装好 [NSIS](https://nsis.sourceforge.io/) 3.04 以上，然后运行：

```powershell
makensis -DVERSION=0.2.1 -DARCH=x86_64 scripts\installer.nsi
```

安装程序生成在 `dist\FlowBar-0.2.1-windows-x86_64-setup.exe`。`VERSION` 只用在文件名和安装界面上；`ARCH` 是 `x86_64` 或 `arm64`，要和 `dist\FlowBar` 里程序的架构一致。

**Linux**（另需 GTK 4 开发包，Debian/Ubuntu 是 `libgtk-4-dev`，Fedora 是 `gtk4-devel`）：

```sh
git clone https://github.com/best-shuke/FlowBar.git
cd FlowBar
./scripts/build-linux.sh /path/to/mihomo
cp -R dist/FlowBar ~/.local/opt/
```

## 测试

CI 会在 macOS、Windows 和 Linux 上跑格式检查、Clippy、单元测试、打包和界面冒烟测试。本地可以这样跑：

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked -- --test-threads=1

# 代理请求、DIRECT/REJECT、控制接口、配置检查、两个本地 DNS 和两个模拟代理的独立分流
python3 scripts/smoke-test.py

# 使用独立临时目录和模拟节点反复启停，检查端口复用、同名策略组隔离、选择恢复、失败清理和会话数量
# macOS 和 Linux 还会中断测试会话自己的内核，验证端口释放和后续启动
python3 scripts/stability-test.py --cycles 30

# 窗口操作、取消启动、节点选择、延迟测试、同名策略组跨配置切换和重连
# 省略 --skip-login 会测试登录项注册和撤销（Windows 仅在 CI 中测试）
# Linux 需要显示器和 D-Bus，前面加上 xvfb-run -a dbus-run-session --
python3 scripts/ui-smoke-test.py --skip-login

# Linux 托盘菜单和延迟测试
xvfb-run -a dbus-run-session -- python3 scripts/tray-smoke-test.py

# macOS 和 Linux 的提权启动、错误传递和停止清理
# Linux 可以设置 FLOWBAR_AUTHORIZE=sudo 来代替 pkexec
python3 scripts/privileged-smoke-test.py

# macOS 专用后台服务：一次安装授权、重复连接、跨进程复用、拒绝无关客户端
# CI 自动使用 sudo；本地运行会要求管理员密码，不覆盖已有服务
python3 scripts/helper-smoke-test.py

# 用已导入的配置完整启动、停止一次
dist/FlowBar.app/Contents/MacOS/FlowBar --engine-smoke

# Windows 安装程序：静默安装、覆盖正在运行的 FlowBar、卸载
# 会装到当前用户的 %LOCALAPPDATA%\Programs\FlowBar，最后卸载掉
pwsh -File scripts/installer-smoke-test.ps1 dist/FlowBar-0.2.1-windows-x86_64-setup.exe
```

这些测试都不开 TUN 和 DNS 接管，TUN 实际能不能联网还得在真实环境里试。登录项测试也代替不了真的重启后登录。

CI 会把打包好的 macOS 应用存成 `FlowBar-macos-arm64` 附件，保留 14 天，在 Actions 运行页面底部下载，可以用来在 Mac 上实际试 TUN。

## 发布

1. 修改 `Cargo.toml` 的 `version` 和 `Resources/Info.plist` 的 `CFBundleShortVersionString`，两者必须一致（`cargo test` 会检查）；`CFBundleVersion` 加一。然后运行 `cargo build` 更新 `Cargo.lock`。
2. 提交并推送，等 CI 通过。
3. 打标签并推送：`git tag v0.3.0 && git push origin v0.3.0`。

推送标签后，`.github/workflows/release.yml` 会核对版本号，下载并校验固定版本的 mihomo 和当天的地理数据库，跑一遍测试，然后构建 5 个压缩包（macOS arm64、Windows x86_64 / ARM64、Linux x86_64 / ARM64）和 2 个 Windows 安装程序，核对归档和文件清单后，连同 `scripts/install.sh`、`scripts/install.ps1` 和 `SHA256SUMS` 一起发布 Release。安装脚本总是取最新的 Release，文档里也用 `releases/latest/download/` 链接它们。仓库必须是公开的，应用和安装脚本才能读到 Release。

应用内更新下载的是压缩包，靠 `FlowBar-<版本>-<系统>-<架构>.zip` / `.tar.gz` 这个文件名找到它，不能改名。

升级内置的 mihomo 时，要同时修改 `release.yml` 和 `ci.yml` 里的 `MIHOMO_VERSION` 和各平台的 `sha256`（GitHub Release 页面的每个附件都列出了 SHA-256）。

在 GitHub Actions 手动运行 Release 工作流，会构建所有平台并创建带附件的草稿 Release；推送版本标签则正式发布。发布前应确认 CI 和各平台的界面测试均通过。

安装包里还有一个名为 `rill`（Windows 上是 `rill.exe`）的占位文本文件，内容见 `Resources/legacy-core-placeholder.txt`：FlowBar 0.5.0 到 0.8.2 内置的是 rill 内核，它们的应用内更新会检查新安装包里有没有 rill，这些版本的安装程序留下的卸载程序也靠它认出安装目录。等不再需要从这些版本升级时可以去掉。

## 代码结构

| 文件 | 作用 |
| --- | --- |
| `src/config.rs` | 导入 YAML，生成运行配置 |
| `src/routing.rs` | 生成分流组和规则，静态匹配域名和进程 |
| `src/ui/plans.rs` | 切换分流方案、维护自定义规则和查询出口 |
| `src/engine.rs` | 连接流程和管理员授权 |
| `src/privileged.rs` | macOS 的一次授权后台服务和双向身份验证 |
| `src/logging.rs` | 有界日志、最近内容保留和子进程输出收集 |
| `src/geo.rs` | 检查、复制和下载地理数据库 |
| `src/supervisor.rs` | 监督内核运行，管理临时 DNS |
| `src/process.rs` | 子进程生命周期 |
| `src/api.rs` | 调用 mihomo 控制接口 |
| `src/update.rs` | 检查和安装更新 |
| `src/subscription.rs` | 下载和检查订阅链接，安排自动更新 |
| `src/ui/mod.rs` | 三个平台共用的界面状态、菜单和操作 |
| `src/ui/macos.rs`、`windows.rs`、`linux.rs` | AppKit、Win32、GTK 4 界面 |
| `src/ui/icon.rs` | 绘制 Windows 和 Linux 的托盘图标 |
