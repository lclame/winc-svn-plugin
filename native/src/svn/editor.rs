use super::{Svn, child_text, peg, program, t};
use anyhow::{Context, Result, bail, ensure};
use roxmltree::Document;
use similar::TextDiff;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::process::Stdio;
use tempfile::TempDir;

/// The left side of a diff must stay alive until Winc closes its tab.
pub(super) struct Editor {
    pub args: Vec<OsString>,
    _temporary: Option<TempDir>,
}

impl Editor {
    fn new() -> Self {
        Self {
            args: Vec::new(),
            _temporary: None,
        }
    }

    pub fn launch(self) -> Result<()> {
        let status = program("winc")?
            .args(&self.args)
            .stdout(Stdio::null())
            .status()?;
        ensure!(status.success(), "winc: {status}");
        Ok(())
    }
}

fn readonly(path: &Path, content: &[u8]) -> Result<()> {
    fs::write(path, content)?;
    let mut permissions = path.metadata()?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o400);
    }
    #[cfg(windows)]
    permissions.set_readonly(true);
    fs::set_permissions(path, permissions)?;
    Ok(())
}

impl Svn {
    /// BASE for editing and line markers must remain strict raw UTF-8. The
    /// GBK preview decoder is intentionally not a source of editable content.
    pub(crate) fn raw_base_utf8(&self, name: &str) -> Result<String> {
        let name = self.local_path(name)?;
        ensure!(name != ".", t("script.regularFile"));
        if let Some(r) = &self.remote {
            r.validate_targets(std::iter::once((name.as_str(), "M")))?;
        } else {
            ensure!(self.root.join(&name).is_file(), t("script.regularFile"));
        }
        let state = self.change(&name)?;
        ensure!(
            state
                .as_ref()
                .is_none_or(|r| matches!(r.1.as_str(), "M" | " ")),
            t("script.utf8Only")
        );
        let props = self.xml(&[
            "proplist",
            "--xml",
            "--verbose",
            "--depth",
            "empty",
            "--",
            &peg(&name),
        ])?;
        let document = Document::parse(&props)?;
        for property in document
            .descendants()
            .filter(|n| n.has_tag_name("property"))
        {
            let k = property.attribute("name").unwrap_or("");
            ensure!(
                !matches!(k, "svn:special" | "svn:keywords")
                    && (k != "svn:mime-type"
                        || property.text().is_some_and(|v| v.starts_with("text/"))),
                t("script.utf8Only")
            );
        }
        let bytes = if self.remote.is_some() {
            self.run(&["cat", "-r", "BASE", "--", &peg(&name)])?
        } else {
            // A small working file may have a very large pristine BASE. Do
            // not allocate an unbounded stdout in the optional line marker.
            use std::io::Read;
            let mut command = program("svn")?;
            #[cfg(all(target_os = "linux", target_env = "gnu"))]
            if *super::MISSING_LOCALE {
                command.env("LC_ALL", "C.UTF-8");
            }
            let mut child = command
                .current_dir(&self.root)
                .args(["--non-interactive", "cat", "-r", "BASE", "--", &peg(&name)])
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let mut bytes = Vec::new();
            let read = child
                .stdout
                .take()
                .unwrap()
                .take(128 * 1024 + 1)
                .read_to_end(&mut bytes);
            if read.is_err() || bytes.len() > 128 * 1024 {
                let _ = child.kill();
                let _ = child.wait();
                bail!(t("script.utf8Only"));
            }
            ensure!(child.wait()?.success(), t("script.utf8Only"));
            bytes
        };
        let text = String::from_utf8(bytes).context(t("script.utf8Only"))?;
        ensure!(!text.contains(['\0', '\u{fffd}']), t("script.utf8Only"));
        Ok(text)
    }

    /// Return the pristine content and whether the working side is absent.
    pub fn compare_sides(
        &self,
        name: &str,
        code: Option<&str>,
        revision: &str,
    ) -> Result<(Vec<u8>, bool)> {
        let base = if revision == "BASE" && matches!(code, Some("A" | "?")) {
            Vec::new()
        } else if revision == "BASE"
            && let Some(r) = &self.remote
            && !matches!(code, Some("D" | "!"))
        {
            r.snapshot(revision, &peg(name))?
        } else {
            self.run(&["cat", "-r", revision, "--", &peg(name)])?
        };
        Ok((
            base,
            if self.remote.is_some() {
                matches!(code, Some("D" | "!"))
            } else {
                code == Some("D") || !self.root.join(name).try_exists()?
            },
        ))
    }

    pub(super) fn editor(&self, action: &str, name: &str, revision: &str) -> Result<Editor> {
        let path = self.root.join(name);
        let mut editor = Editor::new();
        match action {
            "open" => ensure!(path.is_file(), t("script.missingFile")),
            "compare" => {
                ensure!(
                    matches!(revision, "BASE" | "PREV" | "HEAD")
                        || (!revision.is_empty() && revision.bytes().all(|c| c.is_ascii_digit())),
                    t("script.invalidRevision")
                );
                ensure!(!path.is_dir(), t("script.diffFile"));
                let change = self.change(name)?;
                let code = change.as_ref().map(|r| r.1.as_str());
                let revision = if revision == "PREV"
                    && matches!(code, Some("M" | "A" | "D" | "R" | "C" | "?"))
                {
                    "BASE"
                } else {
                    revision
                };
                let folder = tempfile::tempdir()?;
                let file = path
                    .file_name()
                    .context(t("script.diffFile"))?
                    .to_string_lossy();
                let left = folder.path().join(format!("{revision}-{file}"));
                let (base, absent) = self.compare_sides(name, code, revision)?;
                readonly(&left, &base)?;
                // A scheduled deletion is empty even when --keep-local left a file.
                let right = if absent {
                    let deleted = folder.path().join(format!("deleted-{file}"));
                    readonly(&deleted, &[])?;
                    deleted
                } else {
                    path
                };
                editor.args = vec!["--wait".into(), "--diff".into(), left.into(), right.into()];
                editor._temporary = Some(folder);
                return Ok(editor);
            }
            "merge" => {
                let xml = self.xml(&["info", "--xml", "--", &peg(name)])?;
                let document = Document::parse(&xml)?;
                let conflict = document
                    .descendants()
                    .find(|n| n.has_tag_name("conflict") && n.attribute("type") == Some("text"))
                    .context(t("script.noConflict"))?;
                editor.args.push("--merge".into());
                for tag in ["prev-wc-file", "cur-base-file", "prev-base-file"] {
                    let local = self.local_path(child_text(conflict, tag))?;
                    let file = self.root.join(local);
                    ensure!(file.is_file(), t("script.missingConflictFiles"));
                    editor.args.push(file.into());
                }
            }
            _ => bail!(t("script.unknownAction")),
        }
        editor.args.push(path.into());
        Ok(editor)
    }

    /// SVN supplies the actual pre-update BASE, local MINE and incoming THEIRS
    /// backup names. Do not substitute current BASE, conflict-marked WC or HEAD.
    pub(crate) fn text_conflict_sources(&self, name: &str) -> Result<[String; 3]> {
        let name = self.local_path(name)?;
        let xml = self.xml(&["info", "--xml", "--", &peg(&name)])?;
        let doc = Document::parse(&xml)?;
        let conflicts: Vec<_> = doc
            .descendants()
            .filter(|n| n.has_tag_name("conflict") || n.has_tag_name("tree-conflict"))
            .collect();
        ensure!(
            conflicts.len() == 1
                && conflicts[0].has_tag_name("conflict")
                && conflicts[0].attribute("type") == Some("text"),
            t("script.textConflictOnly")
        );
        let conflict = conflicts[0];
        let source = |tag| -> Result<String> {
            let raw = child_text(conflict, tag);
            ensure!(!raw.is_empty(), t("script.missingConflictFiles"));
            let path = self.local_path(raw)?;
            ensure!(
                path != "." && path != name,
                t("script.missingConflictFiles")
            );
            Ok(path)
        };
        let paths = [
            source("prev-base-file")?,
            source("prev-wc-file")?,
            source("cur-base-file")?,
        ];
        ensure!(
            paths[0] != paths[1] && paths[0] != paths[2] && paths[1] != paths[2],
            t("script.missingConflictFiles")
        );
        Ok(paths)
    }

    pub(crate) fn resolve_review(&self, name: &str, saved: &str) -> Result<u64> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        use std::io::Read;
        let sources = self.text_conflict_sources(name)?;
        Self::check_conflict_markers(saved.as_bytes())?;
        let mut hash = DefaultHasher::new();
        self.review_stamp(&vec![(name.to_owned(), "C".into())])?
            .hash(&mut hash);
        // Resolve may remove the three conflict artifacts. Refuse if a
        // different client changed or replaced any artifact during review.
        if let Some(r) = &self.remote {
            r.validate_targets(std::iter::once((name, "C")))?;
            let meta = r.metadata(sources.iter().map(String::as_str))?;
            for source in &sources {
                let entry = meta.get(source).context(t("conflict.sourceChanged"))?;
                ensure!(
                    entry.0 == 0x8000 && entry.1 <= 256 * 1024,
                    t("conflict.utf8")
                );
                source.hash(&mut hash);
                entry.hash(&mut hash);
            }
        } else {
            for source in &sources {
                let file = self.root.join(source);
                let meta = file.symlink_metadata()?;
                ensure!(
                    meta.is_file() && meta.len() <= 256 * 1024,
                    t("conflict.utf8")
                );
                let mut bytes = Vec::new();
                fs::File::open(file)?
                    .take(256 * 1024 + 1)
                    .read_to_end(&mut bytes)?;
                ensure!(bytes.len() <= 256 * 1024, t("conflict.utf8"));
                source.hash(&mut hash);
                bytes.hash(&mut hash);
            }
        }
        Ok(hash.finish())
    }

    pub(crate) fn resolve_reviewed(&self, name: &str, saved: &str, stamp: u64) -> Result<()> {
        ensure!(
            self.resolve_review(name, saved)? == stamp,
            t("conflict.sourceChanged")
        );
        self.run(&[
            "resolve",
            "--accept",
            "working",
            "--depth",
            "empty",
            "--",
            &peg(name),
        ])?;
        Ok(())
    }

    fn check_conflict_markers(bytes: &[u8]) -> Result<()> {
        for line in bytes.split(|c| *c == b'\n') {
            if matches!(
                line.get(..7),
                Some(b"<<<<<<<" | b">>>>>>>" | b"|||||||" | b"=======")
            ) && line.get(7).is_none_or(u8::is_ascii_whitespace)
            {
                bail!(t("script.conflictMarkers"));
            }
        }
        Ok(())
    }

    pub(super) fn resolve(&self, name: &str) -> Result<Vec<u8>> {
        let xml = self.xml(&["info", "--xml", "--", &peg(name)])?;
        let document = Document::parse(&xml)?;
        let conflicts: Vec<_> = document
            .descendants()
            .filter(|n| n.has_tag_name("conflict") || n.has_tag_name("tree-conflict"))
            .collect();
        ensure!(
            conflicts.len() == 1
                && conflicts[0].has_tag_name("conflict")
                && conflicts[0].attribute("type") == Some("text"),
            t("script.textConflictOnly")
        );
        Self::check_conflict_markers(&fs::read(self.root.join(name))?)?;
        self.run(&[
            "resolve",
            "--accept",
            "working",
            "--depth",
            "empty",
            "--",
            &peg(name),
        ])
    }

    pub(super) fn rollback(&self, name: &str, line: usize, document: &[u8]) -> Result<Vec<u8>> {
        let base = self.run(&["cat", "-r", "BASE", "--", &peg(name)])?;
        let base = std::str::from_utf8(&base).context(t("script.utf8Only"))?;
        let document = std::str::from_utf8(document).context(t("script.utf8Only"))?;
        Ok(rollback_hunk(base, document, line)?.into_bytes())
    }
}

/// Replace only the hunk under the caret in Winc's unsaved buffer. Preserve
/// unrelated line endings, the BOM and the original final-newline state.
fn rollback_hunk(base: &str, document: &str, line: usize) -> Result<String> {
    ensure!(
        !base.contains('\0') && !document.contains('\0'),
        t("script.utf8Only")
    );
    let cursor = line.checked_sub(1).context(t("script.noChange"))?;
    let bom = if document.starts_with('\u{feff}') {
        "\u{feff}"
    } else {
        ""
    };
    let document = &document[bom.len()..];
    let lines: Vec<_> = document.split_inclusive('\n').collect();
    let base = base
        .strip_prefix('\u{feff}')
        .unwrap_or(base)
        .replace("\r\n", "\n");
    let current = document.replace("\r\n", "\n");
    let original: Vec<_> = base.split_inclusive('\n').collect();
    let current: Vec<_> = current.split_inclusive('\n').collect();
    let diff = TextDiff::from_slices(&original, &current);
    for op in diff.ops() {
        let range = op.new_range();
        if op.tag() == similar::DiffTag::Equal {
            continue;
        }
        // Deletions have no line of their own. Anchor them to the next line or EOF.
        if range.contains(&cursor)
            || (range.is_empty() && cursor == range.start.min(document.matches('\n').count()))
        {
            let nearby = lines.get(range.start).or_else(|| lines.last());
            let eol = if nearby.is_some_and(|s| s.ends_with("\r\n")) {
                "\r\n"
            } else {
                "\n"
            };
            let replacement = original[op.old_range()].concat().replace('\n', eol);
            return Ok(format!(
                "{bom}{}{}{}",
                lines[..range.start].concat(),
                replacement,
                lines[range.end..].concat()
            ));
        }
    }
    bail!(t("script.noChange"))
}
