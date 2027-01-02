# SVN for Winc

Review and commit Subversion changes in Winc. The plugin ID is `lizhian.svn`. [简体中文](README.zh-CN.md)

## Requirements

Use Winc 0.4.0 or newer and the Subversion CLI (1.14 or newer recommended).

- macOS — `brew install subversion`. Use the command palette to install the `winc` command if needed.
- Linux — `sudo apt install subversion` on Debian or Ubuntu, or use your distribution's package manager.
- Windows — install a [Subversion CLI](https://subversion.apache.org/packages.html#windows) on PATH.

Verify `svn --version --quiet` and `winc --version` in Winc's terminal. Opening files from the picker and native two-way and three-way views require the Winc CLI.

Download the platform ZIP from [Releases](https://github.com/lizhian/winc-svn-plugin/releases). Save drafts from old windows before upgrading. Enable Plugins and Terminal, use Settings → Plugins → Add Plugin to install the ZIP, and review the permissions. Choose `winc-svn-plugin-*.zip` for manual installation. It includes the native executable. Registry and Git installs automatically download and verify the same plugin ZIP. Use manual installation on Winc 0.4.0, whose marketplace does not list community code plugins.

The plugin runs `svn` and `winc-svn-ui svn …` and uses workspace file access to watch changes, identify the current file and display diffs. Drafts and filters live in memory. SVN handles authentication and contacts the selected repository. The plugin sends no workspace data to other services. Settings include language, log page size and Git shortcuts.

## Quick start

Open the local working copy root containing `.svn`. The toolbar has Changes, Diff, Commit and Update. The tab bar opens Log, and the status bar opens repository information. Search for SVN in the command palette for all commands.

To start a new working copy, use **Check out repository** and enter the URL, parent folder and an unused folder name. Winc opens the new working copy on success. For private repositories, first run **Authenticate with repository** in the terminal. SVN manages its own authentication cache and certificate checks. Keep passwords out of URLs and messages. Background operations run non-interactively.

## SSH fork additions

Install a ZIP built from this fork's branch, not an upstream prebuilt ZIP with the same version. When the host advertises page display, plugin actions open/focus the SVN sidebar; otherwise open it first. File menus in the SSH working copy root route Compare BASE, Stage, Unstage and whole-file Revert through the sidebar. Project Update and Ctrl+T / ⌘T use the same review and skip externals. Hosts advertising tree context menus also support right-click in Changes; the More button remains available.

**Show SVN marks in file tree and tabs** is opt-in (off by default) in SVN plugin settings. Enable only for SVN-only workspaces: plugin marks take priority over Git in the host, and SSH cannot reliably detect every overlapping Git checkout. Marks reflect saved working files, clear on a working-copy switch or loss of connection, and refresh by read-only status scans every 60 seconds over SSH even with the page hidden, without calculating diff statistics there.

Compare SVN properties opens read-only BASE and working property snapshots. The displayed root revision is that directory's own revision. Commit, whole-file Revert and SSH Update review saved state and properties again before a write (SSH uses stat metadata, not a remote content hash). Save before review. This does not freeze editor buffers or make SVN changelists into Git staging snapshots. SSH conflict editing remains manual; three-way merge, remote hunk rollback and property/tree conflict resolution are not provided by these additions.

## Advanced SSH prerelease: 1.5.1-ssh.1

- Native multi-selection and directory/flat layouts on Winc protocol rev49+ when the host advertises the required tree capabilities. Ctrl/Command, Shift, Ctrl+A and navigation are native; selection is separate from SVN staging. Use the Changes menu to stage/unstage selected files. Directory selection records paths from the current snapshot; refresh never silently includes new files. Old hosts, narrow views and oversized trees fall back to the existing view.
- Optional changed-line marks (off by default) require a clean, bounded UTF-8 document. Dirty edits clear them. The manifest follows only the listed common source/text filename patterns, so the host sends matching documents to the local plugin even when mark computation is disabled. No network service is added. Keep off for mixed Git workspaces. Reopen or save an eligible file to recalculate.
- SSH Ctrl+Alt+Z / Option+Command+Z reviews the hunk under the caret against SVN BASE, only for a saved UTF-8 file with one caret, rechecks revision and disk/BASE before modifying the editor buffer, and never saves it automatically. GBK, BOM, binary, conflicts, special properties, mixed line endings, changed/dirty buffers and unsupported hosts fail closed. The existing local workflow and GBK read-only comparison are retained.
- Text, property, tree and mixed conflicts are identified. For a pure text conflict, compare the actual pre-update BASE to MINE or THEIRS in read-only tabs. The host's native three-way merge CLI cannot mix SSH locations, so open the working conflict, edit/save manually and explicitly mark the saved text conflict resolved. No side is chosen automatically and no working text is written by resolution. Other conflict kinds remain manual.
- Log query example: `author:alice; from:2026-12-01; to:2026-12-31; path:/trunk/src; text:fix`. Fields combine with AND, author is exact, dates are inclusive displayed local dates, paths are repository-absolute component prefixes, text is case-insensitive; existing keywords and rNN searches remain.
- This fork is an unpublished prerelease. The old upstream binary URL/digests have been removed so Git/registry installs cannot silently fetch a different source version. Build a manual ZIP. Info shows the compiled version and source identity (dirty builds explicitly marked).

## SVN sidebar

The sidebar recognizes a working copy, a versioned subdirectory or a parent containing working copies. Operations stay within the opened subtree. Discovery skips symbolic links and stops at each working copy. A single match opens automatically. For multiple matches, choose a working copy first. Each keeps its own draft.

With Winc plugin protocol revision 48, scroll the revision and changed-path lists independently in Log and History using a trackpad, Shift + wheel or the scrollbar. Winc shows the SVN icon only when it finds `.svn/wc.db` at the project root or up to six levels below it. Winc checks at most 256 directories and cannot search ancestors. If the icon is missing in a versioned subdirectory, open the working copy root.

Winc 0.4.0 always registers the sidebar icon while the plugin is enabled. Outside working copies the view shows only a notice. To hide the icon for a specific project, merge `{"plugins":{"active":{"lizhian.svn":false}}}` into its `.winc/config.json`. Winc checks up to 256 directories for toolbar and shortcut conditions. Sidebar actions match working copies up to six levels below the project. On Winc 0.4.0, use the SVN icon for deeper or interior directories. Commands that run directly at the project root still require `.svn` there.

Click the SVN view icon or use ⌘0 / Alt+0. In Winc 0.4.0, plugin actions can select a tab inside the sidebar but cannot bring it forward over the file tree. Show SVN first or reopen it after invoking an action. Disable Git shortcuts in mixed projects if needed.

| Action | macOS | Windows / Linux |
| --- | --- | --- |
| Show SVN | ⌘0 | Alt+0 |
| Log | ⌘9 | Alt+9 |
| Commit message | ⌘K | Ctrl+K |
| Commit scope | ⇧⌘K | Ctrl+Shift+K |
| Update | ⌘T | Ctrl+T |
| Roll back at caret | ⌥⌘Z | Ctrl+Alt+Z |

- **Changes** follows the Winc theme. Click to compare, double-click to open. Use the row menu for history, revert and conflict actions. Check a file or group to stage it. Focused checkboxes respond to Space. The top menu offers bulk operations, folding and scope selection.
- **Log** and **History** retain separate searches and selections. Type to filter loaded entries, press Enter to search older history, or search for `r123`. Load older pages as needed. Drag the divider or focus it and press Up or Down to resize the panes. Double-click the divider to reset it. Select a revision to see its details and paths below. The list uses Git theme colors for modified (M), added (A) and deleted (D) paths. Click a file or select it with the arrow keys and press Enter to compare read-only snapshots before and after the commit. Added and deleted files have one empty side. Copies and moves use the source revision. For non-text files the sidebar shows both revisions, their sizes and the size change. Directories, property-only changes and text files that exceed the message limit use the patch view. Open history from a file menu or select the active file using the file icon.
- **Info** shows the full report. Select text to copy it. Copy All uses the displayed text and Copy URL keeps the original URL encoding. The buttons use pbcopy, clip, or wl-copy/xclip/xsel on Linux. Remote workspaces keep the text report.
- Switching tabs preserves your draft. Save it before closing Winc or changing workspace. Preview the changes, then use ⌘Enter / Ctrl+Enter to review paths before confirming.

## SVN operations

- Pick a changed file to open, compare, revert, stage or unstage it. Staging uses the local SVN changelist `winc-staged`. Staging an unversioned file adds it. For a missing file, Revert restores it and Stage schedules deletion. Stage All skips missing files, unversioned files and other changelists. Unstaging keeps local edits and scheduled additions or deletions.
- Commit defaults to staged files only. You can choose a single change, an existing changelist or all versioned changes including other changelists. New parent directories are included as needed. Empty selections and unresolved conflicts in the chosen scope block the commit.
- Enter a message and preview the diff. **Staging groups files, so changes made after staging are included. Save edits before committing from the sidebar. Commit sends the selected changes directly to SVN.** There is no separate push.
- File menus expose native diffs, history and annotation. The temporary left side of a native diff is read-only. Edit the working file on the right. F7 and Shift+F7 navigate differences. Unified patches also show property changes.
- Caret rollback works on the UTF-8 editor buffer and can be undone. For a deletion use the following line or the end of the file. **Revert current file** discards saved edits and conflict state after confirmation. Scheduling deletion keeps the local file.
- Update saves documents and postpones conflicts. Use Winc's inline conflict controls or three-way merge, save the result and explicitly mark the conflict resolved. Resolve property and tree conflicts with interactive `svn resolve`.
- Use repository-relative branch paths such as `^/branches/release`. Creating a branch copies the current repository URL at HEAD and commits immediately, excluding local edits. Switching updates the working copy. Preview merges first, then review and commit the result separately. Run cleanup only when no other SVN client is writing to the working copy.

## License

[MITNC-1.0](LICENSE)
