//! Revision-bound optional editor marks and explicit UTF-8 saved-buffer undo.
use super::*;
use similar::{DiffTag, TextDiff};
use std::{collections::HashMap, path::Path};

const MAX_TEXT: usize = 128 * 1024;
const MAX_LINES: usize = 5000;

#[derive(Default)]
pub(super) struct EditorOps {
    line_supported: bool,
    enabled: bool,
    revert_supported: bool,
    documents: HashMap<u64, Document>,
}

struct Document {
    place: Value,
    revision: u64,
    marked: bool,
}

fn has(caps: &Value, list: &str, method: &str) -> bool {
    caps[list]
        .as_array()
        .is_some_and(|a| a.iter().any(|s| s == method))
}

// Refuse uncertain decoding and mixed newline style, and bound pathological diffs.
fn strict(text: &str) -> Result<String> {
    ensure!(
        text.len() <= MAX_TEXT
            && text.lines().count() <= MAX_LINES
            && !text.contains(['\u{feff}', '\u{fffd}', '\0']),
        t("script.utf8Only")
    );
    let normalized = text.replace("\r\n", "\n");
    ensure!(
        !normalized.contains('\r')
            && (!text.contains("\r\n")
                || text.matches('\n').count() == text.matches("\r\n").count()),
        t("script.utf8Only")
    );
    Ok(normalized)
}

fn target(svn: &Svn, root: &Path, place: &Value) -> Result<(String, Value)> {
    let (path, reference) = if let Some(remote) = &svn.remote {
        ensure!(
            place["remote"]["host"] == remote.host,
            t("script.outsideProject")
        );
        let path = remote.relative(
            place["remote"]["path"]
                .as_str()
                .context(t("script.outsideProject"))?,
        )?;
        (path.clone(), remote.file(&path)?)
    } else {
        ensure!(place["remote"].is_null(), t("script.outsideProject"));
        let path = svn.local_path(place["path"].as_str().context(t("script.outsideProject"))?)?;
        (path.clone(), json!({"path":root.join(&path)}))
    };
    ensure!(path != ".", t("script.outsideProject"));
    Ok((path, reference))
}

fn regular(svn: &Svn, root: &Path, path: &str) -> Result<()> {
    if let Some(r) = &svn.remote {
        let meta = r.metadata(std::iter::once(path))?;
        ensure!(
            meta.get(path)
                .is_some_and(|m| m.0 == 0x8000 && m.1 <= MAX_TEXT as u64),
            t("script.utf8Only")
        );
    } else {
        let file = root.join(path);
        ensure!(
            !file
                .ancestors()
                .any(|p| p.join(".git").symlink_metadata().is_ok()),
            t("script.outsideProject")
        );
        let meta = std::fs::symlink_metadata(file)?;
        ensure!(
            meta.is_file() && meta.len() <= MAX_TEXT as u64,
            t("script.utf8Only")
        );
    }
    Ok(())
}
fn disk(epoch: u64, reference: &Value) -> Result<String> {
    let reply = remote::host_request(epoch, "winc/readFile", reference.clone())?;
    strict(reply["text"].as_str().context(t("script.utf8Only"))?)
}
/// Explicit action's active editor must still be the saved UTF-8 working file.
pub(super) fn saved_editor_text(epoch: u64, reference: &Value) -> Result<(Value, String)> {
    let editor = remote::host_request(epoch, "winc/getEditor", json!({"text":true}))?;
    let actual = if editor["remote"].is_null() {
        json!({"path":editor["path"]})
    } else {
        json!({"remote":editor["remote"]})
    };
    ensure!(
        actual == *reference && editor["modified"] == false && editor["readOnly"] == false,
        t("panel.stale")
    );
    let current = strict(editor["text"].as_str().context(t("script.utf8Only"))?)?;
    ensure!(disk(epoch, reference)? == current, t("panel.stale"));
    Ok((editor, current))
}
fn announce(id: u64, revision: u64, marks: Vec<Value>) -> Result<()> {
    send(
        "winc/setLineMarks",
        json!({"document":id,"revision":revision,"marks":marks}),
    )
}

fn marks(base: &str, current: &str) -> Vec<Value> {
    let old: Vec<_> = base.split_inclusive('\n').collect();
    let new: Vec<_> = current.split_inclusive('\n').collect();
    TextDiff::from_slices(&old, &new)
        .ops()
        .iter()
        .filter_map(|op| {
            let range = op.new_range();
            let kind = match op.tag() {
                DiffTag::Equal => return None,
                DiffTag::Delete => "deleted",
                DiffTag::Insert => "added",
                DiffTag::Replace => "modified",
            };
            Some(if range.is_empty() {
                json!({"kind":kind,"start":range.start+1})
            } else {
                json!({"kind":kind,"start":range.start+1,"end":range.end})
            })
        })
        .collect()
}

fn replacement(base: &str, current: &str, line: usize) -> Result<Value> {
    // Host positions count Unicode chars; calculate minimum contiguous edit
    // from the affected line hunk, preserving terminal newline semantics.
    let old: Vec<_> = base.split_inclusive('\n').collect();
    let new: Vec<_> = current.split_inclusive('\n').collect();
    let cursor = line.checked_sub(1).context(t("script.noChange"))?;
    let position = |n: usize| {
        if n < new.len() || current.ends_with('\n') || n == 0 {
            json!({"line":n+1,"column":1})
        } else {
            json!({"line":n,"column":new[n-1].chars().count()+1})
        }
    };
    let diff = TextDiff::from_slices(&old, &new);
    for op in diff.ops() {
        let r = op.new_range();
        if op.tag() == DiffTag::Equal {
            continue;
        }
        if r.contains(&cursor)
            || (r.is_empty() && cursor == r.start.min(current.matches('\n').count()))
        {
            let text = old[op.old_range()].concat();
            return Ok(json!({"start":position(r.start),"end":position(r.end),"text":text}));
        }
    }
    anyhow::bail!(t("script.noChange"))
}

impl EditorOps {
    pub fn initialize(&mut self, p: &Value) {
        let caps = &p["capabilities"];
        self.line_supported = has(caps, "notifications", "winc/setLineMarks")
            && has(caps, "events", "winc/documentOpened")
            && has(caps, "requests", "winc/readFile");
        self.enabled = p["settings"]["lineMarks"] == true;
        self.revert_supported = has(caps, "requests", "winc/readFile")
            && has(caps, "requests", "winc/getEditor")
            && has(caps, "requests", "winc/applyEdit")
            && has(caps, "requests", "winc/showPick");
    }
    pub fn active(&self) -> bool {
        self.enabled && self.line_supported
    }
    pub fn invalidate_marks(&mut self) -> Result<()> {
        for (id, doc) in &mut self.documents {
            if doc.marked {
                announce(*id, doc.revision, vec![])?;
                doc.marked = false;
            }
        }
        Ok(())
    }
    pub fn settings(&mut self, p: &Value) -> Result<()> {
        self.enabled = p["settings"]["lineMarks"] == true;
        if !self.enabled {
            self.clear()?;
        }
        Ok(())
    }
    pub fn clear(&mut self) -> Result<()> {
        for (id, doc) in self.documents.drain() {
            if doc.marked {
                announce(id, doc.revision, vec![])?;
            }
        }
        Ok(())
    }
    pub fn handle_document_event(
        &mut self,
        method: &str,
        p: &Value,
        svn: &Svn,
        root: &Path,
        epoch: u64,
    ) -> Result<()> {
        if !self.line_supported || !self.enabled {
            return Ok(());
        }
        let Some(id) = p["document"].as_u64() else {
            return Ok(());
        };
        if method == "winc/documentClosed" {
            self.documents.remove(&id);
            return Ok(());
        }
        let Some(revision) = p["revision"].as_u64() else {
            return Ok(());
        };
        if method == "winc/documentOpened" {
            let Ok((_, place)) = target(svn, root, p) else {
                return Ok(());
            };
            self.documents.insert(
                id,
                Document {
                    place,
                    revision,
                    marked: false,
                },
            );
        }
        let Some(doc) = self.documents.get_mut(&id) else {
            return Ok(());
        };
        if revision < doc.revision {
            return Ok(());
        }
        let was_marked = doc.marked;
        doc.revision = revision;
        // Never mask Winc's unsaved-change markers. Recompute only on
        // opening an explicitly clean buffer or saving it, never per key.
        if method == "winc/documentChanged" {
            if was_marked {
                announce(id, revision, vec![])?;
                doc.marked = false;
            }
            return Ok(());
        }
        if method == "winc/documentOpened" && p["modified"] != false {
            return Ok(());
        }
        if !matches!(method, "winc/documentOpened" | "winc/documentSaved") {
            return Ok(());
        }
        let place = doc.place.clone();
        let compute = || -> Result<Vec<Value>> {
            let (name, reference) = target(svn, root, &place)?;
            regular(svn, root, &name)?;
            let current = disk(epoch, &reference)?;
            if method == "winc/documentOpened" {
                ensure!(
                    strict(p["text"].as_str().context(t("script.utf8Only"))?)? == current,
                    t("panel.stale")
                );
            }
            let base = strict(&svn.raw_base_utf8(&name)?)?;
            Ok(marks(&base, &current))
        };
        let result = compute().unwrap_or_default();
        if was_marked || !result.is_empty() {
            doc.marked = !result.is_empty();
            announce(id, revision, result)?;
        }
        Ok(())
    }
    pub fn revert_hunk(
        &mut self,
        svn: &Svn,
        root: &Path,
        epoch: u64,
        context: &Value,
    ) -> Result<()> {
        ensure!(self.revert_supported, t("script.utf8Only"));
        let (name, reference) = target(svn, root, context)?;
        regular(svn, root, &name)?;
        let editor = remote::host_request(epoch, "winc/getEditor", json!({"text":true}))?;
        let (active, active_ref) = target(svn, root, &editor)?;
        ensure!(
            name == active
                && reference == active_ref
                && editor["modified"] == false
                && editor["readOnly"] == false,
            t("panel.stale")
        );
        let id = editor["document"].as_u64().context(t("panel.stale"))?;
        let revision = editor["revision"].as_u64().context(t("panel.stale"))?;
        let selections = editor["selections"]
            .as_array()
            .filter(|s| s.len() == 1)
            .context(t("panel.stale"))?;
        ensure!(
            selections[0]["start"] == selections[0]["end"],
            t("panel.stale")
        );
        let line = selections[0]["start"]["line"]
            .as_u64()
            .context(t("panel.stale"))? as usize;
        let current = strict(editor["text"].as_str().context(t("script.utf8Only"))?)?;
        ensure!(disk(epoch, &reference)? == current, t("panel.stale"));
        let base = strict(&svn.raw_base_utf8(&name)?)?;
        let edit = replacement(&base, &current, line)?;
        let decision = remote::host_request(
            epoch,
            "winc/showPick",
            json!({
                "title":format!("{} · {}:{}",t("confirm.rollback"),name,line),
                "items":[{"label":t("sidebar.confirm")},{"label":t("panel.cancel")}]
            }),
        )?;
        if decision["index"].as_u64() != Some(0) {
            return Ok(());
        }
        let (fresh, fresh_text) = saved_editor_text(epoch, &reference)?;
        ensure!(
            fresh["document"] == id
                && fresh["revision"] == revision
                && fresh["selections"] == editor["selections"]
                && fresh_text == current,
            t("panel.stale")
        );
        // Recheck both saved source and BASE just before submitting the
        // revision-bound edit; host will reject a changed buffer.
        regular(svn, root, &name)?;
        ensure!(
            disk(epoch, &reference)? == current && strict(&svn.raw_base_utf8(&name)?)? == base,
            t("panel.stale")
        );
        let result = remote::host_request(
            epoch,
            "winc/applyEdit",
            json!({"document":id,"revision":revision,"edits":[edit]}),
        )?;
        ensure!(result["applied"] == true, t("panel.stale"));
        if let Some(doc) = self.documents.get_mut(&id) {
            if doc.marked {
                announce(id, revision, vec![])?;
                doc.marked = false;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_text_rejects_uncertain_encoding() {
        assert_eq!(strict("a\r\nb\r\n").unwrap(), "a\nb\n");
        for s in ["\u{feff}x", "\u{fffd}", "a\0b", "a\r\nb\n", "a\rb"] {
            assert!(strict(s).is_err())
        }
    }
    #[test]
    fn mark_and_hunk_ranges_use_lines() {
        let base = "一\ntwo\nend\n";
        let current = "一\nchanged\nend\n";
        assert_eq!(
            marks(base, current),
            vec![json!({"kind":"modified","start":2,"end":2})]
        );
        assert_eq!(
            replacement(base, current, 2).unwrap(),
            json!({"start":{"line":2,"column":1},"end":{"line":3,"column":1},"text":"two\n"})
        );
        assert!(replacement(base, current, 1).is_err());
    }
}
