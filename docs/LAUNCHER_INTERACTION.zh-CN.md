# 搜索和运行框鼠标交互

搜索结果和运行列表现在采用统一规则：单击选择，双击打开或执行；鼠标移动不改变选中项，滚轮和滚动条只改变可见范围。输入框的文字光标和全选状态不会因鼠标浏览而变化。预览跟随单击或键盘选择，不跟随悬停和滚动。

选中项可以滚出视野，此时不在其他行绘制选择高亮，底部会说明选中项在可见范围外。上下方向键与 PageUp/PageDown 仍改变选中项并将新选择滚入可见范围。异步搜索追加结果时按项目身份保留选择和视口锚点。

双击沿用 Windows 的时间和距离设置，并额外要求两次点击完成在同一项目上。第一次单击不执行。查询更新、结果重排、切换模式、滚动、文件拖动和按下期间失去鼠标捕获会取消待执行的双击；正常单击结束后释放捕获不会误取消下一次双击。

`Ctrl+Shift` 加双击与 `Ctrl+Shift+Enter` 均以管理员身份运行支持提权的程序或命令。搜索模式的 `Ctrl+Enter` 保留定位文件功能。固定程序使用完整目标路径、独立的参数字符串，以及原有的工作目录规则；快捷键项目、网页、目录和普通文档不作为可提权程序执行。

## 验证

- Debug、Release 常规测试：Nock 136 项通过，搜索服务 18 项通过，共 154 项，无失败。
- 另显式运行 `launcher_pointer_navigation_and_activation_messages`，覆盖搜索和运行两种模式的单击、双击、重复松键、鼠标移动、滚轮、滚动条拖动、输入光标保留、鼠标捕获取消、运行行拖动取消，以及按下/松开之间的异步结果重排。
- 激活入口在集成测试中记录目标与动作；测试不会打开外部程序、改变剪贴板或触发管理员确认。管理员组合键映射、包含空格和中文的路径/参数、工作目录与不可提权目标另有单元测试。
- Clippy 通过，无新增警告；其余 50 项依赖环境的测试本轮未显式运行。

复现普通检查：

```powershell
cargo test --workspace --locked --offline -- --quiet
cargo clippy --workspace --all-targets --locked --offline
cargo test --release --workspace --locked --offline -- --quiet
cargo build --release --workspace --locked --offline
```

原生消息测试需要将测试进程的 `APPDATA` 和 `NOCK_TEST_APPDATA` 设置为同一个独立测试目录，再显式运行：

```powershell
cargo test -p nock launcher_pointer_navigation_and_activation_messages -- --ignored --test-threads=1
```
