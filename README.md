# Shinki IG Engine

`ig-engine` 生成一个动态库，通过 `MultiCoreV1` 注册 `system-epsilon` 和 `system-omega`。两个引擎 crate 分别处理版本识别和指令差异，`ig-resources` 提供资源读取，根 crate 提供宿主会话和公共 VM。当前尚未通过全路线验收。原生 GPU 输出范围见[宿主场景与素材超分](docs/coverage/gpu-scene.md)。详见 [开发进度与覆盖记录](docs/coverage/index.md) 和 [静态分析与测试交接](docs/coverage/qa.md)。

`inspect` 只检查脚本、系统和背景图包索引，不缓存脚本正文。运行时优先读取 `script/` 下的同名脚本，文件存在但无效时直接报错。检查工具只读；运行时已接入存档与进度写入。测试时使用独立副本和私有存档目录。

```powershell
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo run --locked --example inspect -- "游戏根目录"
```

本地样本检查需要将 `IG_GAME_ROOT` 指向三作所在的父目录。仅做静态检查时，按 [测试交接](docs/coverage/qa.md) 选择离线用例，不要批量启用所有忽略测试。请保持游戏、存档和原始跟踪记录在仓库外。

## 资源浏览

两个逻辑核心分别通过 `shinki.emu.vfs` v1 读取 PACKDAT 和 IGA v2。可以从游戏目录或只读文件树独立挂载，无须启动 VM。原始封包视图保留各包条目，逻辑视图按资源类型选择覆盖文件。Omega 的脚本和图片优先读取已挂载封包。导出脚本保留 VM 转换前的文件字节，只有文本资源提供 UTF-8 转换。

使用 `cargo test --locked -p ig-engine --lib vfs` 检查接口与读写边界。实样测试需要配置 `IG_EPSILON_ROOT`、`IG_EPSILON2_ROOT` 和 `IG_OMEGA_ROOT`，再追加 `-- --include-ignored`。

## 构建与发布

原生发行包使用 CoreKit 的 `.shinki/core-ci.py`。Windows x64、Linux x64、macOS 双架构和 Android 双架构使用 `standalone`。iOS 真机与 OpenHarmony ARM64 使用 `signed-input`，需另行组装和签名。构建矩阵与正式下载清单以实际发布的产物为准。当前运行时依赖文件系统和本地工作线程，尚未接入 Web 宿主。

Windows 优先使用系统字体。其他目标通过发布入口从 Cargo 锁定的 CoreKit 获取 Noto Sans JP 和 SC，校验摘要后作为缺少系统字体时的回退，包内附带 [OFL 许可](.shinki/OFL-NotoSans.txt)。直接运行 Cargo 时需自行提供系统字体。核心将 PCM 交给宿主播放，仅使用 SDK 的 `audio-converter` 转换采样率。

## 实验性 VM

`cargo test --locked --test vm` 验证合成指令流。`cargo run --locked --example check_scripts -- E2 "游戏根目录" --archive script.dat` 只解析包内脚本，不执行指令。E1 使用 `E1` 和 `script.dat`，O1 使用 `O1` 和 `script.iga`。省略 `--archive` 时传入原生松散脚本目录，检查器运行至首个事件或预算耗尽。`parsed` 代表记录边界可识别，不代表全部指令可执行。诊断使用脚本序号和偏移，不输出正文。
