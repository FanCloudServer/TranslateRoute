# TranslateRoute

TranslateRoute 是一个基于 **Tauri 2 + React 19 + Rust** 的跨平台桌面翻译路由：

- **本机极速直连**：在 `127.0.0.1:19009/v1` 提供 OpenAI 兼容接口，FluentRead 等阅读工具直接调用本机，请求由桌面端签名后直连阿里云 / 火山引擎 / Azure，避免「国内 → 海外 ARM → 国内云厂商」的双跨海 RTT。
- **统一配置与共享额度**：云厂商凭据、渠道优先级、告警与熔断阈值只保存在 ARM 管理后台。桌面端用独立的 `EDGE_SYNC_TOKEN` 拉取配置、异步批量上报用量，Windows 与 macOS 共享同一个 600 万字符月度总池。
- **原生轻量常驻**：Rust 核心 + 系统托盘 + 开机自启，安装包无需 Node.js 运行时。

## 架构

```text
FluentRead ──HTTP──► 127.0.0.1:19009/v1 ──► 路由 / 缓存 / 预扣熔断
                                                │
                                                ├──► 阿里云（专业版 / 通用版）
                                                ├──► 火山引擎
                                                └──► Azure Translator

桌面端 ──HTTPS(EDGE_SYNC_TOKEN)──► ARM /translate-api/v1/sync/*
                                      ├── GET  bootstrap：配置、凭据、全网用量基线
                                      └── POST usage：幂等批量上报增量
```

安全边界：

- 本地 HTTP 服务**只绑定 `127.0.0.1`**，不监听局域网或公网；可选本地 Bearer 校验。
- `PROXY_API_KEY` 与 `EDGE_SYNC_TOKEN` 完全隔离，同步令牌不能用于普通翻译接口。
- 云厂商凭据只驻留内存；`config.json` 以 `0600` 保存，令牌不写入日志，也不随事件日志上报。
- 路由模式：`auto` 按优先级故障转移；`fast` 按 EWMA 延迟择优。命中额度预警/熔断或上游错误时，渠道进入 30 秒冷却。

## 目录

```text
TranslateRoute/
├── src/                        # React 19 + Vite + Tailwind Flat UI
│   ├── api/tauri.ts            # 类型化 IPC 封装（Tauri 外自动进入演示模式）
│   ├── pages/                  # 总览 / 设置 / 日志
│   └── styles/index.css        # 亮暗双模式主题变量
├── src-tauri/
│   ├── src/lib.rs              # 托盘、单实例、自启、IPC commands
│   ├── capabilities/default.json
│   ├── tauri.conf.json
│   └── crates/translateroute-core/   # 无 Tauri/GTK 依赖的代理核心
├── .github/workflows/release.yml
└── package.json
```

## 本地开发

前置条件：

- Rust stable（Tauri 2 最新版对 stable 版本要求较高，建议直接使用最新 stable）
- Node.js `20+` 与 npm
- Windows：WebView2 Runtime（Windows 10/11 通常已内置）
- macOS：Xcode Command Line Tools
- Linux：GTK3 / WebKit2GTK 开发头文件（仅桌面壳需要；Rust 核心与前端可独立测试）

```bash
# 前端依赖
npm install

# 浏览器内预览 UI（自动使用演示数据）
npm run dev

# 启动桌面应用
npm run tauri dev

# 前端类型检查与生产构建
npx tsc -b --pretty false
npm run build

# Rust 核心单测与 clippy
export PATH="$HOME/.cargo/bin:$PATH"
cargo test --manifest-path src-tauri/crates/translateroute-core/Cargo.toml
cargo clippy --manifest-path src-tauri/crates/translateroute-core/Cargo.toml --all-targets -- -D warnings
```

## FluentRead 接入

1. 安装并启动 TranslateRoute，确认顶部状态为「运行中」，本地端点显示 `127.0.0.1:19009/v1`。
2. 在「设置」填入同步服务地址（例如 `https://your-sync-server.example.com/translate-api`）与 `EDGE_SYNC_TOKEN`，保存后等待首次同步完成。
3. 在 FluentRead 的 OpenAI 兼容翻译服务中填写：
   - **Base URL**：`http://127.0.0.1:19009/v1`
   - **Model**：`auto`（优先级故障转移）或 `fast`（EWMA 延迟择优）
   - **API Key**：本地未启用 Bearer 校验时可留空；启用后填入「设置」中的本地密钥。
4. 在「总览」确认四个渠道的延迟、当月用量与本地未上报字符正常刷新；「日志」可查看脱敏事件与原始 JSON。

关闭窗口默认只隐藏到系统托盘；使用托盘菜单「退出」才会停止本地服务并退出进程。
在「设置 → 系统托盘」中可隐藏托盘图标并切换图标样式（单色模板 / 深色单色 / 应用彩色 /
自定义 PNG·ICO，≤ 2 MB，保存后立即生效）。隐藏托盘图标后，Windows / Linux 下关闭窗口会
直接停止本地服务并退出（macOS 仍可驻留，从程序坞重新打开）。


## DeepLX 多节点聚合

在服务器统一管理后台的「翻译代理」页面维护 DeepLX 节点池。TranslateRoute 通过 ARM bootstrap 自动获取配置，并在本机提供与 DeepLX 兼容的接口：

- **FluentRead DeepLX URL**：`http://127.0.0.1:19009/translate`（端口可在设置中修改）
- 兼容别名：`/deeplx/translate`
- 请求体采用 DeepLX 格式：`text`、`source_lang`、`target_lang`，其他字段会透传到上游节点。
- 节点按实测 EWMA 延迟择优；未测速节点按云端列表顺序探测。节点失败后进入可配置冷却期，当前请求自动切换下一个节点。
- 节点地址填写完整接口路径，不自动追加 `/translate`。每个节点的 API Key 只填 Token 值，默认通过 Bearer 请求头发送；无需鉴权时可留空。
- 支持查询参数 `https://deeplx.example.com/translate?token={{apiKey}}` 和路径 `https://deeplx.example.com/{{apiKey}}/translate`。保留双花括号占位符，API Key 仍单独填写；替换时自动编码，使用占位符时不额外发送 Bearer 请求头。
- 本机接口使用与其他本地接口相同的可选 Bearer API Key，与节点 API Key 分开配置。
- 「DeepLX」标签页显示同步版本、节点延迟/成功率/冷却状态，并提供一次真实上游翻译测试。

节点密钥由服务器管理后台维护，并随受保护的 bootstrap 下发；桌面端本地 SQLite 保存最近一次同步的节点池快照（数据库文件权限为 `0600`），用于断网启动。节点统计仅保存在当前进程内，应用重启后重新测量。

## 配置与数据位置

数据目录由 Tauri `app_data_dir()` 决定，常见位置：

- Windows：`%APPDATA%\xyz.fancloud.translateroute\`
- macOS：`~/Library/Application Support/xyz.fancloud.translateroute/`
- Linux：`~/.local/share/xyz.fancloud.translateroute/`

目录内包含 `config.json`（Unix 下 `0600`）、`translateroute.db`（SQLite WAL，翻译缓存 + 待上报队列 + 事件日志 + DeepLX 同步快照）。云厂商翻译渠道凭据只驻留内存；DeepLX 节点 Token 为支持离线启动，会随受保护的同步快照保存在权限为 `0600` 的本地数据库中。

## 发布

推送 `v*` 标签或手动触发 `release` workflow：

```bash
git tag v0.1.0
git push origin v0.1.0
```

GitHub Actions 会先运行 Rust 核心测试、clippy、TypeScript 检查与前端构建，然后：

- `windows-latest`：生成 x64 `.msi` 与 `.exe`
- `macos-latest` + `aarch64-apple-darwin`：生成 Apple Silicon `.dmg`
- `macos-latest` + `x86_64-apple-darwin`：生成 Intel `.dmg`

产物自动上传到对应的 GitHub Release。当前发布流程不做代码签名：Windows SmartScreen 与 macOS Gatekeeper 可能提示「未知开发者」，正式分发前可再接入证书签名与公证。

## 测试范围

- Rust 核心：解析、语种、三家签名、路由/熔断、SQLite、本地 HTTP JSON/SSE、同步幂等。
- 前端：`tsc -b` 严格类型检查 + Vite 生产构建。
- 桌面壳：GitHub Actions 在 Windows / macOS 原生环境中编译、打包并验证产物生成。

## 内置 DLX（实验性）

在 DeepLX 页启用「内置 DLX 服务」，桌面端会持久化本机启用状态并自动启动、监控子进程；首次安装默认关闭。FluentRead 仍填写桌面端原有的 `http://127.0.0.1:19009/translate`（以实际设置端口为准），Token 使用本地 API Key。建议设置本地 API Key，避免其他本机网页或程序调用。内置节点独立于 ARM 同步配置，即使未配置 ARM 也可使用。与已启用远程节点共用调度器，远程节点关闭不影响内置节点。

DLX 使用非官方在线接口，须遵守上游服务条款及限流；不是离线翻译，也不保证可用。固定上游 commit `862881f03a499572c2683742590430cbcc2ac9a7`，MIT 许可证见 `third_party/DLX-LICENSE.txt`。内部动态端口只监听回环地址，随机 Token 经 stdin 传递，父进程退出关闭管道。仅支持单文本接口；超过 1500 UTF-16 单元、非支持语种或标签模式时跳过内置节点，不进行自动分段。进程运行状态与上游真实翻译可用性分开。

本地开发/打包前安装 Go 1.27、Git、Python 3，执行 `python3 scripts/prepare-dlx.py`（Windows 使用 `python`），随后运行原 Tauri 开发或构建命令。跨平台构建时使用 `--target <Rust target triple>`。发布工作流自动构建对应平台的 Go 二进制；安装用户无需安装 Go 或 Docker。
