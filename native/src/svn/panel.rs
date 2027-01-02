//! The sidebar owns the last displayed snapshot and the pending approval.
//! SVN writes are serialized here, independently of window drawing.
use super::changes::{Scope, batches, tracked};
use super::log::Log;
use super::{Row, STAGED, Svn, child_text, decode, t, unquote};
use anyhow::{Context, Result, bail, ensure};
use roxmltree::Document;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

type Counts = (usize, usize);

#[derive(PartialEq)]
struct Stamp {
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    changed: (i64, i64),
    revision: String,
    code: String,
}

impl Stamp {
    fn new(meta: &fs::Metadata, revision: &str, code: &str) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            size: meta.len(),
            modified: meta.modified().ok()?,
            #[cfg(unix)]
            changed: (meta.ctime(), meta.ctime_nsec()),
            revision: revision.into(),
            code: code.into(),
        })
    }
}

pub struct Backend {
    svn: Svn,
    target: String,
    limit: usize,
    log: Log,
    rows: Vec<Row>,
    root_revision: String,
    cache: HashMap<String, (Stamp, Option<Counts>)>,
    remote_counts: HashMap<String, (String, Option<Counts>)>,
    pending_stats: Vec<String>,
    inflight: Option<(u64, Vec<String>)>,
    approval: Option<(Scope, String, String, u64)>,
    revert_approval: Option<(Row, u64)>,
    update_approval: Option<(Vec<Row>, u64)>,
}

impl Backend {
    pub fn new(svn: Svn, target: String, limit: usize) -> Self {
        Self {
            svn,
            target,
            limit,
            log: Log::default(),
            rows: Vec::new(),
            root_revision: String::new(),
            cache: HashMap::new(),
            remote_counts: Default::default(),
            pending_stats: Vec::new(),
            inflight: None,
            approval: None,
            revert_approval: None,
            update_approval: None,
        }
    }

    pub fn handle(&mut self, request: Value, cancel: &AtomicBool) -> Result<Value> {
        let op = request["op"].as_str().unwrap();
        let svn = &self.svn;
        match op {
            "info" => return svn.report(),
            "log" => {
                return self
                    .log
                    .page(svn, &self.target, self.limit, &request, cancel);
            }
            "diff" => return self.log.diff(svn, &request),
            "refresh" => {
                if request["force"] == true {
                    self.cache.clear();
                }
            }
            "set" => {
                let rows: Vec<Row> = serde_json::from_value(request["rows"].clone())?;
                svn.set_checked(&rows, request["checked"].as_bool().unwrap())?;
            }
            "prepare-update" if svn.remote.is_some() => {
                self.update_approval = None;
                let rows = svn.changes(".")?;
                let scope = rows
                    .iter()
                    .map(|(p, c, _)| (p.clone(), c.clone()))
                    .collect();
                let stamp = svn.review_stamp(&scope)?;
                self.update_approval = Some((rows, stamp));
                return Ok(Value::Null);
            }
            "update" if svn.remote.is_some() => {
                let (rows, stamp) = self.update_approval.take().context(t("panel.stale"))?;
                ensure!(rows == svn.changes(".")?, t("panel.stale"));
                let scope = rows
                    .iter()
                    .map(|(p, c, _)| (p.clone(), c.clone()))
                    .collect();
                ensure!(stamp == svn.review_stamp(&scope)?, t("panel.stale"));
                svn.run(&[
                    "update",
                    "--accept",
                    "postpone",
                    "--ignore-externals",
                    "--",
                    ".",
                ])?;
            }
            "folder" => svn.add_folder(&serde_json::from_value(request["row"].clone())?)?,
            "prepare-revert" | "revert" => {
                let row: Row = serde_json::from_value(request["row"].clone())?;
                let name = svn.local_path(&row.0)?;
                if let Some(r) = &svn.remote {
                    r.validate_targets(std::iter::once((name.as_str(), row.1.as_str())))?;
                }
                ensure!(svn.change(&name)?.as_ref() == Some(&row), t("panel.stale"));
                let scope = vec![(name.clone(), row.1.clone())];
                if op == "prepare-revert" {
                    self.revert_approval = None;
                    self.revert_approval = Some((row, svn.review_stamp(&scope)?));
                    return Ok(Value::Null);
                }
                let (approved, stamp) = self.revert_approval.take().context(t("panel.stale"))?;
                ensure!(
                    approved == row && stamp == svn.review_stamp(&scope)?,
                    t("panel.stale")
                );
                svn.revert(&name)?;
            }
            "prepare" | "preview" => {
                self.approval = None;
                let selection = request["scope"].as_str().unwrap_or("staged");
                let scope = svn.scope(selection, &self.rows)?;
                ensure!(
                    scope == svn.scope(selection, &svn.changes(".")?)?,
                    t("panel.stale")
                );
                if op == "preview" {
                    let paths: Vec<_> = scope.into_iter().map(|r| r.0).collect();
                    return Ok(decode(&svn.diffs(&paths, false)?).into());
                }
                let message = request["message"].as_str().unwrap();
                ensure!(!message.trim().is_empty(), t("message.empty"));
                let reply = json!(scope);
                let stamp = svn.review_stamp(&scope)?;
                self.approval = Some((scope, message.into(), selection.into(), stamp));
                return Ok(reply);
            }
            "commit" => {
                // Consume the confirmation once, even if another client changed
                // the WC while the user was reading the list of paths.
                let (approved, message, selection, stamp) =
                    self.approval.take().context(t("panel.stale"))?;
                ensure!(
                    approved == svn.scope(&selection, &svn.changes(".")?)?,
                    t("panel.stale")
                );
                ensure!(stamp == svn.review_stamp(&approved)?, t("panel.stale"));
                return Ok(decode(&svn.commit(approved, &message)?).trim().into());
            }
            _ => bail!(t("script.unknownAction")),
        }
        self.approval = None;
        self.revert_approval = None;
        self.update_approval = None;
        self.refresh()
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn has_stats(&self) -> bool {
        self.inflight.is_none() && !self.pending_stats.is_empty()
    }

    // A batch runs only when the event queue is idle. Never replace the
    // displayed rows or touch approval state when statistics arrive.
    pub fn start_stats(&mut self) {
        let n = batches(&self.pending_stats)
            .next()
            .map_or(0, |b| b.len().min(100));
        let names: Vec<_> = self.pending_stats.drain(..n).collect();
        if let Some(remote) = &self.svn.remote
            && let Ok(id) = remote.request_stats(&names)
        {
            self.inflight = Some((id, names));
        } else {
            for n in names {
                self.remote_counts.remove(&n);
            }
        }
    }

    pub fn finish_stats(&mut self, msg: &Value) -> HashMap<String, Counts> {
        let mut result = HashMap::new();
        if !self
            .inflight
            .as_ref()
            .is_some_and(|(id, _)| msg["id"] == *id)
        {
            return result;
        }
        let (_, names) = self.inflight.take().unwrap();
        let r = &msg["result"];
        // Only the ASCII hunk markers are used. Never display lossy source text.
        if r["code"] == 0
            && r["timedOut"] != true
            && r["stdoutTruncated"] != true
            && r["stderrTruncated"] != true
            && let Some(patch) = r["stdout"].as_str()
        {
            let counts: HashMap<_, _> = patch_counts(patch.as_bytes())
                .into_iter()
                .map(|(p, c)| (p.replace('\\', "/"), c))
                .collect();
            for name in names {
                let value = counts.get(&name).copied();
                if let Some(entry) = self.remote_counts.get_mut(&name) {
                    entry.1 = value;
                }
                if let Some(c) = value {
                    result.insert(name, c);
                }
            }
        } else {
            for name in names {
                self.remote_counts.remove(&name);
            }
        }
        result
    }

    fn refresh(&mut self) -> Result<Value> {
        self.snapshot(None, None)
    }

    pub fn scanned(&mut self, xml: &str) -> Result<Value> {
        self.snapshot(None, Some(xml))
    }

    pub fn saved(&mut self, path: &str) -> Result<Value> {
        ensure!(
            self.svn.remote.is_some() && path != "." && !self.root_revision.is_empty(),
            t("panel.stale")
        );
        self.snapshot(Some(path), None)
    }

    fn snapshot(&mut self, single: Option<&str>, status: Option<&str>) -> Result<Value> {
        let svn = &self.svn;
        let mut revisions = HashMap::new();
        let mut details = HashMap::new();
        let mut rows = if let Some(xml) = status {
            svn.parse_status_detailed(xml, &mut revisions, &mut details)?
        } else {
            svn.changes_detailed(single.unwrap_or("."), &mut revisions, &mut details)?
        };
        let mut old_counts = HashMap::new();
        let mut location = String::new();
        if let Some(name) = single {
            ensure!(rows.iter().all(|row| row.0 == name), t("panel.stale"));
            // Preserve unrelated results from the same in-flight batch.
            if let Some((_, names)) = &mut self.inflight {
                names.retain(|n| n != name);
            }
            self.pending_stats.retain(|n| n != name);
            self.remote_counts.remove(name);
        } else {
            if let Some((_, names)) = self.inflight.take() {
                self.pending_stats.extend(names);
            }
            for name in self.pending_stats.drain(..) {
                self.remote_counts.remove(&name);
            }
            let xml = svn.xml(&["info", "--xml", "--", "."])?;
            let info = Document::parse(&xml)?;
            let entry = info
                .descendants()
                .find(|n| n.has_tag_name("entry"))
                .context("Missing SVN info entry")?;
            let revision = entry.attribute("revision").unwrap_or("?");
            let url = child_text(entry, "relative-url");
            location = format!(
                "{}  ·  {} r{revision}",
                unquote(url)?,
                t("panel.root-revision")
            );
            self.root_revision = revision.into();
            old_counts = std::mem::take(&mut self.remote_counts);
        }
        let revision = self.root_revision.as_str();
        rows.sort_by_cached_key(|(path, code, _)| (code == "?", path.to_lowercase()));
        let mut kinds = Vec::new();
        let mut counts = HashMap::new();
        let mut stamps = Vec::new();
        let mut changed = Vec::new();
        let remote_meta = if let Some(r) = &svn.remote {
            let names = rows
                .iter()
                .filter(|row| !matches!(row.1.as_str(), "!" | "D" | "~"))
                .map(|row| row.0.as_str());
            Some(r.metadata(names)?)
        } else {
            None
        };
        for (name, code, _) in &rows {
            if let Some(meta) = &remote_meta {
                let (mode, size) = meta.get(name).map(|m| (m.0, m.1)).unwrap_or_default();
                let file = mode == 0x8000
                    || (matches!(code.as_str(), "!" | "D") && svn.item("kind", name)? == "file");
                kinds.push((file, mode == 0x4000));
                if file && tracked(code) && size <= 2 * 1024 * 1024 {
                    if let (Some(m), Some(rev)) = (meta.get(name), revisions.get(name)) {
                        let stamp = format!("{code}:{revision}:{rev}:{size}:{}", m.2);
                        if let Some((old, value)) = old_counts.remove(name)
                            && old == stamp
                        {
                            if let Some(c) = value {
                                counts.insert(name.clone(), c);
                            }
                            self.remote_counts.insert(name.clone(), (stamp, value));
                            continue;
                        }
                        self.remote_counts.insert(name.clone(), (stamp, None));
                    }
                    self.pending_stats.push(name.clone())
                }
                continue;
            }
            let path = svn.root.join(name);
            let meta = match path.symlink_metadata() {
                Ok(meta) => Some(meta),
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            let file = match &meta {
                Some(m) => m.is_file(),
                None => matches!(code.as_str(), "D" | "!") && svn.item("kind", name)? == "file",
            };
            kinds.push((file, meta.as_ref().is_some_and(fs::Metadata::is_dir)));
            if !file
                || (!tracked(code) && code != "?")
                || meta.as_ref().is_some_and(|m| m.len() > 2 * 1024 * 1024)
            {
                continue;
            }
            if let Some(stamp) = meta.as_ref().and_then(|m| Stamp::new(m, revision, code)) {
                let cached = self.cache.get(name).filter(|(old, _)| *old == stamp);
                stamps.push((name.clone(), stamp));
                if let Some((_, value)) = cached {
                    if let Some(count) = value {
                        counts.insert(name.clone(), *count);
                    }
                    continue;
                }
            }
            if code == "?" {
                if let Ok(bytes) = fs::read(path)
                    && !bytes.contains(&0)
                {
                    let lines = bytes.split_inclusive(|b| *b == b'\n').count();
                    counts.insert(name.clone(), (lines, 0));
                }
            } else {
                changed.push(name.clone());
            }
        }
        for batch in batches(&changed) {
            // Statistics are optional. A native client may reject a filename.
            if let Ok(patch) = svn.diffs(batch, true) {
                for (mut name, count) in patch_counts(&patch) {
                    if svn.remote.is_some() {
                        name = name.replace('\\', "/")
                    }
                    counts.insert(name, count);
                }
            }
        }
        self.cache = stamps
            .into_iter()
            .map(|(key, stamp)| {
                let count = counts.get(&key).copied();
                (key, (stamp, count))
            })
            .collect();
        let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
        for (row, (file, folder)) in rows.iter().zip(kinds) {
            let (name, code, group) = row;
            let title = if code == "C" {
                t("panel.conflicts").into()
            } else if !group.is_empty() && group != STAGED {
                t("script.changelist").replace("{name}", group)
            } else if code == "?" {
                t("panel.untracked").into()
            } else {
                t("panel.changes").into()
            };
            let index = groups.iter().position(|g| g.0 == title).unwrap_or_else(|| {
                groups.push((title, Vec::new()));
                groups.len() - 1
            });
            let checkable = file
                && (group == STAGED
                    || (group.is_empty() && (tracked(code) || matches!(code.as_str(), "?" | "!"))));
            let (conflict, props) = details.get(name).cloned().unwrap_or_default();
            groups[index].1.push(json!({"row":row, "file":file, "folder":folder, "checkable":checkable, "counts":counts.get(name),"conflict":conflict,"props":props}));
        }
        if let Some(name) = single {
            self.rows.retain(|r| r.0 != name);
            self.rows.extend(rows);
            self.rows
                .sort_by_cached_key(|(path, code, _)| (code == "?", path.to_lowercase()));
        } else {
            self.rows = rows;
        }
        let groups: Vec<_> = groups
            .into_iter()
            .map(|(title, files)| json!({"title":title,"files":files}))
            .collect();
        Ok(json!({"location":location,"groups":groups}))
    }
}

/// Only count hunk bodies. A changed line can itself start with +++ or ---.
pub(super) fn patch_counts(patch: &[u8]) -> HashMap<String, Counts> {
    let mut counts = HashMap::new();
    let mut header = None;
    let mut hunk = false;
    for line in patch.split(|b| *b == b'\n') {
        if line.starts_with(b"@@ ") {
            hunk = header.is_some();
        } else if hunk && matches!(line.first(), Some(b'+' | b'-')) {
            let path: &String = header.as_ref().unwrap();
            let count = counts.entry(path.clone()).or_insert((0, 0));
            if line[0] == b'+' {
                count.0 += 1;
            } else {
                count.1 += 1;
            }
        } else if let Some(rest) = line.strip_prefix(b"--- ") {
            let name = decode(rest.split(|b| *b == b'\t').next().unwrap());
            let path: PathBuf = Path::new(&name).components().collect();
            header = Some(path.to_string_lossy().into_owned());
        } else if !matches!(line.first(), Some(b' ' | b'\\')) {
            hunk = false;
            if !line.starts_with(b"+++ ") {
                header = None;
            }
        }
    }
    counts
}
