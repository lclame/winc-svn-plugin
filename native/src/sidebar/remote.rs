//! Winc owns the SSH connection. The sidebar worker serializes commands, while
//! the stdin reader routes replies directly so UI events cannot block a reply.
use super::*;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

pub(crate) const FORMAT: &str = "--format=%f:%s:%y|%z|%i|%n";
static PENDING: Mutex<Option<(u64, mpsc::Sender<Value>)>> = Mutex::new(None);
// Keep background replies (including errors) separate from foreground RPCs.
pub(super) const STATS_ID: u64 = 1 << 48;
static SESSION: AtomicU64 = AtomicU64::new(0);

pub(super) fn scan_xml(r: &Value) -> Result<&str> {
    ensure!(
        r["code"] == 0
            && r["timedOut"] != true
            && r["stdoutTruncated"] != true
            && r["stderrTruncated"] != true
            && r["stderr"].as_str().unwrap_or("").trim().is_empty(),
        t("remote.failed")
    );
    let xml = r["stdout"]
        .as_str()
        .filter(|v| !v.contains('\u{fffd}'))
        .context(t("remote.large"))?;

    Ok(xml)
}
pub(super) fn invalidate() -> u64 {
    let mut pending = PENDING.lock().unwrap();
    let epoch = SESSION.fetch_add(1, Ordering::SeqCst) + 1;
    pending.take();
    epoch
}
pub(super) fn route(msg: &Value) -> bool {
    if !msg["method"].is_null() {
        return false;
    }
    let mut slot = PENDING.lock().unwrap();
    if slot.as_ref().is_some_and(|(id, _)| msg["id"] == *id) {
        let (_, tx) = slot.take().unwrap();
        let _ = tx.send(msg.clone());
        return true;
    }
    false
}

/// Foreground host requests share the same serialized reply slot as svn.
pub(super) fn host_request(epoch: u64, method: &str, params: Value) -> Result<Value> {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let body = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}).to_string();
    ensure!(body.len() <= DIFF_LIMIT, t("sidebar.tooLarge"));
    let (tx, rx) = mpsc::channel();
    {
        let mut slot = PENDING.lock().unwrap();
        ensure!(
            slot.is_none() && SESSION.load(Ordering::SeqCst) == epoch,
            t("remote.failed")
        );
        frame(body)?;
        *slot = Some((id, tx));
    }
    let reply = rx.recv_timeout(Duration::from_secs(if method == "winc/showPick" {
        120
    } else {
        10
    }));
    PENDING.lock().unwrap().take();
    ensure!(SESSION.load(Ordering::SeqCst) == epoch, t("remote.failed"));
    let reply = reply.context(t("remote.failed"))?;
    if let Some(error) = reply["error"]["message"].as_str() {
        anyhow::bail!("{error}");
    }
    reply.get("result").cloned().context(t("remote.failed"))
}

#[derive(Clone)]
pub(crate) struct Remote {
    pub host: String,
    pub root: String,
    pub epoch: u64,
    snapshots: Arc<Mutex<std::collections::VecDeque<(String, Vec<u8>)>>>,
}

// Winc decodes process stdout as UTF-8. The manifest pins the entire decoder.
#[derive(Debug)]
pub(super) struct LossyCat;
impl std::fmt::Display for LossyCat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(t("remote.large"))
    }
}
impl std::error::Error for LossyCat {}

const GBK_PREVIEW: &str = r#"exec("import os,sys,stat,subprocess,re\nrev,p=sys.stdin.buffer.read().decode('utf8').split('\\n',1)\nif rev=='BASE':\n parts=p.split('/')\n if any(x in ('','.','..','.svn') for x in parts): sys.exit('Invalid path')\n for x in parts[:-1]:\n  fd=os.open(x,os.O_DIRECTORY|os.O_NOFOLLOW)\n  os.fchdir(fd)\n  os.close(fd)\n if not stat.S_ISREG(os.lstat(parts[-1]).st_mode): sys.exit('Not a regular file')\n p='./'+parts[-1]+'@'\nelif not (re.fullmatch('[0-9]+',rev) and p.startswith('^/') and p.endswith('@'+rev) and not any(x in p for x in '\\r\\n\\0')):\n sys.exit('Invalid repository revision')\ndef text(b):\n if len(b)>1048576 or b'\\0' in b: sys.exit('Binary or oversized file')\n try: return b.decode('utf8')\n except UnicodeDecodeError: return b.decode('gbk')\nwith subprocess.Popen(['svn','--non-interactive','cat','-r',rev,'--',p],stdout=subprocess.PIPE) as proc:\n content=text(proc.stdout.read(1048577))\n if proc.wait(): sys.exit('svn cat failed')\nsys.stdout.buffer.write(content.encode('utf8'))")"#;

impl Remote {
    pub fn clear_snapshots(&self) {
        self.snapshots.lock().unwrap().clear();
    }

    // Only cache read-only snapshots. BASE is keyed by the pristine checksum,
    // so an update outside Winc can't silently reuse the old comparison.
    pub fn snapshot(&self, revision: &str, target: &str) -> Result<Vec<u8>> {
        let base = revision == "BASE";
        let key = if base {
            let xml = self.run(
                vec!["svn", "--non-interactive", "info", "--xml", "--", target],
                "",
                false,
            )?;
            roxmltree::Document::parse(&xml)?
                .descendants()
                .find(|n| n.has_tag_name("checksum"))
                .and_then(|n| n.text())
                .map(|sum| format!("{target}:{sum}"))
        } else {
            Some(target.to_owned())
        };
        if let Some(k) = &key {
            let cache = self.snapshots.lock().unwrap();
            if let Some((_, data)) = cache.iter().find(|(name, _)| name == k) {
                return Ok(data.clone());
            }
        }
        let path = if base {
            target
                .strip_prefix("./")
                .and_then(|p| p.strip_suffix('@'))
                .context(t("script.invalidLogPath"))?
        } else {
            target
        };
        let read = || {
            self.run(
                vec![
                    "svn",
                    "--non-interactive",
                    "cat",
                    "-r",
                    revision,
                    "--",
                    target,
                ],
                "",
                false,
            )
        };
        let decode = || self.decoded_cat(revision, path);
        // Prefer a single strict decode for source files. UTF-8 still works
        // on hosts with no Python interpreter.
        let source = matches!(
            path.rsplit_once('.')
                .map(|(_, s)| s.split('@').next().unwrap().to_ascii_lowercase())
                .as_deref(),
            Some("c" | "cpp" | "h" | "hpp" | "cc")
        );
        let text = if source {
            decode().or_else(|_| read())?
        } else {
            match read() {
                Err(e) if e.is::<LossyCat>() => decode()?,
                other => other?,
            }
        };
        let bytes = text.into_bytes();
        if let Some(k) = key
            && bytes.len() <= DIFF_LIMIT
            && SESSION.load(Ordering::SeqCst) == self.epoch
        {
            let mut cache = self.snapshots.lock().unwrap();
            while cache.len() >= 32
                || cache.iter().map(|(_, v)| v.len()).sum::<usize>() + bytes.len() > 8 * DIFF_LIMIT
            {
                cache.pop_front();
            }
            cache.push_back((k, bytes.clone()));
        }
        Ok(bytes)
    }

    fn decoded_cat(&self, revision: &str, target: &str) -> Result<String> {
        self.run(
            vec!["python3", "-I", "-S", "-c", GBK_PREVIEW],
            &format!("{revision}\n{target}"),
            false,
        )
    }
}

impl Remote {
    pub fn new(place: &Value, epoch: u64) -> Option<Self> {
        let host = place["host"].as_str()?;
        let root = place["path"].as_str()?;
        if host.is_empty() || !root.starts_with('/') || root.split('/').any(|p| p == "..") {
            return None;
        }
        Some(Self {
            host: host.into(),
            root: root.into(),
            epoch,
            snapshots: Default::default(),
        })
    }
    pub fn relative(&self, path: &str) -> Result<String> {
        let p = if path.starts_with('/') {
            path.strip_prefix(self.root.trim_end_matches('/'))
                .and_then(|s| s.strip_prefix('/'))
                .context(t("script.outsideProject"))?
        } else {
            path.strip_prefix("./").unwrap_or(path)
        };
        ensure!(
            p == "."
                || (!p.contains(['\\', '\r', '\n', '\0'])
                    && p.split('/').all(|s| !matches!(s, "" | "." | ".." | ".svn"))),
            "{}",
            t("script.outsideProject")
        );
        Ok(p.into())
    }
    pub fn file(&self, path: &str) -> Result<Value> {
        Ok(
            json!({"remote":{"host":self.host,"path":format!("{}/{}",self.root.trim_end_matches('/'),self.relative(path)?)}}),
        )
    }
    pub fn editor_path(&self, place: &Value) -> Option<String> {
        let r = &place["remote"];
        if r["host"] != self.host {
            return None;
        }
        self.relative(r["path"].as_str()?).ok()
    }
    // Statistics return to the event queue with a distinct id, so a user
    // action can issue a foreground RPC while this read is still in flight.
    pub fn request_stats(&self, names: &[String]) -> Result<u64> {
        let mut argv = vec![
            "svn",
            "--non-interactive",
            "diff",
            "--internal-diff",
            "--depth",
            "empty",
            "--ignore-properties",
            "--",
        ]
        .into_iter()
        .map(String::from)
        .collect::<Vec<_>>();
        for name in names {
            argv.push(format!("./{}", self.relative(name)?));
        }
        self.background(argv)
    }

    pub fn scan(&self, show_updates: bool) -> Result<u64> {
        let mut args = vec![
            "svn",
            "--non-interactive",
            "status",
            "--xml",
            "--ignore-externals",
            "--depth",
            "infinity",
        ];
        if show_updates {
            args.push("--show-updates");
        }
        args.extend(["--", "./.@"]);
        self.background(args.into_iter().map(String::from).collect())
    }
    fn background(&self, argv: Vec<String>) -> Result<u64> {
        let id = STATS_ID + NEXT.fetch_add(1, Ordering::Relaxed);
        let body=json!({"jsonrpc":"2.0","method":"winc/run","id":id,
            "params":{"cwd":{"remote":{"host":self.host,"path":self.root}},"argv":argv,"stdin":"","timeout":60}}).to_string();
        ensure!(
            body.len() <= DIFF_LIMIT && argv.len() <= 1024,
            t("sidebar.tooLarge")
        );
        let _guard = PENDING.lock().unwrap();
        ensure!(
            SESSION.load(Ordering::SeqCst) == self.epoch,
            t("remote.failed")
        );
        frame(body)?;
        Ok(id)
    }

    fn run(&self, argv: Vec<&str>, stdin: &str, write: bool) -> Result<String> {
        ensure!(
            argv.len() <= 1024 && stdin.len() <= 512 * 1024,
            "{}",
            t("sidebar.tooLarge")
        );
        let timeout = if write { 600 } else { 60 };
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let body = json!({"jsonrpc":"2.0","method":"winc/run","id":id,
            "params":{"cwd":{"remote":{"host":self.host,"path":self.root}},
            "argv":argv,"stdin":stdin,"timeout":timeout}})
        .to_string();
        ensure!(body.len() <= DIFF_LIMIT, "{}", t("sidebar.tooLarge"));
        let (tx, rx) = mpsc::channel();
        {
            let mut pending = PENDING.lock().unwrap();
            ensure!(
                SESSION.load(Ordering::SeqCst) == self.epoch,
                "{}",
                t("remote.failed")
            );
            frame(body)?;
            *pending = Some((id, tx));
        }
        let reply = rx.recv_timeout(Duration::from_secs(timeout + 5));
        PENDING.lock().unwrap().take();
        let warning = if write { t("remote.unknown") } else { "" };
        if write && reply.is_err() {
            send("winc/notify", json!({"message":warning,"level":"error"}))?;
        }
        let msg = reply.with_context(|| format!("{} {warning}", t("remote.failed")))?;
        let r = &msg["result"];
        let err = msg["error"]["message"]
            .as_str()
            .or_else(|| r["stderr"].as_str())
            .unwrap_or("")
            .trim();
        ensure!(
            r["code"] == 0 && r["timedOut"] != true,
            "{} {warning}\n{}",
            t("remote.failed"),
            err.chars().take(1800).collect::<String>()
        );
        ensure!(
            r["stdoutTruncated"] != true && r["stderrTruncated"] != true,
            "{} {warning}",
            t("remote.large")
        );
        if argv[1] == "--non-interactive" && argv[2] == "status" {
            ensure!(err.is_empty(), "{err}")
        }
        let text = r["stdout"].as_str().context(t("remote.failed"))?;
        if text.contains('\u{fffd}') {
            if argv.get(2) == Some(&"cat") {
                return Err(LossyCat.into());
            }
            ensure!(
                argv[0] == "svn" && !argv.contains(&"--xml") && !matches!(argv[2], "cat" | "diff"),
                "{}",
                t("remote.large")
            );
            send("winc/notify", json!({"message":t("remote.encoding")}))?;
        }
        Ok(text.into())
    }

    pub fn svn(&self, args: &[&str], input: Option<&str>) -> Result<Vec<u8>> {
        let write = matches!(
            args[0],
            "add" | "delete" | "revert" | "commit" | "changelist" | "update" | "resolve"
        );
        if write {
            self.clear_snapshots();
        }
        if let ["cat", "-r", rev, "--", target] = args
            && target.starts_with("^/")
            && rev.parse::<u64>().is_ok()
        {
            return self.snapshot(rev, target);
        }
        let mut argv = vec!["svn", "--non-interactive"];
        argv.extend_from_slice(args);
        Ok(self.run(argv, input.unwrap_or(""), write)?.into_bytes())
    }

    pub fn validate_targets<'a>(
        &self,
        targets: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> Result<()> {
        let mut inspect = Vec::new();
        for (path, code) in targets {
            self.relative(path)?;
            if matches!(code, "!" | "D") {
                // Deleted parents need not exist. SVN checks these against its metadata.
                continue;
            }
            inspect.push(path);
        }
        let meta = self.metadata(inspect.into_iter())?;
        ensure!(
            meta.values().all(|v| matches!(v.0, 0x4000 | 0x8000)),
            t("script.regularFile")
        );
        Ok(())
    }

    // GNU stat does not follow final symlinks. Check each ancestor before allowing
    // a write, and never interpret a missing result as a regular file.
    pub fn metadata<'a>(
        &self,
        names: impl Iterator<Item = &'a str>,
    ) -> Result<HashMap<String, (u32, u64, String)>> {
        let mut paths = BTreeSet::new();
        let mut parents = BTreeSet::new();
        for name in names {
            self.relative(name)?;
            if name == "." {
                continue;
            }
            let mut path = name;
            loop {
                paths.insert(format!("./{path}"));
                let Some((parent, _)) = path.rsplit_once('/') else {
                    break;
                };
                parents.insert(parent.to_string());
                path = parent;
            }
        }
        let paths: Vec<_> = paths.into_iter().collect();
        let mut result = HashMap::new();
        for chunk in paths.chunks(900) {
            let mut argv = vec!["stat", FORMAT, "--"];
            argv.extend(chunk.iter().map(String::as_str));
            let output = self.run(argv, "", false)?;
            let mut lines = output.lines();
            for target in chunk {
                let line = lines.next().context(t("panel.stale"))?;
                let mut parts = line.splitn(4, '|');
                let mut fields = parts.next().unwrap().splitn(3, ':');
                let mode = u32::from_str_radix(fields.next().unwrap(), 16)? & 0xf000;
                let size = fields.next().context(t("panel.stale"))?.parse()?;
                let stamp = format!(
                    "{}|{}|{}",
                    fields.next().context(t("panel.stale"))?,
                    parts.next().context(t("panel.stale"))?,
                    parts.next().context(t("panel.stale"))?
                );
                ensure!(
                    parts.next() == Some(target.as_str()),
                    "{}",
                    t("panel.stale")
                );
                result.insert(target[2..].to_owned(), (mode, size, stamp));
            }
            ensure!(lines.next().is_none(), "{}", t("panel.stale"));
        }

        ensure!(
            parents
                .iter()
                .all(|path| result.get(path).is_some_and(|v| v.0 == 0x4000)),
            t("script.regularFile")
        );
        Ok(result)
    }
}
