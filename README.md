<p align="center"><img src="assets/icon256.png" width="96" alt="Nock 图标"></p>

<h1 align="center">Nock 简体中文版</h1>

<p align="center">为 Windows 10 / 11 打造的原生桌面刘海和顶部栏。使用 Rust 开发，便携版为单个可执行文件。</p>

[Nock_CN](https://github.com/springsunx/Nock_CN) 基于 [Akhilesh-Varute/Nock](https://github.com/Akhilesh-Varute/Nock)，提供简体中文界面，并扩展了媒体、待办、剪贴板、暂存区和应用启动器。Windows 版使用 Direct2D 绘制，本仓库也保留了上游的 Linux 预览代码。

## Windows 安装与构建

从本仓库的 [Releases](https://github.com/springsunx/Nock_CN/releases) 获取已发布的汉化版。发布页暂无附件时，可以按下文从源码构建。上游原版另有 [安装包和便携版](https://github.com/Akhilesh-Varute/Nock/releases/latest)，文件名分别为 `NockSetup-<版本>.exe` 和 `Nock-portable-<版本>.exe`。

1. 安装 [Rust](https://rustup.rs/) 的 MSVC 工具链，以及 Visual Studio Build Tools 中的「使用 C++ 的桌面开发」工作负载（含 Windows SDK）。
2. 在仓库根目录运行以下命令。

   ```powershell
   cargo build --release --locked
   ```

3. 运行 `target\release\nock.exe`。便携程序可放在固定目录使用，应用数据保存在 `%APPDATA%\Nock\`。

如需制作安装包，安装 [Inno Setup 6](https://jrsoftware.org/isinfo.php)，完成构建后运行 `ISCC.exe /DMyAppVersion=0.13.0 installer\nock.iss`。安装版可从 Windows「设置 → 应用」中卸载。自行构建的可执行文件通常没有代码签名，Windows 可能显示 SmartScreen 提示，启用智能应用控制的设备也可能阻止运行。

「选项 → 应用与系统」提供「随 Windows 启动」「在开始菜单和搜索中显示」和「查看上游版本」。「查看上游版本」会查询上游并提供发布页入口，汉化版的更新通过本仓库获取。

## 选项面板

右键点击系统托盘中的 Nock 图标，选择「选项」。也可以展开刘海，点击主面板标签最右侧的齿轮。**设置修改后立即生效并保存。** 托盘菜单另有「显示／隐藏刘海」和「退出 Nock」。

<p align="center"><img src="docs/options-panel.png" width="682" alt="Nock 原生选项面板，左侧为六个分类，右侧为显示选项"></p>

| 分类 | 可以设置的内容 |
| --- | --- |
| 显示 | 自动隐藏、全屏应用中隐藏、窗口遮挡时淡出、鼠标移出时收起面板，以及选择显示器 |
| 标签页 | 勾选要显示的标签，顶部即时预览。至少保留一个标签 |
| 顶部栏与时钟 | 顶部栏、CPU 和内存读数、预留空间、时钟样式、24 小时制、刘海速览和状态点 |
| 提醒与专注 | 智能提示、提示音、自动休息、喝水和远眺提醒 |
| 桌面伙伴 | 伙伴角色、偶尔探头、自动播放小剧场，也可手动播放指定场景 |
| 应用与系统 | 开机启动、开始菜单与搜索、编辑或重新加载固定应用、查看上游版本 |

选项窗口底部的「打开设置文件夹」可直接打开数据目录。还可以用 `Tab` 移动焦点，`Enter` 或空格操作当前选项，`Esc` 关闭窗口。

## 基本操作

| 操作 | 效果 |
| --- | --- |
| 点击刘海，或把鼠标停在刘海上向下滚动 | 展开面板 |
| 左上角图钉 | 固定面板 |
| 标签行最右侧齿轮旁的箭头 | 收起面板 |
| `Ctrl+Alt+N` 或单击托盘图标 | 切换面板的打开状态 |
| `Ctrl+Alt+H` | 显示或隐藏刘海 |
| `Ctrl+Alt+T` | 快速添加待办。`Enter` 保存，`Esc` 取消 |
| 在标签行滚动 | 切换标签 |
| 在折叠的刘海上向上滚动 | 启用相应选项后，可切换时间、日期、剩余待办和今日专注 |
| 文本输入框中的 `Ctrl+Backspace` | 删除一个词，中文输入法候选窗口会跟随输入光标 |

折叠刘海上的小开关用于快速切换「自动隐藏」。开启后，将鼠标移到屏幕顶部中间即可唤出刘海。「鼠标移出时收起面板」控制的是已展开的面板，在「选项 → 显示」中可独立调整。

如果想给应用留出更多屏幕空间，也可以在 Windows「设置 → 个性化 → 任务栏」中开启任务栏自动隐藏。

## 主面板功能

待办、状态、剪贴板、暂存区和应用使用同样的面板尺寸，切换时高度一致。

### 媒体

显示封面、歌名、作者和播放器，支持上一首、播放或暂停、下一首。播放器通过 Windows 媒体会话提供进度控制时，可以点击或拖动进度条。切歌过程中保留上一首的封面并显示加载状态，直到新曲目信息到达。

- **播放器音量**来自受支持的播放器接口，包含音量和静音状态。foobar2000 可安装配套的 `foo_nock_volume.fb2k-component`，并在高级选项中打开 Windows 系统媒体集成。MPC-HC 会尝试使用自身的音量控件。
- **Windows 混音器音量**适用于能匹配到音频会话的应用。它调整 Windows 为该应用设定的音量，网页或播放器的内部滑块可能显示不同的值。
- **Chrome 网页音量**可以通过配套扩展同步。将 `Install-Chrome-Volume.cmd`、`Install-Chrome-Volume.ps1` 和 `Nock.exe` 放在同一目录，运行 `Install-Chrome-Volume.cmd`。然后在 `chrome://extensions` 开启开发者模式，选择「加载已解压的扩展程序」，指向便携包的 `Chrome-Volume` 目录或源码中的 `plugins/chrome-volume`。在需要同步的站点打开扩展，点击「启用此网站」。它使用 Chrome Native Messaging，支持情况取决于网页播放器和站点授权。foobar2000 与 Chrome 的同步都无需开启 HTTP 服务。

播放器是否可检测、能否拖动进度或调整内部音量，取决于播放器暴露的控制能力。

### 控制、今日与待办

- **控制**提供截图、显示、声音、网络、电源与电池，以及 Windows 设置入口。
- **今日**显示专注计时和月历。专注有 5、15、25、50 分钟预设，也可以自行输入时长。开启「专注结束后自动休息 5 分钟」后，计时结束会进入休息。
- **待办**为单独标签，最多保留 5 项。点击未完成任务旁的播放图标可开始针对该任务的专注计时。删除正在专注的任务会清除关联名称，计时仍可继续。

### 状态与剪贴板

- **状态**显示 CPU、内存、电源、运行时长和本地固定磁盘空间。点击 CPU 或内存卡片可打开任务管理器。磁盘卡片按两列排列，点击可在资源管理器中打开对应盘符。内容可滚动，右下角「显示卡片」可以单独开关每张卡片，包括电源。
- **剪贴板**保留最近 20 条文本记录，支持搜索和固定。点击一条记录，将它粘贴回原来的应用。固定内容会跨重启保留，清空历史也会保留固定内容。普通历史仅保存在内存中，标记为敏感的剪贴板内容会被跳过。

### 暂存区

- 将文件或目录拖入暂存区，或通过「添加文件」多选添加。可以切换图标和列表，使用鼠标滚轮或拖动滚动条。
- 搜索支持文件名、拼音全拼和首拼，例如用 `xiangmuziliao` 或 `xmzl` 搜索「项目资料」。
- 支持框选、`Ctrl` 点击多选和 `Shift` 范围选择。`Ctrl+A` 全选、`Ctrl+C` 复制所选文件、`Ctrl+V` 添加剪贴板中的文件、`Delete` 移除暂存项、`Enter` 打开，浏览目录时用 `Backspace` 返回上级。
- 左下角可以切换单击或双击打开。目录可在暂存区内浏览，也可交给资源管理器打开。
- 暂存区保存原文件路径。「移除」和「清空」只移除暂存记录。把文件拖出暂存区时，由接收方决定复制或移动。

### 应用、游戏与电源

- **应用**可从 Windows 应用列表固定图标，也可以拖入 `.exe` 或快捷方式。支持大小图标切换、滚动，以及右侧的添加入口。
- 点击「添加快捷键」，输入组合键和可选名称。保存只添加图标，点击图标时才发送组合键。
- **游戏**支持超级飞行、打砖块、水果切切和维京跑酷。四个游戏使用鼠标操作并保存最高分。
- **电源**可锁屏、睡眠、重启和关机。重启和关机会要求再次点击确认。

## 顶部栏

左侧显示当前应用，右侧显示 Wi-Fi、蓝牙、音量、亮度、电池和日期时间。点击图标打开对应的下拉面板。

- **Wi-Fi**支持查看附近网络、连接或断开网络。需要密码时可在面板内输入，企业网络使用 Windows 网络设置。
- **蓝牙**支持连接和断开已经配对的设备，也提供 Windows 蓝牙设置入口。
- **音量**控制当前默认输出设备的主音量和静音。媒体标签里的应用音量是单独的控制。
- **亮度**由硬件和驱动支持情况决定。**电池**可查看电量、充电状态和剩余时间。点击日期时间可查看月历。
- Wi-Fi 和蓝牙连接时会显示进度，完成后会提示结果。悬停在图标上可查看当前连接。

在「选项 → 顶部栏与时钟」可切换数字、指针、二进制和周五倒计时时钟，也可开启 24 小时制或 CPU、内存读数。顶部栏跟随 Windows 明暗主题，刘海和选项面板使用深色界面。

## 智能提示与常驻速览

- **电量和麦克风**。低电量时显示提示。检测到麦克风正在使用时显示持续时间，点击麦克风图标可切换系统静音。
- **复制提示**。复制链接、路径、颜色或短数字后会短暂提示。点击链接或路径提示可打开相应内容。
- **休息提醒**。连续使用一段时间后提醒休息。喝水支持 30、45、60、90 分钟，远眺支持 20、30、45 分钟，可在「选项 → 提醒与专注」开关。
- **会议提示**。在 `config.ini` 的 `calendar_url` 中填写只读 iCal 地址，可在会议前看到倒计时并打开会议链接。配置后，Nock 会在启动时和约每小时获取日历。支持每日和每周重复，月度规则和 `COUNT` 暂无支持。
- **常驻速览**可在折叠刘海的时钟旁显示剩余任务、今日专注时长、CPU 和内存，或下一场会议。下一场会议的预告范围由 `idle_meeting_hours` 控制，默认 3 小时。
- 刘海还可显示专注进度、工作日进度和状态点。工作日进度使用 `day_start` 和 `day_end`，默认 9:00 至 18:00。时钟界面可通过向上滚动切换常用信息。

## 桌面伙伴与小剧场

桌面伙伴会在顶部栏散步、随音乐跳舞、跟随指针，并在专注完成、连接设备或电量低时作出反应。点击伙伴可互动。「选项 → 桌面伙伴」可选择机器人、小猫、浪人、快递员、死灵法师或关闭。机器人或小猫也可以偶尔从折叠的刘海里探头。

顶部栏有足够空间时，可以自动播放短场景。间隔由 `scene_min` 控制，默认约 5 分钟，也可在选项面板手动选择并播放。

<details>
<summary>查看上游演示与小剧场</summary>

<p align="center"><img src="docs/demo.gif" width="760" alt="上游 Nock 的刘海、顶部栏和桌面伙伴演示"></p>

| 对决 | 夺宝 |
| --- | --- |
| ![对决](docs/scenes/showdown.gif) | ![夺宝](docs/scenes/heist.gif) |
| ![联手](docs/scenes/team-up.gif) | ![黄昏决斗](docs/scenes/duel.gif) |
| ![复活](docs/scenes/rise.gif) | ![巷战](docs/scenes/alley-fight.gif) |
| ![周五部署](docs/scenes/friday-deploy.gif) | ![你静音了](docs/scenes/on-mute.gif) |
| ![电量告急](docs/scenes/low-battery.gif) | ![板球六分球](docs/scenes/cricket-six.gif) |

</details>

上游也提供 [演示视频](https://youtu.be/rGcVKVOOf6A) 和 [Product Hunt 页面](https://www.producthunt.com/products/nock-2)。魔法学校场景及街机里的部分形象为非官方同人创作，相关名称与商标归各自权利人所有。

## 设置与数据文件

Windows 数据目录为 `%APPDATA%\Nock\`。可以在选项面板底部打开该目录。

| 文件 | 内容 |
| --- | --- |
| `config.ini` | 显示、专注、提醒、时钟、标签页及状态卡片等配置 |
| `apps.txt` | 固定应用。每行格式为 `名称\|目标\|可选参数`，目标可为程序、目录、网址、`ms-settings:` 链接或 `hotkey:` 组合键 |
| `todos.txt` | 待办事项 |
| `pinned_clips.txt` | 已固定的剪贴板文本 |
| `shelf.txt` | 暂存区的文件和目录路径 |
| `focus_today.txt` | 当日专注时长和完成任务数 |
| `games_best.txt` | 游戏最高分 |
| `visibility.log`、`brightness.log`、`scene.log` | 面板隐藏、亮度或小剧场的诊断信息 |

配置文件还包含 `hover_expand`（悬停展开）、`eq_animation`（均衡器动画）、`calendar_url`、`idle_meeting_hours`、`day_start`、`day_end` 等进阶选项。手动编辑 `apps.txt` 后，可在「选项 → 应用与系统」中点「重新加载固定的应用」。

## Linux 预览

Linux 预览沿用上游实现。本页的原生选项面板、Windows 输入法定位及播放器原生音量集成适用于 Windows。

Linux 需要 X11 或 XWayland，以及 DejaVu Sans 字体（Debian / Ubuntu 的 `fonts-dejavu-core`）。可在 [上游 Releases](https://github.com/Akhilesh-Varute/Nock/releases/latest) 下载 `nock_<版本>_amd64.deb`，运行 `sudo apt install ./nock_<版本>_amd64.deb`。也可解压 `nock-<版本>-x86_64-linux.tar.gz` 后运行 `./install.sh`，附加 `--autostart` 可开启登录启动，`--uninstall` 可卸载。

| 功能 | 所需工具 |
| --- | --- |
| Wi-Fi 下拉菜单 | NetworkManager 的 `nmcli` |
| 蓝牙下拉菜单 | BlueZ 的 `bluetoothctl` |
| 音量 | PipeWire 的 `wpctl` 或 PulseAudio 的 `pactl` |
| 亮度 | `brightnessctl` |
| 活动应用名称、剪贴板自动粘贴 | `xdotool` |
| 获取网络封面 | `curl` |
| 截图 | `gnome-screenshot`、`spectacle`、`flameshot` 或 `scrot` |

媒体信息通过 MPRIS 获取。数据位于 `~/.local/share/Nock`。纯 Wayland 会话需要启用 XWayland。该预览暂缺托盘菜单、智能提示、桌面伙伴、小剧场和部分提醒，并会定期刷新剪贴板、播放器与顶部栏。

从源码构建可运行以下命令。

```sh
sudo apt install build-essential fonts-dejavu-core
cargo build --release --locked
# 可选：构建 .deb 和 tar.gz 包
packaging/linux/package.sh
```

## 实现与兼容性

- Windows 的媒体会话、剪贴板变化、全局快捷键和前台窗口变化由系统事件驱动。动画、状态采样和提醒仅在需要时启动相应计时器。
- Windows 界面由 Direct2D 绘制为带透明度的原生窗口，封面按曲目解码。上游曾记录 Windows 11 下折叠空闲时的私有内存约 32 MB，这个数字来自 0.8.x 历史版本。
- Wi-Fi、蓝牙和亮度依赖 Windows API 与硬件支持。系统没有提供控制接口时，可使用相应的 Windows 设置。
- 录屏软件在捕获整个屏幕时可能会录入刘海和顶部栏。系统启用休眠时，「睡眠」结果由 Windows 电源配置决定。

## 反馈与许可

欢迎在 [Nock_CN Issues](https://github.com/springsunx/Nock_CN/issues) 报告汉化版问题或提出建议。贡献流程见 [CONTRIBUTING.md](CONTRIBUTING.md)，起步任务见 [GOOD_FIRST_ISSUES.md](GOOD_FIRST_ISSUES.md)，项目历史见 [CHANGELOG.md](CHANGELOG.md)。

本项目采用 [MIT 许可证](LICENSE)。
