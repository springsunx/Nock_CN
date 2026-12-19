# PixelPerch 与 Nock_CN：功能借鉴建议

比较基线：Nock_CN `0cb92f6a1bdc5d72617f85419748c8e7b45868f4`；PixelPerch `main` 的 `4d81f7eda497491bb102b995cafa1fabd47e430c`。另核对 PixelPerch 最新发布页 `v1.3.0`。以下依据 README 与实际源码做静态比较，没有运行 PixelPerch 或实测其性能，也不把 main 上的新改动等同于已发布功能。

## 建议先做什么

首要建议：**统一刘海动态提示系统**，先完善现有产品最常见的即时反馈。随后推进 **Windows Search 后备搜索与最近打开、轻量便笺、同步歌词**。主题外观、多日历和中文自然语言提醒适合紧随其后；文件转换与 Office 预览按文件工作流需求推进。

成本是相对评估：低表示少量入口或配置扩展；中表示需要独立页面、后台工作或跨模块接入；高表示涉及外部程序宿主、系统权限或桌面壳替换。

## 值得引入的功能

| 建议顺序 | 功能 | PixelPerch 已有能力 | Nock_CN 当前差距及建议 | 相对成本 |
| --- | --- | --- | --- | --- |
| 第一优先级 | 刘海动态提示系统 | 音量/亮度等小胶囊、设备/提醒等较大卡片；同类合并刷新、不同类排队、按种类设置停留时间，结束后恢复基础状态 | 整合已有低电量、会议、复制、休息和计时提示，补充声音/亮度、Caps Lock、连接状态和操作结果；增加重要提醒优先级、过期策略及忙碌状态处理，详见下节 | 中 |
| 第一批 | Windows Search 后备搜索 | 通过 OLE DB 查询 Windows `SystemIndex`，无需另装文件索引组件 | 保留 `rs.exe` 的 NTFS 搜索；未安装服务时查询 Windows 已索引位置，让文件搜索仍可用。Windows Search 关闭或目录未被索引时明确说明范围 | 中 |
| 第一批 | 最近打开的项目 | 空搜索时显示最近打开的应用、文件等 | 现有搜索历史是查询文本，运行历史是命令；补充最近打开的实际目标。保留原有上次查询预填偏好，允许切换空输入行为 | 低至中 |
| 第一批 | 便笺/快捷记事 | 多便笺列表、多行编辑、自动保存，编辑器支持选择与撤销 | 待办不适合存放临时段落、代码片段、会议速记。先做纯文本、多便笺、自动保存与复制，不必先做 Markdown、同步账号或云服务 | 中 |
| 第一批 | 同步歌词 | LRCLIB 查询、LRC 时间戳与偏移解析、按播放进度定位歌词、曲目缓存 | 复用现有 SMTC 元数据和播放进度，在媒体页显示当前/下一句。网络歌词默认可关闭，支持本地 LRC 可作为后续补充；中文歌匹配率需要单独验证 | 中 |
| 第二批 | 主题、强调色与透明度 | 内置配色、Windows 强调色、壁纸取色、透明度，强调色有对比度调整 | Nock 顶部栏跟随明暗主题，但主面板仍以固定深色为主。先统一颜色配置并增加强调色/透明度，再扩展浅色和壁纸配色；不要把玻璃效果等同于调整 alpha | 中；完整玻璃渲染迁移高 |
| 第二批 | 多日历与更完整 iCal | 多订阅、来源颜色、链接验证、失败时保留上次事件、链接加密；重复规则有月/年、COUNT、BYSETPOS 等支持 | 当前为手动填写一个 `calendar_url` 的会议提示，解析主要支持每日/每周，不处理 TZID，缺少 COUNT 和月/年规则。建议先做设置入口、事件列表、订阅颜色与加密，再提升时区和重复规则兼容性 | 中至高 |
| 第二批 | 中文自然语言提醒 | 英文输入如 `tea in 5 min`，保存前显示解析结果 | 借鉴交互和纯逻辑分层，自行补中文规则，例如“明天下午三点交报告”“周五 10 点开会”“20 分钟后喝水”。明确显示识别后的日期时间，可修正，解析不确定时不猜测保存 | 中 |
| 按文件需求推进 | 轻量文件转换 | 图片转换、图片合成 PDF、PDF 页面导出、音视频转换；Office/LibreOffice 文档转换 | 先从暂存区或预览菜单提供 PNG/JPG/BMP 转换、选图合成 PDF、PDF 页面导出图片。复用现有图像和 PDF 能力，后台处理、可取消、保留原件且不覆盖同名文件。Office 与视频转换放到后续 | 中；完整套件高 |
| 按文件需求推进 | Office 等文件的系统预览后备 | 查询 Windows 注册的 Preview Handler，以进程外 COM 方式显示，限制宿主并发 | 保留 Nock 原生图片、文本、PDF 和 PDF 兼容 AI 预览；其他文件再尝试已安装的进程外处理器。机器缺少合适处理器时仍应回退图标/属性；不能承诺所有 Office/CAD 文件无需安装软件即可预览 | 中至高 |
| 第三批 | 天气 | 用户指定地点后查询 Open-Meteo，显示当前与未来天气 | 适合放在“今日”或可选卡片中。默认不联网定位，手动选城市、缓存、失败显示旧值，关闭卡片即停止工作 | 低至中 |
| 工程配套 | 可选择的数据随程序携带 | `data` 位于 EXE 旁边 | Nock 便携程序的数据仍在 `%APPDATA%\Nock`。可选 `--portable` 或标记文件模式有价值，默认路径继续兼容旧数据。DPAPI 加密历史随目录复制到其他 Windows 账号后不能直接解密，不能把目录便携等同于跨账号历史迁移 | 低至中 |
| 工程配套 | 汉化版自己的可信更新 | 独立更新清单、摘要与项目密钥签名验证，用户点击才替换程序 | Nock 当前只查询上游版本，本仓库发布需手动下载。可以先增加“检查 Nock_CN 更新”，再做自己的签名清单与升级器，同时处理 `nock.exe`、`rs.exe`、失败恢复和已安装服务；必须使用自己的版本与密钥 | 中至高 |

## 刘海动态提示：应优先完善的核心体验

这项在初版比较中被放在第三批，优先级偏低。它不需要新增常驻页面，能够直接提升调音量、切设备、截图、计时等日常操作的反馈，适合在新增其他标签页之前完成。

### 两边实际实现的差异

PixelPerch 的 `src/popups/mod.rs` 定义了类型化提示、显示内容、尺寸和队列：

- 音量、亮度、麦克风和 Caps Lock 使用小胶囊；设备、错误、计时、提醒和通知使用较大卡片。
- 正显示或等待中的同类提示会被更新并续时，例如连续调音量只保留最新值；不同提醒内容可以各自保留。
- 不同类型按 FIFO 排队；默认音量等短提示 1.5 秒，设备提示 3 秒、错误 5 秒、计时结束 8 秒、提醒 12 秒。
- 面板展开、全屏隐藏或暂停时，普通即时提示不排队；日历提醒可以保留。提示结束恢复到当前应有的基础刘海尺寸。
- 普通状态提示采用鼠标穿透，通知可以点击打开对应应用；不能据此认为它已具备音量条拖动等所有互动。

**PixelPerch 当前并没有完整的高低优先级抢占机制**，核心是同类替换和 FIFO。给 Nock 增加优先级、队列上限与事件有效期，是进一步的设计建议。

Nock 已有 `pill_alert`、会议、低电量、复制、休息、喝水、远眺等提示，但主要共享 `alert_msg/alert_until/alert_act` 等字段：`pill_alert` 在面板展开或专注计时运行时跳过；可以显示的新提示会覆盖旧提示；部分来源另行直接更新字段。值得做的是把这些已有能力统一起来，并补足事件来源与调度规则。

### 建议分成四类内容

| 类别 | 建议提示 | 显示或动作 |
| --- | --- | --- |
| 系统即时反馈 | 音量、静音、亮度、麦克风静音、Caps Lock | 图标、当前状态或数值条；同类连续变化更新同一提示 |
| 设备连接 | 耳机/蓝牙连接与断开、已知时的设备电量、默认输出设备切换；Wi-Fi 可选 | 设备名和状态；Wi-Fi 与断连提示默认可关闭，避免唤醒或网络抖动刷屏 |
| 重要提醒 | 待办到期、倒计时/专注结束、即将开会、低电量 | 更长停留、可选提示音与未读标记；提供进入对应页面、完成或稍后提醒等明确动作 |
| 操作结果 | 截图已复制、文件加入暂存区、搜索服务安装结果、保存失败、后续转换任务完成/失败 | 短结果提示；必要时点击查看结果或诊断。无需为每次正常自动保存弹提示 |

### 调度和交互规则

1. **同类合并、重要事件优先。** 音量/亮度保留最新值；设备按设备 ID 合并，不把不同设备都当成一条。到期提醒和重要错误不会被普通复制提示覆盖；被打断的提醒是否重回队列由类型决定。
2. **有效期与显示时长分开。** 全屏期间发生的音量变化，退出全屏后不应逐条重播。重要提醒保留待处理状态，普通提示过期丢弃；限制等待队列长度。
3. **不打断正在编辑的面板。** 面板打开时，可在标题区/底部状态条给轻量反馈，不强行收起或抢焦点。专注或媒体播放中，提示短暂显示后恢复当前实际状态，不使用过期截图或旧曲目信息恢复。
4. **统一动画。** 基础刘海到小反馈胶囊，再到带标题/详情的提示卡片；形变与内容淡入淡出衔接，连续事件可以中断并更新，避免反复开合或闪烁。可以复用 Nock 现有绘图与动画调度，先不迁移整个渲染器。
5. **逐类配置。** 分开控制事件开关、持续时长、提示音和全屏策略；提供“预览提示”按钮，调整设置时即可看到示例。
6. **事件驱动。** 参考 PixelPerch：Core Audio 回调监听音量/麦克风，Raw Input 处理 Caps Lock，电源通知监听受支持的亮度变化，DeviceWatcher 监听蓝牙。系统无对应事件或硬件能力时退化，不用高频全局轮询补齐。

这批系统事件提示不等同于读取其他应用的 Windows 通知中心，不需要先引入该通知中心方案的包身份和证书安装流程。

### 实施顺序与验收

先抽出独立的 `Notice` 类型、队列与生命周期，接管 Nock 现有提示；随后接音量/亮度/麦克风/Caps Lock，再补设备与操作结果。每个来源只提交事件，调度器决定展示与否，绘制层只处理当前提示，避免继续添加散落的 `alert_*` 分支。

建议先做的回归场景：连续调音量不排长队；会议提醒不被复制覆盖；两个待办同时到期都能处理；编辑待办时不抢输入；全屏退出后不重播过期硬件事件；媒体切歌时结束提示能恢复新曲目；切换输出设备后重新绑定音量监听；启动时读取初始状态不批量弹提示。

PixelPerch 还有音量键接管及隐藏 Windows 原生 OSD 的实现，涉及全局键盘钩子和 Explorer 弹层识别。建议在基础提示稳定后，作为明确可关闭的独立选项评估，保留系统快捷键及退出恢复路径。

## 不建议近期优先投入

**完整 Dock / 任务栏替换。** 这是 PixelPerch 最显眼的差异，也意味着接管任务栏隐藏与恢复、托盘、窗口分组、Jump Lists、多显示器和崩溃看门狗。它会明显扩大 Nock 的定位和兼容性面。如果将来实施，应作为独立、默认关闭的模块，并先具备退出及崩溃恢复机制。

**读取 Windows 通知中心。** 收益明确，但不是加一个列表即可完成。PixelPerch 使用包身份和 `UserNotificationListener`，GitHub 发行方案还带有稀疏 MSIX 包与证书信任步骤。Nock 当前的原生便携分发方式需要另行设计授权、安装/卸载和身份管理。注意：自己发出待办通知，与读取其他应用的系统通知，是不同能力。

**完整文档/视频转换套件。** PixelPerch 的 Office 文档转换依赖本机 Office 或 LibreOffice；还要处理独立工作目录、宏、进程超时、用户已有 Office 会话和失败清理。优先实现图片/PDF 的有限功能更适合现阶段。

**AI 入口集合、独立的迷你任务管理器、在线壁纸库。** PixelPerch 的 AI 页主要是浏览器入口；Nock 已能固定网址和程序。状态页已有任务管理器入口。除非确有使用需求，这些功能的优先级低于搜索、便笺、日历和媒体增强。

## Nock_CN 已有能力应继续保留

- 暂存区的中文全拼/首拼匹配、多选、排序、目录内浏览和撤销，不应为移植对方文件暂存页而退化。
- 现有 `rs.exe` 索引与独立查询机制继续作为 NTFS 搜索方案。Windows Search 只作可选后备，不能承诺相同覆盖范围。
- 图片和 PDF 的原生异步预览、缩放、PDF 翻页，以及 PDF 兼容 Illustrator 文件识别，继续优先于外部预览处理器。
- foobar2000/MPC-HC 的播放器原生音量、Audiobookshelf 跳转、Total Commander 定位等已有适配继续保留。
- 已有专注、重复待办、喝水/远眺提醒、截图、多格式剪贴板和使用时长统计，不需要当作全新功能重复开发。Nock 的用时记录当前保留 30 天，PixelPerch 文档写的是 14 天。
- 原有 Windows 10/11 范围应继续验证；PixelPerch 的产品目标是 Windows 11，不能直接据其表现推定 Windows 10 兼容。

## 更值得借鉴的内部设计

1. **面板生命周期与消息接口。** PixelPerch 的 `Panel` 有 `on_open/on_close/on_action/on_event` 和按需 tick；后台通过 `AppEvent/EventSender` 返回结果。新增便笺、歌词、天气时可以采用类似边界，功能状态独立持有，避免继续扩张 `App` 的字段和总动作分发。
2. **纯逻辑单独测试。** LRC、日期解释、日历重复规则、搜索排序均与绘图分离；重复规则还有与 `rrule` 库对照的测试。Nock 的中文日期、歌词和订阅升级应优先建立这类测试。
3. **配置热重载与编辑保留。** 文件变更通知加防抖，设置按键更新而保留注释，损坏数据留 `.bad` 备份。这可作为后续工程改进。Nock 已有本轮新增的完整写入后替换和失败日志，无需把已有保存实现换成对方版本。
4. **事件驱动而不是无限采样。** 只在相关面板开启或功能启用时工作；缓存失败结果和过期响应。不要因为引入天气、歌词或通知而形成长期频繁请求。

两者都采用 Rust 和 Windows 原生能力，但渲染架构不同：Nock 使用自身 Direct2D 绘制与动画调度；PixelPerch 的玻璃和弹簧动画交给 Windows.UI.Composition。建议移植功能逻辑、交互方式与测试，而不是整套替换渲染器。另一个适配点是 Windows crate：Nock 为 `0.62.2`，本次 PixelPerch 为 `0.101`，Rust edition 也不同，源码不能假定复制后即可编译。

## 具体实施拆分

**第一优先级：动态提示。** 按上节拆分，先统一现有来源与提示队列，再接入系统状态事件，验证全屏、输入焦点、媒体、专注和多显示器下的恢复行为。

**随后：三个独立改动。**

1. 新增 Windows Search 后端和最近打开记录。接入 `src/launcher/search.rs`，保持有界工作线程与过期取消；系统索引查询不能阻塞现有命名管道查询。验收：无 `rs.exe` 时可查询已索引文件，索引不可用时仍有应用/工具/计算器，结果标明后端且去重。
2. 新增便笺状态和多行编辑组件。持久化复用 `src/store/files.rs`；验收覆盖中文 IME、多行复制、撤销、焦点切换、自动保存失败、关闭后恢复。先支持纯文本。
3. 新增独立歌词模块。复用 `src/media.rs` 时间线，解析 LRC、曲目代际校验和有界缓存；验收覆盖暂停、拖动进度、切歌、无歌词、网络失败及用户关闭。

**第二批：外观、日历与文件工作流。** 先统一主题颜色和透明度配置；日历先改设置、来源、加密和重复规则，再接中文自然语言；文件工具先做有限图片/PDF 转换，再考虑系统预览处理器。各项独立提交，避免把界面、网络和渲染器迁移绑成一次大改。

## 源码参考

以下为本次比较版本的固定链接，便于后续实现时核对：

- [PixelPerch README](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/README.md)、[v1.3.0 发布说明](https://github.com/Rover1218/PixelPerch/releases/tag/v1.3.0)
- [Windows Search 查询](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/search/index.rs)、[最近打开记录](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/search/recent.rs)
- [便笺页面](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/notes/panel.rs)、[LRC 与歌词查询](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/music/lyrics.rs)
- [主题强调色与可读性](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/config/accent.rs)、[Composition 渲染](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/render/island.rs)
- [日历订阅](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/calendar/feeds.rs)、[重复规则](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/calendar/repeat.rs)、[英文提醒解析](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/calendar/words.rs)
- [转换功能](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/tools/convert.rs)、[文档引擎](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/tools/documents.rs)、[预览处理器](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/preview/handler.rs)
- [通知读取](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/notifications/listener.rs)、[包身份](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/setup/identity.rs)、[签名校验](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/update/offer.rs)
- [面板接口](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/panels/mod.rs)、[配置监听](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/config/watch.rs)、[损坏数据保留](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/kept.rs)
- [动态提示类型、显示与队列](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/popups/mod.rs)、[系统事件来源](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/popups/sources.rs)、[音量键接管](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/popups/volume_keys.rs)、[原生 OSD 处理](https://github.com/Rover1218/PixelPerch/blob/4d81f7eda497491bb102b995cafa1fabd47e430c/src/popups/osd.rs)

PixelPerch 根源码采用 MIT 许可证；实际引入代码时保留其版权与许可声明。品牌资源有独立说明，不能将代码许可直接套用于所有图标和第三方资源。
