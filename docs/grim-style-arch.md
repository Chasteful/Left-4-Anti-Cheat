# 把 GrimAC 的"现代 AC"骨架搬到 L4D2 —— 设计方案（2026-11-28）

> 现状：`l4ac_mm.dll`（MM 插件，采集）+ `l4ac.exe`（Rust，检测 + WebUI）已跑通，
> 11 条规则、16 个单测、真人 listen server 0 误报。现在缺的不是"更多规则"，
> 而是**规则之外的那层骨架**：分级、衰减、豁免、可回放证据、可配置处罚。
> 这层骨架正是 GrimAC 值钱的地方。

---

## 1. GrimAC 里到底有什么值得抄

读了 `C:\Users\Administrator\Documents\SRC\Grim-2.0` 的 `common/` 之后，能抽出的抽象只有 6 个：

| # | Grim 里的东西 | 位置 | 对我们意味着什么 |
|---|---|---|---|
| 1 | `Check` 基类：每条检查是一个对象，带 `violations`(double)、`decay`、`setbackVL`、`experimental` 标记 | `checks/Check.java`、`checks/CheckData.java` | 规则不再是 `if` 堆，而是**可配置、可单独开关、可单独调阈值**的检查器 |
| 2 | `flag()` / `reward()`：违规 +1，正常帧 -`decay` | `Check.java:recordFlag()`、`Check.java:reward()` | 偶发抖动会被"偿还"掉，只有持续异常才累积到阈值 —— 这是**误报控制的核心** |
| 3 | `setbackVL`：VL 超过阈值才执行 setback（拉回原位） | `Check.java:setbackIfAboveSetbackVL()` | 我们没法拉回位置，但可以映射成"**缓解动作**"：改包 / 踢 / 封（见 §4） |
| 4 | `PunishmentManager` 分级处罚：`Punishments` 配置里按 checks+VL 配命令，`remove-violations-after` 自动清零 | `manager/PunishmentManager.java` | 处罚是**数据**不是代码：`warn@10` / `kick@40` / `ban@100` |
| 5 | verbose：每次 flag 记录结构化数据（不只一行文本），后台可回看 | `Check.flag(Verbose.Writer)`、`VerboseRegistry`、数据存储 | 误报申诉时能还原"当时到底差多少"，我们现在只有一行 `detail` |
| 6 | 权限豁免 `grim.exempt.*` / `grim.nosetback.*` / `grim.nomodifypacket.*`；`test-mode` | `Check.updatePermissions()`、`PunishmentManager` | 管理员/测试账号不该被自己人误杀 |

**不要抄的**：`predictionengine/`（Minecraft 的移动预测）。Source 服务端本来就跑权威移动模拟，
客户端伪造不了坐标，我们缺的是**输入侧**（视角、按键、指令流）和**世界侧**（瞬移、穿墙、可见性）证据。

---

## 2. 我们要的目标形态

```
C++ (l4ac_mm.dll)                Rust (l4ac)
  采集，不做判断                        判断，不做采集
  ├─ PLAYER_EYE 5Hz                     ├─ PlayerState（每玩家一个）
  ├─ USERCMD（解码后的 CUserCmd）        │   ├─ 最近 N 条 CUserCmd（环形）
  ├─ CLIENT_COMMAND                     │   ├─ 最近眼位/视角/生命状态
  ├─ PLAYER_INFO（name/steamid）        │   └─ checks: Vec<Box<dyn Check>>
  ├─ 待加：武器开火、生命/存活、可见性     ├─ Check 框架（decay / VL / 豁免 / verbose）
  └─ 待加：服务端 trace（挡视线用）       ├─ Punishment 配置（TOML）
                                        ├─ 证据库（JSONL 落地，可回放）
                                        └─ WebUI（现状）+ 证据查看
```

关键分工：**C++ 只做"看得见但不会判断"的事**（钩子、位流解码、引擎查询），
所有阈值和判断留在 Rust —— 改规则不用重编译 DLL、不用重启服务器。

---

## 3. Rust 侧 Check 框架（最小可用版）

```rust
pub struct CheckMeta {
    pub name: &'static str,        // "AIMLOCK"
    pub stable_key: &'static str,  // "combat.aimlock"  —— 跨版本不变的 ID，进库用它
    pub description: &'static str,
    pub decay: f32,                // 每帧正常偿还多少 VL，默认 0.05
    pub setback_vl: f32,           // 超过多少 VL 触发缓解，默认 25.0
    pub experimental: bool,        // 实验性检查：只记日志不处罚
}

pub trait Check: Send {
    fn meta(&self) -> &CheckMeta;
    fn on_event(&mut self, ctx: &mut CheckCtx, ev: &Event) -> Vec<Flag>;
}

pub struct Flag {
    pub check: &'static str,
    pub slot: u32,
    pub vl: f32,          // 本次加多少
    pub verbose: String,  // 结构化证据（可 JSON）
}
```

每个 `PlayerState` 持有自己的 `Vec<Box<dyn Check>>` 与 `HashMap<&'static str, f32>` 的 VL 表，
便于"每个玩家每条检查独立计分"（现在 `SlotState.score` 是**全局一锅粥**，没法区分是谁的哪条规则在报警）。

每帧（或每 100ms）对所有检查调用 `reward()`：`vl = max(0, vl - decay)`。
这替代了现在 `snaps.retain(10s)` 那种"窗口里数够 5 次才报"的硬阈值写法，
让"轻微但持续"的行为也能累积，而"一次抖动"自动消失。

---

## 4. setback 在 L4D2 里映射成什么

Grim 的 setback 是把玩家拉回合法位置。我们**有更强的能力**：`ProcessUsercmds` 的位流我们已经
能完整解码，也可以**重写后再交还给引擎**（`bf_write` 覆盖同一块内存，`Seek(startbit)` 之后重新编码），
这就是 Source 版本的 "modify packet"：

| 检测 | 缓解动作 | 可行性 |
|---|---|---|
| `AIMLOCK` / `AIM_SNAP` | 把本帧 `viewangles` 钳到"上一帧 + 合法转速上限"，静默削弱自瞄 | 高（位流可写） |
| `MOVE_SPOOF` | 把 `forwardmove/sidemove` 钳到 ±450 | 高 |
| `CMD_RATE` / `CMD_BURST` | 丢弃多余命令（只执行前 N 条） | 中（要改 `numcmds` 语义，先只记录） |
| `TELEPORT` | 服务端无 position 写接口 → 记录 + 若确认则踢 | 低（改成踢） |
| `DUCK_DELAY` | 记录 + 踢（L4D2 没有"取消蹲"的公共 API） | 低 |

**建议**：先只做 `AIMLOCK` 的"角度钳制"作为第一个缓解动作（实验性、默认关），
跑一段时间看误报；只记录不处罚的阶段叫 `test-mode`，和 Grim 一样。

---

## 5. 处罚与证据

```toml
# punish.toml
[groups.warn]      at_vl = 15   commands = ["sm_psay {slot} [L4AC] suspicious: {check} (vl={vl})"]
[groups.kick]      at_vl = 60   commands = ["kickid {userid} L4AC: {check}"]
[groups.ban]       at_vl = 120  commands = ["banid 0 {steamid} kick"]

[checks.combat.aimlock]
enabled = true
decay = 0.02
setback_vl = 40
experimental = true      # 只记录
```

证据：每次 `Flag` 写一行 JSONL 到 `logs/evidence-YYYYMMDD.jsonl`
（`ts, slot, steamid, name, check, vl_total, verbose`），WebUI 加一个"证据"页按玩家/规则过滤。
不做 SQLite（要引第三方 crate，破坏现在的 std-only 构建）；JSONL 够用，也方便用户拿工具分析。

---

## 6. 落地顺序（每步都能单独验收）

1. **框架重构**（不动规则语义）：抽出 `Check` trait + `PlayerState` + 每玩家 VL 表，
   把现有 11 条规则改写成检查器，`cargo test` 保持全绿、真人一局 `alerts=0`。← 建议先做这个
2. **verbose + 证据落地**：`Flag.verbose` 改成结构化 key=value，写 JSONL，WebUI 加证据页。
3. **配置化**：`--config punish.toml`（手写解析，不引 crate），`enabled/decay/setback_vl/test-mode`。
4. **玩家状态补全**（C++ 侧）：`L4AC_EV_PLAYER_STATE`（生命/存活/蹲/武器 ID，1 Hz）+ `L4AC_EV_WEAPON_FIRE`
   （真正的开火事件，替换现在的 `IN_ATTACK` 上升沿代理）。
5. **缓解动作 v1**：`AIMLOCK` 角度钳制（实验性、默认关），带 `--dry-run` 只打印不写。
6. **可见性**：C++ 侧加 `L4AC_EV_TRACE`（玩家眼睛 → 敌人眼睛的 `UTIL_TraceLine`，判断中间是否被墙挡），
   `AIMLOCK` 才能区分"穿墙自瞄"和"正常瞄人"。
7. 20 人压测（要先把 DS 的 UDP 进出问题解决，见 HANDOFF §7）。

---

## 7. 待用户拍板的三个点

1. **处罚阶梯**：默认 `warn@15 / kick@60 / ban@120` 合适吗？还是先只记录、一律不自动踢？
2. **改包（角度钳制）**要不要做？技术上可行（位流可重写），但有被"合法玩家高度敏感操作"误伤的风险。
3. **证据存储**：JSONL 文件就够，还是要一个真正可查询的小数据库（会引入依赖）？
