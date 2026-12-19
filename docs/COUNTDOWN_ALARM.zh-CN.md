# 计时器与待办到期提醒

计时器结束或待办到期后，所有显示器出现蓝紫渐变柔光，颜色沿屏幕四周顺时针流动，约 12 秒循环一圈，周期首尾平滑衔接。光带向内延伸约 180 个逻辑像素（随显示器缩放），边缘和内侧光晕保持较高亮度，并伴随最低亮度为峰值 94% 的轻微呼吸。刘海两行卡片显示「计时器结束」或待办内容，以及剩余保护时间。声音沿用双音提示，每 2 秒一次，遵守「计时器与待办提示音」设置。待办合批、排队和最新验证结果见[待办与计时器共用提醒](TODO_ALARMS.zh-CN.md)。

「选项 → 提醒与专注 → 提醒保持时间」可选 5、10、15、30、60 秒，默认 15 秒，保存为 config.ini 的 countdown_hold_secs。缺少或无效值回退到 15 秒。每次提醒开始时保存本次保持时间，修改选项从下次提醒生效。保持时间内打字、点击、滚动或移动鼠标都不会提前结束；之后新的操作可以停止，完全没有操作则在 60 秒结束。保持期内的旧操作不会在结束时被补算成停止操作。时间从视觉资源就绪后开始，面板提示与停止逻辑使用同一个时长。

鼠标直接临时变为蓝紫色，替换原有的鼠标底层柔光窗口。箭头、文本、手形和调整大小等 11 种常用系统指针保持原形状、尺寸和点击热点，只改变指针自身像素的颜色。等待/忙碌动画和应用自定义指针保留。恢复进程与主程序各保存原指针副本：正常停止由恢复进程还原；主程序异常退出由恢复进程还原；恢复进程异常退出由主程序还原。恢复进程还有 60 秒超时，不写注册表或持久修改指针方案。

提示层不激活窗口，不拦截点击、输入、拖动和滚动，屏幕中间没有覆盖窗口。保护期内仍可操作 Nock 的标签页及面板功能，仅停止提醒按钮暂不可用。每个显示器使用四块透明像素表面绘制边缘；显示器布局或 DPI 变化时重新布局。

停止或退出会清理柔光、恢复鼠标、停止声音。原有麦克风、音量等普通提示在倒计时警报期间暂停，重要提醒在结束后恢复。视觉方向参考[已确认的效果稿](designs/countdown-glow-approved.png)，实际版本使用可调整的保持时间、较宽较亮的流动光带和真正变色的鼠标。

## 前期光效验证记录

- Debug、Release 常规测试：Nock 145 项通过，搜索服务 18 项通过，共 163 项，无失败。
- 时间/输入回归覆盖所有五档保持时间、保持期内输入不补触发、之后的新输入、59 秒静置、系统计时回绕，以及按钮状态与所选时长一致。
- 显式运行 9 项原生集成测试：边缘光层与指针图像、倒计时面板、选项保存与重载、麦克风与音量关联、监听注册释放、刘海提示状态恢复、搜索/运行框交互、恢复进程生命周期、真实系统指针变色与恢复。共验证 172 个不同测试；其余 46 项依赖特定环境的测试未运行。
- 光层测试确认 180 像素羽化范围、中心无覆盖、颜色预乘正确、窗口穿透点击且不激活、关闭后窗口全部释放。原生箭头、文本和调整大小指针的像素覆盖与热点不变。
- 流动测试确认相邻帧颜色平滑、12 秒周期无跳变、颜色改变时光晕透明度不变；原生窗口位图也确实更新。选项测试验证五档保存与重载、无效配置回退默认；面板测试验证当前提醒保持原时长，下次提醒应用新设置。
- 真实桌面测试短暂替换系统指针，确认指针图像实际改变；正常停止、主程序退出、恢复进程被终止后，11 种指针逐像素还原，前台窗口不变。只结束测试自身创建的进程。
- 时间边界通过模拟到期时刻测试，没有实际播放 1 分钟警报；其余窗口测试保持隐藏，声音关闭。
- Clippy 检查通过，无新增警告。Release 便携包：Nock-portable-6.4.0-flow.zip。

主要实现：src/alarm_visual.rs、src/alarm_visual/glow.rs、src/alarm_visual/cursor.rs、src/app/alarms.rs、src/app/agenda.rs、src/options.rs、src/store.rs。计时器 CLOCK 与提醒 TICK/SOUND 分离，仅在提醒期间以约 30 Hz 更新视觉效果。光晕几何、透明度和沿边位置预先缓存，逐帧只更新共享色表、原位混色并提交已有位图，不重新计算逐像素模糊或创建窗口。

普通检查：

~~~powershell
cargo test --workspace --locked --offline -- --quiet
cargo clippy --workspace --all-targets --locked --offline
cargo test --release --workspace --locked --offline -- --quiet
cargo build --release --workspace --locked --offline
~~~

原生测试需要 Windows 桌面；面板测试需将 APPDATA 与 NOCK_TEST_APPDATA 设置为同一独立测试目录。恢复测试还需将 NOCK_TEST_CURSOR_EXE 指向已构建的 nock.exe；真实指针测试须显式设置 NOCK_TEST_LIVE_CURSOR=1，且当前环境允许临时修改系统指针。

~~~powershell
cargo test -p nock alarm_overlays_are_hollow_click_through_and_release_all_windows -- --ignored --test-threads=1
cargo test -p nock tools_panel_interactions -- --ignored --test-threads=1
cargo test -p nock cursor_guard_recovers_after_stop_and_parent_exit_without_tinting -- --ignored --test-threads=1
cargo test -p nock live_cursor_tint_restores_originals_on_stop_and_helper_failure -- --ignored --test-threads=1
~~~
