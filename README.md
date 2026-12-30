# winc-svn-plugin

在 Winc 的 SVN 侧边栏管理改动、查看日志和文件历史、核对仓库信息。侧边栏跟随 Winc 主题。并排差异和冲突合并在编辑区打开。

## SSH 工作区（本分支）

请用本分支源码按下方命令构建并手动安装 ZIP。原版 Release 和清单中的在线二进制仍是上游版本。Winc 在本机启动侧边栏，通过已有 SSH 连接在远端运行 `svn`，无需另配 SSH 密钥。远端需提供可非交互执行的 SVN 客户端、UTF-8 环境和所需仓库授权。请在 Winc 打开远程工作副本根目录。

- 单击改动查看统一差异，行菜单可看文件历史或打开文件。顶部可刷新、查看日志及信息，或确认更新整个打开目录（跳过外部引用）。
- 勾选未版本化项可非递归添加。勾选 M、A、R 项可提交或回滚，缺失项可回滚。先保存编辑，核对路径后确认。提交使用确认时磁盘上的内容。外部变更列表、删除和冲突请在远端单独处理。
- SSH 侧栏只操作打开的工作副本，不扫描嵌套副本。远端命令超时或断开时请先查状态和日志。大于 60 KB 的差异或日志请在远程终端查看。

## 安装与使用

1. 准备 Winc 0.4.0 或更高版本、Subversion CLI 和 Winc 命令行工具。运行 `svn --version --quiet` 和 `winc --version` 检查。
2. 从 [GitHub Releases](https://github.com/lizhian/winc-svn-plugin/releases) 或[三平台构建记录](https://github.com/lizhian/winc-svn-plugin/actions/workflows/test.yml) 获取对应平台的插件 ZIP。使用构建产物时先解开外层压缩包。升级前请保存旧窗口中的草稿并关闭旧窗口。
3. 在「设置 → 插件 → 添加插件」安装插件 ZIP，核对程序和工作区文件权限后启用。包内含 `winc-svn-ui`，无需另装运行时。
4. 打开本地工作副本根目录或包含工作副本的上级目录，点击侧边栏顶部的 SVN 图标。快捷键可用时也可按 `⌘0`（Windows、Linux 用 `Alt+0`）。首次检出可通过命令面板运行「SVN：检出仓库」。

| 标签 | 用法 |
| --- | --- |
| 更改 | 勾选暂存，单击比较，双击打开。行末菜单提供历史、回滚、合并等操作。用 `⌘K` / `Ctrl+K` 聚焦提交说明。 |
| 日志 | `⌘9` / `Alt+9` 切换到日志。输入关键词筛选，回车搜索更早的记录或查找 `r123`。 |
| 历史 | 从文件菜单指定目标，或用文件图标切换到当前编辑的文件。上方选择版本，下方查看详情及改动路径。 |
| 信息 | 查看完整 `svn info`，复制显示的文字或原始仓库地址。 |

在「日志」和「历史」中，拖动分隔线上下调整分栏，双击分隔线恢复默认比例。单击改动列表中的文件，文本文件在编辑区并排显示提交前后的只读内容，非文本文件在侧栏显示新旧版本号、文件大小及变化量。

**提交前请保存文件。** SVN 暂存记录路径，提交会将这些文件当前已保存的内容直接写入仓库。按 `⌘Enter` / `Ctrl+Enter` 核对具体路径，再点「确认」。切换标签保留草稿，关闭 Winc 或更换工作副本前请另行保存。

若上级目录下有多个工作副本，请先在侧边栏选择目标。插件按工作副本分别保留草稿。打开已版本化子目录时，操作仅覆盖打开的目录。

支持插件协议 revision 48 的 Winc 可在「日志」和「历史」中分别横向滚动提交列表和改动路径。Winc 在项目根目录和下六层查找 `.svn/wc.db`，最多检查 256 个目录。未找到时，Winc 会自动隐藏 SVN 侧栏图标。直接打开工作副本内的子目录时，Winc 无法向上查找，请改为打开工作副本根目录。

Winc 0.4.0 会为已启用插件固定注册侧边栏图标。普通目录下不会显示 SVN 操作和标签。若要在某项目中连图标一起隐藏，可在该项目的 `.winc/config.json` 中将 `plugins.active` 下的 `lizhian.svn` 设为 `false`。

Winc 0.4.0 的插件动作只能切换 SVN 内部标签。若侧边栏尚未显示，请用 `⌘0` / `Alt+0` 打开。使用每行右侧菜单访问文件操作，Winc 文件树的右键菜单也保留了 SVN 命令。

[中文操作说明](plugins/winc-svn-plugin/README.zh-CN.md) · [English](plugins/winc-svn-plugin/README.md) · [Winc Git 操作参考](https://winc.si/zh-cn/manual/git/)

## 检查和打包

开发和打包需要 Rust 稳定版、Cargo、Winc CLI、`svn` 和 `svnadmin`。在仓库根目录运行以下命令。

```sh
cargo run --release --locked --manifest-path native/Cargo.toml --example package
```

[打包程序](native/examples/package.rs) 编译原生程序，将清单中的启动路径和权限限定到安装包内的程序，按目标系统保留对应快捷键，再用 Winc 校验、打包并逐文件核对。输出位于 `dist/`。macOS 上先用 `rustup target add aarch64-apple-darwin x86_64-apple-darwin` 安装两个编译目标，在上述命令末尾加 `-- --universal` 可生成通用包。macOS 程序采用本机临时签名，未经过 Apple 公证。

从 1.5.0 起，手动安装、官方列表和 Git 安装共用 `winc-svn-plugin-*.zip`。通过官方列表或 Git 安装时，Winc 按 `main.binaries` 校验压缩包大小和 SHA-256，解压到 `.winc-bin` 后启动其中的程序。Winc 0.4.0 请使用手动安装包。加载[源码插件目录](plugins/winc-svn-plugin/)进行开发时，先运行 `cargo install --locked --path native --root plugins/winc-svn-plugin/.winc-bin`。

```sh
cargo test --release --locked --manifest-path native/Cargo.toml -- --include-ignored
```

[三平台测试](.github/workflows/test.yml) 通过临时 SVN 仓库和真实插件进程验证消息、文件操作和提交安全。包含安装包的测试需要先打包，未打包时去掉 `-- --include-ignored`。还需在 Winc 中检查深浅主题、窄侧栏、快捷键及编辑区差异。

[清单](plugins/winc-svn-plugin/plugin.json) 使用 Winc v1 代码插件接口。[侧边栏](native/src/sidebar.rs) 与命令行入口共用 [SVN 操作](native/src/svn/mod.rs) 和本地 `winc-staged` 变更列表。

## License

[MITNC-1.0](LICENSE)
