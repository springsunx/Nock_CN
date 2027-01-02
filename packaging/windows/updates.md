# Windows 中文版更新签名

客户端从 Nock_CN 最新正式发布页的跳转地址读取标签。支持 `nock-cn-v0.13.0-6.5.6` 和 `v6.5.6` 两种格式。发版前更新 `src/version.rs` 和 `CHANGELOG.md`，其中 Cargo 版本仅代表上游基线。测试包不要标成 GitHub 最新正式版。

## 本地签名

使用 Windows PowerShell 7（pwsh）。密钥只初始化一次。当前仓库已有公钥，不要重新生成。私钥由生成时的 Windows 用户使用 DPAPI 保护，文件位于 `%LOCALAPPDATA%\Nock\release-key.dpapi`。应在该用户下做好安全备份。私钥及其导出内容均不得提交到仓库、放进发布包或输出到日志。更换公钥前须安排旧客户端的更新路径。

搜索服务使用 `rs/Cargo.toml` 的独立三段版本号。仅在服务需要升级时提高该版本，构建会将它写入 `rs.exe`，签名脚本再将其附到清单末尾。6.5.6 及以前没有版本资源的服务按 0.1.0 处理。

从仓库根目录执行以下命令，版本号和上游基线应与本次正式构建一致。使用最终发布的文件，生成清单后不要再修改或签名 EXE。

```powershell
$v = (Get-Item target/release/nock.exe).VersionInfo.ProductVersion
$tag = "nock-cn-v0.13.0-$v"
$out = (New-Item -ItemType Directory -Force packaging/windows/out).FullName
Copy-Item target/release/nock.exe "$out/Nock-portable-$v.exe"
Copy-Item target/release/rs.exe $out
./packaging/windows/sign-update.ps1 -Tag $tag -Directory $out -Installer "installer/Output/NockSetup-$v.exe"
```

没有安装包时省略 `-Installer`。将生成的 `Nock-cn.update`、`Nock-portable-<版本>.exe`、`rs.exe` 和可选的 `NockSetup-<版本>.exe` 一起上传到相同标签的发布页。另附完整便携 ZIP 供手动下载。只有便携包的版本无法给安装版自动升级。

## GitHub Actions

发布工作流可使用仓库 Actions 密钥 `NOCK_UPDATE_KEY`（当前 ECDSA P-256 密钥的 PKCS#8 二进制内容经 Base64 编码）。仅在信任的发布环境中配置。未配置时仍可手动发布和下载，客户端不会安装未签名更新。此清单签名与 Windows 的 Authenticode 签名相互独立。

客户端验证清单签名、版本、文件长度和 SHA-256。更新缓存位于 `%LOCALAPPDATA%\Nock\Updates`，按主程序路径隔离。升级时临时运行主程序副本，等待原实例退出，备份主程序和需要替换的搜索组件。文件替换失败或新程序在确认启动前退出时，尝试恢复原文件。安装版的安装器注册信息由 Inno Setup 管理。
