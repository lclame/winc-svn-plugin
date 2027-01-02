use super::*;
use crate::svn::{Row, STAGED};
use serde::Deserialize;
use std::collections::{BTreeMap, HashSet};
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
    #[serde(default)]
    conflict: String,
    #[serde(default)]
    props: bool,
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
                if self.conflict == "text" {
                    items.push(("merge", "action.conflict-file"));
                    items.push(("conflict-mine", "action.conflict-mine"));
                    items.push(("conflict-theirs", "action.conflict-theirs"));
                    items.push(("resolve-working", "action.resolve-working"));
                }
                items.push(("revert", "action.revert-selected"));
            }
        } else if self.folder && self.row.1 == "?" {
            items.push(("folder", "panel.folder"))
        }
        if (self.file || self.folder) && (svn::tracked(&self.row.1) || self.row.1 == "C") {
            items.push(("properties", "action.compare-properties"));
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

    fn status(&self) -> &str {
        if self.row.1.trim().is_empty() {
            "✓"
        } else {
            &self.row.1
        }
    }

    fn item(&self, prefix_status: bool, native: Option<&str>) -> Value {
        let path = &self.row.0;
        let (parent, name) = path.rsplit_once(['/', '\\']).unwrap_or(("", path));
        let prefix = if self.checked() { "✓ " } else { "" };
        let status = if prefix_status {
            format!("{} ", self.status())
        } else {
            String::new()
        };
        let mut tip = path.clone();
        let conflict = match self.conflict.as_str() {
            "text" => Some(t("conflict.text")),
            "property" => Some(t("conflict.property")),
            "tree" => Some(t("conflict.tree")),
            "mixed" => Some(t("conflict.mixed")),
            _ => None,
        };
        if let Some(c) = conflict {
            tip.push_str(&format!(" · {c}"));
        }
        if self.props {
            tip.push_str(&format!(" · {}", t("conflict.properties")));
        }
        let detail = if let Some(c) = conflict {
            format!("{parent} · {c}")
        } else {
            parent.to_owned()
        };
        if let Some((add, del)) = self.counts {
            tip.push_str(&format!("  +{add} −{del}"));
        }
        let mut item = json!({"id":format!("file-{}",key(path)),"text":format!("{prefix}{status}{name}"),"detail":detail,
              "file":name,"tooltip":tip});
        if native.is_some()
            && let Some((name, _)) = self.native_menu(native.unwrap())
        {
            item["menu"] = json!(name);
        }
        if native.is_some() && prefix_status {
            if let Some(mark) = match self.row.1.as_str() {
                "M" | "R" => Some("modified"),
                "A" => Some("added"),
                "D" | "!" => Some("deleted"),
                "C" | "~" => Some("conflict"),
                "?" => Some("untracked"),
                _ => None,
            } {
                item["mark"] = json!(mark);
            }
        }
        item
    }

    fn native_menu(&self, token: &str) -> Option<(String, Value)> {
        let items = self.menu();
        if items.is_empty() {
            return None;
        }
        let name = items
            .iter()
            .map(|(action, _)| *action)
            .collect::<Vec<_>>()
            .join("-");
        Some((
            name,
            json!(
                items
                    .iter()
                    .map(
                        |(action, label)| json!({"id":format!("{action}-{token}"),"title":t(label)})
                    )
                    .collect::<Vec<_>>()
            ),
        ))
    }

    fn row(&self, selected: bool, width: usize, native: Option<&str>) -> Value {
        let item = self.item(false, native);
        let id = key(&self.row.0);
        let mut tail = Vec::new();
        if selected {
            if self.file && self.row.1 != "?" {
                tail.push(row_icon(
                    format!("reset-{id}"),
                    t("action.revert-selected"),
                    "M6 5v6h6 M6 11l4-4a6 6 0 1 1-1 10",
                ));
            }
            if !self.menu().is_empty() {
                tail.push(row_icon(
                    format!("menu-{id}"),
                    t("ui.more"),
                    "M5 8h1m3 0h10M5 12h1m3 0h10M5 16h1m3 0h10",
                ));
            }
        }
        let status = self.status();
        let used = STATUS_WIDTH + tail.len() * ROW_HEIGHT;
        let mut mark = label(STATUS_WIDTH, status, true);
        mark["id"] = json!(format!("status-{id}"));
        tail.push(mark);

        // A tree needs at least 160px. Below that it would wrap the actions
        // onto another line. Keep a clipped filename and a full-path tooltip.
        let head = if width < MIN_TREE_ROW {
            let room = width.saturating_sub(used).max(1);
            let mut name = label(room, item["text"].as_str().unwrap(), false);
            name["hotspots"] = json!([{"id":item["id"], "tooltip":item["tooltip"],
                "x":0,"y":0,"w":room,"h":ROW_HEIGHT}]);
            name
        } else {
            let active = selected.then_some(&item["id"]);
            let mut tree = json!({"type":"tree","id":item["id"],"selected":active,"items":[item]});
            if let Some(token) = native
                && let Some((name, menu)) = self.native_menu(token)
            {
                tree["menus"] = json!({name:menu});
            }
            tree
        };
        tail.insert(0, head);
        json!({"type":"box","direction":"row","gap":0,"children":tail})
    }
}

// The native tree and all its siblings share the same intrinsic height.
// maxHeight creates a scrollable viewport in Winc, so never use it here.
const ROW_HEIGHT: usize = 24;
const STATUS_WIDTH: usize = 18;
pub(super) const MIN_TREE_ROW: usize = 160 + 2 * ROW_HEIGHT + STATUS_WIDTH;

fn row_icon(id: String, tooltip: &str, path: &str) -> Value {
    let source = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><path d="{path}" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"#
    );
    json!({"type":"svg","source":source,"width":ROW_HEIGHT,"height":ROW_HEIGHT,"alt":tooltip,
        "hotspots":[{"id":id,"tooltip":tooltip,"x":0,"y":0,"w":ROW_HEIGHT,"h":ROW_HEIGHT}]})
}

fn label(width: usize, text: &str, center: bool) -> Value {
    let (x, anchor) = if center {
        (width / 2, "middle")
    } else {
        (2, "start")
    };
    let escaped = text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let source = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="24"><text x="{x}" y="17" font-size="13" text-anchor="{anchor}" fill="currentColor">{escaped}</text></svg>"#
    );
    json!({"type":"svg","width":width,"height":ROW_HEIGHT,"source":source,"alt":text})
}

impl Group {
    fn append_rows(
        &self,
        rows: &mut Vec<Value>,
        id: &str,
        selected: &str,
        width: usize,
        dense: bool,
        native: Option<&str>,
    ) {
        if !dense {
            rows.extend(
                self.files
                    .iter()
                    .map(|f| f.row(f.row.0 == selected, width, native)),
            );
            return;
        }
        // Winc 0.4 drops nodes after 4096. Use native batches for very large
        // lists, keeping the status in the label and the active actions visible.
        let append = |rows: &mut Vec<Value>, part: &str, files: &[File]| {
            for (i, chunk) in files.chunks(5000).enumerate() {
                let items: Vec<_> = chunk.iter().map(|f| f.item(true, native)).collect();
                let mut tree = json!({"type":"tree","id":format!("changes-{id}-{part}-{i}"),"items":items,"selected":null});
                if let Some(token) = native {
                    let menus: serde_json::Map<_, _> =
                        chunk.iter().filter_map(|f| f.native_menu(token)).collect();
                    tree["menus"] = Value::Object(menus);
                }
                rows.push(tree);
            }
        };
        if let Some(index) = self.files.iter().position(|f| f.row.0 == selected) {
            append(rows, "before", &self.files[..index]);
            rows.push(self.files[index].row(true, width, native));
            append(rows, "after", &self.files[index + 1..]);
        } else {
            append(rows, "before", &self.files);
        }
    }
}

// Never interpret a queued click as an index into a newer SVN snapshot.
pub(super) fn key(name: &str) -> String {
    let mut h = DefaultHasher::new();
    name.hash(&mut h);
    format!("{:x}", h.finish())
}

struct FilePick {
    id: u64,
    row: Row,
    actions: Vec<(&'static str, &'static str)>,
}

pub(super) struct Stage {
    pub(super) incoming: incoming::Incoming,
    pick: Option<FilePick>,
    data: Changes,
    collapsed: HashSet<String>,
    selected: String,
    selected_nodes: Vec<String>,
    selected_paths: HashSet<String>,
    collapsed_dirs: HashSet<String>,
    tree_layout: bool,
    tree_version: u64,
    pub(super) message: String,
    pending: Option<(String, Value)>,
    advanced: bool,
    scope: String,
}

impl Default for Stage {
    fn default() -> Self {
        Self {
            incoming: Default::default(),
            pick: None,
            data: Changes::default(),
            collapsed: HashSet::from([t("panel.untracked").into()]),
            selected: String::new(),
            selected_nodes: Vec::new(),
            selected_paths: HashSet::new(),
            collapsed_dirs: HashSet::new(),
            tree_layout: true,
            tree_version: 0,
            message: String::new(),
            pending: None,
            advanced: false,
            scope: String::new(),
        }
    }
}

impl Stage {
    pub(super) fn clear_files(&mut self) {
        self.data = Changes::default();
        self.selected.clear();
        self.selected_nodes.clear();
        self.selected_paths.clear();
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
        self.pick = None;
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
    // A native selected array is a UI selection, never an SVN changelist.
    // Materialize directory selection against this snapshot, so changes that
    // appeared later are not silently included in a pending bulk action.
    fn paths_for_nodes(&self, ids: &[String]) -> HashSet<String> {
        let ids: HashSet<_> = ids.iter().map(String::as_str).collect();
        let mut paths = HashSet::new();
        for group in &self.data.groups {
            let group_key = key(&group.title);
            let whole_group = ids.contains(format!("group-{group_key}").as_str());
            for file in &group.files {
                let id = format!("file-{}", key(&file.row.0));
                let mut folder = String::new();
                let parts: Vec<_> = file.row.0.split(['/', '\\']).collect();
                let mut selected = whole_group || ids.contains(id.as_str());
                for part in parts.iter().take(parts.len().saturating_sub(1)) {
                    if !folder.is_empty() {
                        folder.push('/');
                    }
                    folder.push_str(part);
                    selected |= ids.contains(format!("dir-{group_key}-{}", key(&folder)).as_str());
                }
                if selected {
                    paths.insert(file.row.0.clone());
                }
            }
        }
        paths
    }

    fn select_nodes(&mut self, ids: Vec<String>) {
        self.selected_paths = self.paths_for_nodes(&ids);
        self.selected_nodes = ids;
    }

    fn prune_selection(&mut self) {
        let current: HashSet<_> = self.files().map(|f| f.row.0.clone()).collect();
        self.selected_paths.retain(|name| current.contains(name));
        self.selected_nodes = self
            .selected_paths
            .iter()
            .map(|name| format!("file-{}", key(name)))
            .collect();
        self.selected_nodes.sort();
        self.tree_version = self.tree_version.wrapping_add(1);
    }

    fn tree_token(&self, token: &str) -> String {
        key(&format!("{token}:{}", self.tree_version))
    }

    fn selected_rows(&self, on: bool) -> Vec<Row> {
        selection(
            self.files()
                .filter(|f| self.selected_paths.contains(&f.row.0)),
            on,
        )
    }

    fn native_tree(&self, token: &str, limit: usize, max_depth: usize) -> Option<Value> {
        if self.data.groups.is_empty() {
            return None;
        }
        #[derive(Default)]
        struct Dir {
            dirs: BTreeMap<String, Dir>,
            files: Vec<Value>,
        }
        impl Dir {
            fn render(self, parent: &str, group: &str, collapsed: &HashSet<String>) -> Vec<Value> {
                let mut items = Vec::new();
                for (name, dir) in self.dirs {
                    let path = if parent.is_empty() {
                        name.clone()
                    } else {
                        format!("{parent}/{name}")
                    };
                    let id = format!("dir-{group}-{}", key(&path));
                    items.push(json!({"id":id,"text":name,"icon":"winc:folder","expanded":!collapsed.contains(&id),"items":dir.render(&path,group,collapsed),"menu":"selection"}));
                }
                items.extend(self.files);
                items
            }
        }
        let mut count = 0usize;
        let mut menus = serde_json::Map::new();
        menus.insert(
            "selection".into(),
            json!([
                {"id":format!("stage-group-{token}"),"title":t("panel.stage-selection")},
                {"id":format!("unstage-group-{token}"),"title":t("panel.unstage-selection")}
            ]),
        );
        let mut groups = Vec::new();
        for group in &self.data.groups {
            count += 1;
            let group_key = key(&group.title);
            let group_id = format!("group-{group_key}");
            let mut dirs = Dir::default();
            for f in &group.files {
                count += 1;
                if count > limit {
                    return None;
                }
                let mut item = f.item(true, Some(token));
                if let Some((name, menu)) = f.native_menu(token) {
                    menus.insert(name, menu);
                }
                if self.tree_layout {
                    let parts: Vec<_> = f.row.0.split(['/', '\\']).collect();
                    if parts.len() + 1 > max_depth {
                        return None;
                    }
                    let mut dir = &mut dirs;
                    for part in parts.iter().take(parts.len().saturating_sub(1)) {
                        if !dir.dirs.contains_key(*part) {
                            count += 1;
                            if count > limit {
                                return None;
                            }
                        }
                        dir = dir.dirs.entry((*part).into()).or_default();
                    }
                    if f.conflict.is_empty() {
                        item["detail"] = json!("");
                    }
                    dir.files.push(item);
                } else {
                    dirs.files.push(item);
                }
            }
            groups.push(json!({"id":group_id,"text":group.title,"count":group.files.len(),"expanded":!self.collapsed.contains(&group.title),"items":dirs.render("",&group_key,&self.collapsed_dirs),"menu":"selection"}));
        }
        if menus.len() > 32 {
            return None;
        }
        Some(
            json!({"type":"tree","id":format!("changes-native-{token}"),"items":groups,
            "menus":menus,"selected":self.selected_nodes,"scrollX":true}),
        )
    }

    pub(super) fn nodes(
        &self,
        nodes: &mut Vec<Value>,
        remote: bool,
        width: usize,
        native: Option<&str>,
        multi_tree: Option<(usize, usize)>,
    ) {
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
        let modern = native.zip(multi_tree).and_then(|(token, (limit, depth))| {
            (width >= MIN_TREE_ROW)
                .then(|| self.native_tree(&self.tree_token(token), limit, depth))
                .flatten()
        });
        let mut bulk = vec![
            t("cmd.stage-all"),
            t("cmd.unstage-all"),
            t("panel.collapse"),
            t("panel.expand"),
            t("input.scope"),
        ];
        if modern.is_some() {
            bulk.extend([
                t("panel.stage-selection"),
                t("panel.unstage-selection"),
                t(if self.tree_layout {
                    "panel.flat-layout"
                } else {
                    "panel.tree-layout"
                }),
            ]);
        }

        let mut header = vec![
            json!({"type":"text","spans":[{"text":label,"bold":true}]}),
            commit,
            preview,
            icon("refresh", "panel.refresh", "refresh"),
            menu("bulk", bulk),
        ];
        if remote {
            header.push(icon("update", "button.update", "download"));
            self.incoming.badge(&mut header);
        }
        if width < 480 {
            header.remove(0);
            header[0]["tooltip"] = json!(format!("{} · {label} · {selection}", t("action.commit")));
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
        if let Some(tree) = modern {
            rows.push(json!({"type":"text","id":"selection-count","text":t("panel.selected-count").replace("{count}",&self.selected_paths.len().to_string()),"muted":true}));
            rows.push(tree);
            if remote {
                self.incoming
                    .rows(&mut rows, self.files().map(|f| f.row.0.as_str()));
            }
            nodes.push(json!({"type":"box","id":"files","grow":true,"gap":0,"children":rows}));
            return;
        }
        let visible = self
            .data
            .groups
            .iter()
            .filter(|g| !self.collapsed.contains(&g.title))
            .map(|g| g.files.len())
            .sum::<usize>();
        let dense = visible * 3 + self.data.groups.len() * 5 > 4000;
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
            group.append_rows(&mut rows, &id, &self.selected, width, dense, native);
        }
        if rows.is_empty() {
            rows.push(text(t(if self.data.location.is_empty() {
                "panel.failed"
            } else {
                "panel.clean"
            })))
        }
        if remote {
            self.incoming
                .rows(&mut rows, self.files().map(|f| f.row.0.as_str()));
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
        let xml = remote::scan_xml(r)?;
        let data = self.backend.as_mut().unwrap().scanned(xml)?;
        let fresh: Changes = serde_json::from_value(data)?;
        self.publish_marks()?;
        if self.stage.data == fresh {
            return Ok(false);
        }
        self.editor_ops.invalidate_marks()?;
        self.stage.data = fresh;
        self.stage.prune_selection();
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
        self.stage.prune_selection();
        self.stage.check_scope();
        self.publish_marks()?;
        Ok(())
    }

    pub(super) fn refresh(&mut self, force: bool) -> Result<()> {
        self.next_scan();
        let data = self
            .request(json!({"op":"refresh","force":force}))
            .inspect_err(|_| {
                self.stage.data = Changes::default();
                let _ = self.marks.clear();
            })?;
        self.stage.replace(data)?;
        self.publish_marks()
    }

    fn write_changes(&mut self, request: Value) -> Result<Value> {
        self.editor_ops.invalidate_marks()?;
        self.next_scan();
        let data = self.request(request).inspect_err(|_| {
            // SVN may have finished add/delete before the changelist update failed.
            let _ = self.refresh(true);
        })?;
        self.publish_marks()?;
        Ok(data)
    }

    pub(super) fn finish_file_pick(&mut self, msg: &Value) -> Result<bool> {
        let Some(pick) = self.stage.pick.as_ref() else {
            return Ok(false);
        };
        if msg["id"] != pick.id {
            return Ok(false);
        }
        let pick = self.stage.pick.take().unwrap();
        let Some(index) = msg["result"]["index"].as_u64() else {
            return Ok(false);
        };
        if !self.open
            || self.tab != 0
            || self.stage.confirming()
            || self.stage.selected != pick.row.0
            || !self
                .stage
                .files()
                .any(|f| f.row == pick.row && f.menu() == pick.actions)
        {
            return Ok(false);
        }
        let Some(&(action, _)) = pick.actions.get(index as usize) else {
            return Ok(false);
        };
        self.file_action(action, pick.row)?;
        Ok(true)
    }

    pub(super) fn menu_token(&self) -> String {
        let host = self.remote.as_ref().map(|r| r.host.as_str()).unwrap_or("");
        key(&format!("{}:{}:{}", self.epoch, host, self.root.display()))
    }

    pub(super) fn stage_event(&mut self, method: &str, p: &Value) -> Result<bool> {
        let id = p["id"].as_str().unwrap_or_default();
        if method == "winc/nodeMenu" {
            if !self.marks.native_menus || self.stage.confirming() {
                return Ok(false);
            }
            let Some((action, token)) = p["entry"].as_str().and_then(|s| s.rsplit_once('-')) else {
                return Ok(false);
            };
            let native_token = self.stage.tree_token(&self.menu_token());
            let modern_id = format!("changes-native-{native_token}");
            let expected = if id.starts_with("changes-native-") {
                if id != modern_id {
                    return Ok(false);
                }
                native_token
            } else {
                self.menu_token()
            };
            if token != expected {
                return Ok(false);
            }
            let Some(item_id) = p["item"].as_str() else {
                return Ok(false);
            };

            if id == modern_id
                && self.marks.multi_tree
                && matches!(action, "stage-group" | "unstage-group")
            {
                let paths = self.stage.paths_for_nodes(&[item_id.to_owned()]);
                let on = action == "stage-group";
                let rows = selection(self.stage.files().filter(|f| paths.contains(&f.row.0)), on);
                self.apply_selection(rows, on)?;
                return Ok(true);
            }
            let Some(item) = item_id.strip_prefix("file-") else {
                return Ok(false);
            };
            let Some(file) = self.stage.files().find(|f| key(&f.row.0) == item) else {
                return Ok(false);
            };
            if !file.menu().iter().any(|(offered, _)| *offered == action) {
                return Ok(false);
            }
            let row = file.row.clone();
            self.stage.pick = None;
            self.preview = None;
            if id == modern_id
                && matches!(action, "stage" | "unstage")
                && self.stage.selected_paths.contains(&row.0)
            {
                let on = action == "stage";
                let rows = self.stage.selected_rows(on);
                self.apply_selection(rows, on)?;
            } else {
                self.file_action(action, row)?;
            }
            return Ok(true);
        }

        if id.starts_with("changes-native-")
            && id
                != format!(
                    "changes-native-{}",
                    self.stage.tree_token(&self.menu_token())
                )
        {
            return Ok(false);
        }
        if self.marks.multi_tree
            && id
                == format!(
                    "changes-native-{}",
                    self.stage.tree_token(&self.menu_token())
                )
            && !self.stage.confirming()
        {
            if method == "winc/change" && p["property"] == "selected" {
                let ids: Vec<String> = p["value"]
                    .as_array()
                    .context(t("panel.stale"))?
                    .iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect();
                ensure!(ids.len() <= self.marks.tree_limit, t("sidebar.tooLarge"));
                self.stage.select_nodes(ids);
                if self.preview.as_ref().is_some_and(|(_, row)| {
                    self.stage.selected_paths.len() != 1
                        || !self.stage.selected_paths.contains(&row.0)
                }) {
                    self.preview = None;
                }
                // The host already updated native selection: do not reset its range anchor.
                send(
                    "winc/update",
                    json!({"page":"svn","id":"selection-count","node":{
                    "type":"text","id":"selection-count","text":t("panel.selected-count").replace("{count}",&self.stage.selected_paths.len().to_string()),"muted":true}}),
                )?;
                return Ok(false);
            }
            if method == "winc/change" && p["property"] == "expanded" {
                let Some(item) = p["item"].as_str() else {
                    return Ok(false);
                };
                let Some(expanded) = p["value"].as_bool() else {
                    return Ok(false);
                };
                if let Some(group) = self
                    .stage
                    .data
                    .groups
                    .iter()
                    .find(|g| item == format!("group-{}", key(&g.title)))
                {
                    if expanded {
                        self.stage.collapsed.remove(&group.title);
                    } else {
                        self.stage.collapsed.insert(group.title.clone());
                    }
                } else if item.starts_with("dir-") {
                    if expanded {
                        self.stage.collapsed_dirs.remove(item);
                    } else {
                        self.stage.collapsed_dirs.insert(item.into());
                    }
                }
                return Ok(false);
            }
            if matches!(method, "winc/click" | "winc/activate") {
                let Some(item) = p["item"].as_str().and_then(|s| s.strip_prefix("file-")) else {
                    return Ok(false);
                };
                // Shift/Ctrl/Command mouse gestures only change the host selection.
                let modifiers = &p["modifiers"];
                let adjusted = modifiers.as_array().is_some_and(|a| {
                    a.iter().any(|m| {
                        matches!(
                            m.as_str(),
                            Some(
                                "ctrl" | "control" | "shift" | "meta" | "super" | "command" | "cmd"
                            )
                        )
                    })
                }) || [
                    "ctrl", "control", "shift", "meta", "super", "command", "cmd",
                ]
                .iter()
                .any(|m| modifiers[*m] == true);
                if adjusted {
                    self.preview = None;
                    return Ok(false);
                }
                let Some(f) = self.stage.files().find(|f| key(&f.row.0) == item) else {
                    return Ok(false);
                };
                let action = if f.file && method == "winc/activate" {
                    "open"
                } else if f.file {
                    "select"
                } else if f.folder && f.row.1 == "?" {
                    "folder"
                } else if f.folder && (svn::tracked(&f.row.1) || f.row.1 == "C") {
                    "properties"
                } else {
                    return Ok(false);
                };
                let row = f.row.clone();
                self.file_action(action, row)?;
                return Ok(action != "select" && action != "open");
            }
        }
        if method == "winc/change" && (id.starts_with("file-") || id.starts_with("changes-")) {
            return Ok(false);
        }
        if matches!(method, "winc/click" | "winc/activate" | "winc/submit") {
            self.stage.pick = None;
        }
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
                if matches!(request["op"].as_str(), Some("commit" | "update")) {
                    self.stage.incoming = Default::default();
                }
                if request["op"] == "resolve-working" {
                    let result = self.finish_resolve(&request);
                    if result.is_err() {
                        let _ = self.refresh(true);
                    }
                    result?;
                    self.refresh(true)?;
                    send("winc/notify", json!({"message":t("conflict.resolved")}))?;
                } else if request["op"] == "commit" {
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
            ("winc/click", "incoming-fold" | "incoming-count") => self.stage.incoming.toggle(),
            ("winc/click" | "winc/activate", tree) if tree.starts_with("incoming-tree-") => {
                self.preview = None;
                if let Some(remote) = &self.remote
                    && let Some(item) = p["item"].as_str()
                    && let Err(err) = self.stage.incoming.preview(remote, item, |path| {
                        self.stage
                            .files()
                            .find(|f| f.row.0 == path)
                            .map(|f| matches!(f.row.1.as_str(), "!" | "D"))
                    })
                {
                    send(
                        "winc/notify",
                        json!({"message":err.to_string(),"level":"error"}),
                    )?;
                }
                return Ok(false);
            }
            ("winc/click", "update")
                if self.remote.is_some() && !self.stage.data.location.is_empty() =>
            {
                self.begin_update()?;
            }
            ("winc/click", "preview") => {
                let patch = self.request(json!({"op":"preview","scope":self.stage.scope()}))?;
                show_patch(patch)?;
            }
            ("winc/click", "refresh") => {
                self.stage.incoming.retry();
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
                Some(3) => {
                    self.stage.collapsed.clear();
                    self.stage.collapsed_dirs.clear();
                }
                Some(4) => {
                    self.stage.advanced = !self.stage.advanced;
                    self.stage.scope.clear();
                }
                Some(5 | 6) if self.marks.multi_tree && self.changes_width >= MIN_TREE_ROW => {
                    let on = value == 5;
                    let rows = self.stage.selected_rows(on);
                    self.apply_selection(rows, on)?;
                }
                Some(7) if self.marks.multi_tree => {
                    self.stage.tree_layout = !self.stage.tree_layout;
                    self.stage.prune_selection();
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
                    if matches!(op, "reset" | "menu") && file.row.0 != self.stage.selected {
                        return Ok(false);
                    }
                    let action = match (method, op) {
                        ("winc/click", "reset") if file.file && file.row.1 != "?" => "revert",
                        ("winc/click", "file") if file.file => "select",
                        ("winc/activate", "file") if file.file => "open",
                        ("winc/click", "file") if file.folder && file.row.1 == "?" => "folder",
                        ("winc/click", "file")
                            if file.folder && (svn::tracked(&file.row.1) || file.row.1 == "C") =>
                        {
                            "properties"
                        }
                        ("winc/click", "menu") => {
                            let actions = file.menu();
                            if actions.is_empty() {
                                return Ok(false);
                            }
                            let items: Vec<_> = actions
                                .iter()
                                .map(|(_, key)| json!({"label":t(key)}))
                                .collect();
                            let id = NEXT.fetch_add(1, Ordering::Relaxed);
                            frame(
                                json!({"jsonrpc":"2.0","id":id,"method":"winc/showPick",
                                "params":{"title":file.row.0,"items":items}})
                                .to_string(),
                            )?;
                            self.stage.pick = Some(FilePick {
                                id,
                                row: file.row.clone(),
                                actions,
                            });
                            self.preview = None;
                            return Ok(false);
                        }
                        _ => return Ok(false),
                    };
                    self.file_action(action, file.row.clone())?;
                }
            }
        }
        Ok(true)
    }

    fn file_action(&mut self, action: &str, row: Row) -> Result<()> {
        if matches!(action, "stage" | "unstage") {
            return self.apply_selection(vec![row], action == "stage");
        }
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
            "properties" => {
                let [before, after] = svn.property_sides(&path, &row.1)?;
                let body = rpc_body(
                    "winc/showDiff",
                    json!({
                        "id":"svn-properties","title":format!("{} · {path}",t("action.compare-properties")),
                        "left":{"text":before,"title":format!("BASE · {path}")},
                        "right":{"text":after,"title":format!("{} · {path}",t("panel.changes"))}
                    }),
                );
                ensure!(body.len() <= DIFF_LIMIT, t("remote.large"));
                frame(body)?;
            }
            "conflict-mine" | "conflict-theirs" => {
                self.preview_conflict(&path, action == "conflict-mine")?;
            }
            "resolve-working" => {
                self.begin_resolve(&path)?;
            }
            "merge" => {
                if self.remote.is_some() {
                    send("winc/openFile", file)?;
                } else {
                    svn::dispatch(&svn, &["merge", &path])?;
                }
            }
            "revert" | "folder" => {
                if action == "revert" {
                    self.request(json!({"op":"prepare-revert","row":row}))?;
                }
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

    fn preview_conflict(&mut self, path: &str, mine: bool) -> Result<()> {
        let svn = self.svn();
        let paths = svn.text_conflict_sources(path)?;
        let read = |name: &str| -> Result<String> {
            let bytes = if let Some(r) = &self.remote {
                let info = r.metadata(std::iter::once(name))?;
                ensure!(
                    info.get(name)
                        .is_some_and(|m| m.0 == 0x8000 && m.1 <= 256 * 1024),
                    t("conflict.utf8")
                );
                let v = remote::host_request(self.epoch, "winc/readFile", r.file(name)?)?;
                v["text"]
                    .as_str()
                    .context(t("conflict.utf8"))?
                    .as_bytes()
                    .to_vec()
            } else {
                let file = self.root.join(name);
                let meta = file.symlink_metadata()?;
                ensure!(
                    meta.is_file() && meta.len() <= 256 * 1024,
                    t("conflict.utf8")
                );
                std::fs::read(file)?
            };
            let text = String::from_utf8(bytes).context(t("conflict.utf8"))?;
            ensure!(
                text.len() <= 256 * 1024 && !text.contains(['\0', '\u{fffd}']),
                t("conflict.utf8")
            );
            Ok(text)
        };
        // Read and recheck the exact two backup artifacts, never current
        // working content or HEAD. No write, no auto choice of conflict side.
        let side = if mine { 1 } else { 2 };
        let before = read(&paths[0])?;
        let changed = read(&paths[side])?;
        ensure!(
            svn.text_conflict_sources(path)? == paths
                && read(&paths[0])? == before
                && read(&paths[side])? == changed,
            t("conflict.sourceChanged")
        );
        let label = if mine { "MINE" } else { "THEIRS" };
        let params = json!({"id":format!("svn-conflict-{label}"),"title":format!("BASE → {label} · {path}"),
            "left":{"text":before,"title":format!("BASE · {}",paths[0])},
            "right":{"text":changed,"title":format!("{label} · {}",paths[side])}});
        remote::host_request(self.epoch, "winc/showDiff", params)?;
        Ok(())
    }

    fn ref_for(&self, path: &str) -> Result<Value> {
        if let Some(r) = &self.remote {
            r.file(path)
        } else {
            Ok(json!({"path":self.root.join(path)}))
        }
    }
    fn begin_resolve(&mut self, path: &str) -> Result<()> {
        let svn = self.svn();
        svn.text_conflict_sources(path)?;
        let file = self.ref_for(path)?;
        let (editor, saved) = editor_ops::saved_editor_text(self.epoch, &file)?;
        let stamp = svn.resolve_review(path, &saved)?;
        self.stage.pending = Some((
            format!("{}\n\n{path}", t("conflict.resolveConfirm")),
            json!({
                "op":"resolve-working","path":path,"saved":saved,"stamp":stamp.to_string(),
                "document":editor["document"],"revision":editor["revision"]
            }),
        ));
        Ok(())
    }

    fn finish_resolve(&mut self, request: &Value) -> Result<()> {
        let path = request["path"].as_str().context(t("panel.stale"))?;
        let svn = self.svn();
        let file = self.ref_for(path)?;
        let (editor, saved) = editor_ops::saved_editor_text(self.epoch, &file)?;
        ensure!(
            editor["document"] == request["document"]
                && editor["revision"] == request["revision"]
                && request["saved"].as_str() == Some(saved.as_str()),
            t("panel.stale")
        );
        let stamp = request["stamp"]
            .as_str()
            .context(t("panel.stale"))?
            .parse::<u64>()?;
        self.editor_ops.invalidate_marks()?;
        svn.resolve_reviewed(path, &saved, stamp)
    }

    pub(super) fn begin_update(&mut self) -> Result<()> {
        ensure!(
            self.remote.is_some() && !self.stage.data.location.is_empty(),
            t("sidebar.noProject")
        );
        self.request(json!({"op":"prepare-update"}))?;
        self.stage.pending = Some((
            format!("{}\n\n{}", t("remote.update"), self.root.display()),
            json!({"op":"update"}),
        ));
        Ok(())
    }

    pub(super) fn remote_file_action(&mut self, action: &str, path: &str) -> Result<()> {
        let remote = self.remote.as_ref().context(t("sidebar.noProject"))?;
        let path = remote.relative(path)?;
        ensure!(path != ".", t("script.regularFile"));
        let f = self.stage.files().find(|f| f.row.0 == path);
        if let Some(f) = f {
            ensure!(
                f.file && f.menu().iter().any(|(a, _)| *a == action),
                t("panel.stale")
            );
            let row = f.row.clone();
            self.file_action(action, row)
        } else if action == "compare" {
            let metadata = remote.metadata(std::iter::once(path.as_str()))?;
            ensure!(
                metadata.get(&path).is_some_and(|m| m.0 == 0x8000),
                t("script.regularFile")
            );
            self.file_action(action, (path, " ".into(), String::new()))
        } else {
            anyhow::bail!(t("panel.stale"))
        }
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
        self.prune_selection();
        self.check_scope();
        Ok(())
    }
    fn check_scope(&mut self) {
        if !self.selected.is_empty() && !self.files().any(|f| f.row.0 == self.selected) {
            self.selected.clear();
        }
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
