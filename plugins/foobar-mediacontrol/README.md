# foobar2000 媒体控制插件

基于 [ungive/foo_mediacontrol v1.4](https://github.com/ungive/foo_mediacontrol/tree/v1.4) 的 Nock 适配版，使用 Windows SDK 的 C++/WinRT 和 foobar2000 SDK 重写事件处理与时间轴，保留原版的多媒体键透传选项。原项目 BSD-2-Clause 许可见 [LICENSE-foo_mediacontrol.txt](LICENSE-foo_mediacontrol.txt)。

只发布一个 `foo_mediacontrol.fb2k-component`。播放信息、封面和进度跳转使用 Windows 系统媒体接口，音量及静音复用 `Nock.FoobarVolume.v1` 窗口消息。跳转请求在主线程检查当前曲目、时长和跳转能力，切歌后丢弃旧请求。暂停、恢复和拖动时立即同步位置，正常播放每隔约 5 秒校准一次。封面由播放器的异步封面服务提供。

## 构建

需要 Visual Studio 2022 C++ Build Tools、Windows SDK 和解压的 foobar2000 SDK（已验证 2023-09-23 版）。从仓库根目录在 Developer PowerShell 中运行，按需调整 SDK 目录。

```powershell
$sdk = 'C:\SDK'
foreach ($arch in 'Win32', 'x64') {
    MSBuild.exe plugins/foobar-mediacontrol/foo_mediacontrol.vcxproj /m:1 /nodeReuse:false /p:Configuration=Release /p:Platform=$arch /p:FoobarSdk=$sdk /p:MultiProcessorCompilation=false
    if ($LASTEXITCODE) { throw "Build failed for $arch" }
}
```

常规产物在 `target/foobar-mediacontrol/<Platform>/foo_mediacontrol.dll`。默认启用体积优化、全程序优化、函数与数据分节、链接时优化及相同代码折叠。

## 测试与打包

1. 在 Windows PowerShell 5.1 中运行 `./plugins/foobar-mediacontrol/test.ps1 -PlayerDir 'C:\Program Files\foobar2000' -Platform x64`。目录需要包含对应架构的 foobar2000 主程序、运行库和标准组件。脚本在 target 下创建独立便携副本，用两首临时生成的静音 WAV 测试音量、静音、封面、播放、暂停、进度拖动和切歌。Win32 测试需要另提供 32 位播放器。
2. 运行 `./plugins/foobar-mediacontrol/pack-component.ps1 -FoobarSdk $sdk`。脚本将 Win32 DLL 放在组件根目录、64 位 DLL 放在 x64 目录，附带插件、SDK 和 pfc 的许可证。
3. 把脚本输出的 SHA256 更新到 `packaging/windows/package.ps1` 的 `$componentHash`，再构建 Nock 并运行便携打包脚本。发布使用已校验的双架构组件，无需在 CI 另装 foobar2000 SDK。
4. 安装和升级步骤见 [安装说明](../../packaging/windows/foobar2000-安装说明.txt)。多媒体键透传位于 foobar2000 高级设置的工具分组下。

## ESLyric 诊断构建

在 MSBuild 命令后加 `/p:ProbeEslyric=true`，产物进入单独的 `eslyric-probe` 子目录。

诊断版只用于独立 foobar 副本，不安装到日常使用的播放器。它会：

- 等待 ESLyric 初始化，通过其导出的 COM 类工厂建立连接。
- 注册 `SetPlayingLyricChangedCallback`，读取回调对象的公开类型信息及 `lyricText`。
- 在组件旁写入 `nock-eslyric-probe.json`，记录订阅状态、接口成员和收到的歌词文本。
- 退出时解除自己的订阅并释放接口。与其他脚本订阅者并存尚未验证。

诊断不搜索或下载歌词，也不调整 ESLyric 设置。测试使用自建静音 WAV 和测试文字 LRC。

## 接口限制

在 foobar2000 2.1.5 x64 上验证过 ESLyric 0.5.4.1028 和 1.0.8.0。两版都能通过回调读取选中的整份带时间戳歌词，包括文件中的 `[offset:...]`。测试中跨越多行时没有逐句回调，公开接口也未提供手动时间偏移和当前高亮行。因此，Nock 顶栏歌词独立使用播放器进度和配置的歌词来源。

参考 [ESLyric 控制接口](https://github.com/ESLyric/release/wiki/外部JS面板控制接口)及[回调说明](https://github.com/ESLyric/feedback/issues/116)。
