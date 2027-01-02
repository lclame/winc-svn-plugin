use super::*;
use crate::svn::{Entry, FileDiff, log::LogQuery};
use serde::Deserialize;

#[derive(Deserialize)]
struct Page {
    entries: Vec<Entry>,
    more: bool,
}

#[derive(Default)]
pub(super) struct History {
    pub target: String,
    backend: Option<Backend>,
    query: String,
    search: String,
    entries: Vec<Entry>,
    more: bool,
    revision: Option<u64>,
    path: Option<usize>,
    first: usize,
    path_start: usize,
    sizes: Option<String>,
}

fn spacer(height: usize) -> Value {
    json!({"type":"svg","width":1,"height":height,"alt":"",
        "source":r#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>"#})
}

fn commit_age(seconds: i64, full: &str) -> String {
    const DAY: i64 = 24 * 3600;
    if seconds > 30 * DAY {
        full.to_owned()
    } else if seconds >= DAY {
        format!("{}d", seconds / DAY)
    } else if seconds >= 3600 {
        format!("{}h", seconds / 3600)
    } else {
        format!("{}m", seconds.max(0) / 60)
    }
}

fn file_sizes(base: u64, rev: u64, before: Option<u64>, after: Option<u64>) -> String {
    fn size(n: u64) -> String {
        if n < 1024 {
            return format!("{n} B");
        }
        let (scale, unit) = if n >= 1 << 30 {
            (1 << 30, "GiB")
        } else if n >= 1 << 20 {
            (1 << 20, "MiB")
        } else {
            (1024, "KiB")
        };
        format!("{:.2} {unit} ({n} B)", n as f64 / scale as f64)
    }
    let side = |n: Option<u64>| n.map(size).unwrap_or_else(|| t("log.absent").to_owned());
    let old = before.unwrap_or_default();
    let new = after.unwrap_or_default();
    let sign = match new.cmp(&old) {
        std::cmp::Ordering::Less => "-",
        std::cmp::Ordering::Greater => "+",
        std::cmp::Ordering::Equal => "",
    };
    format!(
        "{}  r{base}   {}\n{}  r{rev}   {}\n{}  {sign}{}",
        t("log.before"),
        side(before),
        t("log.after"),
        side(after),
        t("log.delta"),
        size(new.abs_diff(old))
    )
}

impl History {
    pub fn unloaded(&self) -> bool {
        self.backend.is_none()
    }
    pub fn new(target: String) -> Self {
        Self {
            target,
            ..Default::default()
        }
    }
    fn load(&mut self, svn: Svn, limit: usize, more: bool, cancel: &AtomicBool) -> Result<()> {
        let before = more
            .then(|| self.entries.last().map(|e| e.revision))
            .flatten();
        if !more {
            self.backend = Some(Backend::new(svn, self.target.clone(), limit));
            self.entries.clear();
            self.more = false;
        }
        let data = self.backend.as_mut().context(t("log.failed"))?.handle(
            json!({"op":"log","before":before,"query":self.search}),
            cancel,
        )?;
        if cancel.load(Ordering::Relaxed) {
            self.backend = None;
            return Ok(());
        }
        let page: Page = serde_json::from_value(data)?;
        self.entries.extend(page.entries);
        self.more = page.more;
        // Appending does not invalidate existing selections or the current path page.
        if !more || self.revision.is_none() {
            self.select(self.revision);
        }
        Ok(())
    }

    fn visible(&self) -> impl Iterator<Item = &Entry> {
        // The backend has already filtered a submitted query. While typing,
        // parse once over loaded entries; malformed filters never show misleading matches.
        let filter = LogQuery::parse(if self.query == self.search {
            ""
        } else {
            &self.query
        })
        .ok();
        self.entries
            .iter()
            .filter(move |e| filter.as_ref().is_some_and(|q| q.matches(e)))
    }

    fn select(&mut self, rev: Option<u64>) {
        self.sizes = None;
        let (index, entry) = self
            .visible()
            .enumerate()
            .find(|(_, e)| Some(e.revision) == rev)
            .map_or_else(|| (0, self.visible().next()), |(i, e)| (i, Some(e)));
        (self.path, self.revision) = (entry.and_then(|e| e.selected), entry.map(|e| e.revision));
        self.first = index / BATCH * BATCH;
        self.path_start = self.path.unwrap_or_default() / BATCH * BATCH;
    }

    fn path_items(&self, entry: &Entry) -> Vec<Value> {
        entry
            .paths
            .iter()
            .enumerate()
            .skip(self.path_start)
            .take(BATCH)
            .map(|(i, (action, path, ..))| {
                let mark = match action.as_str() {
                    "A" => "added",
                    "D" => "deleted",
                    "M" | "R" => "modified",
                    _ => "",
                };
                json!({"id":format!("{}:{i}",entry.revision),"text":path,"file":path,"mark":mark})
            })
            .collect()
    }

    fn loading_path(&self, entry: &Entry, index: usize) -> Result<()> {
        // Winc only renders progress as a separate node. Split the visible page
        // around the busy row until the next render restores the original tree.
        let items = self.path_items(entry);
        let (before, rest) = items.split_at(index - self.path_start);
        let (current, after) = rest.split_first().unwrap();
        let mut current = current.clone();
        current.as_object_mut().unwrap().remove("mark");
        let mut rows = Vec::new();
        if !before.is_empty() {
            rows.push(json!({"type":"tree","scrollX":true,"id":"paths-before","items":before}));
        }
        rows.push(line(vec![
            json!({"type":"tree","scrollX":true,"id":"path-loading","selected":current["id"],"items":[current]}),
            json!({"type":"progress","id":"compare-loading","kind":"spinner"}),
        ]));
        if !after.is_empty() {
            rows.push(json!({"type":"tree","scrollX":true,"id":"paths-after","items":after}));
        }
        send(
            "winc/update",
            json!({"page":"svn","id":"paths","node":{"type":"box","gap":0,"children":rows}}),
        )
    }

    fn show_diff(&mut self, svn: Svn, index: usize) -> Result<()> {
        let rev = self.revision.context(t("script.invalidRevision"))?;
        let entry = self
            .entries
            .iter()
            .find(|e| e.revision == rev)
            .context(t("script.invalidRevision"))?;
        self.loading_path(entry, index)?;
        match entry.file_versions(&svn, index, DIFF_LIMIT)? {
            FileDiff::Sizes {
                base,
                before,
                after,
            } => {
                self.sizes = Some(file_sizes(base, rev, before, after));
                return Ok(());
            }
            FileDiff::Patch => {}
            FileDiff::Text([left, right]) => {
                let title = format!("r{rev} · {}", entry.paths[index].1);
                let body = rpc_body(
                    "winc/showDiff",
                    json!({
                        "id":"svn-history", "title":title, "left":left,"right":right
                    }),
                );
                if body.len() <= DIFF_LIMIT {
                    return frame(body);
                }
            }
        }
        // Keep the patch view for paths without a usable text pair.
        let patch = self.backend.as_mut().context(t("log.failed"))?.handle(
            json!({"op":"diff","revision":rev,"index":index}),
            &AtomicBool::new(false),
        )?;
        show_patch(patch)
    }

    pub fn toolbar(&self, nodes: &mut Vec<Value>, file: bool, loading: bool) {
        if file {
            nodes.push(line(vec![
                icon("current", "sidebar.current", "file"),
                text(if self.target.is_empty() {
                    t("sidebar.choose")
                } else {
                    &self.target
                }),
            ]));
            if self.target.is_empty() {
                return;
            }
        }
        let input = if file { "file-query" } else { "query" };
        let mut controls = vec![json!({"type":"input","id":input,"value":self.query,
                   "placeholder":t("log.hint"),"tooltip":t("log.filterHint")})];
        if !loading {
            controls.push(icon("search", "log.search", "search"));
            controls.push(icon("refresh", "panel.refresh", "refresh"));
        }
        nodes.push(line(controls));
        // Tabs already include a 12 px bottom inset. Avoid the additional
        // default gap between top-level nodes, also during loading.
        let header = std::mem::take(nodes);
        nodes.push(json!({"type":"box","gap":0,"children":header}));
    }

    pub fn nodes(
        &self,
        nodes: &mut Vec<Value>,
        file: bool,
        capped_width: bool,
        split: &splitter::Splitter,
    ) {
        // Only constrain trees when they would escape the centered column.
        let style = capped_width.then_some("flush");
        self.toolbar(nodes, file, false);
        if file && self.target.is_empty() {
            return;
        }
        let total = self.visible().count();
        let items: Vec<_> = self
            .visible()
            .skip(self.first)
            .take(BATCH)
            .map(|e| {
                // Leave tooltip unset so Winc shows text and detail only on overflow.
                let summary = e.message.lines().next().unwrap_or(t("log.noMessage"));
                let mut label = format!("r{}  ", e.revision);
                // Winc 0.4 limits each tree label to 2,000 characters.
                label.extend(summary.chars().take(2000 - label.len()));
                json!({"id":e.revision.to_string(),"text":label,"detail":e.author})
            })
            .collect();
        let rows = items.len();
        let mut list = if items.is_empty() {
            vec![text(t("log.empty"))]
        } else {
            vec![
                json!({"type":"tree","scrollX":true,"id":"revisions","items":items,"selected":self.revision.map(|r|r.to_string())}),
            ]
        };
        if total > BATCH {
            list.insert(0, page_controls("revisions", self.first, total));
        }
        if self.more && self.first + BATCH >= total {
            list.push(button("older", "log.older"))
        }
        if let Some(e) = self
            .entries
            .iter()
            .find(|e| Some(e.revision) == self.revision)
        {
            let height = split.top(file);
            // maxHeight alone would collapse a short list. Fill only its unused
            // vertical space, leaving tree rows full width and scrollable.
            let used = rows * 24 + (list.len() - 1) * 31;
            if height > used + 3 {
                list.push(spacer(height - used - 3));
            }
            let commits = json!({"type":"box","id":"commits","style":style,"maxHeight":height,"gap":3,"children":list});
            let paths = self.path_items(e);
            let message = e.message.trim();
            let age = e
                .timestamp
                .map(|ts| commit_age(chrono::Utc::now().timestamp() - ts, &e.date))
                .unwrap_or_default();
            let count = e.paths.len().to_string();
            let mut details = vec![
                text(if message.is_empty() {
                    t("log.noMessage")
                } else {
                    message
                }),
                line(vec![
                    json!({"type":"text","muted":true,"text":age}),
                    // A compact fixed-width count leaves the rest of the row to the date.
                    json!({"type":"button","id":"path-count","subtle":true,"disabled":true,
                        "text":count,"tooltip":t("log.paths").replace("{count}", &count)}),
                ]),
                // Winc uses a different left origin for full-width trees. Reserve
                // one pixel on the right so adding a spinner never changes it.
                json!({"type":"box","direction":"row","gap":0,"children":[
                    {"type":"tree","scrollX":true,"id":"paths","items":paths,"selected":self.path.map(|i|format!("{}:{i}",e.revision))},
                    spacer(1)
                ]}),
            ];
            if e.paths.len() > BATCH {
                details.insert(
                    details.len() - 1,
                    page_controls("paths", self.path_start, e.paths.len()),
                );
            }
            // The card consumes space only inside the lower pane. The divider
            // and the list above it keep their positions when selection changes.
            let mut bottom = vec![
                json!({"type":"box","id":"details","style":style,"grow":true,"gap":4,"children":details}),
            ];
            if let Some(summary) = &self.sizes {
                bottom.push(json!({"type":"box","style":"card","children":[
                    {"type":"text","id":"file-sizes","text":summary}
                ]}));
            }
            let lower =
                json!({"type":"box","id":"history-bottom","grow":true,"gap":4,"children":bottom});
            // The divider's own hit area provides all the vertical padding.
            nodes.push(
                json!({"type":"box","id":"history-panes","grow":true,"gap":0,
                "children":[commits,split.node(),lower]}),
            );
        } else {
            nodes.push(json!({"type":"box","id":"commits","style":style,"grow":true,"gap":3,"children":list}));
        }
    }
}

impl Sidebar {
    pub(super) fn load_history(&mut self, more: bool) -> Result<()> {
        if more {
            let progress = line(vec![
                json!({"type":"progress","id":"loading-older","kind":"spinner"}),
                text(t("log.loadingOlder")),
            ]);
            send(
                "winc/update",
                json!({"page":"svn","width":"wide","id":"older","node":progress}),
            )?;
        } else {
            self.loading()?;
        }
        let svn = self.svn();
        self.logs[self.tab - 1].load(svn, self.limit, more, &self.cancel)
    }

    pub(super) fn history_event(&mut self, method: &str, p: &Value) -> Result<bool> {
        let svn = self.svn();
        let h = &mut self.logs[self.tab - 1];
        let id = p["id"].as_str().unwrap_or_default();
        let value = p["value"].as_str().unwrap_or_default();
        match (method, id) {
            ("winc/input" | "winc/submit", "query" | "file-query") => {
                h.query = value.into();
                if method == "winc/input" && (!h.query.is_empty() || h.search.is_empty()) {
                    h.select(h.revision)
                } else {
                    LogQuery::parse(&h.query)?;
                    h.search = h.query.clone();
                    self.load_history(false)?;
                }
            }
            ("winc/click", "search" | "older" | "refresh") => {
                if id == "older" && !h.more {
                    return Ok(false);
                }
                if id != "older" {
                    LogQuery::parse(&h.query)?;
                    h.search = h.query.clone()
                }
                self.load_history(id == "older")?;
            }
            ("winc/click", "prev-revisions" | "next-revisions") => {
                let start = if id == "prev-revisions" {
                    h.first.saturating_sub(BATCH)
                } else {
                    h.first + BATCH
                };
                let rev = h.visible().nth(start).map(|e| e.revision);
                if rev.is_some() {
                    h.select(rev);
                }
            }
            ("winc/click", "prev-paths" | "next-paths") => {
                let start = if id == "prev-paths" {
                    h.path_start.saturating_sub(BATCH)
                } else {
                    h.path_start + BATCH
                };
                if h.entries
                    .iter()
                    .any(|e| Some(e.revision) == h.revision && start < e.paths.len())
                {
                    h.path_start = start;
                    h.path = Some(start);
                    h.sizes = None;
                }
            }
            ("winc/change", "revisions") => h.select(value.parse().ok()),
            ("winc/change" | "winc/click", "paths") => {
                // Winc sends a selection change on press and a click with the item ID
                // on release. Keyboard navigation alone must not load a diff.
                let clicked = method == "winc/click";
                let item = if clicked {
                    p["item"].as_str().unwrap_or_default()
                } else {
                    value
                };
                let Some((rev, index)) = item
                    .split_once(':')
                    .and_then(|(r, i)| Some((r.parse::<u64>().ok()?, i.parse::<usize>().ok()?)))
                else {
                    return Ok(false);
                };
                if h.revision != Some(rev)
                    || !(h.path_start..h.path_start + BATCH).contains(&index)
                    || !h
                        .entries
                        .iter()
                        .any(|e| e.revision == rev && index < e.paths.len())
                {
                    return Ok(false);
                }
                let changed = h.path != Some(index);
                if changed {
                    h.path = Some(index);
                    h.sizes = None;
                }
                if !clicked {
                    return Ok(changed);
                }
                h.show_diff(svn, index)?;
            }
            ("winc/click", "current") => {
                self.show(2, self.active.clone())?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::commit_age;

    #[test]
    fn commit_age_uses_elapsed_time_through_exactly_thirty_days() {
        let full = "2026-12-28 09:43:28";
        for (seconds, display) in [
            (-1, "0m"),
            (59, "0m"),
            (60, "1m"),
            (3599, "59m"),
            (3600, "1h"),
            (86399, "23h"),
            (86400, "1d"),
            (30 * 86400, "30d"),
            (30 * 86400 + 1, full),
        ] {
            assert_eq!(commit_age(seconds, full), display);
        }
    }
}
