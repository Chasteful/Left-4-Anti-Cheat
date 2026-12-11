# 构建工具与环境配置

`xtask` 是仓库内的 Rust 构建辅助程序，通过 Cargo 编译和启动：

```powershell
cargo run -p xtask -- <任务名>
```

## 0. 首次构建

以下以 Windows x64、MSVC 工具链为例。

### 0.1 安装 Rust

```powershell
winget install --id Rustlang.Rustup --exact --accept-package-agreements --accept-source-agreements
```

也可以使用官方安装器：<https://rustup.rs>

选择 `x86_64-pc-windows-msvc`。

验证：

```powershell
& "$env:USERPROFILE\.cargo\bin\cargo.exe" --version
```

Rust 工具链默认安装在：

```text
%USERPROFILE%\.cargo\bin\   cargo.exe、rustc.exe
%USERPROFILE%\.rustup\      Rust 工具链
```

### 0.2 配置 PATH

rustup 会将 `%USERPROFILE%\.cargo\bin` 加入当前用户的 PATH。

已启动的终端和 VSCode 不会自动继承更新后的环境变量。安装完成后请重新打开 VSCode。

验证：

```powershell
cargo --version
```

如果仍提示找不到命令，可以临时修改当前终端的 PATH：

```powershell
$env:Path = "$env:USERPROFILE\.cargo\bin;" + $env:Path
cargo --version
```

### 0.3 安装 MSVC

Rust 默认目标 `x86_64-pc-windows-msvc` 需要 MSVC C++ 编译工具、链接器（`link.exe`）和 Windows SDK。

VSCode、C/C++ 扩展和 rust-analyzer 均不提供这些工具。

检查是否已安装：

```powershell
Get-ChildItem "C:\Program Files\Microsoft Visual Studio\*\*\VC\Tools\MSVC\*\bin\Hostx64\x64\link.exe" -ErrorAction SilentlyContinue
```

没有输出时，选择一种方式安装：

- **已有 Visual Studio**：打开 Visual Studio Installer → 修改 → 勾选「使用 C++ 的桌面开发」（Desktop development with C++）。
- **仅使用 VSCode**：安装独立版 [Visual Studio Build Tools](https://aka.ms/vs/17/release/vs_BuildTools.exe)，选择相同工作负载。

也可以使用 winget：

```powershell
winget install --id Microsoft.VisualStudio.2022.BuildTools --exact `
    --accept-package-agreements --accept-source-agreements `
    --override "--quiet --wait --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```

安装后建议在 Visual Studio 开发者命令提示符中确认 `link.exe` 可用，或使用上面的路径检查。

### 0.4 安装 Node.js

```powershell
winget install --id OpenJS.NodeJS.LTS --exact --accept-package-agreements --accept-source-agreements
```

验证：

```powershell
node -v
```

项目要求 Node.js 18 或更新版本。

pnpm 由 xtask 通过 Corepack 管理，无需手动安装；确保当前 Node.js 环境提供可用的 Corepack。

### 0.5 检查环境并构建

先运行环境检查：

```powershell
cargo run -p xtask -- doctor
```

根据检查结果补齐缺失的工具或依赖。

首次运行时，SDK 尚未下载属于正常情况。

拉取固定版本的 SDK 和 MetaMod：

```powershell
cargo run -p xtask -- deps
```

再次检查：

```powershell
cargo run -p xtask -- doctor
```

确认环境满足要求后，执行构建：

```powershell
cargo run -p xtask -- build
```

构建流程：

```text
Web → Rust → C++ → dist/
```

## 1. 常见问题：找不到 cargo

典型错误：

```text
cargo : 无法将“cargo”项识别为 cmdlet、函数、脚本文件或可运行程序的名称。请检查名称的拼写，如果包括路径，请确保路径正确，然后再试一次。
所在位置 行:1 字符: 1
+ cargo run -p xtask -- build
+ ~~~~~
    + CategoryInfo          : ObjectNotFound: (cargo:String) [], CommandNotFoundException
    + FullyQualifiedErrorId : CommandNotFoundException
```

这表示当前进程的 PATH 中找不到 `cargo.exe`。

按以下顺序排查：

| 情况 | 检查方法 | 处理方式 |
|---|---|---|
| Rust 未安装 | `Test-Path "$env:USERPROFILE\.cargo\bin\cargo.exe"` 返回 False | 安装 rustup |
| PATH 未更新 | 全路径能运行，`cargo` 不能 | 重开终端或 VSCode |
| VSCode 任务失败 | 终端正常，任务无法找到 cargo | 重启 VSCode，检查任务环境 |

**注意：rust-analyzer 不等于 Rust 工具链。**

VSCode 的 rust-analyzer 扩展只提供代码分析、补全和跳转，不会替你安装 Cargo、rustc 或 MSVC。

## 2. 任务一览

| 命令 | 功能 |
|---|---|
| `doctor` | 检查工具链、依赖及构建状态 |
| `deps` | 拉取固定版本的 hl2sdk 和 MetaMod |
| `build` | 构建 Web、Rust、C++，输出到 `dist/` |
| `app` | 构建自包含控制台 `l4ac-console.exe`（内含检测器与 WebUI） |
| `package` | 构建并生成发布 ZIP |
| `test` | 执行 Cargo 测试及录像回放检查 |
| `verify` | 执行全部回放用例，作为检测门禁 |
| `install` | 将发布产物安装到 L4D2 服务器目录 |
| `ide` | 生成 C++ 的 `compile_commands.json` |
| `clean` | 清理构建产物，保留 SDK 和 node_modules |

### build 参数

```text
--web-only     只构建 Web
--rust-only    只构建 Rust
--cpp-only     只构建 C++
--force        忽略增量构建判断，强制执行构建
--offline      禁止构建任务主动联网
```

注意：`--offline` 是传递给 xtask 的参数，不保证启动它的 Cargo 阶段也完全离线。Cargo 仍需要本地缓存满足自身的依赖解析和编译要求。

`test` 用于开发阶段测试；`verify` 才是完整的检测门禁，失败返回退出码 `1`。

## 3. VSCode 开发

仓库提供 `.vscode/` 配置：

- `Ctrl+Shift+B`：执行 `xtask: build`。
- `Ctrl+Shift+P` → `Tasks: Run Task`：选择 doctor、test、package、分模块构建或 Web 开发服务器。

这些任务直接调用 `cargo`，因此 VSCode 必须在 Rust 安装并配置好 PATH 后启动。

首次进行 C++ 开发前，运行：

```powershell
cargo run -p xtask -- ide
```

生成 `compile_commands.json`，供 C/C++ 扩展索引引擎头文件和提供代码补全。

项目已关闭 `rust-analyzer.checkOnSave`，避免保存时额外触发 Cargo 检查。

发布产物统一位于 `dist/`。

## 4. 增量构建

各模块独立判断是否需要重新构建：

| 产物 | 主要输入 |
|---|---|
| `web/dist/index.html` | `web/src/**`、`package.json`、Vite 配置及相关构建输入 |
| `target/release/l4ac.exe` | Rust 源码及 Cargo 管理的依赖 |
| `target/release/l4ac-app.exe` | `rust/l4ac-app/**`、`web/dist`（内嵌）、`l4ac` 库 |
| `dist/addons/Left4AntiCheat/bin/l4ac_mm.dll` | C++ 源码、hl2sdk 和 MetaMod 头文件 |

发布目录里的 `l4ac-console.exe` 由 `cargo run -p xtask -- app` 生成：它把检测器
（`l4ac` 库）和 `web/dist` 直接编进 exe，运行时不依赖旁边的 `l4ac.exe` 或 web 文件。
改了 WebUI 之后要重新执行 `xtask app`，否则控制台里还是旧界面。控制台复制到
`dist/l4ac/` 前要先关掉正在运行的实例，exe 被占用时 `xtask` 会直接报错而不是留下
旧二进制。

控制台每次启动都会用 `?v=<exe 修改时间>` 打开 WebUI，服务端对静态资源固定返回
`Cache-Control: no-store`。这是为了避开 WebView2 把上一次的 `index.html` 缓存下来、
导致新构建仍显示旧界面的问题。

Rust 的增量判断由 Cargo 管理；Web 和 C++ 的重建判断由 xtask 的构建逻辑管理。

输入未变化时，相应模块会跳过不必要的构建。SDK 或相关依赖发生变化时，需要重新构建受影响的产物。

## 5. SDK 与版本兼容性

SDK 版本通过 `build.toml` 中的提交哈希固定，而不是跟踪分支：

```toml
[sdk]
hl2sdk_rev  = "ee978cde..."
metamod_rev = "406383af..."
```

执行：

```powershell
cargo run -p xtask -- deps
```

会将依赖对齐到指定提交。metamod 还需要初始化 `third_party/amtl` 子模块，该组件是 C++ 编译所需依赖。

### MetaMod 必须使用 API 17

本项目使用的 hl2sdk-l4d2 对应插件 API 17。

MetaMod 主干使用的 API 18 与其不兼容。使用错误版本可能导致：

```text
Plugin requires newer Metamod version (18 > 17)
```

因此，`build.toml` 中固定的 MetaMod 提交（mm1345）不可随意替换为主干版本。

## 6. 退出码

| 退出码 | 含义 | 典型原因 |
|---|---|---|
| `0` | 成功 | 任务正常完成 |
| `1` | 执行失败 | 编译错误、verify 用例失败 |
| `2` | 环境或依赖缺失 | Rust、Node.js、MSVC 或 SDK 不满足要求 |

CI 可以通过退出码区分构建失败与环境问题。

**特别注意：** `xtask` 由 `cargo run` 启动，因此 Cargo 本身不可用时，xtask 无法执行，也无法返回自己的退出码。此时应根据终端的 `CommandNotFoundException` 排查 Rust 安装和 PATH。