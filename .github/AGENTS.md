# 工作流的代理须知

沿用仓库根目录的规则。现有的触发方式与发布流程见 `docs/development/release.md`。

- 本仓库只有 `workflows/release.yml` 一个工作流，只由 `v*` 标签触发：在 `windows-latest` 上构建 Windows x64 的安装程序与免安装程序，不签名，也不生成更新清单。不要加按分支或拉取请求触发的流程，也不要把检查、每晚运行、测试安装包、官网部署、WinGet 提交或 SignPath 测试签名搬回来：检查在本地用 `start.bat check` 运行。
- 发版流程只做核对标签、构建、静默安装卸载与发布。会改动机器的检查（升级、特权服务、任务管理器替换、系统设置）不放进工作流，在实验虚拟机里运行；这些脚本以 `scripts/lib/machine-smoke.mjs` 的 `requireDisposable` 把关，只在 GitHub Actions 或设了 `ARGUS_DISPOSABLE_MACHINE=1` 的实验虚拟机里运行。新加的 `#[ignore]` 实机测试登记到 `scripts/lib/live-tests.mjs` 的分组里；只作为子进程被其他测试调用的不登记。登记的是测试的完整路径，移动模块后要同步改；脚本测试按源文件位置核对整条路径，会拒绝不存在、路径不符或未忽略的测试。
- 工作流的发布不签名，也不要引用更新签名密钥：`scripts/tests/release-workflow.test.mjs` 会拒绝 `secrets.TAURI_SIGNING_PRIVATE_KEY`、`ARGUS_PQ_SIGNING_KEY` 之类的引用。私钥只在维护者手上。
- 工作流里的 action 固定到提交 SHA，行尾注释对应的版本号；升级时用 `gh api repos/<owner>/<repo>/git/ref/tags/<tag>` 解析新标签（附注标签还要再解一层），不要改回版本标签。
- Git Bash 会把以 `/` 开头的参数改写成路径，NSIS 的 `/S`、`/D=…` 因此失效。运行这类 Windows 程序的步骤写成 `shell: pwsh`。
- `cargo test` 在第一个失败的测试程序处停止，后面的程序没有运行：修复后要看到整个命令通过，才算验证过其余测试。
- 推送 `v*` 标签就是正式发布。发布工作流在“Publish release”之前失败时，经用户同意可修复后覆盖该标签重新发布，覆盖前用 `gh release view <标签>` 确认它确实没有发布；已经发布的标签不要移动或删除，也不要为此强制推送 `main`。
