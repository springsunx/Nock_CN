# Changelog

## 简体中文定制版 6.5.6（基于 0.13.0）

- 区域截图按住 Shift 松开鼠标即可标注，也可设为默认进入编辑。
- 支持矩形、椭圆、箭头、画笔、文字和马赛克，可撤销、重做或另存 PNG。
- 双击截图选区内外均可复制带标注的图片。
- 修复窄列百分比被合并成竖排文字的问题，保留竖排识别。
- 新增「选项 → 关于」，支持检查中文版更新、自动下载和重启更新。

## 简体中文定制版 6.5.5（基于 0.13.0）

- 新增独立笔记窗口，可从刘海打开或自定义快捷键唤起。支持置顶、标签分类、全文搜索、多步撤销与重做，明暗主题默认跟随系统。
- 新建笔记默认编辑，打开已有正文的笔记默认预览 Markdown。支持选中并复制渲染后的文字、表格、提示块、代码高亮和自动换行。
- 笔记使用 Windows 自带的 SQLite 增量保存，默认存入程序目录下的 `Notes` 文件夹，可自定义保存位置。窗口布局、光标位置和主题单独保存在本机。
- 暂存区浏览目录时自动刷新，保留搜索条件和路径未变的选中项。优化按大小、修改时间排序和批量选择。
- 暂存区右键可将单个或多个原文件移到回收站，确认框默认选中「取消」。点击「×」、按 `Delete` 或清空暂存区仍只移除记录。
- 改善退出 Nock 后桌面图标回位的问题。优化截图十字光标、温度符号和「净含量」识别，提取文字时仅支持拖动框选。

## 简体中文定制版 6.5.4（基于 0.13.0）

- 新增「控制 → 截图 → 提取文字」。在「选项 → 应用与系统」开启截图文字识别，可按需下载 Tiny、Small 或 Medium 模型，也可指定本地目录。模型验证通过后显示入口，截图在本机识别。
- 自动判断文字方向，支持竖排中文、侧转和倒置文字。改善宽间距行首、温度符号和行序识别，支持保留换行、合并段落和单行输出。
- 同一入口可识别二维码和 EAN-13 条码，结果直接复制到剪贴板。提取文字时按 Enter 不会截取整屏。
- 重新整理控制页和快捷键提示，支持为窗口置顶和整理桌面图标设置全局快捷键。选项中的开关只响应开关区域的点击。
- 媒体面板支持切换播放源、搜索常用播放器并拖动排序。固定播放按钮位置，改进封面刷新、播放控制和歌词候选切换。
- 便携包附带支持 32 位和 64 位 foobar2000 的媒体控制组件，整合进度拖动、音量与静音。升级时请先移除旧版独立音量组件。
- 统一面板、选项和搜索框的动态主题，优化刘海宽度、计时与待办提醒，支持显示锁定键和音频状态。
- 改进跨屏截图和快捷键释放，减少截图时的内存复制。延后读取 Illustrator 剪贴板，减少对原位粘贴的干扰。

## 简体中文定制版 6.5.3（基于 0.13.0）

- 新增顶栏同步歌词。在「选项 → 顶部栏与时钟」开启顶部栏，再到「选项 → 媒体」开启「显示歌词」。检测到媒体会话时也可从媒体面板切换显示。
- 支持 LRCLIB、LrcApi 和本地 LRC 目录。可按需添加、拖动排序、独立启用或禁用来源，并单独测试连接和当前歌曲的匹配情况。
- 默认优先显示简体歌词，可切换原文或繁体。找到多条匹配时，点击媒体面板的序号切换候选。支持同时间戳译文和 LRC 时间偏移。
- 剪贴板中的网页链接可点击左侧图标打开，点击正文仍会粘贴。
- 优化 foobar2000 音量插件的构建体积。顶栏歌词无需安装该插件。

## 简体中文定制版 6.5.2（基于 0.13.0）

- 搜索在全屏应用中按普通窗口处理，修复右键菜单与拖拽暂存；回收站卡片右上角可直接打开回收站。
- 完善多显示器支持，搜索跟随鼠标，预览独立定位并支持跨屏拖动。
- 应用标签支持多标签筛选、芯片编辑、拖动排序、分组总览和空标签清理，并可设置鼠标激活时显示的固定标签。
- PDF 预览接入 L/R 旋转、H/V 翻转、F 适应窗口与 100% 切换，以及 Ctrl+C 复制当前页处理后的图片；翻页恢复默认方向和适应窗口，并取消旧复制。
- PDF 与 AI 共用「选项 → 文件预览 → PDF / AI 图片操作 → 复制图片 DPI」，沿用已有设置和配置键，默认 150，提供 72–600 六档。输出长边最多 6000 像素、最多 1200 万像素，超限等比例降低并显示实际尺寸。
- PDF 预览及复制保留白色纸张背景，AI 继续保留透明度；复制分辨率不受预览窗口、缩放及全屏状态影响，源文件保持不变。
- 将页面图片处理整理为共用模块，复用分块渲染和图片输出，不新增第三方依赖。PDF 优先沿用原有系统文件加载方式，路径访问失败时回退到只读文件流。

## 简体中文定制版 6.5.1（基于 0.13.0）

- 新增 PSD 复合图像预览，支持 8 位 Raw / RLE 的灰度、RGB、CMYK、透明 CMYK，以及具有可解析专色显示资料的多通道文件；CMYK 可应用内嵌 ICC，专色为屏幕模拟显示。
- 大 PSD 按需读取缩略图和可见区域，保持原始尺寸信息；支持 L/R 旋转、H/V 翻转、F 缩放切换和 Ctrl+C 原尺寸复制，旋转后宽高互换，保留透明度，不修改源文件。
- PDF 兼容 AI 新增旋转、翻转及当前页图片复制；在「选项 → 文件预览」配置复制 DPI，默认 150，提供 72–600 六档。复制长边最多 6000 像素、最多 1200 万像素，超限等比例降低并显示实际尺寸。
- AI 使用只读文件流加载，改善部分目录无法通过系统文件接口访问的问题；异步翻页与复制正确取消过期任务并释放页资源。
- PSD 与 AI 共用分块图片输出和自动清理的临时文件，避免多份完整位图；复制前检查剪贴板和前台状态。原尺寸位图及系统渲染器仍需相应内存，复杂文件可能占用数百 MiB。
- 主界面空白处和收起的刘海增加与系统托盘一致的右键菜单，保留应用、待办、文件和输入框各自的右键操作。
- 正式默认构建包含 PSD 功能，测量工具仍单独启用；不新增第三方依赖，沿用现有发布体积优化。

## 简体中文定制版 6.5.0（基于 0.13.0）

- 图片预览增加 L/R 旋转、H/V 翻转、F 适应窗口与原尺寸切换，Ctrl+C 复制处理后的原尺寸图片，不修改原文件。
- 预览区分文件浏览和图片操作；Tab 或单击切换，浏览模式支持英文、数字、中文拼音首字母循环定位及多音字。
- 控制中心按声音设备、窗口与桌面、Windows 设置分组；支持麦克风和音频设备选择、窗口置顶、显示桌面，以及带遮罩的区域和全屏截图。
- 控制卡片和待办拖动时实时让位占位，取消可还原；新待办置顶并保留专注任务和撤销关联。
- 刘海提示统一队列、优先级和状态恢复，接入音量、亮度、麦克风及 Caps Lock。计时器与待办共享流动边缘光、鼠标变色、声音和可配置的保持时间。
- 剪贴板文件支持内置预览与切换，金山文档图片可转换为通用图片格式，自动重试暂未就绪的内容；预览、复制和粘贴保持原尺寸。
- 搜索结果增加修改日期和大小；鼠标单击选择、双击运行，Ctrl+Shift+双击以管理员权限运行。Total Commander 定位参数完全由用户设置。
- 回收站、预览、路径补全、图标等操作改为后台处理，减少界面等待；精简代码与发布构建体积。
- **配置格式变更：** Windows 的 `apps.txt` 只支持 `名称|目标|参数|图标` 四列；空列保留分隔符，旧两列、三列及 `# icon=` 配置需手动转换。支持字段引用、相对或绝对图标路径和长路径；加载失败提示原因并回退默认图标，格式错误时保护原文件不被覆盖。

## 0.13.0

- Linux preview (X11 / XWayland): the pill, the nine tabs (Media through MPRIS, Controls, Today, Stats, Clipboard, Shelf, Apps, Games, Power) and the top bar with Wi-Fi, Bluetooth, sound, brightness, battery and calendar dropdowns. Packaged as a `.deb` and a user-level tarball; CI builds, tests and smoke-tests both. Not yet on Linux: game sounds, smart pill alerts, reminders, tray menu, buddy and scenes.

## 0.12.10

- Idle notch extras, all optional and event driven (no new polling or always-on timers): an idle glance next to the clock (tasks left, focus today, CPU and RAM, or the next meeting), a focus progress line along the bottom of the notch while a focus session runs (on by default), a workday progress line, and scroll-up cycling through time, date, tasks left and focus today. New tray items: *Idle glance*, *Show focus progress on the notch*, *Workday progress line on the notch*, *Scroll up over the notch cycles time, date, tasks*. New `config.ini` keys: `idle_glance`, `idle_focus_bar`, `idle_meeting_hours`, `day_line`, `day_start`, `day_end`, `idle_cycle`.
- Optional state dot on the idle and timer notch (steady dot, ring for mic, amber square for low battery, arc for a focus session) and optional buddy peeks over the bottom edge of the notch (robot and kitty, one long one-shot timer). New tray items *State dot on the notch* and *Buddy peeks over the notch now and then*; new `config.ini` keys `state_dot` and `peek`, both off by default.
- The `config.ini` file written by Nock now describes the current buddies.

## 0.12.9

- New Robot buddy, now the default: a bone-white robot with a blue status light, big eyes that follow the pointer, and three equaliser bars on its chest that dance with the music. It replaces the old robot.
- Removed the Blob, Bunny and Hero buddies. Existing settings that used them now show the Robot. Kitty and the three pixel characters stay.
- Removed the press-conference scene and its photo cut-out (`assets/face.png`). The other scenes are unchanged, and the tray menu keeps the same order.

## 0.12.1

- Auto-hide: new tray option that keeps the notch and bar out of sight until the pointer touches the top-center edge of the screen. Saved as `auto_hide=` in `config.ini`, off by default.

## 0.11.0

- Multi-display: the tray menu has a new *Show on display* submenu (when more than one display is connected) to put the notch, top bar, buddy and scenes on any display. Saved as `monitor=` in `config.ini`; falls back to the primary display if the chosen one is unplugged.

## 0.10.2

- Check for updates: an installed copy is now recognised by the uninstaller next to it (and a case-insensitive path match), so it offers to update itself instead of just opening the download page. The portable exe can update itself too: *Yes* downloads the new `Nock-portable-<version>.exe`, replaces itself and restarts; *No* opens the download page.

## 0.10.1

- The top-bar calendar can now move between months: previous/next arrows and a *Today* button to jump back.
- Clipboard tab: a scroll bar shows how long the list is and where you are in it.

## 0.10.0

- Important smart hints are harder to miss: meetings (blue), low battery (amber) and the break nudge (teal) glow in a strong colour and stay up for a minute or more. A meeting hint stays until the meeting starts or you click it, with a live countdown, and shows again for its last minute. New optional chime (tray → *Chime for meeting, battery and break hints*, `smart_sound=1`, off by default).

- Smart notch hints (tray → *Smart hints*, `smart` in config.ini, on by default): the pill shows an amber "Battery low" with the time left when unplugged at 15%, suggests a break after 90 minutes of steady keyboard/mouse use, shows "Mic on" with the time while an app is using the microphone (Windows notifies Nock when an app starts or stops recording, so it shows up at once), and says "Link copied", "Path copied", "Colour copied" (with a swatch) or "Code copied" for what you copy. Click the pill during a link or path hint to open it. While the mic is on, click the mic icon on the pill to mute or unmute the default microphone (it turns red). All local, using the existing once-a-minute tick and foreground-change event.

- Meeting hints: set `calendar_url` in config.ini to a read-only ICS link (Google: Settings → your calendar → *Secret address in iCal format*; Outlook: a published calendar). Five minutes before a meeting the pill shows its name and countdown, and clicking it opens the Zoom / Meet / Teams link found in the event. The link is fetched at start and about once an hour, only when you set it. Repeating DAILY and WEEKLY events are supported (not COUNT or monthly rules).
## 0.9.6

- Releases now publish the installer and a clearly named `Nock-portable-<version>.exe` instead of a bare `nock.exe`, with a note on the release page saying which to pick. Descriptions and file details now say "notch and top bar for Windows".

## 0.9.5

- Fixed the notch hiding when a Windows overlay (Start, Search, Task View and similar flyouts, which can cover the whole screen) was in front. These are no longer treated as full-screen apps. `visibility.log` showed this on a real PC: a `Windows.UI.Core.CoreWindow` the size of the monitor.

- Tray: *Close the panel when the pointer leaves* (`auto_close` in config.ini). Turn it off and the open panel stays until you close it. When another window takes focus and closes the panel, `visibility.log` now says which window did it.

## 0.9.4

- The joke scenes now have characters that fit them (developer, manager, coworkers, a bug, cricketers, a fan) instead of reusing the fantasy cast.
- The default buddy for new installs is now the Robot (existing settings are kept).

## 0.9.3

- Four new everyday-joke scenes with the original cast: Friday deploy, You're on mute, Low battery and Cricket six (tray menu → Scenes, and they join the random pick).

## 0.9.2

- Fixed the notch and bar staying hidden on some PCs even with nothing full screen. A maximised window on a taskbar set to auto-hide matches the monitor exactly and was mistaken for full screen; now a window must also have no title bar, and the Windows "busy" hint is only trusted for such a window.
- Tray: new *Hide in full-screen apps* switch (`fs_hide` in config.ini) to turn the auto-hide off entirely, and `visibility.log` records why Nock hid.
- Nock's windows no longer have titles, so window pickers in recorders such as OBS should stop listing them as separate windows.

## 0.9.1

- Tray menu → Check for updates: finds the latest GitHub release and, for the installer version, downloads, installs and restarts Nock for you (the plain exe opens the download page). Only runs when you click it.

## 0.9.0

- A softer, more colourful panel: Stats are inset tiles with a colour per metric, Today, Clipboard (colour by kind of item), Controls and Power (colour by severity) all picked up colour, the Media panel is tinted from the album art, and corners are rounder.
- The idle pill is wider and shows the date next to a bold time.
- Games: Thor in Viking Run and a new caped flyer in Super Flight (formerly Thor Flight) are drawn like the scene characters, with outlines, capes and proper poses; richer icons on the game hub.
- README: added measured idle CPU and memory use.

## 0.8.1

- Apps tab: the app picker now looks for new and changed apps every time you open it (the old list stays visible while it updates), and has a Refresh button, so you no longer need to restart Nock to see new apps or fixed icons.

## 0.8.0

- Installer: `NockSetup-<version>.exe` installs Nock just for you (no admin rights), adds it to the Start menu, can start it with Windows, and uninstalls from Windows Settings. The plain `nock.exe` is still published too.
- Apps tab: add apps without editing a file. Click "+ Add app", search your installed apps, click one to pin it, and use the small x to unpin. Shows a spinner while the list loads, with a "Try again" if it takes too long.
- Nock now has its own icon and file details in Explorer instead of the generic Windows icon.
- Nock adds itself to the Start menu so Windows search finds it ("Show in Start menu and search" in the tray menu turns it off).

## 0.7.1

- Controls: removed the Wi-Fi, Bluetooth, Dark mode and Night light tiles (the top bar and Windows' quick settings cover them). The page is now shortcuts: Screenshot, Display, Sound, Network, Power & battery and All settings.

## 0.7.0

- New look for the open panel: a labelled tab row on top (Media, Controls, Today, Stats, Clipboard, Apps, Games, Power) and rounded cards on every page.
- Controls: tiles for Wi-Fi, Bluetooth, Dark mode, Night light, Screenshot and Settings, with their state shown.
- New Stats page: CPU and memory gauges, battery and uptime.
- New Power page: Lock, Sleep, Restart and Shut down (restart and shut down ask for a second click).
- Today: timer, to-dos and calendar in cards.
- Games: fixed text and the character drawing too high after the layout change; tidier corners.

## 0.6.0

- Arcade on the Game tab: Brick Breaker, Slicer, Viking Run and Thor Flight, each with a saved best score.
- Quick capture: press Ctrl+Alt+T anywhere to add a to-do straight from the keyboard.
- Focus timer linked to to-dos: start a session on a task, daily focus and tasks-done stats, optional automatic 5 minute breaks (tray menu).
- Clipboard: pin items (they stay and are saved between runs) and search the history.
- Look-away reminder for your eyes (20-20-20), set from the tray menu.
- The Game tab no longer uses a personal photo.

## 0.5.2

- Media: the notch no longer shows the opposite of what the browser is doing after you pause or resume from a tab (the play/pause state is re-checked shortly after each change).

## 0.5.1

- Top bar volume slider now follows the current default output device immediately (laptop speakers, Bluetooth, monitor).

## 0.5.0

- Mini game on the notch: a click-to-flap game with your photo as the bird (new tab).
- Pill reactions: squish on click, jiggle on hover, a heartbeat when you copy a link, and confetti when the focus timer ends. The pill glows with the music.
- Top bar: clock styles (digital, analog, binary, hours until Friday), an optional CPU and memory read-out, and a water reminder (tray menu).
- Notch: custom focus-timer length (type any number of minutes).
- The photo bobblehead now only appears in the press conference scene.

## 0.4.0

- New scenes: Harry Potter fan art (Harry vs Voldemort, Owl post, Harry and friends vs Voldemort, Quidditch, Dementor); the tray submenu is now just "Scenes".
- Timer: type any length in minutes with the new pencil chip; when it ends, the Quidditch scene plays if there is room.
- Top bar: optional CPU and memory read-out (tray menu, or `stats=1` in `config.ini`).
- Notch: removed the volume and brightness sliders from the Controls page (they live in the top bar).

## 0.3.1

- Scenes: pick a random one each time, never the same twice in a row, and only ones that fit the free space on the bar.

## 0.3.0

- New buddy: a photo bobblehead that bobs and tilts along the bar and speaks its own lines.
- New scene: Press conference. Reporters with mics and a camera crowd round the bobblehead while it answers.
- Fight scenes: stay clear of the notch pill at its widest, start right after the app name on the left, and pick whichever side has more room.

## 0.2.1

- Fight scenes: use the stretch left of the notch when the right side is too narrow; say so when there is no room.

## 0.2.0

- Pixel-art characters (Ronin, Courier, Necromancer) that talk, as buddies and in three more scenes.
- Fight scenes: four original characters (Sparkplug, Cinder, Krag, Veil) act out three short scripted scenes on the bar now and then; tray menu to play or disable.
- Buddy: an animated character on the top bar (kitty, blob, bunny, hero, robot) that strolls, dances to music, follows the pointer and reacts to timers and connections.

- Connecting animation on the Wi-Fi / Bluetooth bar icons, spinner rows and success / failure notes.
- Hover tooltips for Wi-Fi and Bluetooth showing what is connected.
- Join password-protected Wi-Fi networks from the dropdown.

- Notch with music player, clipboard history, launcher, timer, to-dos, calendar and system controls.
- macOS-style top bar with Wi-Fi, Bluetooth, sound, brightness, battery and clock dropdowns.
- Hides in full screen, with a top-edge reveal.
- Light/dark theme, tray icon, start with Windows.
