use super::*;
use crate::svn::Entry;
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
    fn load(
        &mut self,
        root: &std::path::Path,
        limit: usize,
        more: bool,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let before = more
            .then(|| self.entries.last().map(|e| e.revision))
            .flatten();
        if !more {
            self.backend = Some(Backend::new(
                Svn::new(root.to_owned()),
                self.target.clone(),
                limit,
            ));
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
        let filter = if self.query == self.search {
            String::new()
        } else {
            self.query.to_lowercase()
        };
        self.entries.iter().filter(move |e| e.matches(&filter))
    }

    fn select(&mut self, rev: Option<u64>) {
        let (index, entry) = self
            .visible()
            .enumerate()
            .find(|(_, e)| Some(e.revision) == rev)
            .map_or_else(|| (0, self.visible().next()), |(i, e)| (i, Some(e)));
        (self.path, self.revision) = (entry.and_then(|e| e.selected), entry.map(|e| e.revision));
        self.first = index / BATCH * BATCH;
        self.path_start = self.path.unwrap_or_default() / BATCH * BATCH;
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
                   "placeholder":t("log.hint"),"tooltip":t("log.enter")})];
        if !loading {
            controls.push(icon("search", "log.search", "search"));
            controls.push(icon("refresh", "panel.refresh", "refresh"));
        }
        nodes.push(line(controls));
    }

    pub fn nodes(&self, nodes: &mut Vec<Value>, file: bool, capped_width: bool) {
        // A full-width tree bleeds to the sidebar edges even when Winc centers
        // the content column. Inset both trees at the cap to keep them aligned.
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
        let mut list = if items.is_empty() {
            vec![text(t("log.empty"))]
        } else {
            vec![
                json!({"type":"tree","id":"revisions","items":items,"selected":self.revision.map(|r|r.to_string())}),
            ]
        };
        if total > BATCH {
            list.insert(0, page_controls("revisions", self.first, total));
        }
        if self.more && self.first + BATCH >= total {
            list.push(button("older", "log.older"))
        }
        nodes.push(
            json!({"type":"box","id":"commits","style":style,"grow":true,"gap":3,"children":list}),
        );
        if let Some(e) = self
            .entries
            .iter()
            .find(|e| Some(e.revision) == self.revision)
        {
            let paths: Vec<_> = e.paths.iter().enumerate().skip(self.path_start).take(BATCH)
                .map(|(i, (action, path, ..))| {
                    json!({"id":i.to_string(),"text":format!("{action}  {path}"),"file":path})
                }).collect();
            let mut details = vec![
                line(vec![
                    text(&format!("r{}  {}", e.revision, e.author)),
                    icon("revision-diff", "action.revision-diff", "diff"),
                ]),
                json!({"type":"text","muted":true,"text":e.date}),
                text(&e.message),
                text(&t("log.paths").replace("{count}", &paths.len().to_string())),
                json!({"type":"tree","id":"paths","items":paths,"selected":self.path.map(|i|i.to_string())}),
            ];
            if e.paths.len() > BATCH {
                details.insert(
                    details.len() - 1,
                    page_controls("paths", self.path_start, e.paths.len()),
                );
            }
            if let Some(i) = self.path
                && let Some((_, path, src, rev)) = e.paths.get(i)
            {
                details.push(text(path));
                if !src.is_empty() {
                    details.push(text(&format!("← {src}@{rev}")))
                }
                details.push(button("path-diff", "action.diff-selected"));
            }
            nodes.push(json!({"type":"separator","bleed":true}));
            nodes.push(json!({"type":"box","id":"details","style":style,"grow":true,"gap":4,"children":details}));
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
        self.logs[self.tab - 1].load(&self.root, self.limit, more, &self.cancel)
    }

    pub(super) fn history_event(&mut self, method: &str, p: &Value) -> Result<bool> {
        let h = &mut self.logs[self.tab - 1];
        let id = p["id"].as_str().unwrap_or_default();
        let value = p["value"].as_str().unwrap_or_default();
        match (method, id) {
            ("winc/input" | "winc/submit", "query" | "file-query") => {
                h.query = value.into();
                if method == "winc/input" && (!h.query.is_empty() || h.search.is_empty()) {
                    h.select(h.revision)
                } else {
                    h.search = h.query.clone();
                    self.load_history(false)?;
                }
            }
            ("winc/click", "search" | "older" | "refresh") => {
                if id == "older" && !h.more {
                    return Ok(false);
                }
                if id != "older" {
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
                }
            }
            ("winc/change", "revisions") => h.select(value.parse().ok()),
            ("winc/change", "paths") => h.path = value.parse().ok(),
            ("winc/click", "current") => {
                self.show(2, self.active.clone())?;
            }
            ("winc/click", "revision-diff" | "path-diff") => {
                let rev = h.revision.context(t("script.invalidRevision"))?;
                let index = if id == "path-diff" {
                    Some(h.path.context(t("script.invalidLogPath"))?)
                } else {
                    None
                };
                let patch = h.backend.as_mut().context(t("log.failed"))?.handle(
                    json!({"op":"diff","revision":rev,"index":index}),
                    &AtomicBool::new(false),
                )?;
                show_patch(patch)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
