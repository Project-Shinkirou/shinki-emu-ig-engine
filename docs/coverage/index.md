# ig-engine · 首次审计

本地初始基线，Windows x64。原版发行修订、补丁状态尚未确认。版本按用户指定的目标分组，封装格式不作为 VM 身份证明。

|样本|目标|脚本目录证据|待核实|
|---|---|---|---|
|E1 壳之少女|Epsilon|PACKDAT. 1025 项，首项 .tx|日文启动路径、汉化残留|
|E2 恋狱|Epsilon|PACKDAT. 266 项，首项 .s|松散脚本优先级|
|O1 FLOWERS 春篇|Omega|IGA0，版本字段 2|日文资源完整性|

## 指令及分支
三版均未定位原版分派入口。指令数与分支数未知，已验证均为零。独立记录操作数、跳转、等待与恢复、异常和状态副作用。禁止把未执行路径算作通过。

## 子系统
先验证只读资源识别，再核实脚本入口及 VM；存档、菜单、场景、文本、输入、音视频、历史与鉴赏均未验证。沿用 SDK 路径约束、StageCanvas、TextScene、音频与视频服务，Luau 事务由 Manager 负责。保留原包及存档，运行只使用隔离副本。

## 验收
三版均需双向存档往返、全路线、全结局和全解锁，逐项比对原版演出。六平台 11 个原生目标和实验 Web 均未完成核心装配与实机验收。任何 headless 运行必须显式 --audio-device nullaudiodevice。

## 只读检查结果

|样本|已验证目录|独立线索|未通过的验收|
|---|---|---|---|
|E1|脚本包 424 个 .tx 和 601 个 .s，两种后缀均被日文程序引用|程序引用 save/Config.dat 和 save/savefile%02d.sav，本地只有汉化配置和解锁数据线索|入口、指令、脚本类型关系和存档内容均未知|
|E2|脚本包 266 个 .s，另有 263 个松散 .s|程序引用 start.s。现有 50 个 .sav，编号 00–39 和 50–59，每个 2119544 字节|松散目录与原版关系、槽位用途、恢复状态均未知|
|O1|脚本包 89 个 .s，含 start.s|插件 Script.dll 含 start.s 字符串。发现 Himorogi、D3D9Font、D3D9Layer、Sound 和 Movie 组件|启动顺序、实际入口、存档布局未知|

字符串只表明引用存在。未证明程序执行到该处。格式识别不构成引擎身份断言。三个样本都含汉化相关文件，缺少独立的干净基准。未获得可直接使用的明文脚本或已验证的原版存档。未对资源保护做破解处理。

## 当前检查点

Windows x64，CoreKit e1de471b。12 项测试通过，包括三作真实目录回归、合成损坏目录和稀疏槽位测试。Clippy 全目标无警告，仅指本机 Cargo targets。测试未启动游戏。未提供可加载核心，不能执行 Manager headless、原版差分、存档往返或平台验收。后续需能直接使用的脚本输入及可信原版行为记录，再按版本逐项验证。

## 外部证据与适用范围

- [GARbro PACKDAT](https://github.com/morkt/GARbro/blob/b09ee4570ccb1daf6ac56710ee8934dc0b8baeb0/ArcFormats/ArcPACKDAT.cs#L52-L78) 与 E1、E2 的 48 字节索引记录一致。[IG_tools 统计](https://github.com/lennylxx/IG_tools#script-file-s-count-table) 分别列出 601 与 266 个 .s。E1 的 424 个 .tx 单独统计，不能当成另 424 个已知脚本。
- [GARbro IGA](https://github.com/morkt/GARbro/blob/b09ee4570ccb1daf6ac56710ee8934dc0b8baeb0/ArcFormats/Noesis/ArcIGA.cs#L46-L80) 区分索引、名称表与数据区。O1 中八包名称均为单字节打包值。实际回归检查脚本、背景和系统包。其他变体的多字节名称偏移单位尚未验证，头部字段值 2 仅限定本次样本范围。
- [GARbro 格式表](https://github.com/morkt/GARbro/blob/b09ee4570ccb1daf6ac56710ee8934dc0b8baeb0/docs/supported.html#L1966) 把 IGA0 列在 Noesis 名下，不能据此推断 Omega 指令语义。[arc_unpacker #173](https://github.com/vn-tools/arc_unpacker/issues/173) 报告同名海外版使用不同封装，仅作为发行版差异线索。
- O1 目录扩展名统计为背景 160 BMP，前景 1576 PNG 和 29 BMP，系统 80 PNG 和 11 BMP，背景音乐 20、音效 95、语音 7360 个 OGG，视频 1 个 MPG。仅为 SDK 媒体测试选型提供依据，未验证实际编码和播放。

## VM 实验记录

候选解释器位于 src/vm.rs。输入是已可直接读取的指令流，调用方明确指定版本。根据 [IG_tools 指令布局](https://github.com/lennylxx/IG_tools/blob/master/igscript/igscript.cpp) 和 [FlowerScript 指令描述](https://github.com/shimamura-sakura/FlowerScript/blob/master/iglib/flowerscript.py) 独立实现。前者是翻译工具，后者列出的样本是夏篇和冬篇。二者都不能证明三作原版的执行语义。

|候选编号|适用范围|合成证据|原版缺口|
|---|---|---|---|
|0400、0402、080D|Epsilon、Omega|Epsilon 跳转、对白暂停、确认和切换；Omega 循环预算|文本模式、目标基址、切换状态继承|
|0804、0805、080E|Omega|有符号加法、溢出拒绝、分段计时|溢出规则、初始值、时钟|
|041C、081D、041B、0401|Omega|选择暂停、无效输入、两条分支、终止|选项状态写回、结束行为|

严格解析整段输入，跳转必须落在指令边界。未知模式不跳过。合成内存快照不等于原版存档。未实测的原版指令仍为未通过。

Windows x64 共 17 项测试通过（原有 12 项及 VM 5 项）。E2 松散脚本 263 个均在偏移 0 出现不支持的指令或模式，进入执行 0 个。E1、O1 未发现松散 .s。此结果不能断言输入加密、损坏或缺失。当前无法验证三作真实入口，未执行 Manager headless。真实游戏运行、双向存档和通关验收仍为零。
