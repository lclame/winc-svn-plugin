//! Opt-in SVN marks for the host's file tree and tabs. A snapshot belongs to one WC.
use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Marks {
    pub supported: bool,
    pub enabled: bool,
    pub show_page: bool,
    pub native_menus: bool,
    pub multi_tree: bool,
    pub tree_limit: usize,
    pub tree_depth: usize,
    removal: bool,
    per_message: usize,
    limit: usize,
    sent: BTreeMap<String, Value>,
}

fn has(names: &Value, name: &str) -> bool {
    names
        .as_array()
        .is_some_and(|ns| ns.iter().any(|n| n == name))
}

impl Marks {
    pub fn initialize(&mut self, params: &Value) {
        let caps = &params["capabilities"];
        self.supported = has(&caps["notifications"], "winc/setFileMarks");
        self.show_page = has(&caps["requests"], "winc/showPage");
        self.native_menus = has(&caps["events"], "winc/nodeMenu")
            && caps["nodeProperties"]["tree"]
                .as_array()
                .is_some_and(|p| p.iter().any(|v| v == "items.menu"));
        self.multi_tree = self.native_menus
            && caps["revision"].as_u64().unwrap_or(0) >= 49
            && caps["nodeProperties"]["tree"].as_array().is_some_and(|p| {
                p.iter().any(|v| v == "selected") && p.iter().any(|v| v == "items.items")
            });
        self.tree_limit = caps["limits"]["treeItems"]
            .as_u64()
            .unwrap_or(5000)
            .clamp(1, 5000) as usize;
        self.tree_depth = caps["limits"]["treeDepth"]
            .as_u64()
            .unwrap_or(16)
            .clamp(2, 32) as usize;
        self.removal = caps["fileMarkRemoval"] == true;
        self.per_message = caps["limits"]["marks"]
            .as_u64()
            .unwrap_or(1000)
            .clamp(1, 1000) as usize;
        self.limit = caps["limits"]["fileMarks"]
            .as_u64()
            .unwrap_or(10_000)
            .min(100_000) as usize;
        self.enabled = params["settings"]["explorerMarks"] == true;
    }

    pub fn active(&self) -> bool {
        self.supported && self.enabled
    }

    pub fn clear(&mut self) -> Result<()> {
        if !self.sent.is_empty() && self.supported {
            send("winc/setFileMarks", json!({"replace":true,"marks":[]}))?;
        }
        self.sent.clear();
        Ok(())
    }

    pub fn publish(&mut self, svn: &Svn, root: &std::path::Path, rows: &[svn::Row]) -> Result<()> {
        if !self.active() {
            return self.clear();
        }
        let mut next = BTreeMap::new();
        for (name, code, _) in rows {
            let kind = match code.as_str() {
                "M" | "R" => "modified", // SVN replacement is not a Git rename.
                "A" => "added",
                "D" | "!" => "deleted",
                "C" | "~" => "conflict",
                "?" => "untracked",
                _ => continue,
            };
            let Ok(path) = svn.local_path(name) else {
                continue;
            };
            if path == "."
                || path
                    .split(['/', '\\'])
                    .any(|p| p.eq_ignore_ascii_case(".git"))
            {
                continue;
            }
            let mut mark = if let Some(remote) = &svn.remote {
                remote.file(&path)?
            } else {
                let file = root.join(&path);
                // Do not override the native Git marks in a detected overlapping WC.
                if file
                    .parent()
                    .into_iter()
                    .flat_map(|p| p.ancestors())
                    .any(|parent| parent.join(".git").symlink_metadata().is_ok())
                    || file.join(".git").symlink_metadata().is_ok()
                {
                    continue;
                }
                json!({"path":file})
            };
            mark["kind"] = json!(kind);
            // Leave ample room for JSON escaping and host protocol framing.
            if mark.to_string().len() > 16 * 1024 {
                continue;
            }
            next.insert(path, mark);
        }
        if next.len() > self.limit {
            // Never present a silently incomplete set when the host cannot hold it.
            return self.clear();
        }
        if next == self.sent {
            return Ok(());
        }
        if self.removal && !self.sent.is_empty() {
            let mut delta: Vec<_> = next
                .iter()
                .filter(|(name, mark)| self.sent.get(*name) != Some(*mark))
                .map(|(_, mark)| mark.clone())
                .collect();
            delta.extend(
                self.sent
                    .iter()
                    .filter(|(name, _)| !next.contains_key(*name))
                    .map(|(_, mark)| {
                        let mut removed = mark.clone();
                        removed["kind"] = Value::Null;
                        removed
                    }),
            );
            self.emit(delta, false)?;
        } else {
            self.emit(next.values().cloned().collect(), true)?;
        }
        self.sent = next;
        Ok(())
    }

    fn emit(&self, marks: Vec<Value>, replace: bool) -> Result<()> {
        if marks.is_empty() {
            return send("winc/setFileMarks", json!({"replace":replace,"marks":[]}));
        }
        // Chunk by encoded size as well as the advertised count.
        let mut at = 0;
        while at < marks.len() {
            let mut end = at;
            let mut bytes = 0;
            while end < marks.len() && end - at < self.per_message {
                bytes += marks[end].to_string().len() + 1;
                if bytes > DIFF_LIMIT / 2 && end > at {
                    break;
                }
                end += 1;
            }
            send(
                "winc/setFileMarks",
                json!({"replace":replace && at == 0,"marks":marks[at..end]}),
            )?;
            at = end;
        }
        Ok(())
    }
}
