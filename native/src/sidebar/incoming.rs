use super::*;
use remote::Remote;
use std::{collections::HashSet, time::Duration};

#[derive(PartialEq)]
struct Entry {
    path: String,
    code: char,
    id: String,
}

#[derive(Default)]
pub(super) struct Incoming {
    next: Option<Instant>,
    pending: Option<u64>,
    expanded: bool,
    // No response yet, failed, or a complete snapshot at a pinned revision.
    result: Option<Result<(u64, Vec<Entry>), ()>>,
}

fn parse(remote: &Remote, r: &Value) -> Result<(u64, Vec<Entry>)> {
    let xml = remote::scan_xml(r)?;
    let doc = roxmltree::Document::parse(xml)?;
    let rev: u64 = doc
        .descendants()
        .find(|n| n.has_tag_name("against"))
        .and_then(|n| n.attribute("revision"))
        .context(t("remote.failed"))?
        .parse()?;
    let mut entries = Vec::new();
    for e in doc.descendants().filter(|n| n.has_tag_name("entry")) {
        let Some(status) = e.children().find(|n| n.has_tag_name("repos-status")) else {
            continue;
        };
        let code = match status.attribute("item") {
            Some("added") => 'A',
            Some("deleted") => 'D',
            Some("replaced") => 'R',
            Some("modified") => 'M',
            Some("normal" | "none") if status.attribute("props") == Some("modified") => 'P',
            _ => continue,
        };
        let path = remote.relative(e.attribute("path").context(t("remote.failed"))?)?;
        if path == "." && code != 'P' {
            continue;
        }
        entries.push(Entry {
            id: format!("in-{rev}-{}", staging::key(&path)),
            path,
            code,
        });
    }
    Ok((rev, entries))
}

impl Incoming {
    pub(super) fn deadline(&mut self) -> Instant {
        *self
            .next
            .get_or_insert_with(|| Instant::now() + Duration::from_secs(3))
    }
    pub(super) fn start(&mut self, remote: &Remote) {
        self.next = Some(Instant::now() + Duration::from_secs(300));
        self.pending = remote.scan(true).ok();
    }
    pub(super) fn matches(&self, msg: &Value) -> bool {
        self.pending.is_some_and(|id| msg["id"] == id)
    }
    pub(super) fn finish(&mut self, remote: &Remote, r: &Value) -> bool {
        self.pending = None;
        let snapshot = parse(remote, r).map_err(|_| ());
        let changed = self.result.as_ref() != Some(&snapshot);
        self.result = Some(snapshot);
        changed
    }
    pub(super) fn retry(&mut self) {
        if self.pending.is_none() {
            self.next = Some(Instant::now());
        }
    }
    pub(super) fn toggle(&mut self) {
        if matches!(self.result, Some(Err(()))) {
            self.retry()
        } else {
            self.expanded = !self.expanded;
        }
    }
    pub(super) fn badge(&self, header: &mut Vec<Value>) {
        let (count, tip) = match &self.result {
            Some(Ok((_, entries))) if !entries.is_empty() => {
                (entries.len().to_string(), t("incoming.title"))
            }
            Some(Err(())) => ("?".into(), t("incoming.retry")),
            _ => return,
        };
        header.push(json!({"type":"button","style":"chip","id":"incoming-count","text":format!("↓ {count}"),"tooltip":tip}));
    }
    pub(super) fn rows<'a>(&self, rows: &mut Vec<Value>, local: impl Iterator<Item = &'a str>) {
        let Some(Ok((rev, entries))) = &self.result else {
            return;
        };
        if entries.is_empty() {
            return;
        }
        let local: HashSet<_> = local.collect();
        let risk = entries.iter().any(|e| local.contains(e.path.as_str()));
        let arrow = if self.expanded { "▾" } else { "▸" };
        let warning = if risk { " ⚠" } else { "" };
        rows.push(json!({"type":"box","id":"incoming-fold","click":true,"children":[{"type":"text","spans":[{"text":format!("{arrow}  {} ({}){warning}",t("incoming.title"),entries.len()),"bold":true}]}]}));
        if !self.expanded {
            return;
        }
        if risk {
            rows.push(text(t("incoming.warning")));
        }
        for (i, chunk) in entries.chunks(5000).enumerate() {
            let items:Vec<_>=chunk.iter().map(|e|{
                let (parent,name)=e.path.rsplit_once('/').unwrap_or(("",&e.path));
                let warn=if local.contains(e.path.as_str()){"⚠ "}else{""};
                json!({"id":e.id,"text":format!("{warn}{}  {name}",e.code),"detail":parent,"file":name,"tooltip":format!("r{rev} · {}",e.path)})
            }).collect();
            rows.push(json!({"type":"tree","id":format!("incoming-tree-{i}"),"items":items,"selected":null}));
        }
    }
    pub(super) fn preview(
        &self,
        remote: &Remote,
        id: &str,
        missing: impl FnOnce(&str) -> Option<bool>,
    ) -> Result<()> {
        let Some(Ok((rev, entries))) = &self.result else {
            return Ok(());
        };
        let Some(entry) = entries.iter().find(|e| e.id == id) else {
            return Ok(());
        };
        let path = &entry.path;
        ensure!(path != "." && entry.code != 'P', t("script.regularFile"));
        let right = if missing(path).unwrap_or(entry.code == 'A') {
            json!({"text":"","title":path})
        } else {
            let meta = remote.metadata(std::iter::once(path.as_str()))?;
            ensure!(
                meta.get(path).is_some_and(|m| m.0 == 0x8000)
                    && meta.values().all(|m| matches!(m.0, 0x4000 | 0x8000)),
                t("script.regularFile")
            );
            remote.file(path)?
        };
        let content = if entry.code == 'D' {
            String::new()
        } else {
            // Resolve against the nearest versioned ancestor, including switched folders.
            let mut anchor = path.as_str();
            if entry.code == 'A' {
                let added: HashSet<_> = entries
                    .iter()
                    .filter(|e| e.code == 'A')
                    .map(|e| e.path.as_str())
                    .collect();
                while added.contains(anchor) {
                    anchor = anchor.rsplit_once('/').map_or("", |p| p.0);
                }
            }
            let target = if anchor.is_empty() {
                "./.@".into()
            } else {
                format!("./{anchor}@")
            };
            let url = String::from_utf8(remote.svn(
                &["info", "--show-item", "relative-url", "--", &target],
                None,
            )?)?;
            let base = percent_encoding::percent_decode_str(
                url.trim_end()
                    .strip_prefix("^/")
                    .context(t("panel.stale"))?,
            )
            .decode_utf8()?;
            let suffix = path[anchor.len()..].trim_start_matches('/');
            let full = format!(
                "/{base}{}{}",
                if base.is_empty() || suffix.is_empty() {
                    ""
                } else {
                    "/"
                },
                suffix
            );
            let target = svn::log::repository_target(&full, *rev)?;
            String::from_utf8(remote.snapshot(&rev.to_string(), &target)?)?
        };
        ensure!(
            !content.contains('\0') && content.len() < DIFF_LIMIT,
            t("remote.large")
        );
        let body = rpc_body(
            "winc/showDiff",
            json!({"id":"svn-incoming","title":path,"left":{"text":content,"title":format!("r{rev} · {path}")},"right":right}),
        );
        ensure!(body.len() <= DIFF_LIMIT, t("remote.large"));
        frame(body)
    }
}
