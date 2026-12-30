use super::*;
use crate::svn::{Row, STAGED};
use serde::Deserialize;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Default, PartialEq, Deserialize)]
struct Changes {
    location: String,
    groups: Vec<Group>,
}
#[derive(PartialEq, Deserialize)]
struct Group {
    title: String,
    files: Vec<File>,
}
#[derive(PartialEq, Deserialize)]
struct File {
    row: Row,
    checkable: bool,
    file: bool,
    folder: bool,
    counts: Option<(usize, usize)>,
}

impl File {
    fn checked(&self) -> bool {
        self.row.2 == STAGED
    }
    fn menu(&self) -> Vec<(&'static str, &'static str)> {
        let mut items = Vec::new();
        if self.file {
            items.push(("compare", "action.diff-selected"));
            items.push(("open", "action.open-selected"));
            if self.row.1 != "?" {
                items.push(("history", "sidebar.history"));
                if self.row.1 == "C" {
                    items.push(("merge", "cmd.merge"))
                }
                items.push(("revert", "action.revert-selected"));
            }
        } else if self.folder && self.row.1 == "?" {
            items.push(("folder", "panel.folder"))
        }
        if self.checkable {
            items.push(if self.checked() {
                ("unstage", "action.unstage-selected")
            } else {
                ("stage", "action.stage-selected")
            });
        }
        items
    }

    fn actions(&self) -> Vec<Value> {
        let id = key(&self.row.0);
        let mut actions = Vec::new();
        if self.file && self.row.1 != "?" {
            actions.push(icon(
                &format!("reset-{id}"),
                "action.revert-selected",
                "restart",
            ));
        }
        let options: Vec<_> = self.menu().iter().map(|(_, k)| t(k)).collect();
        if !options.is_empty() {
            actions.push(menu(&format!("menu-{id}"), options));
        }
        actions
    }
    fn node(&self, selected: bool, width: usize) -> Value {
        let (path, code, _) = &self.row;
        let id = key(path);
        let (parent, name) = path.rsplit_once(['/', '\\']).unwrap_or(("", path));
        let ext = name
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_ascii_lowercase())
            .unwrap_or_default();
        let (glyph, ink) = match ext.as_str() {
            _ if self.folder => ("▸", "yellow"),
            "c" => ("C", "cyan"),
            "cpp" | "cc" | "cxx" => ("C++", "cyan"),
            "h" | "hpp" | "hxx" => ("h", "cyan"),
            "a" | "lib" | "so" => ("▤", "green"),
            "py" => ("Py", "yellow"),
            "rs" => ("Rs", "red"),
            "sh" | "bat" | "cmd" => (">_", "green"),
            _ => ("◇", "blue"),
        };
        let mark = if self.checked() { "✓ " } else { "" };
        let mut spans = vec![
            json!({"text":format!("{mark}{glyph}  "),"fg":format!("ansi:{ink}"),"bold":true}),
            json!({"text":name}),
        ];
        // The host divides space equally between the label and hover boxes.
        // Keep the directory suffix visible and the full path on the status chip.
        let available = width.saturating_sub(80) / 14;
        let room = available.saturating_sub(name.chars().count() + glyph.len() + 4);
        if !parent.is_empty() && room >= 4 {
            let n = parent.chars().count();
            let dir = if n > room {
                format!("…{}", parent.chars().skip(n - room + 1).collect::<String>())
            } else {
                parent.to_owned()
            };
            spans.push(json!({"text":format!("  {dir}"),"dim":true}));
        }
        let mut row = vec![
            json!({"type":"box","style":"flush","id":format!("file-{id}"),"tooltip":path,"click":true,"activate":true,"selected":selected,
            "children":[{"type":"text","spans":spans}]}),
        ];
        let mut actions = self.actions();
        let mut tip = path.clone();
        if let Some((add, del)) = self.counts {
            tip.push_str(&format!("  +{add} −{del}"));
        }
        if !actions.is_empty() {
            if width >= 544 {
                let (a, d) = self.counts.unwrap_or_default();
                let mut stats = vec![];
                if a > 0 {
                    stats.push(json!({"text":format!("  +{a}"),"fg":"ansi:green"}));
                }
                if d > 0 {
                    stats.push(json!({"text":format!(" −{d}"),"fg":"ansi:red"}));
                }
                actions.insert(
                    0,
                    if stats.is_empty() {
                        text(" ")
                    } else {
                        json!({"type":"text","spans":stats})
                    },
                );
            }
            row.push(json!({"type":"box","direction":"row","align":"center","gap":0,"reveal":"hover","children":actions}));
        }
        let status = if code.trim().is_empty() { "✓" } else { code };
        row.push(json!({"type":"button","style":"chip","id":format!("status-{id}"),"text":status,"tooltip":tip}));
        let mut line = line(row);
        line["gap"] = json!(0);
        line
    }
}

// Never interpret a queued click as an index into a newer SVN snapshot.
fn key(name: &str) -> String {
    let mut h = DefaultHasher::new();
    name.hash(&mut h);
    format!("{:x}", h.finish())
}

#[derive(Default)]
pub(super) struct Stage {
    data: Changes,
    collapsed: HashSet<String>,
    selected: String,
    pub(super) message: String,
    pending: Option<(String, Value)>,
    advanced: bool,
    scope: String,
}

impl Stage {
    pub(super) fn clear_files(&mut self) {
        self.data = Changes::default();
    }
    fn files(&self) -> impl Iterator<Item = &File> {
        self.data.groups.iter().flat_map(|g| &g.files)
    }
    pub fn reset_scope(&mut self, advanced: bool) {
        self.advanced = advanced;
        self.scope.clear();
    }
    pub(super) fn cancel(&mut self) {
        self.pending = None;
    }
    pub(super) fn confirming(&self) -> bool {
        self.pending.is_some()
    }
    fn scopes(&self) -> Vec<(String, String)> {
        let mut options = vec![
            (String::new(), t("input.scope.0").into()),
            ("all".into(), t("input.scope.1").into()),
        ];
        for g in &self.data.groups {
            if let Some(f) = g.files.first()
                && !f.row.2.is_empty()
                && f.row.2 != STAGED
                && f.row.1 != "C"
            {
                options.push((format!("@{}", f.row.2.replace('%', "%25")), g.title.clone()));
            }
        }
        for f in self.files().filter(|f| svn::tracked(&f.row.1)) {
            options.push((
                format!("./{}", f.row.0.replace('%', "%25")),
                f.row.0.clone(),
            ));
        }
        options
    }
    fn scope(&self) -> &str {
        if self.scope.is_empty() {
            "staged"
        } else {
            &self.scope
        }
    }
    pub(super) fn nodes(&self, nodes: &mut Vec<Value>, remote: bool, width: usize) {
        if let Some((body, _)) = &self.pending {
            nodes.push(json!({"type":"box","id":"review","grow":true,"children":[text(body)]}));
            nodes.push(line(vec![
                button("cancel", "panel.cancel"),
                primary("confirm", "sidebar.confirm", false),
            ]));
            return;
        }
        let n = self.files().filter(|f| f.checked()).count();
        let hint = t("panel.placeholder").replace(
            "{shortcut}",
            if cfg!(target_os = "macos") {
                "⌘↩"
            } else {
                "Ctrl+Enter"
            },
        );
        let empty = n == 0 && self.scope.is_empty();
        let mut commit = icon("commit", "action.commit", "check");
        commit["disabled"] = json!(empty || self.message.trim().is_empty());
        let mut preview = icon("preview", "action.preview", "preview");
        preview["disabled"] = json!(empty);
        let selection = t("panel.selection")
            .replace("{count}", &n.to_string())
            .replace("{total}", &self.files().count().to_string());
        commit["tooltip"] = json!(format!("{} · {selection}", t("action.commit")));
        let label = format!("{}  ·  {n}/{}", self.data.location, self.files().count());
        let mut header = vec![
            json!({"type":"text","spans":[{"text":label,"bold":true}]}),
            commit,
            preview,
            icon("refresh", "panel.refresh", "refresh"),
            menu(
                "bulk",
                vec![
                    t("cmd.stage-all"),
                    t("cmd.unstage-all"),
                    t("panel.collapse"),
                    t("panel.expand"),
                    t("input.scope"),
                ],
            ),
        ];
        if remote {
            header.push(icon("update", "button.update", "download"));
        }
        nodes.push(line(header));
        if self.advanced {
            let scopes = self.scopes();
            let options: Vec<_> = scopes.iter().map(|(_, s)| s).collect();
            let selected = scopes.iter().position(|(k, _)| k == &self.scope);
            nodes.push(json!({"type":"select","id":"scope","options":options,"value":selected,"tooltip":t("input.scope")}));
        }
        nodes.push(json!({"type":"input","id":"message","multiline":true,"minLines":1,"value":self.message,"placeholder":hint,"tooltip":t("input.message")}));

        let mut rows = Vec::new();
        // Winc limits a page to 4096 nodes. A native tree has its own item budget.
        let row_nodes = self
            .data
            .groups
            .iter()
            .filter(|g| !self.collapsed.contains(&g.title))
            .flat_map(|g| &g.files)
            .map(|f| 6 + usize::from(width >= 544) + usize::from(f.file && f.row.1 != "?"))
            .sum::<usize>();
        let compact = row_nodes + self.data.groups.len() * 5 > 4000;
        if compact && let Some(f) = self.files().find(|f| f.row.0 == self.selected) {
            let mut actions = vec![text(&f.row.0)];
            actions.extend(f.actions());
            rows.push(line(actions));
        }
        for group in &self.data.groups {
            let id = key(&group.title);
            let collapsed = self.collapsed.contains(&group.title);
            let arrow = if collapsed { "▸" } else { "▾" };
            let mut title = vec![
                json!({"type":"box","id":format!("fold-{id}"),"click":true,"children":[{"type":"text","spans":[{"text":format!("{arrow}  {}",group.title),"bold":true}]}]}),
            ];
            if group.files.iter().any(|f| f.checkable) {
                title.push(menu(
                    &format!("group-{id}"),
                    vec![t("action.stage-selected"), t("action.unstage-selected")],
                ));
            }
            title.push(json!({"type":"button","style":"chip","id":format!("count-{id}"),"text":group.files.len().to_string()}));
            rows.push(line(title));
            if collapsed {
                continue;
            }
            if compact {
                for (i, chunk) in group.files.chunks(5000).enumerate() {
                    let items: Vec<_> = chunk.iter().map(|f| {
                        let (path, code, _) = &f.row;
                        let mark = if f.checked() { "✓ " } else { "" };
                        let counts = f.counts.map(|(a, d)| format!("  +{a} −{d}")).unwrap_or_default();
                        json!({"id":format!("file-{}",key(path)),"text":format!("{mark}{code}  {path}{counts}"),"file":path})
                    }).collect();
                    rows.push(json!({"type":"tree","id":format!("changes-{id}-{i}"),"scrollX":true,"items":items,"selected":format!("file-{}",key(&self.selected))}));
                }
            } else {
                rows.extend(
                    group
                        .files
                        .iter()
                        .map(|file| file.node(file.row.0 == self.selected, width)),
                );
            }
        }
        if rows.is_empty() {
            rows.push(text(t(if self.data.location.is_empty() {
                "panel.failed"
            } else {
                "panel.clean"
            })))
        }
        nodes.push(json!({"type":"box","id":"files","grow":true,"gap":0,"children":rows}));
    }
}

impl Sidebar {
    pub(super) fn fill_stats(&mut self, msg: &Value) -> Result<()> {
        let Some(backend) = self.backend.as_mut() else {
            return Ok(());
        };
        let values = backend.finish_stats(msg);
        if values.is_empty() {
            return Ok(());
        }
        for file in self.stage.data.groups.iter_mut().flat_map(|g| &mut g.files) {
            if let Some(c) = values.get(&file.row.0) {
                file.counts = Some(*c);
            }
        }
        if self.open
            && self.tab == 0
            && !self.stage.confirming()
            && let Some(node) = self.nodes().into_iter().find(|n| n["id"] == "files")
        {
            send(
                "winc/update",
                json!({"page":"svn","id":"files","node":node}),
            )?;
        }
        Ok(())
    }

    pub(super) fn finish_scan(&mut self, r: &Value) -> Result<bool> {
        ensure!(
            r["code"] == 0
                && r["timedOut"] != true
                && r["stdoutTruncated"] != true
                && r["stderrTruncated"] != true
                && r["stderr"].as_str().unwrap_or("").trim().is_empty(),
            t("remote.failed")
        );
        let xml = r["stdout"]
            .as_str()
            .filter(|v| !v.contains('\u{fffd}'))
            .context(t("remote.large"))?;
        let data = self.backend.as_mut().unwrap().scanned(xml)?;
        let fresh: Changes = serde_json::from_value(data)?;
        if self.stage.data == fresh {
            return Ok(false);
        }
        self.stage.data = fresh;
        self.stage.check_scope();
        Ok(true)
    }
    pub(super) fn saved(&mut self, name: &str) -> Result<()> {
        let patch: Changes = serde_json::from_value(self.backend.as_mut().unwrap().saved(name)?)?;
        let groups = &mut self.stage.data.groups;
        for g in groups.iter_mut() {
            g.files.retain(|f| f.row.0 != name);
        }
        for mut group in patch.groups {
            if let Some(g) = groups.iter_mut().find(|g| g.title == group.title) {
                g.files.append(&mut group.files);
                g.files.sort_by_cached_key(|f| f.row.0.to_lowercase());
            } else {
                groups.push(group)
            }
        }
        groups.retain(|g| !g.files.is_empty());
        groups.sort_by_cached_key(|g| (g.files[0].row.1 == "?", g.files[0].row.0.to_lowercase()));
        self.stage.check_scope();
        Ok(())
    }

    pub(super) fn refresh(&mut self, force: bool) -> Result<()> {
        self.next_scan();
        let data = self
            .request(json!({"op":"refresh","force":force}))
            .inspect_err(|_| {
                self.stage.data = Changes::default();
            })?;
        self.stage.replace(data)
    }

    fn write_changes(&mut self, request: Value) -> Result<Value> {
        self.next_scan();
        self.request(request).inspect_err(|_| {
            // SVN may have finished add/delete before the changelist update failed.
            let _ = self.refresh(true);
        })
    }

    pub(super) fn stage_event(&mut self, method: &str, p: &Value) -> Result<bool> {
        let id = p["id"].as_str().unwrap_or_default();
        let id = if id.starts_with("changes-") && matches!(method, "winc/click" | "winc/activate") {
            let Some(item) = p["item"].as_str().filter(|v| v.starts_with("file-")) else {
                return Ok(false);
            };
            item
        } else {
            id
        };
        let value = &p["value"];
        if self.stage.confirming() {
            if method == "winc/click" && id == "confirm" {
                let (_, request) = self.stage.pending.take().unwrap();
                if request["op"] == "commit" {
                    let result = self.write_changes(request)?;
                    self.stage.message.clear();
                    self.stage.scope.clear();
                    self.stage.advanced = false;
                    self.logs = [Default::default(), Default::default()];
                    send(
                        "winc/setInput",
                        json!({"page":"svn","id":"message","value":""}),
                    )?;
                    send("winc/notify", json!({"message":result}))?;
                    self.refresh(true)?;
                } else {
                    let data = self.write_changes(request)?;
                    self.stage.replace(data)?;
                }
            } else if method == "winc/click" && id == "cancel" {
                self.stage.pending = None;
            }
            return Ok(true);
        }
        if id == "message" && matches!(method, "winc/input" | "winc/submit") {
            let before = self.stage.message.trim().is_empty();
            self.stage.message = value.as_str().context("Invalid message")?.into();
            if method == "winc/input" {
                return Ok(before != self.stage.message.trim().is_empty());
            }
        }
        match (method, id) {
            ("winc/change", "scope") if self.stage.advanced => {
                let at = value.as_u64().context(t("panel.stale"))? as usize;
                self.stage.scope = self
                    .stage
                    .scopes()
                    .into_iter()
                    .nth(at)
                    .context(t("panel.stale"))?
                    .0;
            }
            ("winc/click", "update")
                if self.remote.is_some() && !self.stage.data.location.is_empty() =>
            {
                self.stage.pending = Some((t("remote.update").into(), json!({"op":"update"})));
            }
            ("winc/click", "preview") => {
                let patch = self.request(json!({"op":"preview","scope":self.stage.scope()}))?;
                show_patch(patch)?;
            }
            ("winc/click", "refresh") => {
                self.loading()?;
                self.refresh(true)?;
            }
            ("winc/click", "commit") | ("winc/submit", "message") => {
                let paths = self.request(
                    json!({"op":"prepare","scope":self.stage.scope(),"message":self.stage.message}),
                )?;
                let paths = paths.as_array().unwrap();
                let mut body = t("panel.confirm").replace("{count}", &paths.len().to_string());
                body.push_str(&format!("\n\n{}\n", self.stage.message));
                for path in paths {
                    body.push_str(&format!(
                        "\n{}  {}",
                        path[1].as_str().unwrap(),
                        path[0].as_str().unwrap()
                    ));
                }
                ensure!(body.chars().count() <= 100_000, t("sidebar.tooLarge"));
                self.stage.pending = Some((body, json!({"op":"commit"})));
            }
            ("winc/change", "bulk") => match value.as_u64() {
                Some(0 | 1) => {
                    let on = value == 0;
                    let rows = selection(
                        self.stage.files().filter(|f| !on || svn::tracked(&f.row.1)),
                        on,
                    );
                    self.apply_selection(rows, on)?;
                }
                Some(2) => {
                    self.stage.collapsed = self
                        .stage
                        .data
                        .groups
                        .iter()
                        .map(|g| g.title.clone())
                        .collect()
                }
                Some(3) => self.stage.collapsed.clear(),
                Some(4) => {
                    self.stage.advanced = !self.stage.advanced;
                    self.stage.scope.clear();
                }
                _ => return Ok(false),
            },
            _ => {
                let Some((op, k)) = id.split_once('-') else {
                    return Ok(false);
                };
                if matches!(op, "group" | "fold" | "count") {
                    let group = self
                        .stage
                        .data
                        .groups
                        .iter()
                        .find(|g| key(&g.title) == k)
                        .context(t("panel.stale"))?;
                    if matches!(op, "fold" | "count") && method == "winc/click" {
                        if !self.stage.collapsed.remove(&group.title) {
                            self.stage.collapsed.insert(group.title.clone());
                        }
                    } else if op == "group" && method == "winc/change" {
                        let on = match value.as_u64() {
                            Some(0) => true,
                            Some(1) => false,
                            _ => return Ok(false),
                        };
                        self.apply_selection(selection(group.files.iter(), on), on)?;
                    }
                } else {
                    let file = self
                        .stage
                        .files()
                        .find(|f| key(&f.row.0) == k)
                        .context(t("panel.stale"))?;
                    let action = match (method, op) {
                        ("winc/click", "reset") if file.file && file.row.1 != "?" => "revert",
                        ("winc/click", "file" | "status") if file.file => "select",
                        ("winc/activate", "file") if file.file => "open",
                        ("winc/click", "file") if file.folder && file.row.1 == "?" => "folder",
                        ("winc/change", "menu") => {
                            let index = value.as_u64().context("Invalid menu")? as usize;
                            file.menu().get(index).context(t("panel.stale"))?.0
                        }
                        _ => return Ok(false),
                    };
                    let row = file.row.clone();
                    if matches!(action, "stage" | "unstage") {
                        self.apply_selection(vec![row], action == "stage")?;
                    } else {
                        self.file_action(action, row)?;
                    }
                }
            }
        }
        Ok(true)
    }

    fn file_action(&mut self, action: &str, row: Row) -> Result<()> {
        let svn = self.svn();
        let path = svn.local_path(&row.0)?;
        self.stage.selected = path.clone();
        let file = match &self.remote {
            Some(remote) => remote.file(&path)?,
            None => json!({"path":self.root.join(&path)}),
        };
        let double = self.preview.take().is_some_and(|(_, r)| r == row);
        match action {
            "select" if !double => {
                self.preview = Some((
                    std::time::Instant::now()
                        + std::time::Duration::from_millis(if self.remote.is_some() {
                            160
                        } else {
                            260
                        }),
                    row,
                ));
            }
            "select" | "open" => {
                ensure!(
                    self.remote.is_some() || self.root.join(&path).is_file(),
                    t("script.missingFile")
                );
                send("winc/openFile", file)?;
            }
            "history" => self.show(2, Some(path))?,
            "compare" => {
                let (base, absent) = svn.compare_sides(&path, Some(&row.1), "BASE")?;
                let right = if absent {
                    json!({"text":"","title":path})
                } else {
                    file
                };
                if base.len() < DIFF_LIMIT
                    && let Ok(text) = std::str::from_utf8(&base)
                    && !text.contains('\0')
                {
                    let body = rpc_body(
                        "winc/showDiff",
                        json!({
                            "id":"svn-working","title":path,
                            "left":{"text":text,"title":format!("BASE · {path}")},"right":right
                        }),
                    );
                    if body.len() <= DIFF_LIMIT {
                        return frame(body);
                    }
                }
                ensure!(self.remote.is_none(), t("remote.large"));
                // A separate helper owns the temporary BASE until --wait returns,
                // even when the plugin is disabled with the diff still open.
                let child = std::process::Command::new(std::env::current_exe()?)
                    .current_dir(&self.root)
                    .args(["svn", "compare", &path, "BASE"])
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::piped())
                    .spawn()?;
                std::thread::spawn(move || {
                    let error = match child.wait_with_output() {
                        Ok(out) if out.status.success() => return,
                        Ok(out) => String::from_utf8_lossy(&out.stderr).into_owned(),
                        Err(e) => e.to_string(),
                    };
                    let _ = send("winc/notify", json!({"message":error,"level":"error"}));
                });
            }
            "merge" => {
                if self.remote.is_some() {
                    send("winc/openFile", file)?;
                } else {
                    svn::dispatch(&svn, &["merge", &path])?;
                }
            }
            "revert" | "folder" => {
                let warning = if action == "revert" {
                    t("confirm.revert-selected")
                } else {
                    t("panel.folderConfirm")
                };
                self.stage.pending = Some((
                    format!("{warning}\n\n{path}"),
                    json!({"op":action,"row":row}),
                ));
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    pub(super) fn compare(&mut self, row: Row) -> Result<()> {
        self.file_action("compare", row)
    }

    fn apply_selection(&mut self, rows: Vec<Row>, on: bool) -> Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let request = json!({"op":"set","checked":on,"rows":rows});
        let mut warning = String::new();
        for (code, label) in [("!", "panel.delete"), ("?", "panel.add")] {
            if on && rows.iter().any(|r| r.1 == code) {
                warning.push_str(t(label));
                for r in rows.iter().filter(|r| r.1 == code) {
                    warning.push_str(&format!("\n{}", r.0));
                }
                warning.push_str("\n\n");
            }
        }
        if warning.is_empty() {
            let data = self.write_changes(request)?;
            self.stage.replace(data)?;
        } else {
            ensure!(warning.chars().count() <= 100_000, t("sidebar.tooLarge"));
            self.stage.pending = Some((warning, request));
        }
        Ok(())
    }
}

fn selection<'a>(files: impl Iterator<Item = &'a File>, on: bool) -> Vec<Row> {
    files
        .filter(|f| f.checkable && f.checked() != on)
        .map(|f| f.row.clone())
        .collect()
}

impl Stage {
    fn replace(&mut self, data: Value) -> Result<()> {
        self.data = serde_json::from_value(data)?;
        self.check_scope();
        Ok(())
    }
    fn check_scope(&mut self) {
        if !self.scope.is_empty()
            && !self
                .scopes()
                .iter()
                .take(1000)
                .any(|(k, _)| k == &self.scope)
        {
            self.scope.clear();
        }
    }
}
