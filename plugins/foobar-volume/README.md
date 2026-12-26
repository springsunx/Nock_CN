# foobar 配套插件：构建与 ESLyric 最小验证

正常构建保留 `Nock.FoobarVolume.v1` 的原有音量协议，不包含歌词诊断代码。插件使用 foobar2000 SDK，Nock.exe 不需要增加依赖或重新构建。

## 构建

使用 Visual Studio 2022 MSBuild，`FoobarSdk` 指向解压的官方 SDK 根目录：

```powershell
MSBuild.exe plugins/foobar-volume/foo_nock_volume.vcxproj /m:1 /nodeReuse:false /p:Configuration=Release /p:Platform=x64 /p:FoobarSdk=C:\SDK /p:MultiProcessorCompilation=false
```

32 位把 `Platform` 改成 `Win32`。常规产物为 `target/foobar-volume/<Platform>/foo_nock_volume.dll`。

编译启用体积优化、全程序优化、函数与数据分节、链接时优化、未引用内容移除和相同代码折叠。保留异常处理、原有动态运行库与音量协议。

## ESLyric 诊断构建

在上述命令后加 `/p:ProbeEslyric=true`，产物进入单独的 `eslyric-probe` 子目录。

诊断版只用于独立 foobar 副本，不安装到日常使用的播放器。它会：

- 等待 ESLyric 初始化，通过其导出的 COM 类工厂建立连接。
- 注册 `SetPlayingLyricChangedCallback`，读取回调对象的公开类型信息及 `lyricText`。
- 在组件旁写入 `nock-eslyric-probe.json`，记录订阅状态、接口成员和收到的歌词文本。
- 退出时解除自己的订阅并释放接口。与其他脚本订阅者并存尚未验证。

诊断不搜索或下载歌词，也不调整 ESLyric 设置。测试使用自建静音 WAV 和测试文字 LRC。

## 接口限制

在 foobar2000 2.1.5 x64 上验证过 ESLyric 0.5.4.1028 和 1.0.8.0。两版都能通过回调读取选中的整份带时间戳歌词，包括文件中的 `[offset:...]`。测试中跨越多行时没有逐句回调，公开接口也未提供手动时间偏移和当前高亮行。因此，Nock 顶栏歌词独立使用播放器进度和配置的歌词来源。

参考 [ESLyric 控制接口](https://github.com/ESLyric/release/wiki/外部JS面板控制接口)及[回调说明](https://github.com/ESLyric/feedback/issues/116)。
