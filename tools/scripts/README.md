# 从这里开始

这个文件夹就是全部，不需要再下载别的东西。

## 三分钟上线

1. **装进服务器**（两种方式选一种）
   - 双击 `install-to-server.bat`，把游戏目录拖进去回车，例如
     `"D:\Left 4 Dead 2"`。它会把东西复制到 `left4dead2\addons\` 下。
   - 或者手动拷：`addons\` 整个文件夹合并到 `<游戏目录>\left4dead2\`，
     然后 `detector\` 里的文件随便放（下面第 2 步会用到）。
2. **起检测进程**：双击 `detector\l4ac.exe`（或根目录的 `start.bat`）。
3. **看界面**：浏览器打开 <http://127.0.0.1:8090/>。

服务器那边的控制台会多出一行 L4AC 的加载日志；玩家被移除时只看到 `L4AC`，
看不到原因，聊天里也不会出现任何提示。

## 目录里都有什么

```text
addons/Left4AntiCheat/bin/l4ac_mm.dll     MetaMod 扩展（真正在游戏进程里采集数据的那部分）
addons/metamod/l4ac.vdf         MetaMod 的加载清单
addons/Left4AntiCheat/bans.txt            SteamID 黑名单（id|原因，一行一个）
detector/l4ac.exe        检测进程（含网页界面，单文件）
detector/configs.toml              它的配置：踢人阈值、提示文案、原因文本
start.bat              启动检测进程的快捷方式
install-to-server.bat           一键安装到服务器
```

## 前提

服务器必须已经装了 **MetaMod:Source 2.0.0**（API 17）。装了 SourceMod 的服务器
一定已经装了 MetaMod；没装的请先装 MetaMod，否则扩展不会被加载。

## 常用调整

改 `detector\configs.toml` 后**重启检测进程**生效：

- `kick_vl`：累计多少分才移除玩家，默认 60（每条规则命中一次记 1 分，可提高约 20% 到 80%）。
  误踢太多就调高，比如 120。
- `notice`：被移除的玩家看到的文字。
- `ban_on_kick`：是否在移除时同时永久拉黑，默认关闭（人工确认后再封更稳）。

也可以在网页的 Config 面板里改，立即生效（不写回文件）。

## 先自检一下（可选，但她会告诉你东西坏了）

解压后进 `detector\`，双击 `smoke-test.bat`。它只做三件事：起进程、问一下
`/api/health`、停掉。打印 `[PASS]` 就说明这个包在你机器上是能跑的
（`OpenFileMappingW failed` 是正常的——那时游戏服务器还没开）。
想拿录像验证规则，可以 `smoke-test.bat 路径\session.jsonl`。

## 出问题了看哪里

| 现象 | 先检查 |
| --- | --- |
| 服务器控制台没有 L4AC 加载日志 | `addons\metamod\l4ac.vdf` 是否存在、MetaMod 版本是否 API 17 |
| 扩展报 `Plugin requires newer Metamod version` | MetaMod 太新（API 18），换成 2.0.0 API 17 版本 |
| 网页 8090 打不开 | 检测进程是否在跑；端口是否被占用（`netstat -ano \| findstr 8090`） |
| 网页能开但没有玩家 | 服务器和检测进程是否在同一台机器（共享内存只在本机有效） |
| 一直不踢人 | 没人真的作弊，或 `kick_vl` 被调得太高 |

更多细节：`docs/architecture/index.html`（架构图，双击直接打开）、`docs/learning-path.md`（怎么自己改）。
