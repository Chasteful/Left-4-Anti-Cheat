# 从零开始，直到能一个人改这个项目

这份文档只回答一件事：**要会哪些东西，才能不再靠 AI 也能读懂、修改、扩展 L4AC。**
顺序是按"能最快看到反馈"排的，不是按学科完整度排的。每阶段都给了要读的文件、要做的实验、以及"做到什么程度算过关"。

先把结论摆出来：这个项目难的不是语言，是**三层缓冲 + 一套规则判定**这种数据流。
只要你能在脑子里跟踪"一个 user__cmd 从客户端进来到被判作弊"的完整路径，剩下都是查文档的活。

---

## 0. 你面对的是什么

```
客户端 ──usercmd──► 引擎 ──hook──► l4ac_mm.dll ──写共享内存──►  l4ac.exe
                                                                        │
                                                        rules → score → policy
                                                                        │
                                             共享内存回写 kick ──────────┘
                                                                        │
                                                          WebUI / session.jsonl
```

三个进程、两种语言、一条本机共享内存。**没有网络协议，没有数据库，没有框架魔法。**
这是它对你友好的地方：出了任何问题，都能在一台机器上从头跟到尾。

需要的能力只有四层，越往下越稀缺：

| 层 | 内容 | 稀缺度 |
|---|---|---|---|
| ① 会用 | 起服、看日志、回放、改配置 | 一个小时|
| ② 读得懂 Rust | 读环、规则、HTTP 服务 | 一个月 |
| ③ 读得懂 C++ 扩展 | SourceHook、usercmd、共享内存发布 | 两三个月 |
| ④ 工程判断 | 加规则、加事件、防误报、性能 | 持续 |

**不要从 ③ 开始。** C++ 那部分只读不写也能活很久。

---

## 1. 阶段 0：先把它跑起来，并且能看见数据
不做任何代码修改，只建立"我改动一下，屏幕上会怎样"的直觉。

**要做的事**

1. 起服：`srcds.exe`，进图，连进去。
2. 起检测器：`test\start-detector.bat`，盯住那个黑窗口 —— 它每秒打一行 status，命中规则时打 `[ALERT] rule=... slot=... score=...`。
3. 打开 `http://127.0.0.1:8090`，看 WebUI 的 feed、玩家表、配置页。
4. 进图后随便动几下，看 `session.jsonl` 里多了什么。

**要读的文件**

- `rust/ l4ac/src/main.rs` 里 `run_reader` 的注释和 status 打印部分（先不看细节）
**要搞懂的概念**

- tick、usercmd、sv_ 变量、MetaMod 与 SourceMod 的分工（MetaMod 挂引擎，SourceMod 挂游戏逻辑）
- 什么是"回放"：`.\ l4ac.exe --replay session.jsonl` 把录下来的事件按原顺序重放，规则照跑。加 `--pace` 才是真实时间轴。

> 提示：`session.jsonl` 每行形如 `{"t":..,"seq":..,"type":..,"slot":..,"tick":..,"ts":..,"text":".."}`。
> `type` 是数字（1 心跳、2 客户端命令、3 换图、5 进服、8 指令批、9 单条指令、11 眼位……），
> 想快速统计分布：`tools\analyze_session.py`。

---

## 2. 阶段 1：数据从游戏里哪来的

这一段的目标不是会写 C++，而是**知道每种数据在引擎的哪个时刻能拿到，拿到的形状是什么**。

**唯一必读文件**：`ext/l4ac_mm/src/l4ac_mm.cpp`，按这个顺序读：

1. `Load()` —— 注册了哪 9 个 hook、4 个控制台命令；为什么开头要把 `sv_hibernate_when_empty` 关掉（不关，空服里 GameFrame 根本不跑）。
2. `Hook_GameFrame` —— 每帧做什么：每 6 帧（5 Hz）发一次玩家眼位 `PLAYER_EYE`、每 30 帧发服务器信息与心跳、每帧 `L4acPollCommands(4)` 读回命令。
3. `Hook_ProcessUsercmds` —— **最值得读的 40 行**。它在引擎给的 `bf_read` 上做私有副本，倒着做 delta 解码，再按 `command_number` 升序发出去。你要记住两条：
   - 收到的一批指令是**倒序 delta 压缩**的，所以必须先全部解出来再排序；
   - 规则依赖"上一条指令"，所以发布顺序必须是升序，这是全系统的隐含契约。
4. `Hook_ClientCommand` / `ClientConnect` / `ClientPutInServer` / `ClientDisconnect` —— 文本命令、黑名单、名字与 SteamID 的登记时机。
5. `L4acKickSlot()` —— 为什么不用 `kickid`（L4D2 会报 "bad server command"），而是走 `INetChannel::GetMsgHandler()->Disconnect()`。

辅助文件：`l4ac_shm.h`（生产者环）、`l4ac_cmd.h`（反向命令环）、`l4ac_ban.h`（黑名单文件）、`usercmd_read.h`（delta 解码）。

**要补的概念**

- `SourceHook` 的 `SH_DECL_HOOK*` + `SH_ADD_HOOK`，返回 `MRES_SUPERCEDE` 意味着什么
- `edict_t` / `IClient` / `bf_read`（位流，`ReadUBitLong`、`Seek`）
- 每个 tick 内引擎调用函数的顺序（ProcessUsercmds 在 GameFrame 之外，频率不同）

**实验**

用 SourceMod 写一个 20 行的 `.sp` 插件，hook `OnPlayerRunCmd`，把每个玩家的 `buttons` 打到控制台。
目的是让你确定：**同一个信息在 SourceMod 层和 MetaMod 层长得不一样**，而本项目的规则依赖的是后者（原始 usercmd）。

---

## 3. 阶段 2：共享内存 —— 全系统唯一的耦合点

这是这个项目**最有特色**的部分，也是你以后最可能踩坑的地方。

**要读的文件**

- `ext/l4ac_mm/src/l4ac_shm.h`（约 320 行，建议整份读完）
- `rust/ l4ac/src/main.rs` 的读环循环（`OpenFileMappingW` → 校验 magic → 轮询 → `copy_ring`）

**必须理解的四件事**

1. **单生产者单消费者环形队列**：一个线程写、一个进程读，靠 `write_pos`/`read_pos` 两个位置指针，不加锁。
2. **写入顺序**：先把记录体写完 → `MemoryBarrier()` → 最后推进 `write_pos`。顺序反了，读者会读到写了一半的记录。读者那边也要校验 `size` 合法（32..65536 且 8 字节对齐），不合法就跳到 `write_pos` 重新同步。
3. **重启时从最新位置开始读**：扩展活得比检测器久，检测器重启时环里堆着几万条旧记录；从头读会被当成十几倍的指令洪泛，立刻误踢一个人。代码里 `read_pos` 初始化成生产者的 `write_pos` 就是这个原因 —— **这是全项目最容易搞错、后果最严重的一行**。
4. **心跳**：两边各自写心跳时间戳，用来判断对方还活着（扩展崩了 / 检测器卡死）。

---

## 4. 阶段 3：规则引擎

**先看骨架，再看规则细节。**

1. `rust/ l4ac/src/detector.rs` — `SlotState`（每个 slot 的分数/眼位/是否 bot/进服时间）、`on_event`（事件分派 + 出生保护 5 s + 前 1.5 s 不判定）、`World`（把其他玩家的 5 Hz 眼位打包给规则用）。
2. `src/checks/mod.rs` — 一切规则的接口只有三个方法：

```rust
fn name(&self) -> &'static str;
fn observe(&mut self, ev: &Ev, slot: &mut SlotState, world: &World) -> Option<String>;
fn forget(&mut self, slot: u32) {}   // 玩家离开时清状态
```

3. `src/checks/parse.rs` — 所有规则共用的解析与几何：`parse_kv`、`parse_usercmd`、`wrap_deg`（角度回绕）、`aim_error`（两方向的夹角，Source 前向量是 `(cos p cos y, cos p sin y, -sin p)`）。
4. 然后挑两条最好懂的读透：`aim_snap.rs`（30 度突变 + 无鼠标输入）、`cmd_rate.rs`（1.35 倍 tick 速率）。
**规则的一致性约定（别破坏）**

- 一条告警 = 1 点 `vl`，权重默认全 1，"60 分踢人"实际是"累计命中 60 次"。
- 唯一允许调的旋钮是 `[punish] kick_vl`，**不要再加 "N 次 / M 秒" 这种窗口阈值**。
- bot 不是玩家：位置类规则跳过 bot，瞄准类规则必须把 bot 当目标。
- 告警打到 **stdout**，不是 stderr（运维脚本按 stdout 抓）。

**实验：加一条自己的规则（这是分水岭）**

建议从这几种开始，都不需要新事件：

- `AIM_STILL`：连续 N 帧 yaw 完全不变，但 IN_ATTACK 在置位；
- `SNAP_BACK`：角度大幅跳变后 200 ms 内精确回到原角度（脚本常见）；
- `MOVE_NAN`：`forwardmove`/`sidemove` 出现非整百的怪异值。

完整流程（以后每条规则都走这遍）：

1. 在 `src/checks/` 新建 `xxx.rs`，实现 `Check`；
2. `src/checks/mod.rs` 的 `all()` 里注册；
3. `detector.rs` 的 `DEFAULT_WEIGHTS` 加同名权重；
4. `configs.toml` 的 `[reasons]` 加中文原因文案；
5. `cargo test --release`，再 `--replay` 一个已有的 `session.jsonl`，确认**没有**新告警（零误报优先）；
6. 用阶段 2 那个喂数据的小工具构造一条作弊序列，确认能命中；
7. `cargo build --release`

**过关标准**

你能给出一条新规则，从代码到回放验证全流程独立完成，且不会让原有视频回放产生误报。

---

## 5. 阶段 4：处置与界面（约 2 周）

- `src/policy.rs` — 阈值判断、同一 slot 只踢一次、封禁写文件、原因文案、suspects 记录。
- `src/web.rs` — Axum 路由：`/api/feed`、`/api/health`、`/api/bans`、`/api/config`；前端产物在编译时被 `build.rs` 嵌进 exe。
- `web/src/lib/api.ts`、`live.svelte.ts` — 400 ms 轮询；`App.svelte` 与各面板组件。

**要补的概念**：HTTP 方法与状态码、JSON、Svelte 5 的 `$state`/`$derived`（runes）、表单编码（`kick_vl` 走的是 form-urlencoded，不是 JSON）。

**实验**：给 WebUI 加一列"该玩家距上次命中过去多久"，需要同时改 `web.rs` 的 JSON 与 Svelte 组件 —— 一次把前后端串起来。

**过关标准**：你能独立完成"加一个 API 字段 + 前端显示它"的闭环。

---

## 6. 阶段 5：真正的独立开始

到了这里，问题不再是"会不会某门语言"，而是工程判断：

- **加一种新事件类型**：C++ 侧定义 `type` 常量并发布 → `l4ac_shm.h` 里登记 → Rust 侧解析 → 规则消费 → `session.jsonl` 兼容（旧录像不能崩）。
- **调试方法论**：永远先 `--replay` 复现，再改规则；绝不在活服上调参数猜。录像就是你的单元测试。
- **性能**：读环循环不能阻塞；每事件尽量不分配；扩展侧每 300 帧 flush 一次剖析数据（`l4ac_shm.h` 里的 profiler）就是为这个准备的。
- **部署**：`.dll` 放 `left4dead2\addons\l4ac\bin\`，改完要重启服务器；` l4ac.exe` 改完只用重启检测器。
**可以顺手学一点 C++ 写法的场合**（不着急）：新增 hook、改 `L4acKickSlot` 的提示文案、优化 hot path。真到那时再学 `SourceHook` 与 `CHandle` 就够了。

---

## 7. 学习资源（明确到章节，不要泛读）

- **Rust**：《Rust 程序设计语言》第 1–10 章 + 第 13 章（trait / 迭代器 / 所有权是全部要点）。
  异步只需搞懂 `tokio::main`、`spawn`、`select` —— 这个项目没用复杂异步。
- **C++**：只要能读。补 `const`、引用、指针算术、类与虚函数、`std::string`/`std::vector` 就够了。
  别碰模板元编程。
- **系统**：《CSAPP》第 3 章（机器级表示，看栈与结构体布局）+ 第 12 章（并发、内存可见性）选读。
  共享内存在书里叫 mmap，在 Windows 上叫 `CreateFileMapping`，是同一件事。
- **Source 引擎**：SourceMod wiki 的 `OnPlayerRunCmd`、`ProcessUsercmds`；MetaMod:Source 的 `ISmmPlugin` 与 SourceHook 文档。
- **前端**：Svelte 官方 tutorial 前 6 节 + MDN 的 fetch/JSON 页面。
- **不用学**：操作系统内核、TCP/IP 细节、机器学习、图形学。这个项目用不到。

---

## 8. 三个"我到底会不会"的验收题

答不上来就说明还差一截，答得上来基本可以接手：

1. 一个玩家的 usercmd 从客户端到被 `aim_snap` 判定，中间经过哪**三处缓冲**，每处谁负责排序/过滤？
2. 为什么检测器重启后 `read_pos` 必须从 `write_pos` 开始，而不是 0？
3. 让你加一条规则，你能说清要改**哪五个文件**，以及怎么证明它没有误报？

---

## 附：常见坑（会反复咬人）

| 现象 | 原因 |
|---|---|
| `Plugin requires newer Metamod version (18 > 17)` 或直接崩服 | 用了 `sdks\mm`（API 18），必须用 `sdks\mm1345`（API 17） |
| 空服里一条事件都没有 | `sv_hibernate_when_empty` 没关（扩展 `Load()` 里已强制关闭，但换机器要确认） |
| 踢人报 `Error, bad server command kickid` | 必须走 `IClient::Disconnect`，不能发控制台命令 |
| 检测器一启动就疯狂报警 | 读环没从尾部开始，或 `size` 校验缺失 |
| 规则在活服上乱报，回放里却正常 | 时序问题：看 `--pace` 与真实 tick 速率差异 |

---

*架构图（双击打开即用）：`docs/architecture/index.html`*