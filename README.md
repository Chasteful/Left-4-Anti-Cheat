# L4AC

**Left 4 Dead 2 服务端反作弊。** MetaMod 扩展 + 独立的检测进程，不影响客户端文件、不改游戏内存、不需要客户端装任何东西——**纯服务端**

> 服务器只负责"如实转述"，判断和处置全在一个独立进程里。
> 想加一条规则，通常只需要改一个 Rust 文件——见 [学习路线](docs/learning-path.md)。

---

## 它长什么样

```text
游戏服务器进程                          检测进程（独立，可随时重启）
┌──────────────────────────┐          ┌──────────────────────────────┐
│ srcds.exe                │  事件环   │ l4ac.exe              │
│  └ MetaMod               │ ───────► │  ├ 12 条规则（Rust）          │
│     └ l4ac_mm.dll        │  1 MiB   │  ├ 计分 / 阈值 / 黑名单       │
│                          │ ◄─────── │  └ WebUI  http://127.0.0.1:8090│
└──────────────────────────┘  命令环   └──────────────────────────────┘
                          64 KiB（kick / ban / 通知）
```

两条单向环形队列走本机共享内存（`Local\L4AC_Shm_v1` / `Local\L4AC_Cmd_v1`），单生产者单消费者，不占端口、不走网络。检测进程重启不会让服务器掉一个人，服务器重启也会自动重新连上。

完整架构图（含共享内存字段、握手顺序、12 条规则的判定链、已知盲区）：
**[docs/architecture/index.html](docs/architecture/index.html)** —— 双击就能看，离线可用。

## 安装

前提：服务器已装 **MetaMod:Source 2.0.0（API 17）**。装了 SourceMod 的服务器必然已经满足。

1. 下载 Release 里的 `l4ac-<版本>.zip`，解压。
2. 双击 `install-to-server.bat`，把游戏目录拖进去回车，或手动把 `addons/` 合并到 `<游戏目录>\left4dead2\`。
3. 双击 `\l4ac.exe`，浏览器打开 <http://127.0.0.1:8090/>。

不想进服务器，只想确认这个包在你机器上能跑：双击 `smoke-test.bat`，
打印 `[PASS]` 就说明进程和网页都正常。

更细的说明见 [tools/scripts/README.md](tools/scripts/README.md)。

## 从源码构建

```bash
cargo run -p xtask -- doctor     # 体检：Rust / Node / pnpm / MSVC / 依赖
cargo run -p xtask -- deps       # 拉取钉住的 hl2sdk + metamod
cargo run -p xtask -- build      # 网页 → Rust → C++ → dist/
cargo run -p xtask -- package    # 再打一个 dist/l4ac-<版本>.zip
```

`xtask` 是零依赖的构建工具，扮演 Gradle 的角色：**自动下载钉住的 SDK 提交、按时间戳增量编译、一键组装发布包**。第二次构建通常几秒。详见 [docs/build-tool.md](docs/build-tool.md)。

需要的工具链：Rust（MSVC）、Node 18+、pnpm、Visual Studio Build Tools（C++ 工作负载）。`doctor` 会逐项告诉你缺什么。

## 仓库结构

```text
ext/l4ac_mm/      MetaMod 扩展（C++）：挂钩子、读 usercmd、写事件环
rust/l4ac/ 检测进程（Rust）：读环、12 条规则、计分、WebUI
web/              WebUI（Svelte 5 + Vite），构建时嵌入 exe
xtask/            构建工具（零依赖 Rust）
docs/             架构图、学习路线、构建说明
tools/scripts/    发布包里的运维脚本
sdks/             deps 任务下载的 SDK（不进仓库）
```
## 许可

MIT，见 [LICENSE](LICENSE)。
