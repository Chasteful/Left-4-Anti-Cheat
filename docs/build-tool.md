# L4AC 构建工具

用 `cargo run -p xtask -- <task>` 完成 Gradle 在你心里的那份工作：**发现缺的东西、下载钉住的版本、只重编改动过的部分、把能直接发出去的东西组装好。**

## 为什么不用 Gradle / CMake / 一堆 .bat

| 方案 | 在这台机器上的问题 |
| --- | --- |
| Gradle | 要装 JDK + Gradle 发行版，一个 C++ 扩展的项目再背一层 Java 运行时 |
| CMake | 只是又一个构建系统，还得自己写全部下载逻辑 |
| 多个 .bat | 就是原来那样：路径硬编码、重复编译、谁也不知道哪个顺序对 |

`xtask` 是 Rust 生态里常见的最小方案：**一个零依赖的 Rust 程序**。它本身就是 `cargo run` 的一条命令，不需要额外安装任何东西，所有逻辑都是可读的 Rust 代码，改一行就生效。

## 任务

```text
cargo run -p xtask -- doctor     体检：工具链齐不齐、依赖拉没拉、上次构建在哪
cargo run -p xtask -- deps       把 hl2sdk / metamod 拉到钉住的提交（默认 sdks/）
cargo run -p xtask -- build      网页 → Rust → C++ → dist/
cargo run -p xtask -- package    build + dist/l4ac-<版本>.zip
cargo run -p xtask -- test       cargo test，然后回放一段录像查误报
cargo run -p xtask -- install    把发布件装到某个 L4D2 服务器目录
cargo run -p xtask -- ide        生成 compile_commands.json（给 VSCode 的 C++ 补全用）
cargo run -p xtask -- clean      删构建产物（SDK 和 node_modules 保留）
```

`build` 的常用开关：

```text
--web-only  --rust-only  --cpp-only    只编其中一块
--force                                无视"已是最新"判断
--offline                              完全不联网
```

## 在 VSCode 里用

仓库自带 `.vscode/`：按 `Ctrl+Shift+B` 就是 `xtask: build`，`Ctrl+Shift+P → Run Task` 里还有
doctor / test / package / 只编一侧 / 网页 dev server。

第一次打开 C++ 前跑一次 `cargo run -p xtask -- ide`，它按 `build_cpp` 用的同一份 include 列表
写 `compile_commands.json`；没有这个文件，编辑器找不到 `sdks/` 里的引擎头文件，补全和跳转都是空的。

顺带一个容易吓人的点：`target/` 会涨到几百 MB，那是依赖的 debug 构建产物，`.gitignore` 里已经忽略，
发布只用 `dist/`。`.vscode/settings.json` 里把 `rust-analyzer.checkOnSave` 关掉了，就是为了避免
编辑器在你每次保存时偷偷整仓编译。

## 增量编译怎么做

每个产物只跟它自己的输入比时间戳：

| 产物 | 输入 |
| --- | --- |
| `web/dist/index.html` | `web/src/**`、`web/package.json`、`web/vite.config.ts` |
| `target/release/l4ac.exe` | Rust 源码（由 cargo 自己判断） |
| `dist/addons/Left4AntiCheat/bin/l4ac_mm.dll` | `ext/l4ac_mm/src/**`、hl2sdk 头文件、metamod 头文件 |

所以第二次构建通常只花几秒：改一条检测规则只重编 Rust，改一个表格只重编网页，改一行 C++ 只重编 DLL。SDK 或依赖被重新拉取时（`deps` 报告有变动），下一次 `build` 会重新编译受影响的产物。

## 依赖是怎么钉住的

`build.toml` 里写的是**提交哈希**，不是分支：

```toml
[sdk]
hl2sdk_rev  = "ee978cde..."
metamod_rev = "406383af..."
```

`deps` 的流程是：目录已有 → `git fetch --depth 1 <url> <rev>` + `checkout --detach <rev>`；目录没有 → `git clone --depth 1` 到临时目录 → 对齐到钉住的提交 → 改名到位（中途失败不会留下半成品）。metamod 还要 `git submodule update --init --depth 1`（`third_party/amtl` 是编译必需）。

这就是 Gradle 的 `dependencyLocking` 思路：**上游分支哪天变了，你的构建结果不会跟着变。**

## 一个坑：必须用 API 17 的 MetaMod

hl2sdk-l4d2 的 `left4dead2` 分支对应插件 API **17**。用 metamod 主干（API 18 / KHook）编出来的扩展，加载时会报

```text
Plugin requires newer Metamod version (18 > 17)
```

或者直接让服务器崩掉。所以 `build.toml` 里钉住的 metamod 提交是 `mm1345` 那一版，**不要随手换成主干**。

## 退出码

| 码 | 含义 |
| --- | --- |
| 0 | 成功 |
| 1 | 某一步执行失败（日志里有具体命令） |
| 2 | 缺工具或缺依赖，消息会告诉你去装什么 / 跑哪条命令 |

CI 里就用这三种码区分"真失败"和"环境没装好"。
