# 开发

## 从源码构建

FlowBar 需要 Rust 1.85 以上和 Python 3。内核是独立进程，须与目标系统和架构匹配。可直接指定现有的 [rill](https://github.com/best-shuke/rill) 可执行文件，也可以构建与 CI 相同的版本。二进制和 Geo 数据不提交到仓库。

### 构建内核

从 FlowBar 根目录运行下列命令。使用 rustup 时，rill 的 `rust-toolchain.toml` 会指定编译器。还需 CMake 和 C++ 编译器，Windows 需 NASM。

```sh
git clone https://github.com/best-shuke/rill.git .rill
git -C .rill checkout --detach "$(cat scripts/rill-revision)"
./scripts/build-core.sh .rill
```

已有同级源码时可直接运行 `./scripts/build-core.sh ../rill`，使用该目录当前代码。脚本默认将编译缓存写入 FlowBar 的 `target/rill`，将内核、依赖许可和源码提交号写入 `.agent-artifacts/core`。它启用默认桌面功能和 XPro，并在本机架构下用回环网络验证嵌套 DNS 选择和 XPro 加载。

自行提供的内核须支持 `--no-external-plugins`、`-t --compat-report` 和 `GET /configs` 的 `tun.enable` 运行状态。需要 XPro 时请启用 `--features xpro`。

### 打包 FlowBar

**macOS**（另需 Xcode Command Line Tools）：

```sh
./scripts/build.sh .agent-artifacts/core/rill
```

macOS 和 Linux 不传路径时依次查找 `.agent-artifacts/core/rill`、`../rill/target/release/rill` 和 PATH 中的 `rill`。打包只在 `dist/` 生成应用。

想像 Release 一样内置地理数据库，先运行 `./scripts/fetch-geo.sh /path/to/geo`，再把这个目录作为第二个参数传给构建脚本，Windows 上用 `-Geo` 参数。不传的话，安装包里没有数据库，第一次连接时由 FlowBar 下载。

**Windows**（另需带 Windows SDK 的 Visual Studio 生成工具），在 PowerShell 里：

```powershell
.\scripts\build-windows.ps1 -Core .agent-artifacts\core\rill.exe
```

生成的程序在 `dist\FlowBar`。构建 ARM64 版加上 `-Target aarch64-pc-windows-msvc`。

想再打成安装程序，装好 [NSIS](https://nsis.sourceforge.io/) 3.04 以上，然后运行：

```powershell
makensis -DVERSION=0.2.1 -DARCH=x86_64 scripts\installer.nsi
```

安装程序生成在 `dist\FlowBar-0.2.1-windows-x86_64-setup.exe`。`VERSION` 只用在文件名和安装界面上；`ARCH` 是 `x86_64` 或 `arm64`，要和 `dist\FlowBar` 里程序的架构一致。

**Linux**（另需 GTK 4 开发包，Debian/Ubuntu 是 `libgtk-4-dev`，Fedora 是 `gtk4-devel`）：

```sh
./scripts/build-linux.sh .agent-artifacts/core/rill
```

## 测试

CI 在三个平台上检查格式、运行 Clippy、单元测试、打包和界面测试。以下常规验证使用模拟配置和独立目录。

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

```

以下测试可能写入本机数据目录、部署服务或更改安装状态，只在专用环境执行。

```sh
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

推送标签后，`.github/workflows/release.yml` 会核对版本号，按固定提交构建 rill、下载并校验地理数据库，跑一遍测试，然后构建 5 个压缩包（macOS arm64、Windows x86_64 / ARM64、Linux x86_64 / ARM64）和 2 个 Windows 安装程序，核对归档和文件清单后，连同 `scripts/install.sh`、`scripts/install.ps1` 和 `SHA256SUMS` 一起发布 Release。安装脚本总是取最新的 Release，文档里也用 `releases/latest/download/` 链接它们。仓库必须是公开的，应用和安装脚本才能读到 Release。

应用内更新下载的是压缩包，靠 `FlowBar-<版本>-<系统>-<架构>.zip` / `.tar.gz` 这个文件名找到它，不能改名。

升级 rill 时更新 `scripts/rill-revision` 的完整提交号，同步 `Resources/LICENSE-RILL` 和 `Resources/NOTICE-RILL`，并检查配置兼容性报告与各平台冒烟测试。发布包中的 `CORE-REVISION.txt` 记录源码提交，`rill --version` 也包含短提交号。

在 GitHub Actions 手动运行 Release 工作流，会构建所有平台并创建带附件的草稿 Release；推送版本标签则正式发布。发布前应确认 CI 和各平台的界面测试均通过。

兼容旧版本升级时，包内保留名为 `mihomo`（Windows 为 `mihomo.exe`）的纯文本标记。旧版更新器和卸载器依靠这个文件识别应用目录。实际运行的是 `rill` 或 `rill.exe`。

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
| `src/api.rs` | 调用 rill 控制接口 |
| `src/update.rs` | 检查和安装更新 |
| `src/subscription.rs` | 下载和检查订阅链接，安排自动更新 |
| `src/ui/mod.rs` | 三个平台共用的界面状态、菜单和操作 |
| `src/ui/macos.rs`、`windows.rs`、`linux.rs` | AppKit、Win32、GTK 4 界面 |
| `src/ui/icon.rs` | 绘制 Windows 和 Linux 的托盘图标 |
