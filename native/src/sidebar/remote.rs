//! Keep SSH paths on the host. Never pass them to local filesystem APIs.
use super::*;

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Status,
    Log,
    Info,
    Diff,
    Add,
    Revert,
    Update,
    Commit,
}
impl Op {
    fn write(self) -> bool {
        matches!(self, Self::Add | Self::Revert | Self::Update | Self::Commit)
    }
    fn label(self) -> &'static str {
        t(match self {
            Self::Status => "panel.changes",
            Self::Log => "sidebar.log",
            Self::Info => "sidebar.info",
            Self::Diff => "action.diff-selected",
            Self::Add => "remote.add",
            Self::Update => "button.update",
            Self::Revert => "action.revert-selected",
            Self::Commit => "action.commit",
        })
    }
}

struct Change {
    path: String,
    code: &'static str,
    list: String,
    checked: bool,
}

fn status(xml: &str) -> Result<Vec<Change>> {
    let doc = roxmltree::Document::parse(xml)?;
    ensure!(
        doc.root_element().has_tag_name("status"),
        "Invalid SVN status"
    );
    let mut rows = Vec::new();
    for entry in doc.descendants().filter(|n| n.has_tag_name("entry")) {
        let path = entry.attribute("path").context("Missing SVN path")?;
        ensure!(
            !path.contains(['\\', '\0', '\n', '\r'])
                && (path == "." || path.split('/').all(|part| !matches!(part, "" | "." | ".."))),
            "Invalid relative SVN path"
        );
        let wc = entry
            .children()
            .find(|n| n.has_tag_name("wc-status"))
            .context("Missing wc-status")?;
        let code = match (wc.attribute("item"), wc.attribute("props")) {
            _ if wc.attribute("tree-conflicted") == Some("true") => "C",
            (_, Some("conflicted")) | (Some("conflicted"), _) => "C",
            (Some("modified"), _) | (Some("normal"), Some("modified")) => "M",
            (Some("added"), _) => "A",
            (Some("deleted"), _) => "D",
            (Some("replaced"), _) => "R",
            (Some("unversioned"), _) => "?",
            (Some("missing"), _) => "!",
            (Some("normal" | "external" | "ignored"), _) => continue,
            _ => "~",
        };
        rows.push(Change {
            path: path.into(),
            code,
            list: entry
                .ancestors()
                .find(|n| n.has_tag_name("changelist"))
                .and_then(|n| n.attribute("name"))
                .unwrap_or("")
                .into(),
            checked: false,
        });
    }
    Ok(rows)
}

#[derive(Default)]
pub(super) struct Remote {
    cwd: Value,
    pending: Option<(u64, Op)>,
    generation: u64,
    verify: Option<Op>,
    review: Option<Op>,
    report: Option<String>,
    rows: Vec<Change>,
    ready: bool,
    offset: usize,
    message: String,
    notice: String,
}

impl Remote {
    pub(super) fn new(place: &Value) -> Option<Self> {
        let host = place["host"].as_str()?;
        let path = place["path"].as_str()?;
        if host.is_empty() || !path.starts_with('/') || path.split('/').any(|p| p == "..") {
            return None;
        }
        Some(Self {
            cwd: json!({"remote":{"host":host,"path":path}}),
            ..Self::default()
        })
    }

    pub(super) fn accepts(&self, msg: &Value) -> bool {
        self.pending.is_some_and(|(id, _)| msg["id"] == id)
    }

    fn selected(&self) -> impl Iterator<Item = &Change> {
        self.rows.iter().filter(|r| r.checked)
    }

    fn start(&mut self, op: Op, target: Option<&str>, limit: usize) -> Result<()> {
        ensure!(self.pending.is_none(), "SVN busy");
        let mut argv = vec!["svn".to_owned()];
        let args: &[&str] = match op {
            Op::Status => &["status", "--xml", "--ignore-externals"],
            Op::Log => &["log", "--limit", &limit.to_string()],
            Op::Info => &["info"],
            Op::Diff => &["diff", "--internal-diff"],
            Op::Add => &["add", "--depth", "empty"],
            Op::Revert => &["revert", "--depth", "empty"],
            Op::Update => &["update", "--ignore-externals"],
            Op::Commit => &[
                "commit",
                "--depth",
                "empty",
                "--encoding",
                "UTF-8",
                "-F",
                "-",
            ],
        };
        argv.extend(args.iter().map(|s| s.to_string()));
        argv.extend(["--non-interactive".into(), "--".into()]);
        // Positional diff targets are literal. Other commands parse peg revisions.
        let peg = |p: &str| {
            if op == Op::Diff {
                format!("./{p}")
            } else if p == "." {
                ".".to_string()
            } else {
                format!("./{p}@")
            }
        };
        if matches!(op, Op::Add | Op::Revert | Op::Commit) {
            ensure!(self.selected().next().is_some(), "Empty selection");
            argv.extend(self.selected().map(|r| peg(&r.path)));
        } else {
            argv.push(peg(target.unwrap_or(".")));
        }
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let stdin = if op == Op::Commit {
            self.message.as_str()
        } else {
            ""
        };
        ensure!(
            argv.len() <= 1024 && stdin.len() <= 512 * 1024,
            "{}",
            t("sidebar.tooLarge")
        );
        let body=json!({"jsonrpc":"2.0","method":"winc/run","id":id,
            "params":{"cwd":self.cwd,"argv":argv,"stdin":stdin,"timeout":if op.write(){600}else{60}}}).to_string();
        ensure!(body.len() <= DIFF_LIMIT, "{}", t("sidebar.tooLarge"));
        frame(body)?;
        self.pending = Some((id, op));
        self.report = None;
        if op == Op::Status || op.write() {
            self.ready = false
        }
        Ok(())
    }

    pub(super) fn finish(&mut self, msg: &Value) -> Result<()> {
        let (id, op) = self.pending.take().unwrap();
        let verify = self.verify.take();
        let result = &msg["result"];
        let out = result["stdout"].as_str().unwrap_or("");
        let err = msg["error"]["message"]
            .as_str()
            .or_else(|| result["stderr"].as_str())
            .unwrap_or("")
            .trim();
        let warn = if op.write() { t("remote.unknown") } else { "" };
        ensure!(
            result["code"] == 0 && result["timedOut"] != true,
            "{} {warn}\n{}",
            t("remote.failed"),
            short(err, 2000)
        );
        ensure!(
            result["stdoutTruncated"] != true
                && result["stderrTruncated"] != true
                && (op != Op::Status || !out.contains('\u{fffd}')),
            "{} {warn}",
            t("remote.large")
        );
        if op == Op::Status {
            ensure!(err.is_empty(), "{}", short(err, 2000));
            let fresh = status(out)?;
            if let Some(write) = verify {
                // Never retry this write. Only continue the exact selection just reviewed.
                let by_path: std::collections::HashMap<_, _> =
                    fresh.iter().map(|r| (r.path.as_str(), r)).collect();
                ensure!(
                    self.selected().all(|r| by_path
                        .get(r.path.as_str())
                        .is_some_and(|n| n.code == r.code && n.list == r.list)),
                    "{}",
                    t("panel.stale")
                );
                return self.start(write, None, 0);
            }
            self.rows = fresh;
            self.generation = id;
            self.ready = true;
            self.offset = 0;
        } else if op.write() {
            if op == Op::Commit {
                self.message.clear();
                send(
                    "winc/setInput",
                    json!({"page":"svn","id":"message","value":""}),
                )?;
            }
            self.notice = short(&format!("{out}\n{err}"), 500);
            self.start(Op::Status, None, 0)?;
        } else {
            // Non-UTF8 dates can be lossy on Windows. These reports are display-only.
            let warning = if out.contains('\u{fffd}') {
                t("remote.encoding")
            } else {
                ""
            };
            let body = format!("{warning}{out}\n{err}");
            ensure!(body.len() <= 60000, "{}", t("remote.large"));
            self.report = Some(if body.trim().is_empty() {
                t("remote.empty").into()
            } else {
                body
            });
        }
        Ok(())
    }

    fn allowed(&self, op: Op) -> bool {
        self.ready
            && self.selected().next().is_some()
            && self.selected().all(|r| {
                (r.list.is_empty() || r.list == svn::STAGED)
                    && match op {
                        Op::Add => r.code == "?",
                        Op::Revert => matches!(r.code, "A" | "M" | "R" | "!"),
                        Op::Commit => matches!(r.code, "A" | "M" | "R"),
                        _ => false,
                    }
            })
    }

    pub(super) fn nodes(&self, error: &str) -> Vec<Value> {
        let remote = &self.cwd["remote"];
        let mut nodes = vec![text(&short(
            &format!(
                "{} · {}",
                remote["host"].as_str().unwrap(),
                remote["path"].as_str().unwrap()
            ),
            150,
        ))];
        if !error.is_empty() {
            nodes.push(json!({"type":"text","tone":"error","text":short(error,2500)}))
        }
        if self.pending.is_some() {
            nodes.push(text(t("remote.busy")));
            return nodes;
        }
        if let Some(op) = self.review {
            let mut body = match op {
                Op::Update => t("remote.update"),
                Op::Revert => t("confirm.revert-selected"),
                _ => t("remote.review"),
            }
            .to_owned();
            if op == Op::Commit {
                body.push_str(&format!("\n\n{}\n", self.message))
            }
            if op != Op::Update {
                for r in self.selected() {
                    body.push_str(&format!("\n{}  {}", r.code, r.path))
                }
            }
            nodes.push(text(op.label()));
            nodes.push(json!({"type":"box","id":"review","grow":true,"children":[text(&body)]}));
            nodes.push(line(vec![
                button("cancel", "panel.cancel"),
                primary("confirm", "sidebar.confirm", false),
            ]));
            return nodes;
        }
        if let Some(body) = &self.report {
            nodes.push(button("back", "remote.back"));
            nodes.push(json!({"type":"box","id":"report","grow":true,"children":[text(body)]}));
            return nodes;
        }
        nodes.push(line(vec![
            icon("refresh", "panel.refresh", "refresh"),
            button("log", "sidebar.log"),
            button("info", "sidebar.info"),
            json!({"type":"button","id":"update","text":Op::Update.label(),"disabled":!self.ready}),
        ]));
        if !self.notice.is_empty() {
            nodes.push(text(&self.notice))
        }
        if !self.ready {
            return nodes;
        }
        let mut list = vec![];
        let generation = self.generation;
        for (i, r) in self.rows.iter().enumerate().skip(self.offset).take(BATCH) {
            list.push(line(vec![
                json!({"type":"checkbox","id":format!("check-{generation}-{i}"),"disabled":!r.list.is_empty() && r.list!=svn::STAGED,"value":r.checked}),
                json!({"type":"box","id":format!("file-{generation}-{i}"),"click":true,"grow":true,"children":[text(&format!("{}  {}",r.code,short(&r.path,150)))]}),
                menu(&format!("menu-{generation}-{i}"),vec![t("action.diff-selected"),t("sidebar.history"),t("action.open-selected")]),
            ]))
        }
        if list.is_empty() {
            list.push(text(t("panel.clean")))
        }
        nodes.push(json!({"type":"box","id":"files","grow":true,"children":list}));
        if self.rows.len() > BATCH {
            nodes.push(page_controls("files", self.offset, self.rows.len()))
        }
        nodes.push(json!({"type":"input","id":"message","multiline":true,"minLines":3,"value":self.message,"placeholder":t("input.message.placeholder")}));
        nodes.push(line(vec![
            json!({"type":"button","id":"add","text":Op::Add.label(),"disabled":!self.allowed(Op::Add)}),
            json!({"type":"button","id":"revert","text":Op::Revert.label(),"disabled":!self.allowed(Op::Revert)}),
            primary("commit","action.commit",!self.allowed(Op::Commit))
        ]));
        nodes
    }
}

fn short(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.into(),
    }
}

impl Sidebar {
    pub(super) fn remote_event(&mut self, method: &str, p: &Value) -> Result<bool> {
        let r = self.remote.as_mut().unwrap();
        match method {
            "winc/connectionChanged" if p["host"] == r.cwd["remote"]["host"] => {
                r.review = None;
                r.verify = None;
                r.ready = false;
                if p["state"] != "connected" {
                    if r.pending.take().is_some_and(|(_, op)| op.write()) {
                        r.notice = t("remote.unknown").into()
                    }
                    self.error = t("remote.failed").into();
                    return Ok(self.open);
                }
                if !self.open {
                    return Ok(false);
                }
            }
            "winc/pageClosed" => {
                r.verify = None;
                self.open = false;
                r.review = None;
                return Ok(false);
            }
            "winc/pageOpened" if p["page"] == "svn" => self.open = true,
            "winc/workspaceChanged" | "winc/initialize" if self.open => {}
            "winc/settingsChanged" => return Ok(self.open),
            "winc/documentSaved"
                if self.open
                    && r.review.is_none()
                    && r.report.is_none()
                    && r.selected().next().is_none() => {}
            "winc/click" | "winc/change" | "winc/input" | "winc/submit"
                if self.open && p["page"] == "svn" && r.pending.is_none() =>
            {
                let id = p["id"].as_str().unwrap_or("");
                let click = method == "winc/click";
                if let Some(op) = r.review {
                    if !click || !matches!(id, "confirm" | "cancel") {
                        return Ok(false);
                    }
                    r.review = None;
                    if id == "confirm" {
                        if op == Op::Update {
                            r.start(op, None, self.limit)?
                        } else {
                            r.start(Op::Status, None, self.limit)?;
                            r.verify = Some(op);
                        }
                    }
                    return Ok(true);
                }
                if r.report.is_some() {
                    if click && id == "back" {
                        r.report = None;
                        return Ok(true);
                    }
                    return Ok(false);
                }
                if id == "message" && matches!(method, "winc/input" | "winc/submit") {
                    r.message = p["value"].as_str().unwrap_or("").to_owned();
                    if method == "winc/input" {
                        return Ok(false);
                    }
                }
                self.error.clear();
                r.notice.clear();
                match (method, id) {
                    ("winc/click", "refresh") => r.start(Op::Status, None, self.limit)?,
                    ("winc/click", "log") => r.start(Op::Log, None, self.limit)?,
                    ("winc/click", "info") => r.start(Op::Info, None, self.limit)?,
                    ("winc/click", "update") if r.ready => r.review = Some(Op::Update),
                    ("winc/click", "next-files") if r.offset + BATCH < r.rows.len() => {
                        r.offset += BATCH
                    }
                    ("winc/click", "prev-files") => r.offset = r.offset.saturating_sub(BATCH),
                    ("winc/click", "commit" | "add" | "revert") | ("winc/submit", "message") => {
                        let op = match id {
                            "add" => Op::Add,
                            "revert" => Op::Revert,
                            _ => Op::Commit,
                        };
                        ensure!(r.allowed(op), "{}", t("panel.stale"));
                        if op == Op::Commit {
                            ensure!(!r.message.trim().is_empty(), "{}", t("message.empty"))
                        }
                        ensure!(
                            r.selected().map(|row| row.path.len() + 5).sum::<usize>()
                                + r.message.len()
                                < 50000,
                            "{}",
                            t("sidebar.tooLarge")
                        );
                        r.review = Some(op);
                    }
                    _ if r.ready => {
                        let Some((kind, index)) = id.split_once('-') else {
                            return Ok(false);
                        };
                        let Some((generation, index)) = index.split_once('-') else {
                            return Ok(false);
                        };
                        if generation.parse() != Ok(r.generation) {
                            return Ok(false);
                        }
                        let Some(row) = index.parse::<usize>().ok().and_then(|i| r.rows.get_mut(i))
                        else {
                            return Ok(false);
                        };
                        let path = row.path.clone();
                        match (method, kind, p["value"].as_u64()) {
                            ("winc/change", "check", _) => row.checked = p["value"] == true,
                            ("winc/click", "file", _) | ("winc/change", "menu", Some(0)) => {
                                r.start(Op::Diff, Some(&path), self.limit)?
                            }
                            ("winc/change", "menu", Some(1)) => {
                                r.start(Op::Log, Some(&path), self.limit)?
                            }
                            ("winc/change", "menu", Some(2)) => {
                                let mut remote = r.cwd["remote"].clone();
                                remote["path"] = json!(format!(
                                    "{}/{}",
                                    remote["path"].as_str().unwrap().trim_end_matches('/'),
                                    path
                                ));
                                send("winc/openFile", json!({"remote":remote}))?;
                            }
                            _ => return Ok(false),
                        }
                    }
                    _ => return Ok(false),
                }
                return Ok(true);
            }
            _ => return Ok(false),
        }
        if r.pending.is_none() {
            self.error.clear();
            r.start(Op::Status, None, self.limit)?;
        }
        Ok(true)
    }
}
