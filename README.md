# Left 4 Anti-Cheat

**专为 求生之路2 打造的服务端反作弊。** 

MetaMod 扩展 + 独立的检测进程，不影响客户端文件、不改游戏内存，服务器只负责提供分析所需的数据，判定和处置全在一个独立进程里。

两条单向环形队列走本机共享内存，单生产者单消费者。

---

## 构建

```bash
cargo run -p xtask -- deps
cargo run -p xtask -- build
cargo run -p xtask -- package
```

> 任何小朋友都能在五分钟内学会如何 [构建](docs/build.md)。


## 部署

1. **安装MetaMod扩展**：`addons\` 整个文件夹合并到 `<游戏目录>\left4dead2\`， `l4ac\` 里的文件随便放。
2. **运行反作弊本体**:`l4ac\l4ac-console.exe`。

## 前提

服务器必须已经装了 **MetaMod:Source 2.0.0**（API 17）。


## 结构

```text
addons/Left4AntiCheat/bin/l4ac_mm.dll     MetaMod 扩展
addons/metamod/l4ac.vdf                   MetaMod 的加载清单
addons/Left4AntiCheat/bans.txt            SteamID 黑名单
l4ac/l4ac-console.exe                     控制台 + 检测器
l4ac/l4ac.exe                             供无桌面环境使用
l4ac/configs.toml                         反作弊配置
```

## 许可

[LICENSE](LICENSE)
