# ig-engine

`ig-engine` 生成一个动态库，通过 `MultiCoreV1` 注册 `system-epsilon` 和 `system-omega`。两个引擎 crate 分别处理版本识别和指令差异，`ig-resources` 提供资源读取，根 crate 提供宿主会话和公共 VM。当前尚未通过全路线验收。详见 [开发进度与覆盖记录](docs/coverage/index.md) 和 [静态分析与测试交接](docs/coverage/qa.md)。

`inspect` 只检查脚本、系统和背景图包索引，不缓存脚本正文。运行时优先读取 `script/` 下的同名脚本，文件存在但无效时直接报错。检查工具只读；运行时已接入存档与进度写入。测试时使用独立副本和私有存档目录。

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo run --locked --example inspect -- "游戏根目录"
```

本地样本检查需要将 `IG_GAME_ROOT` 指向三作所在的父目录。仅做静态检查时，按 [测试交接](docs/coverage/qa.md) 选择离线用例，不要批量启用所有忽略测试。请保持游戏、存档和原始跟踪记录在仓库外。

## 实验性 VM

`cargo test --locked --test vm` 验证合成指令流。`cargo run --locked --example check_scripts -- E2 "游戏根目录" --archive script.dat` 只解析包内脚本，不执行指令。E1 使用 `E1` 和 `script.dat`，O1 使用 `O1` 和 `script.iga`。省略 `--archive` 时传入原生松散脚本目录，检查器运行至首个事件或预算耗尽。`parsed` 代表记录边界可识别，不代表全部指令可执行。诊断使用脚本序号和偏移，不输出正文。
