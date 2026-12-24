# ig-engine

System Epsilon 和 System Omega 的只读格式检查库和实验性脚本解释器。当前没有可加载的游戏核心。详见 [覆盖记录](docs/coverage/index.md)。

使用 Manager 锁定的 CoreKit SDK 限制文件访问范围。检查脚本、系统和背景图包的目录结构，不读取脚本正文。Epsilon 存档清单只返回配置文件大小和实际存在的槽号、文件大小。

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo run --locked --example inspect -- "游戏根目录"
```

仅本地三作回归需要把 IG_GAME_ROOT 指向含三作目录的父目录，然后运行 cargo test --locked local_samples -- --ignored。请保持游戏、存档和原始跟踪记录在仓库外。

## 实验性 VM

运行 cargo test --locked --test vm 验证合成指令流。使用 cargo run --locked --example check_scripts -- epsilon "脚本目录" 检查松散 .s 文件，Omega 候选布局使用 omega。检查器仅运行到第一个事件或执行预算耗尽，不启动游戏、不输出正文、不写入存档。详见覆盖记录中的版本限制。
