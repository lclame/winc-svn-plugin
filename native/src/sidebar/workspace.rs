//! Discover local working copies without following links out of the open folder.
use super::*;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

#[derive(Default)]
pub(super) struct Workspace {
    pub folder: PathBuf,
    roots: Vec<PathBuf>,
    drafts: HashMap<PathBuf, String>,
}

fn is_root(path: &Path) -> bool {
    let admin = path.join(".svn");
    !admin.is_symlink()
        && admin
            .join("wc.db")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
}

fn discover(folder: &Path) -> Vec<PathBuf> {
    if !folder.is_absolute() || !folder.is_dir() {
        return vec![];
    }
    // Stay within the opened subtree, even when the administrative directory is above it.
    if is_root(folder)
        || (folder.ancestors().skip(1).any(is_root)
            && Svn::new(folder.to_owned()).is_versioned_dir())
    {
        return vec![folder.to_owned()];
    }
    let mut roots = Vec::new();
    let mut dirs = vec![folder.to_owned()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|kind| kind.is_dir())
                || entry.file_name() == ".svn"
                || entry.file_name() == ".git"
            {
                continue;
            }
            let child = entry.path();
            if is_root(&child) {
                roots.push(child);
            } else {
                dirs.push(child);
            }
        }
    }
    roots.sort();
    roots
}

impl Workspace {
    pub(super) fn needs_scan(&self, p: &Value) -> bool {
        p["rescan"] == true
            || p["files"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|file| file["path"].as_str())
                .map(Path::new)
                .any(|path| {
                    path.ends_with(".svn")
                        || path.ends_with(".svn/wc.db")
                        || self.roots.iter().any(|root| root.starts_with(path))
                        || (!self.roots.iter().any(|root| path.starts_with(root)) && path.is_dir())
                })
    }
}

impl Sidebar {
    pub(super) fn discover(&mut self) -> bool {
        let roots = discover(&self.workspace.folder);
        if roots == self.workspace.roots {
            return false;
        }
        self.workspace.roots = roots;
        let index = match self.workspace.roots.as_slice() {
            [_] => Some(0),
            roots => roots.iter().position(|p| p == &self.root),
        };
        self.select_root(index);
        true
    }

    fn select_root(&mut self, index: Option<usize>) {
        let root = index
            .map(|i| self.workspace.roots[i].clone())
            .unwrap_or_default();
        if self.root == root {
            return;
        }
        if !self.stage.message.is_empty() {
            self.workspace
                .drafts
                .insert(self.root.clone(), std::mem::take(&mut self.stage.message));
        }
        let _ = self.marks.clear();
        let _ = self.editor_ops.clear();
        self.root = root;
        self.stage = staging::Stage::default();
        self.stage.message = self.workspace.drafts.remove(&self.root).unwrap_or_default();
        self.logs = Default::default();
        self.preview = None;
        self.info = Value::Null;
        self.error.clear();
        self.backend =
            index.map(|_| Backend::new(Svn::new(self.root.clone()), ".".into(), self.limit));
    }

    pub(super) fn choose_root(&mut self, value: &Value) -> Result<()> {
        let index = value
            .as_u64()
            .filter(|i| *i < self.workspace.roots.len() as u64)
            .context(t("sidebar.noProject"))?;
        self.select_root(Some(index as usize));
        self.show(self.tab, None)
    }

    pub(super) fn root_picker(&self, nodes: &mut Vec<Value>) {
        let roots = &self.workspace.roots;
        let relative = |root: &PathBuf| {
            root.strip_prefix(&self.workspace.folder)
                .unwrap()
                .display()
                .to_string()
        };
        match roots.as_slice() {
            [] => nodes.push(text(t("sidebar.noProject"))),
            [only] if *only == self.workspace.folder => {}
            [only] => nodes.push(json!({"type":"text","text":relative(only),"muted":true})),
            _ => nodes.push(json!({
                "type":"select","id":"working-copy","label":t("sidebar.workingCopy"),
                "options":roots.iter().map(relative).collect::<Vec<_>>(),
                "value":roots.iter().position(|p|p==&self.root),
            })),
        }
    }
}
