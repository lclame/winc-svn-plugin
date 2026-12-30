# winc-svn-plugin

在 Winc 的 SVN 侧边栏管理改动、查看日志和文件历史、核对仓库信息。侧边栏跟随 Winc 主题。并排差异和冲突合并在编辑区打开。

## SSH 工作区（本分支）

SSH 更改页打开时，插件独立运行只读的 svn status --show-updates，每 5 分钟检查一次，手动刷新也会触发检查。更新按钮旁的 ↓ 数字表示传入路径数，点击数字或展开「传入的更改」查看。⚠ 表示同一路径在工作副本也有变化，可能冲突。点击文件比较检查时的仓库版本和工作文件。目录和属性变化不提供属性差异。检查失败时点击 ↓ ? 重试。检查和预览都不会自动更新工作副本。

使用本分支构建的 ZIP 手动安装。上游 Release 和在线安装清单仍指向上游程序。请直接打开远端工作副本根目录或已版本化子目录。远端需要可非交互使用的 SVN 客户端、UTF-8 环境和 GNU stat。插件使用 Winc 的 SSH 连接，无需远端常驻程序。新增 stat 权限限制为固定格式和选项结束符，查询文件类型、大小、路径、修改和状态变更时间以及 inode。SSH 更改页按保存事件单独检查目标路径，失败时回退到完整刷新。页面打开且无错误或待确认操作时，每 60 秒在后台扫描整个工作副本。更改列表连续滚动，宽窄侧栏使用相同的原生树形列表。更改列表先显示，行数在空闲时异步分批补齐。手动刷新仍完整执行 svn status，写操作继续重新校验。历史和 BASE 文本仅在当前连接内缓存，最多 32 项、8 MiB，BASE 命中前核对 SVN 校验和。

- 远程和本地共用更改、日志、历史、信息面板。单击比较 BASE，双击打开。暂存和取消暂存会实际修改 SVN 变更列表，未跟踪与缺失文件需确认。先保存编辑，再核对提交路径。更新按钮处理打开的目录，跳过 externals。
- SSH 更改页比较已有文件时，如果 BASE 在传输中出现 UTF-8 替换字符，使用远端 Python 3（Linux）只对 BASE 做 UTF-8 或 GBK 解码。右侧直接使用 Winc 的 SSH 文件编辑器，编码识别和保存由 Winc 负责。保存前请确认编码为 GBK，避免输入 GBK 无法表示的字符。新增进程权限限定为完整的固定脚本，版本号和路径通过标准输入传入。无需安装 Python 包，转码脚本不会写入工作文件。
- SSH 日志和文件历史按各自的仓库路径和版本号读取两侧内容，分别尝试 UTF-8、GBK。历史对比两侧均为只读，不读取本地未提交的内容。
- 断线或超时后请检查状态和日志，再决定是否重试。工作区外路径、符号链接和不支持的文件名会受到限制。远程未跟踪文件不统计行数，不递归发现多个工作副本。
- 远程冲突通过 Winc 打开文件处理，三栏合并和依赖本地程序的部分菜单仍限本地。并排差异受 Winc 1 MiB 消息限制，超大文件、其他编码 和二进制内容建议在远程终端处理。

## 安装与使用

1. 准备 Winc 0.4.0 或更高版本、Subversion CLI 和 Winc 命令行工具。运行 `svn --version --quiet` 和 `winc --version` 检查。
2. 从 [GitHub Releases](https://github.com/lizhian/winc-svn-plugin/releases) 或[三平台构建记录](https://github.com/lizhian/winc-svn-plugin/actions/workflows/test.yml) 获取对应平台的插件 ZIP。使用构建产物时先解开外层压缩包。升级前请保存旧窗口中的草稿并关闭旧窗口。
3. 在「设置 → 插件 → 添加插件」安装插件 ZIP，核对程序和工作区文件权限后启用。包内含 `winc-svn-ui`，无需另装运行时。
4. 打开本地工作副本根目录或包含工作副本的上级目录，点击侧边栏顶部的 SVN 图标。快捷键可用时也可按 `⌘0`（Windows、Linux 用 `Alt+0`）。首次检出可通过命令面板运行「SVN：检出仓库」。

| 标签 | 用法 |
| --- | --- |
| 更改 | 单击比较，双击打开。顶部输入提交信息，文件名后显示相对目录，名称和目录保持单行，悬停文件查看路径和行数统计。状态仅显示无底色、无边框的字母或符号，跟随主题，点击文件名查看差异。文件行始终高 24 像素，只有列表整体滚动。内容宽度不足 226 像素时只显示截短的文件名，悬停可看完整路径。超出 Winc 节点预算时，普通行的状态移到文件名前以保留完整列表。选中文件后，在该行状态标记左侧可回滚或通过更多按钮打开 Winc 快速选择菜单，菜单提供暂存、取消暂存、历史和合并。回滚需确认，未跟踪文件默认折叠，展开后刷新保留展开状态。未跟踪文件不提供回滚。已暂存文件带 ✓。用 `⌘K` / `Ctrl+K` 聚焦提交说明。 |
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
