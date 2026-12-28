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
    pub fn load(&mut self, root: &std::path::Path, limit: usize, more: bool) -> Result<()> {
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
            &AtomicBool::new(false),
        )?;
        let page: Page = serde_json::from_value(data)?;
        self.entries.extend(page.entries);
        self.more = page.more;
        self.select(self.revision);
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
        let entry = self
            .visible()
            .find(|e| Some(e.revision) == rev)
            .or_else(|| self.visible().next());
        (self.path, self.revision) = (entry.and_then(|e| e.selected), entry.map(|e| e.revision));
    }

    pub fn nodes(&self, nodes: &mut Vec<Value>, file: bool) {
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
        nodes.push(line(vec![json!({"type":"input","id":if file{"file-query"}else{"query"},"value":self.query,"placeholder":t("log.hint"),"tooltip":t("log.enter")}),
            icon("search","log.search","search"),icon("refresh","panel.refresh","refresh")]));
        let items:Vec<_>=self.visible().map(|e|{
            json!({"id":e.revision.to_string(),"text":format!("r{}  {}",e.revision,e.message.lines().next().unwrap_or(t("log.noMessage"))),
                "detail":e.author,"tooltip":format!("{}  {}\n{}",e.author,e.date,e.message)})
        }).collect();
        let mut list = if items.is_empty() {
            vec![text(t("log.empty"))]
        } else {
            vec![
                json!({"type":"tree","id":"revisions","items":items,"selected":self.revision.map(|r|r.to_string())}),
            ]
        };
        if self.more {
            list.push(button("older", "log.older"))
        }
        nodes.push(json!({"type":"box","id":"commits","grow":true,"gap":3,"children":list}));
        if let Some(e) = self
            .entries
            .iter()
            .find(|e| Some(e.revision) == self.revision)
        {
            let paths:Vec<_>=e.paths.iter().enumerate().map(|(i,(action,path,src,rev))|{
                let tip=if src.is_empty(){path.clone()}else{format!("{path} ← {src}@{rev}")};
                json!({"id":i.to_string(),"text":format!("{action}  {path}"),"file":path,"tooltip":tip})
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
            nodes.push(json!({"type":"box","id":"details","grow":true,"gap":4,"children":details}));
        }
    }
}

impl Sidebar {
    pub(super) fn history_event(&mut self, method: &str, p: &Value) -> Result<bool> {
        let h = &mut self.logs[self.tab - 1];
        let id = p["id"].as_str().unwrap_or_default();
        let value = p["value"].as_str().unwrap_or_default();
        match (method, id) {
            ("winc/input" | "winc/submit", "query" | "file-query") => {
                h.query = value.into();
                if method == "winc/input" {
                    h.select(h.revision)
                } else {
                    h.search = h.query.clone();
                    h.load(&self.root, self.limit, false)?;
                }
            }
            ("winc/click", "search" | "older" | "refresh") => {
                if id == "search" {
                    h.search = h.query.clone()
                }
                h.load(&self.root, self.limit, id == "older")?;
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
