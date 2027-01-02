//! One Winc main process per editor window. Only this loop mutates the working copy.
mod editor_ops;
mod history;
mod incoming;
mod marks;
pub(crate) mod remote;
mod splitter;
mod staging;
mod workspace;
use crate::svn::{self, Backend, Svn, t};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

fn read(input: &mut impl BufRead) -> Result<Option<Value>> {
    let mut size = None;
    let mut line = String::new();
    loop {
        line.clear();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        if line.trim().is_empty() {
            break;
        }
        if let Some((key, n)) = line.split_once(':')
            && key.eq_ignore_ascii_case("Content-Length")
        {
            size = Some(n.trim().parse::<usize>()?);
        }
    }
    let size = size.context("Missing Content-Length")?;
    ensure!(size <= 16 * 1024 * 1024, "Oversized Winc message");
    let mut body = vec![0; size];
    input.read_exact(&mut body)?;
    Ok(Some(serde_json::from_slice(&body)?))
}

fn send(method: &str, params: Value) -> Result<()> {
    frame(json!({"jsonrpc":"2.0","method":method,"params":params}).to_string())
}
// Winc limits the entire encoded showDiff request to 1 MiB.
const DIFF_LIMIT: usize = 1 << 20;
static NEXT: AtomicU64 = AtomicU64::new(1);
fn rpc_body(method: &str, params: Value) -> String {
    json!({"jsonrpc":"2.0","method":method,"params":params,"id":NEXT.fetch_add(1,Ordering::Relaxed)}).to_string()
}
fn rpc(method: &str, params: Value) -> Result<()> {
    frame(rpc_body(method, params))
}
fn frame(body: String) -> Result<()> {
    let mut out = io::stdout().lock();
    write!(out, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    out.flush()?;
    Ok(())
}

pub fn run() -> Result<()> {
    use std::sync::mpsc::{self, RecvTimeoutError};
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        let mut epoch = 0;
        let mut host = Value::Null;
        let mut cancel = Arc::new(AtomicBool::new(false));
        loop {
            let msg = read(&mut input);
            let done = !matches!(msg, Ok(Some(_)));
            if let Ok(Some(m)) = &msg {
                if remote::route(m) {
                    continue;
                }
                let p = &m["params"];
                match m["method"].as_str() {
                    Some("winc/initialize") => {
                        host = p["workspace"]["remote"]["host"].clone();
                        epoch = remote::invalidate();
                    }
                    Some("winc/workspaceChanged") => {
                        host = p["remote"]["host"].clone();
                        epoch = remote::invalidate();
                    }
                    Some("winc/connectionChanged") if host == p["host"] && p["state"] == "lost" => {
                        epoch = remote::invalidate();
                    }
                    Some("winc/exit") => {
                        remote::invalidate();
                    }
                    _ => {}
                }
            } else {
                remote::invalidate();
            }
            // Windows may need to scan many log pages for a Unicode search.
            // Superseding requests must interrupt that scan even while the worker is busy.
            let superseded = matches!(&msg, Ok(Some(m)) if match m["method"].as_str(){
                Some("winc/exit" | "winc/workspaceChanged" | "winc/pageClosed" | "winc/action" | "winc/submit")=>true,
                Some("winc/change")=>m["params"]["id"]=="tabs",
                Some("winc/click")=>m["params"]["id"]=="search",
                _=>false,
            });
            if done || superseded {
                cancel.store(true, Ordering::Relaxed);
                cancel = Arc::new(AtomicBool::new(false));
            }
            // Keep reading RPC replies while the sidebar processes queued UI events.
            if tx.send((msg, cancel.clone(), epoch)).is_err() || done {
                remote::invalidate();
                break;
            }
        }
    });
    let mut page = Sidebar::default();
    loop {
        // A double click opens the file without leaving an unwanted diff behind.
        let scan = if page.can_scan() || page.can_scan_marks() {
            page.scan_at
        } else {
            None
        };
        let incoming = page.can_scan().then(|| page.stage.incoming.deadline());
        let deadline = page
            .preview
            .as_ref()
            .map(|(at, _)| *at)
            .into_iter()
            .chain(page.splitter.deadline())
            .min()
            .or_else(|| {
                (page.open
                    && page.tab == 0
                    && !page.stage.confirming()
                    && page.error.is_empty()
                    && page.backend.as_ref().is_some_and(Backend::has_stats))
                .then(|| Instant::now() + std::time::Duration::from_millis(100))
            })
            .into_iter()
            .chain(scan)
            .chain(incoming)
            .min();
        let message = if let Some(deadline) = deadline {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(msg) => msg,
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    if incoming == Some(deadline) {
                        page.stage.incoming.start(page.remote.as_ref().unwrap());
                        continue;
                    }
                    if scan == Some(deadline) {
                        page.next_scan();
                        page.scan_id = page.remote.as_ref().unwrap().scan(false).ok();
                        if page.scan_id.is_none() {
                            page.marks.clear()?;
                        }
                        continue;
                    }
                    if page.splitter.deadline() == Some(deadline) {
                        page.splitter.expire_hover()?;
                        continue;
                    }
                    if page.preview.is_none() {
                        page.backend.as_mut().unwrap().start_stats();
                        continue;
                    }
                    let (_, row) = page.preview.take().unwrap();
                    if let Err(e) = page.compare(row) {
                        send(
                            "winc/notify",
                            json!({"message":e.to_string(),"level":"error"}),
                        )?
                    }
                    continue;
                }
            }
        } else {
            rx.recv()?
        };
        let (message, cancel, epoch) = message;
        page.epoch = epoch;
        page.cancel = cancel;
        let Some(msg) = message? else { break };
        if msg["method"].is_null() && msg["id"].as_u64().is_some_and(|id| id >= remote::STATS_ID) {
            if page.stage.incoming.matches(&msg) {
                let changed = page
                    .stage
                    .incoming
                    .finish(page.remote.as_ref().unwrap(), &msg["result"]);
                if changed && page.can_scan() {
                    render(page.nodes())?;
                }
            } else if page.scan_id.is_some_and(|id| msg["id"] == id) {
                page.scan_id = None;
                if page.can_scan() {
                    match page.finish_scan(&msg["result"]) {
                        Ok(true) => render(page.nodes())?,
                        Ok(false) => {}
                        Err(e) => {
                            page.marks.clear()?;
                            send(
                                "winc/notify",
                                json!({"message":e.to_string(),"level":"error"}),
                            )?;
                        }
                    }
                } else if page.can_scan_marks() {
                    if page.scan_marks(&msg["result"]).is_err() {
                        page.marks.clear()?;
                    }
                }
            } else {
                page.fill_stats(&msg)?;
            }
            continue;
        }
        if page.show_page_request.is_some_and(|id| msg["id"] == id) {
            page.show_page_request = None;
            if msg.get("error").is_some() {
                page.pending_remote_action = None;
                send("winc/notify", json!({"message":t("sidebar.show")}))?;
            }
            continue;
        }
        if let Some(err) = msg["error"]["message"].as_str() {
            send("winc/notify", json!({"message":err,"level":"error"}))?;
            continue;
        }
        let method = msg["method"].as_str().unwrap_or_default();
        if method == "winc/exit" {
            break;
        }
        let outcome = if method.is_empty() {
            page.finish_file_pick(&msg)
        } else if method == "winc/canvasFrame" && msg["params"]["id"] == "history-split" {
            page.splitter.respond(&msg, page.tab)
        } else {
            page.event(method, &msg["params"])
        };
        match outcome {
            Ok(false) => continue,
            Ok(true) => {}
            Err(e) => page.error = e.to_string(),
        }
        if page.open {
            render(page.nodes())?;
            if let Some(id) = page.focus.take()
                && page.backend.is_some()
            {
                rpc("winc/focus", json!({"page":"svn","id":id}))?;
            }
        }
    }
    Ok(())
}

#[derive(Default)]
struct Sidebar {
    open: bool,
    scan_at: Option<Instant>,
    scan_id: Option<u64>,
    capped_width: bool,
    changes_width: usize,
    splitter: splitter::Splitter,
    cancel: Arc<AtomicBool>,
    epoch: u64,
    remote: Option<remote::Remote>,
    workspace: workspace::Workspace,
    root: PathBuf,
    limit: usize,
    backend: Option<Backend>,
    tab: usize,
    error: String,
    stage: staging::Stage,
    logs: [history::History; 2],
    active: Option<String>,
    info: Value,
    preview: Option<(Instant, svn::Row)>,
    focus: Option<&'static str>,
    pending_file: Option<String>,
    pending_remote_action: Option<(String, Option<String>)>,
    show_page_request: Option<u64>,
    marks: marks::Marks,
    editor_ops: editor_ops::EditorOps,
    connected: bool,
}

impl Sidebar {
    fn can_scan(&self) -> bool {
        self.open
            && self.tab == 0
            && self.remote.is_some()
            && self.backend.is_some()
            && !self.stage.confirming()
            && self.error.is_empty()
    }
    fn can_scan_marks(&self) -> bool {
        self.marks.active()
            && self.connected
            && self.remote.is_some()
            && self.backend.is_some()
            && !self.stage.confirming()
    }
    fn scan_marks(&mut self, result: &Value) -> Result<()> {
        let xml = remote::scan_xml(result)?;
        let svn = self.svn();
        let rows = svn.mark_rows(Some(xml))?;
        self.marks.publish(&svn, &self.root, &rows)
    }
    fn refresh_marks(&mut self) -> Result<()> {
        if !self.marks.active() || self.backend.is_none() {
            return self.marks.clear();
        }
        let svn = self.svn();
        let rows = svn.mark_rows(None)?;
        self.marks.publish(&svn, &self.root, &rows)
    }
    fn publish_marks(&mut self) -> Result<()> {
        let svn = self.svn();
        if let Some(backend) = &self.backend {
            self.marks.publish(&svn, &self.root, backend.rows())
        } else {
            self.marks.clear()
        }
    }
    fn next_scan(&mut self) {
        self.scan_id = None;
        self.scan_at = Some(Instant::now() + std::time::Duration::from_secs(60));
    }
    fn workspace(&mut self, place: &Value) -> Result<()> {
        self.marks.clear()?;
        self.editor_ops.clear()?;
        *self = Self {
            epoch: self.epoch,
            open: self.open,
            capped_width: self.capped_width,
            changes_width: self.changes_width,
            splitter: std::mem::take(&mut self.splitter),
            cancel: self.cancel.clone(),
            limit: self.limit,
            connected: true,
            marks: std::mem::take(&mut self.marks),
            editor_ops: std::mem::take(&mut self.editor_ops),
            ..Self::default()
        };
        self.remote = remote::Remote::new(&place["remote"], self.epoch);
        if let Some(r) = &self.remote {
            self.root = PathBuf::from(&r.root);
            self.backend = Some(Backend::new(self.svn(), ".".into(), self.limit));
        }
        if place["remote"].is_null()
            && let Some(path) = place["path"].as_str()
        {
            self.workspace.folder = PathBuf::from(path);
        }
        if (self.marks.active() || self.editor_ops.active()) && !self.open {
            if self.remote.is_some() && self.marks.active() {
                self.scan_at = Some(Instant::now());
            } else if self.remote.is_none() {
                self.discover();
                if self.marks.active() {
                    self.watch_local()?;
                    if self.refresh_marks().is_err() {
                        self.marks.clear()?;
                    }
                }
            }
        }
        Ok(())
    }

    fn watch_local(&self) -> Result<()> {
        let patterns = if self.workspace.folder.is_absolute() {
            json!(["**/*"])
        } else {
            Value::Null
        };
        rpc("winc/watchFiles", json!({"patterns":patterns}))
    }

    fn show_sidebar(&mut self) -> Result<()> {
        if self.marks.show_page {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            self.show_page_request = Some(id);
            frame(json!({"jsonrpc":"2.0","id":id,"method":"winc/showPage","params":{"page":"svn","focus":true}}).to_string())
        } else {
            self.pending_remote_action = None;
            send("winc/notify", json!({"message":t("sidebar.show")}))
        }
    }

    fn finish_remote_action(&mut self) -> Result<()> {
        if let Some((action, path)) = self.pending_remote_action.take() {
            ensure!(self.remote.is_some() && self.connected, t("remote.failed"));
            if action == "update" {
                self.begin_update()
            } else {
                self.remote_file_action(&action, &path.context(t("panel.stale"))?)
            }
        } else {
            Ok(())
        }
    }

    fn svn(&self) -> Svn {
        Svn::workspace(self.root.clone(), self.remote.clone())
    }
    fn editor_path(&self, p: &Value) -> Option<String> {
        match &self.remote {
            Some(r) => r.editor_path(p),
            None => p["path"].as_str().map(String::from),
        }
    }
    fn request(&mut self, req: Value) -> Result<Value> {
        self.backend
            .as_mut()
            .context(t("sidebar.noProject"))?
            .handle(req, &AtomicBool::new(false))
    }

    fn show(&mut self, tab: usize, path: Option<String>) -> Result<()> {
        self.error.clear();
        self.preview = None;
        self.tab = tab;
        self.splitter.cancel();
        self.stage.cancel();
        if self.backend.is_none() {
            return Ok(());
        }
        match tab {
            0 => {
                self.loading()?;
                self.refresh(false)?;
            }
            1 | 2 => {
                let svn = self.svn();
                let h = &mut self.logs[tab - 1];
                let target = if tab == 1 {
                    Some(".".to_owned())
                } else {
                    path.or_else(|| {
                        if h.target.is_empty() {
                            self.active.clone()
                        } else {
                            Some(h.target.clone())
                        }
                    })
                };
                let Some(target) = target else { return Ok(()) };
                let target = svn
                    .local_path(&target)
                    .inspect_err(|_| *h = history::History::default())?;
                if tab == 2 && target == "." {
                    *h = history::History::default();
                    return Ok(());
                }
                if h.target != target {
                    *h = history::History::new(target);
                }
                if h.unloaded() {
                    self.load_history(false)?
                }
            }
            3 => {
                self.loading()?;
                self.info = Value::Null;
                self.info = self.request(json!({"op":"info"}))?;
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    fn event(&mut self, method: &str, p: &Value) -> Result<bool> {
        if matches!(
            method,
            "winc/documentOpened"
                | "winc/documentChanged"
                | "winc/documentSaved"
                | "winc/documentClosed"
        ) && self.backend.is_some()
            && (self.remote.is_none() || self.connected)
        {
            let svn = self.svn();
            self.editor_ops
                .handle_document_event(method, p, &svn, &self.root, self.epoch)?;
        }
        if method == "winc/filesChanged" && self.remote.is_none() {
            self.editor_ops.invalidate_marks()?;
        }

        if matches!(
            method,
            "winc/pageClosed" | "winc/connectionChanged" | "winc/action"
        ) || (method == "winc/change" && p["id"] == "tabs")
        {
            self.scan_id = None;
        }
        match method {
            "winc/initialize" | "winc/settingsChanged" => {
                let s = &p["settings"];
                svn::set_language(s["messageLanguage"].as_str().unwrap_or("auto"));
                self.limit = s["logLimit"].as_u64().unwrap_or(50).clamp(1, 500) as usize;
                if method == "winc/initialize" {
                    self.marks.initialize(p);
                    self.editor_ops.initialize(p);
                    self.workspace(&p["workspace"])?;
                } else {
                    self.marks.enabled = s["explorerMarks"] == true;
                    self.editor_ops.settings(p)?;
                    if self.editor_ops.active() && self.remote.is_none() && self.backend.is_none() {
                        self.discover();
                    }
                    if !self.marks.active() {
                        self.marks.clear()?;
                    } else if self.remote.is_some() && self.connected {
                        self.scan_at = Some(Instant::now());
                    } else if self.remote.is_none() {
                        self.discover();
                        self.watch_local()?;
                        if self.refresh_marks().is_err() {
                            self.marks.clear()?;
                        }
                    }
                }
            }
            "winc/workspaceChanged" => self.workspace(p)?,
            "winc/connectionChanged" if self.remote.is_some() => {
                let r = self.remote.as_mut().unwrap();
                if p["host"] != r.host {
                    return Ok(false);
                }
                self.stage.incoming = Default::default();
                r.epoch = self.epoch;
                r.clear_snapshots();
                let lost = p["state"] != "connected";
                self.connected = !lost;
                self.marks.clear()?;
                self.editor_ops.clear()?;
                self.pending_remote_action = None;
                self.show_page_request = None;
                self.stage.cancel();
                self.info = Value::Null;
                self.preview = None;
                self.logs = Default::default();
                self.backend = Some(Backend::new(self.svn(), ".".into(), self.limit));
                if lost {
                    self.error = t("remote.failed").into();
                    self.stage.clear_files();
                } else if self.open {
                    self.show(self.tab, None)?;
                    if self.marks.active() {
                        self.scan_at = Some(Instant::now());
                    }
                } else if self.marks.active() {
                    self.scan_at = Some(Instant::now());
                }
            }
            "winc/activeEditorChanged" => {
                self.active = self.editor_path(p);
                return Ok(false);
            }
            "winc/pageOpened" | "winc/pageResized" if p["page"] == "svn" => {
                // Stock Winc caps its centered column at 1200 logical pixels.
                let capped = p["width"].as_f64().is_some_and(|w| w >= 1200.0);
                let changed = self.splitter.resize(&p["height"]) || self.capped_width != capped;
                self.capped_width = capped;
                // Only very narrow columns need an exact filename width.
                let width = p["width"]
                    .as_f64()
                    .map_or(self.changes_width.max(146), |w| {
                        if w < staging::MIN_TREE_ROW as f64 {
                            w as usize
                        } else if w < 480. {
                            staging::MIN_TREE_ROW
                        } else {
                            480
                        }
                    });
                let resized = width != self.changes_width;
                self.changes_width = width;
                if method == "winc/pageResized" {
                    return Ok(self.open
                        && ((changed && matches!(self.tab, 1 | 2)) || (resized && self.tab == 0)));
                }
                self.open = true;
            }
            "winc/pageClosed" => {
                self.open = false;
                self.stage.cancel();
                self.splitter.cancel();
                self.preview = None;
                self.pending_remote_action = None;
            }
            "winc/action" => {
                let action = p["action"].as_str().unwrap_or_default();
                if action == "remote-compare" {
                    let r = self
                        .remote
                        .as_ref()
                        .filter(|_| self.connected)
                        .context(t("remote.failed"))?;
                    let name = self
                        .editor_path(&p["context"])
                        .filter(|v| v != ".")
                        .context(t("script.outsideProject"))?;
                    let svn = self.svn();
                    let row =
                        svn.change(&name)?
                            .unwrap_or((name.clone(), " ".into(), String::new()));
                    if !matches!(row.1.as_str(), "D" | "!") {
                        let meta = r.metadata(std::iter::once(name.as_str()))?;
                        ensure!(
                            meta.get(&name).is_some_and(|m| m.0 == 0x8000),
                            t("script.regularFile")
                        );
                    }
                    self.compare(row)?;
                    return Ok(false);
                }
                if action == "remote-rollback" {
                    ensure!(self.remote.is_some() && self.connected, t("remote.failed"));
                    let svn = self.svn();
                    let result =
                        self.editor_ops
                            .revert_hunk(&svn, &self.root, self.epoch, &p["context"]);
                    if let Err(e) = result {
                        send(
                            "winc/notify",
                            json!({"message":e.to_string(),"level":"error"}),
                        )?;
                    }
                    return Ok(false);
                }
                let remote_action = action.strip_prefix("remote-");
                if remote_action.is_some() && (self.remote.is_none() || !self.connected) {
                    return Ok(false);
                }
                let tab = match action {
                    "commit"
                    | "scope"
                    | "changes"
                    | "remote-compare"
                    | "remote-stage"
                    | "remote-unstage"
                    | "remote-revert"
                    | "remote-update"
                    | "remote-resolve-working" => 0,
                    "log" | "search" => 1,
                    "history" => 2,
                    "info" => 3,
                    _ => return Ok(false),
                };
                self.focus = match action {
                    "commit" => Some("message"),
                    "scope" => Some("scope"),
                    "search" => Some("query"),
                    _ => None,
                };
                if tab == 0 {
                    self.stage.reset_scope(action == "scope");
                }
                let path = self.editor_path(&p["context"]);
                // Capture the context at the user gesture. Never substitute the later
                // active editor, or an identically named file on a different host.
                if let Some(action) = remote_action {
                    ensure!(
                        action == "update" || path.as_ref().is_some_and(|p| p != "."),
                        t("script.outsideProject")
                    );
                    self.pending_remote_action = Some((action.into(), path.clone()));
                } else {
                    self.pending_remote_action = None;
                }
                if !self.open {
                    self.tab = tab;
                    if tab == 2 {
                        self.pending_file = path
                    }
                    self.show_sidebar()?;
                    return Ok(false);
                }
                self.show(tab, path)?;
                self.finish_remote_action()?;
            }
            "winc/change" if self.open && p["page"] == "svn" && p["id"] == "working-copy" => {
                self.choose_root(&p["value"])?;
            }
            "winc/filesChanged"
                if self.remote.is_none()
                    && self.open
                    && self.workspace.needs_scan(p)
                    && self.discover() =>
            {
                self.show(self.tab, None)?;
            }
            "winc/documentSaved" if self.remote.is_some() => {
                if !self.can_scan() {
                    if self.can_scan_marks() && self.editor_path(p).is_some_and(|n| n != ".") {
                        self.scan_at = Some(Instant::now());
                    }
                    return Ok(false);
                }
                let Some(name) = self.editor_path(p).filter(|n| n != ".") else {
                    return Ok(false);
                };
                self.scan_id = None;
                if self.saved(&name).is_err() {
                    self.refresh(false)?
                }
            }
            "winc/filesChanged" if self.remote.is_some() => return Ok(false),
            "winc/filesChanged" | "winc/documentSaved"
                if self.remote.is_none()
                    && self.marks.active()
                    && (!self.open || self.tab != 0) =>
            {
                if self.workspace.needs_scan(p) {
                    self.discover();
                }
                if self.refresh_marks().is_err() {
                    self.marks.clear()?;
                }
                return Ok(false);
            }
            "winc/documentSaved" | "winc/filesChanged"
                if self.open
                    && self.backend.is_some()
                    && self.tab == 0
                    && !self.stage.confirming() =>
            {
                self.refresh(false)?
            }
            "winc/click" | "winc/activate" | "winc/input" | "winc/submit" | "winc/change"
            | "winc/nodeMenu"
                if self.open && p["page"] == "svn" && self.backend.is_some() =>
            {
                if method == "winc/change" && p["id"] == "tabs" {
                    let tab = p["value"]
                        .as_u64()
                        .filter(|n| *n < 4)
                        .context("Invalid tab")?;
                    self.show(tab as usize, None)?;
                } else {
                    self.error.clear();
                    return match self.tab {
                        0 => self.stage_event(method, p),
                        1 | 2 => self.history_event(method, p),
                        3 if method == "winc/click" => {
                            match p["id"].as_str() {
                                Some("refresh") => self.show(3, None)?,
                                Some("copy-url") => copy_text(
                                    self.info["url"]
                                        .as_str()
                                        .filter(|s| !s.is_empty())
                                        .context(t("panel.stale"))?,
                                )?,
                                Some("copy-all") => copy_text(
                                    self.info["text"].as_str().context(t("panel.stale"))?,
                                )?,
                                _ => return Ok(false),
                            }
                            Ok(true)
                        }
                        _ => Ok(false),
                    };
                }
            }
            _ => return Ok(false),
        }
        if self.open
            && matches!(
                method,
                "winc/pageOpened" | "winc/workspaceChanged" | "winc/settingsChanged"
            )
        {
            if self.remote.is_none() && method != "winc/settingsChanged" {
                self.discover();
                self.watch_local()?;
            }
            let path = self.pending_file.take();
            self.show(self.tab, path)?;
            self.finish_remote_action()?;
            if self.marks.active() && self.remote.is_some() && self.connected && self.tab != 0 {
                self.scan_at = Some(Instant::now());
            }
        }
        Ok(true)
    }
    fn tabs(&self, loading: bool) -> Value {
        let titles = [
            "panel.changes",
            "sidebar.log",
            "sidebar.history",
            "sidebar.info",
        ]
        .map(t);
        // Keep scrollable panes below the tab switcher.
        json!({"type":"tabs","id":"tabs","titles":titles,"selected":self.tab,"loading":loading,
            "children":titles.map(|_|json!({"type":"box","children":[]}))})
    }

    // Flush a separate frame before the synchronous SVN call. The normal event
    // render replaces it on both success and error.
    fn loading(&self) -> Result<()> {
        let label = [
            "panel.loading",
            "log.loading",
            "sidebar.loadingHistory",
            "info.loading",
        ][self.tab];
        let mut nodes = vec![self.tabs(true)];
        if matches!(self.tab, 1 | 2) {
            self.logs[self.tab - 1].toolbar(&mut nodes, self.tab == 2, true);
        }
        nodes.push(line(vec![
            json!({"type":"progress","id":"loading","kind":"spinner"}),
            text(t(label)),
        ]));
        render(nodes)
    }

    fn nodes(&self) -> Vec<Value> {
        let mut nodes = Vec::new();
        if self.backend.is_some() {
            nodes.push(self.tabs(false));
        }
        if self.remote.is_none() {
            self.root_picker(&mut nodes);
        }
        if self.backend.is_none() {
            return nodes;
        }
        if !self.error.is_empty() {
            nodes.push(json!({"type":"text","tone":"error","text":self.error}));
        }
        match self.tab {
            1 | 2 => self.logs[self.tab - 1].nodes(
                &mut nodes,
                self.tab == 2,
                self.capped_width,
                &self.splitter,
            ),
            3 => {
                nodes.push(line(vec![
                    text(t("info.title")),
                    icon("refresh", "panel.refresh", "refresh"),
                ]));
                nodes.push(text(&format!(
                    "{}: {} · {}",
                    t("info.build"),
                    env!("CARGO_PKG_VERSION"),
                    option_env!("WINC_SVN_BUILD_ID").unwrap_or("unidentified-source-build")
                )));
                if let Some(body) = self.info["text"].as_str() {
                    nodes.push(
                        json!({"type":"box","id":"report","grow":true,"children":[text(body)]}),
                    );
                    let mut actions = vec![button("copy-all", "info.copyAll")];
                    if self.info["url"].as_str().is_some_and(|s| !s.is_empty()) {
                        actions.push(button("copy-url", "info.copyUrl"))
                    }
                    nodes.push(line(actions));
                }
            }
            _ => {
                let token = self.menu_token();
                self.stage.nodes(
                    &mut nodes,
                    self.remote.is_some(),
                    self.changes_width,
                    self.marks.native_menus.then_some(token.as_str()),
                    self.marks
                        .multi_tree
                        .then_some((self.marks.tree_limit, self.marks.tree_depth)),
                );
            }
        }
        nodes
    }
}

fn render(nodes: Vec<Value>) -> Result<()> {
    send(
        "winc/render",
        json!({"page":"svn","width":"wide","nodes":nodes}),
    )
}

fn text(value: &str) -> Value {
    json!({"type":"text","text":value})
}
fn line(children: Vec<Value>) -> Value {
    json!({"type":"box","direction":"row","gap":4,"align":"center","children":children})
}
fn button(id: &str, key: &'static str) -> Value {
    json!({"type":"button","id":id,"text":t(key)})
}
fn primary(id: &str, key: &'static str, disabled: bool) -> Value {
    json!({"type":"button","id":id,"text":t(key),"primary":true,"disabled":disabled})
}
fn icon(id: &str, key: &'static str, name: &str) -> Value {
    json!({"type":"button","id":id,"text":t(key),"tooltip":t(key),"subtle":true,"compact":true,"icon":format!("winc:{name}")})
}
fn menu(id: &str, options: Vec<&str>) -> Value {
    json!({"type":"select","id":id,"kind":"menu","icon":"winc:list","compact":true,"tooltip":t("ui.more"),"options":options})
}
// Winc applies node and text budgets to the entire page, including both history trees.
const BATCH: usize = 250;

fn page_controls(kind: &str, offset: usize, len: usize) -> Value {
    line(vec![
        json!({"type":"button","text":"‹","id":format!("prev-{kind}"),"disabled":offset==0}),
        text(&format!(
            "{}–{} / {}",
            offset + 1,
            (offset + BATCH).min(len),
            len
        )),
        json!({"type":"button","text":"›","id":format!("next-{kind}"),"disabled":offset+BATCH>=len}),
    ])
}

// The CLI reads stdin into a new editor document in the running instance.
fn show_patch(patch: Value) -> Result<()> {
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(crate::tools::executable("winc").context(t("requires.winc"))?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    cmd.arg("-").stdin(Stdio::piped()).stdout(Stdio::null());
    let mut child = cmd.spawn()?;
    let written = child
        .stdin
        .take()
        .unwrap()
        .write_all(patch.as_str().unwrap().as_bytes());
    ensure!(child.wait()?.success(), "Winc");
    written?;
    Ok(())
}

// Winc exposes text selection, but no clipboard message in 0.4.0.
fn copy_text(text: &str) -> Result<()> {
    use std::process::{Command, Stdio};
    #[cfg(target_os = "macos")]
    let tools = ["pbcopy"];
    #[cfg(target_os = "windows")]
    let tools = ["clip"];
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let tools = ["wl-copy", "xclip", "xsel"];
    let (name, exe) = tools
        .iter()
        .find_map(|name| crate::tools::executable(name).map(|exe| (*name, exe)))
        .context(t("sidebar.clipboard"))?;
    let mut cmd = Command::new(exe);
    match name {
        "xclip" => {
            cmd.args(["-selection", "clipboard"]);
        }
        "xsel" => {
            cmd.args(["--clipboard", "--input"]);
        }
        _ => {}
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    #[cfg(windows)]
    let data: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    #[cfg(not(windows))]
    let data = text.as_bytes();
    let written = child.stdin.take().unwrap().write_all(data.as_ref());
    ensure!(child.wait()?.success(), t("sidebar.clipboard"));
    written?;
    send("winc/notify", json!({"message":t("info.copied")}))
}
