use super::*;
use crate::svn::{Row, STAGED};
use serde::Deserialize;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Default, Deserialize)]
struct Changes {
    location: String,
    groups: Vec<Group>,
}
#[derive(Deserialize)]
struct Group {
    title: String,
    files: Vec<File>,
}
#[derive(Deserialize)]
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
        items
    }
    fn node(&self, selected: bool) -> Value {
        let (path, code, _) = &self.row;
        let id = key(path);
        let color = match code.as_str() {
            "A" => "green",
            "M" => "blue",
            "D" | "!" | "C" => "red",
            _ => "yellow",
        };
        let mut spans =
            vec![json!({"text":format!("{code}  {path}"),"fg":format!("ansi:{color}")})];
        if let Some((add, del)) = self.counts {
            if add > 0 {
                spans.push(json!({"text":format!("  +{add}"),"fg":"ansi:green"}))
            }
            if del > 0 {
                spans.push(json!({"text":format!(" −{del}"),"fg":"ansi:red"}))
            }
        }
        let mut row = vec![
            json!({"type":"checkbox","id":format!("check-{id}"),"tooltip":path,"value":self.checked(),"disabled":!self.checkable}),
            json!({"type":"box","style":"flush","id":format!("file-{id}"),"click":true,"activate":true,"selected":selected,
                "children":[{"type":"text","spans":spans}]}),
        ];
        let options: Vec<_> = self.menu().iter().map(|(_, k)| t(k)).collect();
        if !options.is_empty() {
            row.push(menu(&format!("menu-{id}"), options));
        }
        line(row)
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
    offset: usize,
    advanced: bool,
    scope: String,
}

impl Stage {
    pub(super) fn clear_files(&mut self) {
        self.data = Changes::default();
        self.offset = 0;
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
    pub(super) fn nodes(&self, nodes: &mut Vec<Value>, remote: bool) {
        if let Some((body, _)) = &self.pending {
            nodes.push(json!({"type":"box","id":"review","grow":true,"children":[text(body)]}));
            nodes.push(line(vec![
                button("cancel", "panel.cancel"),
                primary("confirm", "sidebar.confirm", false),
            ]));
            return;
        }
        let mut header = vec![
            json!({"type":"text","spans":[{"text":self.data.location,"bold":true}]}),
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
            header.push(button("update", "button.update"));
        }
        nodes.push(line(header));

        let mut rows = Vec::new();
        let mut pos = 0;
        for group in &self.data.groups {
            let id = key(&group.title);
            let collapsed = self.collapsed.contains(&group.title);
            let n = if collapsed { 0 } else { group.files.len() };
            let start = pos;
            pos += n + 1;
            if pos <= self.offset || start >= self.offset + BATCH {
                continue;
            }
            let mut eligible = group.files.iter().filter(|f| f.checkable).peekable();
            let disabled = eligible.peek().is_none();
            let checked = !disabled && eligible.all(File::checked);
            let arrow = if collapsed { "▸" } else { "▾" };
            rows.push(line(vec![
                json!({"type":"checkbox","id":format!("group-{id}"),"value":checked,"disabled":disabled,"tooltip":group.title}),
                json!({"type":"button","id":format!("fold-{id}"),"subtle":true,"text":format!("{arrow}  {}  ({})",group.title,group.files.len())})
            ]));
            if !collapsed {
                for (i, file) in group.files.iter().enumerate() {
                    if (self.offset..self.offset + BATCH).contains(&(start + 1 + i)) {
                        rows.push(file.node(file.row.0 == self.selected))
                    }
                }
            }
        }
        if rows.is_empty() {
            rows.push(text(t(if self.data.location.is_empty() {
                "panel.failed"
            } else {
                "panel.clean"
            })))
        }
        nodes.push(json!({"type":"box","id":"files","grow":true,"gap":2,"children":rows}));
        if pos > BATCH {
            nodes.push(page_controls("files", self.offset, pos));
        }
        let total = self.files().count();
        let n = self.files().filter(|f| f.checked()).count();
        let hint = t("panel.placeholder").replace(
            "{shortcut}",
            if cfg!(target_os = "macos") {
                "⌘↩"
            } else {
                "Ctrl+Enter"
            },
        );
        if self.advanced {
            let scopes = self.scopes();
            let options: Vec<_> = scopes.iter().map(|(_, s)| s).collect();
            let selected = scopes.iter().position(|(k, _)| k == &self.scope);
            nodes.push(json!({"type":"select","id":"scope","options":options,"value":selected,"tooltip":t("input.scope")}));
        } else {
            nodes.push(json!({"type":"text","muted":true,"text":t("panel.selection").replace("{count}",&n.to_string()).replace("{total}",&total.to_string())}));
        }
        let empty = n == 0 && self.scope.is_empty();
        nodes.push(json!({"type":"input","id":"message","multiline":true,"minLines":3,"value":self.message,"placeholder":hint,"tooltip":t("input.message")}));
        nodes.push(line(vec![
            primary(
                "commit",
                "action.commit",
                empty || self.message.trim().is_empty(),
            ),
            json!({"type":"button","id":"preview","text":t("action.preview"),"disabled":empty}),
        ]));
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

    pub(super) fn refresh(&mut self, force: bool) -> Result<()> {
        let data = self
            .request(json!({"op":"refresh","force":force}))
            .inspect_err(|_| {
                self.stage.data = Changes::default();
                self.stage.offset = 0;
            })?;
        self.stage.replace(data)
    }

    fn write_changes(&mut self, request: Value) -> Result<Value> {
        self.request(request).inspect_err(|_| {
            // SVN may have finished add/delete before the changelist update failed.
            let _ = self.refresh(true);
        })
    }

    pub(super) fn stage_event(&mut self, method: &str, p: &Value) -> Result<bool> {
        let id = p["id"].as_str().unwrap_or_default();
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
            ("winc/click", "prev-files") => {
                self.stage.offset = self.stage.offset.saturating_sub(BATCH)
            }
            ("winc/click", "next-files") => self.stage.offset += BATCH,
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
            ("winc/change", "bulk") => {
                match value.as_u64() {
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
                }
                self.stage.offset = 0;
            }
            _ => {
                let Some((op, k)) = id.split_once('-') else {
                    return Ok(false);
                };
                if matches!(op, "group" | "fold") {
                    let group = self
                        .stage
                        .data
                        .groups
                        .iter()
                        .find(|g| key(&g.title) == k)
                        .context(t("panel.stale"))?;
                    if op == "fold" && method == "winc/click" {
                        if !self.stage.collapsed.remove(&group.title) {
                            self.stage.collapsed.insert(group.title.clone());
                        }
                        self.stage.offset = 0;
                    } else if op == "group" && method == "winc/change" {
                        let on = value.as_bool().context("Invalid checkbox")?;
                        self.apply_selection(selection(group.files.iter(), on), on)?;
                    }
                } else {
                    let file = self
                        .stage
                        .files()
                        .find(|f| key(&f.row.0) == k)
                        .context(t("panel.stale"))?;
                    if op == "check" && method == "winc/change" {
                        let on = value.as_bool().context("Invalid checkbox")?;
                        self.apply_selection(selection(std::iter::once(file), on), on)?;
                    } else {
                        let action = match (method, op) {
                            ("winc/click", "file") if file.file => "select",
                            ("winc/activate", "file") if file.file => "open",
                            ("winc/click", "file") if file.folder && file.row.1 == "?" => "folder",
                            ("winc/change", "menu") => {
                                let index = value.as_u64().context("Invalid menu")? as usize;
                                file.menu().get(index).context(t("panel.stale"))?.0
                            }
                            _ => return Ok(false),
                        };
                        let row = file.row.clone();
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
        if !self.scope.is_empty()
            && !self
                .scopes()
                .iter()
                .take(1000)
                .any(|(k, _)| k == &self.scope)
        {
            self.scope.clear();
        }
        let n = self
            .data
            .groups
            .iter()
            .map(|g| {
                1 + if self.collapsed.contains(&g.title) {
                    0
                } else {
                    g.files.len()
                }
            })
            .sum::<usize>();
        self.offset = self.offset.min(n.saturating_sub(1) / BATCH * BATCH);
        Ok(())
    }
}
