# Nock_CN 代码分析

分析基线：`main`，提交 `50a3770dca776f93bdaa894bb1075527553a4ea0`（搜索框打开目录使用 Total Commander 并拆分参数）。从 `https://github.com/springsunx/Nock_CN.git` 完整克隆。本报告保留初次分析结果；后续源码修复及验证见末节。

## 项目定位与技术栈

这是面向 Windows 10/11 的原生桌面刘海、顶部栏和效率工具，包含媒体控制、待办与提醒、剪贴板、文件暂存、文件预览、搜索启动器、使用时长统计及桌面伙伴。仓库保留 Linux 预览实现。

- Rust workspace：根包 `nock` 和 `rs/` 搜索服务，默认构建两个可执行文件。
- Windows：Win32 窗口与消息循环、Direct2D/DirectWrite 绘图、WinRT 媒体和 PDF API；没有浏览器或 WebView 界面。
- Linux：winit、softbuffer、tiny-skia、fontdue，媒体使用 MPRIS；平台能力不完全对等。
- 配置和用户数据主要为本地文件，Windows 目录为 `%APPDATA%\Nock\`，无需服务端数据库。
- 61 个受 Git 跟踪的 Rust 文件，约 47,809 行，包含测试、像素素材和平台代码，不等同于业务代码净行数。
- `Cargo.toml` 的 `0.13.0` 表示上游基线；`build.rs:19` 单独将 Windows 文件版本设为汉化版 `6.4.0`。这是代码注释说明的版本安排。

## 模块地图

| 入口或模块 | 职责 |
| --- | --- |
| `src/main.rs`、`src/win_main.rs` | 平台选择、单实例、窗口创建、系统事件注册与消息分发 |
| `src/app.rs`、`src/app/` | 应用状态、输入、动作分发、计时器；子模块负责截图、历史、日程、预览、PDF、使用时长等 |
| `src/ui.rs`、`src/gfx*.rs` | 页面布局、绘制与跨平台绘图接口 |
| `src/bar.rs`、`src/pop.rs`、`src/options*`、`src/forms*` | 顶部栏、下拉面板、选项和编辑窗口 |
| `src/sys.rs`、`src/sys/` | Windows 系统调用、Wi-Fi、应用启动、Total Commander 集成等 |
| `src/media.rs`、`src/player_volume.rs`、`src/radio.rs` | 媒体会话、播放器音量和无线设备控制 |
| `src/store.rs`、`src/app/archive.rs` | 配置和数据持久化、普通剪贴板历史的 DPAPI 加密 |
| `src/launcher.rs`、`src/search_preview.rs` | 搜索与运行模式、搜索历史、管道查询及结果预览 |
| `rs/src/main.rs`、`rs/src/wildcard.rs` | NTFS MFT 初始索引、USN 增量更新、搜索排序、快照和通配符 |
| `src/shelf.rs`、`src/app/viewer.rs`、`src/app/pdf.rs` | 文件暂存、拖放与内容预览 |
| `src/buddy.rs`、`src/cast.rs`、`src/scene.rs`、`src/games.rs` | 桌面角色、小剧场与游戏 |
| `src/linux_main.rs`、`src/sys_linux.rs`、`src/media_linux.rs` | Linux 窗口、系统适配与媒体实现 |

## 核心运行流程

Windows 入口在 `src/win_main.rs:45`：设置崩溃日志、检查单实例、初始化 DPI 和 OLE，创建主刘海、顶部栏、下拉面板、伙伴、剧场及启动器窗口，再注册剪贴板监听、快捷键和前台窗口事件，进入 `GetMessageW` 消息循环。

消息交给 `App` 更新状态并触发绘制。`src/app.rs:1442` 集中分发动画、网络采样、专注、提醒和自动收起等计时器。架构以系统事件和按需计时器为主，但仍有必要的周期采样和后台工作；本次没有测量实际空闲 CPU、内存或功耗，不能据此确认性能指标。

文件搜索流程：

1. 输入变化后设置 70 ms 防抖，见 `src/launcher.rs:2054`。
2. `refresh_launcher` 创建后台线程，组合计算器、常用工具与各盘文件结果，见 `src/launcher.rs:1891`。
3. 通过 `rs-search-<盘符>` 命名管道查询 `rs.exe`；结果以消息送回 UI。
4. `QUERY_SEQ` 检查丢弃过期查询结果，见 `src/launcher.rs:1915`，避免旧查询覆盖新输入。
5. 搜索服务先读取 USN 游标，再扫描 MFT，减少初始化过程中漏掉变更的风险；内存索引使用紧凑记录与名字字节区，并保存快照。排序优先考虑快捷方式、程序及名称匹配，见 `rs/src/main.rs:441`。

`rs.exe --install` 实际注册的是按磁盘启动的 SYSTEM 计划任务，不是 Windows SCM 服务；同时用命名管道 ACL 允许指定用户 SID 访问，见 `rs/src/main.rs:496` 和 `:611`。

## 初次发现的问题（修复前）

### 1. Clippy 当前无法通过

位置：`src/games.rs:554`。

`self.rng.range(0.0, 6.28)` 触发默认拒绝的 `clippy::approx_constant`，导致 `cargo clippy --workspace --all-targets --locked --offline` 失败。适合改用 `std::f32::consts::TAU`。其他输出多数属于风格与可维护性警告。

CI 当前执行构建和测试，未执行 Clippy，因此这一问题不会被现有工作流拦截，见 `.github/workflows/ci.yml:13`。

### 2. 便携版发布缺少文件搜索组件

位置：`.github/workflows/release.yml:77`、`:82`；对照 `installer/nock.iss:39`。

发布工作流只把 `nock.exe` 复制为便携版 EXE 并上传，没有将 `rs.exe` 作为独立附件或便携压缩包发布。安装包会包含两者。对尚未安装搜索服务的新用户，仅下载便携版无法获得完整的文件搜索能力。建议便携版同时发布 `nock.exe` 和 `rs.exe`，并验证发布说明与汉化版实际更新方式一致。

这里确认的是仓库发布脚本行为，未核查远程发布页是否有人工上传的补充附件。

### 3. 文件预览测试依赖临时目录长度

位置：`src/app/viewer.rs:1476`，对照同文件 `:161`。

测试要求二进制文件回退显示时，路径必须完整地处于单个字符串中；实际 `wrap` 会每 80 列换行。当前沙箱默认临时路径较长，测试因此失败。将当前测试进程的 `TEMP`、`TMP` 指向仓库下的短路径 `t` 后，完整 workspace 测试通过，证实此问题与路径长度有关，不能将第一次失败解释为二进制识别功能损坏。

建议按显示换行后的预期值断言，或验证合并后的路径内容；避免假设测试机的临时目录长度。

### 4. 搜索管道缺少超时与实际取消

位置：`src/launcher.rs:194`、`:217`、`:1891`，`rs/src/main.rs:530`。

客户端同步读管道，各盘查询依次进行；服务端只有一个管道实例，使用阻塞读和等待客户端读完的刷新操作。查询序号只能丢弃旧结果，没有中止已经阻塞的 I/O。服务端或某个已连接客户端异常停滞时，该盘后续查询可能受阻；用户持续输入还可能留下等待中的查询线程。

这是静态分析得到的健壮性风险，本次未对运行中的搜索服务实施故障注入。建议加入可取消且有截止时间的 I/O、有限的查询工作线程，并考虑各盘结果独立返回。

### 5. 部分关键数据直接覆盖写入并忽略错误

位置：`src/store.rs:472`、`:820`。

配置和待办采用 `let _ = fs::write(...)`。写入失败时，界面可能仍表现为保存成功；覆盖写入中途退出时也存在文件不完整的风险。相比之下，应用列表 `src/store.rs:595` 已使用临时文件再重命名，普通历史 `src/app/archive.rs:70` 还执行了 `sync_all`。

建议统一关键文件的替换写入方式，并将持久化失败反馈到 UI 或诊断日志。

### 6. 核心状态与动作分发过于集中

`src/app.rs` 包含跨功能状态，`do_act` 单个方法位于 `:2791` 至 `:3302`；`src/launcher.rs` 同时处理查询、命令解析、绘制和输入。虽然已经拆出多个 `src/app/` 子模块，新增功能仍容易影响公共状态、计时器和焦点逻辑。

后续可按剪贴板、待办、搜索、预览等功能封装独立状态与动作接口，优先抽出可脱离 Win32 测试的规则。本次未进行重构。

## 数据与隐私边界

普通剪贴板历史使用当前用户作用域的 Windows DPAPI 加密，没有加密失败时回退明文的逻辑，见 `src/app/archive.rs:25`。固定剪贴板项仍使用原有明文索引和图片文件；配置、待办、暂存路径、运行及搜索历史也不应视为已加密数据。文件搜索索引涵盖整盘文件名和路径，管道 ACL 是重要访问边界。

## 初次验证记录（修复前）

工具链：Rust / Cargo `1.100.1`，Windows。依赖从本机缓存离线读取，使用仓库锁文件。

| 检查 | 结果 |
| --- | --- |
| `cargo test --workspace --locked --offline`，默认临时目录 | nock：115 通过、1 失败、46 跳过；失败是上述长路径断言 |
| 同一命令，进程 `TEMP` / `TMP` 指向仓库下短目录 `t` | nock：116 通过、46 跳过；rs：13 通过、2 跳过；合计 129 通过、48 跳过 |
| `cargo build --release --workspace --locked --offline` | 通过；生成 `target/release/nock.exe`（2,804,224 字节）和 `target/release/rs.exe`（485,888 字节） |
| `cargo clippy --workspace --all-targets --locked --offline` | 失败：`src/games.rs:554` 的近似 TAU 常量 |

跳过的测试包含需要交互桌面、隔离用户数据、播放器、音频设备或性能基准的用例。本次没有启动应用界面、安装 SYSTEM 搜索任务、更改系统设置，也没有验证 Linux 运行效果。

## 本轮修复

1. 游戏角度上限改用 `std::f32::consts::TAU`；Windows CI 增加 Clippy 检查。
2. 新增 `packaging/windows/package.ps1`，将 `nock.exe`、`rs.exe`、README 和许可证打入完整便携 ZIP，并检查实际压缩包条目。CI 与发布工作流共用该脚本，安装包冒烟测试也检查 `rs.exe`；发布说明改为汉化版实际更新方式。
3. 文件预览回归测试主动创建长路径，并校验换行后合并的完整路径，默认临时目录即可运行。
4. 新增共享的 `rs/src/transport.rs`：使用 overlapped I/O、事件等待、两秒截止时间和 `CancelIoEx`。取消后等待 I/O 完成，保证内核不再访问已释放的缓冲区；服务端不再无限等待 `FlushFileBuffers`，通过结束标记和客户端确认完成新协议回复。
5. 新增 `src/launcher/search.rs`：一个休眠等待的协调线程、最多四个查询线程；待处理队列只保留最新查询，各盘结果独立返回，并保留用户已选择的文件。编辑输入、进入运行模式、关闭搜索窗口会取消过期请求。新客户端兼容旧服务的 EOF 回复；旧客户端连接新服务时最多等待两秒后收到 EOF，旧版 Nock 会过滤协议结束标记。
6. 新增 `src/store/files.rs`：配置、待办等文件在同目录创建独占临时文件，完整写入并同步后重命名替换，失败清理临时文件并记录 `persistence.log`。应用列表继续返回保存错误；其他现有无返回值接口通过统一日志反馈失败。
7. 新增 `src/app/actions.rs`：按媒体、剪贴板、计时/待办、暂存区拆分动作处理；搜索调度和文件写入也从原模块分离。UI 状态仍统一保存在 `App` 中，后续可继续按功能封装，避免一次性改写窗口生命周期。

本轮新增实际命名管道故障测试，覆盖大体积 Unicode 回复、超时、取消、静默客户端、停止读取的客户端、后续查询恢复以及旧服务兼容；另加入写入中途失败保留旧数据、替换失败日志及查询合并测试。

提交前审核还复现并修复了一个边界：客户端在服务端开始接受连接前已连接并关闭时，`ConnectNamedPipe` 返回 `ERROR_NO_DATA`（232），原实现会退出搜索服务。现在会重置管道实例并继续等待下一客户端；新增真实管道回归用例验证后续查询可恢复。

最终调试测试和 Release 测试均已在默认临时目录通过：nock 124 项、rs 18 项，共 142 项通过，48 项按原有条件跳过。Clippy 通过，保留原有非阻断风格警告。

最终验证命令：

```powershell
cargo test --release --workspace --locked --offline -- --quiet
cargo build --release --workspace --locked --offline
cargo clippy --workspace --all-targets --locked --offline
packaging/windows/package.ps1 -Version 6.4.0
```

以上命令均已通过。Release 输出为 `target/release/nock.exe`（2,825,216 字节）和 `target/release/rs.exe`（488,960 字节）；完整便携包为 `packaging/windows/out/Nock-portable-6.4.0.zip`。已逐项计算 ZIP 内两个 EXE、README 和许可证的 SHA-256，与本次构建文件及当前源码文件一致。两个 GitHub Actions 工作流也已通过 YAML 解析及构建/打包步骤检查。

本机没有 Inno Setup，因此未在本地生成或安装安装包；其内容检查已加入 Windows CI。没有运行需要交互桌面、播放器或硬件的跳过用例，也没有安装/重启用户的搜索计划任务。使用新版搜索服务需按 README 重新点击「安装搜索服务」。
