use super::{Svn, peg, t, unquote};
use anyhow::{Context, Result, bail, ensure};
use roxmltree::Document;
use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const STAGED: &str = "winc-staged";
/// Relative path, SVN status code, changelist name.
pub type Row = (String, String, String);
pub(super) type Scope = Vec<(String, String)>;

pub fn tracked(code: &str) -> bool {
    matches!(code, "M" | "A" | "D" | "R")
}

pub(super) fn batches(names: &[String]) -> impl Iterator<Item = &[String]> {
    // Leave room for quoting, peg markers and the executable path on Windows.
    let mut rest = names;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let mut size = 0;
        let mut n = 0;
        for name in rest {
            size += name.len() + 6;
            if n > 0 && size > 10_000 {
                break;
            }
            n += 1;
        }
        let (batch, remaining) = rest.split_at(n);
        rest = remaining;
        Some(batch)
    })
}

fn normalized(name: &str) -> String {
    let path: PathBuf = Path::new(name)
        .components()
        .filter(|c| *c != std::path::Component::CurDir)
        .collect();
    if path.as_os_str().is_empty() {
        ".".into()
    } else {
        path.to_string_lossy().into_owned()
    }
}

impl Svn {
    pub(super) fn changes(&self, target: &str) -> Result<Vec<Row>> {
        self.changes_with_revisions(target, &mut Default::default())
    }

    pub(super) fn changes_with_revisions(
        &self,
        target: &str,
        revisions: &mut std::collections::HashMap<String, String>,
    ) -> Result<Vec<Row>> {
        let depth = if target == "." { "infinity" } else { "empty" };
        let xml = self.xml(&[
            "status",
            "--xml",
            "--ignore-externals",
            "--depth",
            depth,
            "--",
            &peg(target),
        ])?;
        self.parse_status(&xml, revisions)
    }

    pub(super) fn parse_status(
        &self,
        xml: &str,
        revisions: &mut std::collections::HashMap<String, String>,
    ) -> Result<Vec<Row>> {
        let document = Document::parse(xml)?;
        let mut rows = Vec::new();
        for group in document
            .root_element()
            .children()
            .filter(|n| n.is_element())
        {
            let listing = group.attribute("name").unwrap_or_default();
            for entry in group.children().filter(|n| n.has_tag_name("entry")) {
                let wc = entry
                    .children()
                    .find(|n| n.has_tag_name("wc-status"))
                    .context("Missing wc-status")?;
                let code = if wc.attribute("tree-conflicted") == Some("true")
                    || wc.attribute("props") == Some("conflicted")
                {
                    "C"
                } else {
                    match wc.attribute("item") {
                        Some("modified") => "M",
                        Some("added") => "A",
                        Some("deleted") => "D",
                        Some("replaced") => "R",
                        Some("conflicted") => "C",
                        Some("missing") => "!",
                        Some("obstructed") => "~",
                        Some("unversioned") => "?",
                        _ if wc.attribute("props") == Some("modified") => "M",
                        _ if !listing.is_empty() => " ",
                        _ => continue,
                    }
                };
                rows.push((
                    {
                        let name = entry.attribute("path").context("Missing entry path")?;
                        if let Some(remote) = &self.remote {
                            let name = remote.relative(name)?;
                            if let Some(rev) = wc.attribute("revision") {
                                revisions.insert(name.clone(), rev.into());
                            }
                            name
                        } else {
                            normalized(name)
                        }
                    },
                    code.into(),
                    listing.into(),
                ));
            }
        }
        Ok(rows)
    }

    pub(super) fn change(&self, name: &str) -> Result<Option<Row>> {
        Ok(self.changes(name)?.into_iter().find(|r| r.0 == name))
    }

    pub(super) fn selected(&self, value: &str) -> Result<String> {
        ensure!(value.starts_with("./"), t("script.selectChange"));
        self.local_path(&unquote(value)?)
    }

    fn require_file(&self, name: &str) -> Result<()> {
        ensure!(
            self.item("kind", name)? == "file",
            t("script.versionedFile")
        );
        Ok(())
    }

    fn apply(&self, args: &[&str], names: &[String]) -> Result<Vec<u8>> {
        let mut output = Vec::new();
        for batch in batches(names) {
            let targets: Vec<_> = batch.iter().map(|name| peg(name)).collect();
            let mut command = args.to_vec();
            command.extend(["--depth", "empty", "--"]);
            command.extend(targets.iter().map(String::as_str));
            output.extend(self.run(&command)?);
        }
        Ok(output)
    }

    pub(super) fn stage_all(&self) -> Result<Vec<u8>> {
        let mut names = Vec::new();
        for (name, code, group) in self.changes(".")? {
            let path = self.root.join(&name);
            if group.is_empty()
                && tracked(&code)
                && !path.is_dir()
                && !path.is_symlink()
                && (code != "D" || self.item("kind", &name)? == "file")
            {
                names.push(name);
            }
        }
        ensure!(!names.is_empty(), t("script.nothingToStage"));
        self.apply(&["changelist", STAGED], &names)
    }

    pub(super) fn unstage(&self, names: &[String]) -> Result<Vec<u8>> {
        self.apply(&["changelist", "--remove", "--changelist", STAGED], names)
    }

    pub(super) fn revert(&self, name: &str) -> Result<Vec<u8>> {
        self.require_file(name)?;
        let result = self.run(&["revert", "--depth", "empty", "--", &peg(name)])?;
        if self.change(name)?.is_some_and(|row| row.2 == STAGED) {
            self.unstage(&[name.into()])?;
        }
        Ok(result)
    }

    pub(super) fn add_folder(&self, row: &Row) -> Result<()> {
        let name = self.local_path(&row.0)?;
        let path = self.root.join(&name);
        let directory = if let Some(r) = &self.remote {
            r.metadata(std::iter::once(name.as_str()))?
                .get(&name)
                .is_some_and(|v| v.0 == 0x4000)
                && self.item("wc-root", &name).is_err_and(|e| {
                    e.to_string().contains("W155010") || e.to_string().contains("E155010")
                })
        } else {
            path.is_dir() && !path.join(".svn").exists()
        };
        ensure!(
            row.1 == "?" && directory && self.change(&name)?.as_ref() == Some(row),
            t("panel.stale")
        );
        self.run(&["add", "--depth", "empty", "--", &peg(&name)])?;
        Ok(())
    }

    /// Re-read the status before applying UI intents. Never take over a foreign changelist.
    pub(super) fn set_checked(&self, rows: &[Row], checked: bool) -> Result<()> {
        let current: HashSet<_> = self.changes(".")?.into_iter().collect();
        ensure!(
            rows.iter().all(|row| current.contains(row)),
            t("panel.stale")
        );
        if checked {
            self.stage(rows)?;
        } else {
            if let Some(r) = &self.remote {
                r.validate_targets(rows.iter().map(|(p, c, _)| (p.as_str(), c.as_str())))?;
            }
            let names = rows
                .iter()
                .map(|r| self.local_path(&r.0))
                .collect::<Result<Vec<_>>>()?;
            self.unstage(&names)?;
        }
        Ok(())
    }

    pub(super) fn stage(&self, rows: &[Row]) -> Result<Vec<u8>> {
        let mut names = Vec::new();
        let mut add = Vec::new();
        let mut missing = Vec::new();
        let remote_meta = self
            .remote
            .as_ref()
            .map(|r| {
                r.metadata(
                    rows.iter()
                        .filter(|row| !matches!(row.1.as_str(), "!" | "D"))
                        .map(|row| row.0.as_str()),
                )
            })
            .transpose()?;
        for (name, code, group) in rows {
            let name = self.local_path(name)?;
            let path = self.root.join(&name);
            if let Some(meta) = &remote_meta {
                ensure!(
                    matches!(code.as_str(), "!" | "D")
                        || meta.get(&name).is_some_and(|m| m.0 == 0x8000),
                    t("script.stageFilesOnly")
                );
            } else {
                ensure!(!path.is_dir(), t("script.stageFilesOnly"));
            }
            ensure!(
                group.is_empty() || group == STAGED,
                t("script.alreadyGrouped")
            );
            match code.as_str() {
                "?" if remote_meta.is_some() || path.is_file() => add.push(name.clone()),
                "!" | "D" => {
                    self.require_file(&name)?;
                    if code == "!" {
                        ensure!(
                            self.remote.is_some() || !path.try_exists()?,
                            t("panel.stale")
                        );
                        missing.push(name.clone());
                    }
                }
                "M" | "A" | "R" => (),
                _ => bail!(t("script.modifiedFile")),
            }
            names.push(name);
        }
        self.apply(&["add"], &add)?;
        for name in missing {
            if self.remote.is_some() {
                ensure!(
                    self.change(&name)?.is_some_and(|row| row.1 == "!"),
                    t("panel.stale")
                );
            } else {
                ensure!(!self.root.join(&name).try_exists()?, t("panel.stale"));
            }
            self.run(&["delete", "--keep-local", "--", &peg(&name)])?;
        }
        self.apply(&["changelist", STAGED], &names)
    }

    pub(super) fn scope(&self, scope: &str, rows: &[Row]) -> Result<Scope> {
        let group = if let Some(name) = scope.strip_prefix('@') {
            ensure!(!name.is_empty(), t("script.selectChangelist"));
            unquote(name)?
        } else {
            STAGED.into()
        };
        let file = if scope == "all" || scope == "staged" || scope.starts_with('@') {
            None
        } else {
            Some(self.selected(scope)?)
        };
        let added: HashSet<_> = rows
            .iter()
            .filter(|r| r.1 == "A")
            .map(|r| Path::new(&r.0))
            .collect();
        let mut chosen = BTreeSet::new();
        for (name, code, listing) in rows {
            if scope != "all" && !file.as_ref().map_or(listing == &group, |f| name == f) {
                continue;
            }
            ensure!(code != "C", t("script.conflicts"));
            if !tracked(code) {
                if scope == "staged" && code != " " {
                    bail!(t("panel.stale"))
                }
                continue;
            }
            // SVN requires new parents, but --depth empty keeps siblings out.
            chosen.insert((name.clone(), code.clone()));
            for parent in Path::new(name)
                .ancestors()
                .skip(1)
                .filter(|p| added.contains(p))
            {
                let mut p = parent.to_string_lossy().into_owned();
                if self.remote.is_some() {
                    p = p.replace('\\', "/")
                }
                chosen.insert((p, "A".into()));
            }
        }
        ensure!(!chosen.is_empty(), t("script.nothingToCommit"));
        Ok(chosen.into_iter().collect())
    }

    pub(super) fn commit(&self, scope: Scope, message: &str) -> Result<Vec<u8>> {
        ensure!(!message.trim().is_empty(), t("message.empty"));
        ensure!(!scope.is_empty(), t("script.nothingToCommit"));
        if let Some(r) = &self.remote {
            r.validate_targets(scope.iter().map(|(p, c)| (p.as_str(), c.as_str())))?;
        }
        let targets = scope
            .iter()
            .map(|(name, _)| self.local_path(name).map(|n| peg(&n)))
            .collect::<Result<Vec<_>>>()?;
        let mut args = vec![
            "commit",
            "--depth",
            "empty",
            "--encoding",
            "UTF-8",
            "--file",
            "-",
        ];
        if self.remote.is_some() || targets.iter().map(|p| p.len() + 3).sum::<usize>() <= 10_000 {
            args.push("--");
            args.extend(targets.iter().map(String::as_str));
            return self.run_in(&self.root, &args, Some(message));
        }
        // --targets keeps large selections in one revision. SVN splits CR/LF and
        // decodes the list in the native encoding, independently of --encoding.
        ensure!(
            !targets.iter().any(|p| p.contains(['\n', '\r'])),
            t("script.targetLines")
        );
        let list = targets.join("\n");
        #[cfg(windows)]
        let list = super::windows::encode(&list).context(t("script.windowsEncoding"))?;
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("targets");
        fs::write(&path, list)?;
        args.extend(["--targets", path.to_str().context(t("script.utf8Only"))?]);
        self.run_in(&self.root, &args, Some(message))
    }

    pub(super) fn diffs(&self, names: &[String], stats: bool) -> Result<Vec<u8>> {
        let mut args = vec!["diff", "--internal-diff", "--depth", "empty"];
        if stats {
            args.push("--ignore-properties");
        }
        let mut output = Vec::new();
        let mut regular = Vec::new();
        for name in names {
            // Positional paths in Windows SVN can lose a space or period before @.
            if self.remote.is_none()
                && cfg!(windows)
                && name
                    .rsplit_once('@')
                    .is_some_and(|(p, _)| p.ends_with([' ', '.']))
            {
                let target = peg(name);
                let mut pair = args.clone();
                let old = format!("--old={target}BASE");
                let new = format!("--new={target}");
                pair.extend([old.as_str(), new.as_str()]);
                output.extend(self.run(&pair)?);
            } else {
                regular.push(format!("./{name}"));
            }
        }
        for batch in batches(&regular) {
            let mut command = args.clone();
            command.push("--");
            command.extend(batch.iter().map(String::as_str));
            output.extend(self.run(&command)?);
        }
        Ok(output)
    }
}
