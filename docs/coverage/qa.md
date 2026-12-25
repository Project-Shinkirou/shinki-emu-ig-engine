# ig-engine 静态分析与测试交接 · 2026-12-25

[开发进度和原生函数位置](index.md) · [分派基线](dispatch.md) · [E2 选择路径](e2-static-selection-paths.json)

当前基线（发行库 `ig_engine.dll` SHA-256 `593be47ec8a62b1d824e2e66cf5900cb44e5b66d53f33380e6c1f797c296bd9c`）已完成 **System Epsilon（E1/E2）与 System Omega（O1）静态全覆盖**（全脚本 0 未分派、全原生归档解码校验）及 **ShinkiEMU Manager 无头可玩验证**（`--audio-device nullaudiodevice`，仅使用隔离临时副本，不触碰原始游戏目录与存档）。

## 代码与证据位置

|位置|用途|
|---|---|
|`crates/ig-resources`|`PACKDAT.`（含 E1 `0x10000` 及完整压缩管线）与 `IGA0` v2（含流式 `(offset + 2)` 异或）原生归档解码|
|`crates/system-epsilon`|E1、E2 指令差异、界面数据、历史、进度和原生存档|
|`crates/system-omega`|O1 舞台、动画、标题、设置、片尾、横/竖排排版、进度和原生记录|
|`src/vm.rs`、`src/session.rs`、`src/render/`、`src/e1_cards.rs`、`src/audio.rs`|公共调度、生命周期、场景合成、E1 `49A250` 章节卡和混音|
|`../ig-qa/baseline/`|七个安装组合的本地副本和指纹；只读使用，不能提交|
|`../ig-qa/ida-work/`|基于 IDA 9.4 建立的隔离 `.i64` 分析库（`Himorogi.dll`、`E1jp.exe`、`E2jp.exe`）|
|`../ig-qa/headless-verify/`|三作无头实机验证截帧与 `run.json`（仅留本地，不提交）|
|`../ig-qa/static-audit/`|静态图、IDA 交叉引用、定向测试日志。具体文件见同级 `ig-qa/README.md`|

## 静态覆盖口径

|样本|脚本集合|物理记录 / 未分派|原生归档解码验证|
|---|---:|---:|---|
|E1-pack|601|98,228 / 0|`bmp.dat` 528 + `chara.dat` 972 + `system.dat` 347（共 1,847 项 `PACKDAT 0x10000` 位图）；29 BGM / 84 SE / 6,374 语音 `OggS`|
|E2-pack|266|71,557 / 0|全 `bmp`/`chara`/`system` 位图；25 BGM / 210 SE / 5,626 语音 `OggS`|
|E2-loose|266|71,557 / 0|263 个松散覆盖 + 3 个包内回退；50 份历史槽离线核对通过|
|O1-iga|89|89/89 全可达 / 0|`system.iga` 91、`bgimage.iga` 160、`fgimage.iga` 1,605、`bgm.iga` 20、`se.iga` 95、`voice.iga`、`video.iga` 1（`op.mpg`）|

## 可重复的离线与无头检查

在 `ig-engine` 根目录，使用 Windows x64 MSVC 与锁定依赖：

```powershell
$target = 'x86_64-pc-windows-msvc'
cargo clippy --locked --all-targets --target $target -- -D warnings
cargo test --locked --target $target
$env:IG_GAME_ROOT = 'E:\Games'
cargo test --locked -p ig-engine --lib --target $target -- --ignored
cargo build --release --locked --target $target
```

无头可玩验证通过 `shinki-emu-manager headless` 执行，显式传入 `--audio-device nullaudiodevice`（由 Manager 自动复制到隔离临时目录，不写入原游戏目录）。

## 尚未纳入本轮验收的范围

- 物理音频设备实机听感与设备兼容性（无头测试仅使用 clocked `nullaudiodevice`）。
- 三作全路线逐结局通关回放。
- 与原程序双向原生存档互读验收（尤其 E1 缺少同版原生槽样本）。
