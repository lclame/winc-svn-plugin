//! Exercise the installed protocol with a private working copy.
mod support;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use support::{FILE, Repo};

struct Host {
    child: Child,
    out: std::sync::mpsc::Receiver<Value>,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.child.stdin.take();
        self.child.wait().unwrap();
    }
}

impl Host {
    fn start(repo: &Repo) -> Self {
        Self::launch(
            repo,
            std::path::Path::new(env!("CARGO_BIN_EXE_winc-svn-ui")),
        )
    }

    fn launch(repo: &Repo, exe: &std::path::Path) -> Self {
        let mut child = Command::new(exe)
            .env("PATH", &repo.bin)
            .args(["svn", "sidebar"])
            .current_dir(&repo.base)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stream = BufReader::new(child.stdout.take().unwrap());
        let (tx, out) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            while let Some(msg) = Self::read(&mut stream) {
                if tx.send(msg).is_err() {
                    break;
                }
            }
        });
        let mut host = Self { child, out };
        host.send("initialize",json!({"workspace":{"path":repo.wc,"remote":null},"settings":{"messageLanguage":"en-US","logLimit":1}}));
        host.send(
            "pageOpened",
            json!({"page":"svn","tab":7,"width":276,"height":710}),
        );
        host
    }

    fn send(&mut self, method: &str, params: Value) {
        let data =
            json!({"jsonrpc":"2.0","method":format!("winc/{method}"),"params":params}).to_string();
        write!(
            self.child.stdin.as_mut().unwrap(),
            "Content-Length: {}\r\n\r\n{}",
            data.len(),
            data
        )
        .unwrap();
    }

    fn read(stream: &mut impl BufRead) -> Option<Value> {
        let mut line = String::new();
        if stream.read_line(&mut line).unwrap() == 0 {
            return None;
        }
        let len = line
            .trim()
            .strip_prefix("Content-Length: ")
            .expect("expected Winc frame")
            .parse()
            .unwrap();
        let mut body = vec![0; len];
        line.clear();
        if stream.read_line(&mut line).unwrap() == 0 {
            return None;
        }
        assert_eq!(line, "\r\n");
        stream.read_exact(&mut body).unwrap();
        Some(serde_json::from_slice(&body).unwrap())
    }

    fn render(&mut self) -> Value {
        loop {
            let v = self
                .out
                .recv_timeout(std::time::Duration::from_secs(12))
                .expect("expected a Winc response");
            if v["method"] == "winc/render" {
                assert_eq!(v["params"]["page"], "svn");
                return v["params"]["nodes"].clone();
            }
        }
    }
}

#[test]
fn opens_in_the_host_workspace() {
    let repo = Repo::new();
    repo.write(FILE, "edit");
    let mut host = Host::start(&repo);
    let nodes = host.render();
    assert_eq!(
        nodes[0]["titles"],
        json!(["Changes", "Log", "History", "Info"])
    );
    assert!(nodes.to_string().contains(FILE), "{nodes}");
    assert!(nodes.to_string().contains("^/trunk"));
}

fn node<'a>(nodes: &'a Value, id: &str) -> Option<&'a Value> {
    nodes.as_array()?.iter().find_map(|n| {
        if n["id"] == id {
            Some(n)
        } else {
            node(&n["children"], id)
        }
    })
}

impl Host {
    fn change(&mut self, id: &str, value: Value) -> Value {
        self.send("change",json!({"page":"svn","tab":7,"id":id,"property":if id=="tabs" {"selected"} else {"value"},"value":value}));
        self.render()
    }
    fn click(&mut self, id: &str) -> Value {
        self.send("click", json!({"page":"svn","tab":7,"id":id}));
        self.render()
    }
}

#[test]
fn commit_needs_approval_of_the_current_selection() {
    let repo = Repo::new();
    repo.write("other.txt", "edit");
    let mut host = Host::start(&repo);
    let nodes = host.render();
    let check = node(&nodes, "files").unwrap()["children"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|n| n["children"].as_array().into_iter().flatten())
        .find(|n| n["type"] == "checkbox" && n["tooltip"] == "other.txt")
        .unwrap();
    let id = check["id"].as_str().unwrap();
    let nodes = host.change(id, json!(true));
    assert_eq!(node(&nodes, id).unwrap()["value"], true);
    host.send(
        "input",
        json!({"page":"svn","tab":7,"id":"message","value":"first draft"}),
    );
    assert_eq!(node(&host.render(), "commit").unwrap()["disabled"], false);
    let nodes = host.click("commit");
    assert!(node(&nodes, "confirm").is_some());
    assert!(nodes.to_string().contains("other.txt"));
    assert_eq!(
        node(&host.click("cancel"), "message").unwrap()["value"],
        "first draft"
    );
    host.click("commit");
    repo.write(FILE, "outside selection");
    repo.svn(&["changelist", "winc-staged", "--", &format!("{FILE}@")]);
    let failed = host.click("confirm");
    assert_eq!(node(&failed, "message").unwrap()["value"], "first draft");
    assert!(!repo.svn(&["log", "-r", "HEAD"]).contains("first draft"));
    repo.svn(&["changelist", "--remove", "--", &format!("{FILE}@")]);
    host.click("refresh");
    host.click("commit");
    assert_eq!(
        node(&host.click("confirm"), "message").unwrap()["value"],
        ""
    );
    assert!(repo.svn(&["log", "-r", "HEAD"]).contains("first draft"));
    let status = repo.svn(&["status"]);
    assert!(status.contains(FILE) && !status.contains("other.txt"));
}

#[test]
fn tabs_keep_draft_search_and_separate_file_history() {
    let repo = Repo::new();
    repo.write("other.txt", "second");
    repo.svn(&["commit", "-m", "only other"]);
    repo.write(FILE, "unsaved selection");
    let mut host = Host::start(&repo);
    host.render();
    host.send("input", json!({"page":"svn","id":"message","value":"草稿"}));
    host.render();
    let log = host.change("tabs", json!(1));
    assert_eq!(log[0]["selected"], 1);
    assert!(log.to_string().contains("only other"));
    host.send("submit", json!({"page":"svn","id":"query","value":"r2"}));
    assert!(host.render().to_string().contains("initial"));
    host.send(
        "action",
        json!({"action":"history","context":{"path":repo.wc.join(FILE)}}),
    );
    let history = host.render();
    assert_eq!(history[0]["selected"], 2);
    assert!(history.to_string().contains("initial"));
    assert!(!history.to_string().contains("only other"));
    let info = host.change("tabs", json!(3));
    assert!(
        info.to_string()
            .contains(repo.svn(&["info", "--show-item", "url", "."]).trim())
    );
    let log = host.change("tabs", json!(1));
    assert_eq!(node(&log, "query").unwrap()["value"], "r2");
    assert!(log.to_string().contains("initial"));
    assert_eq!(
        node(&host.change("tabs", json!(0)), "message").unwrap()["value"],
        "草稿"
    );
    host.send(
        "workspaceChanged",
        json!({"path":null,"remote":{"path":repo.wc}}),
    );
    let remote = host.render();
    assert!(node(&remote, "message").is_none());
    assert!(!remote.to_string().contains(FILE));
}

#[test]
fn scope_is_explicit_and_single_file_commit_does_not_include_siblings() {
    let repo = Repo::new();
    repo.write(FILE, "not selected");
    repo.write("other.txt", "selected");
    let mut host = Host::start(&repo);
    host.render();
    host.send("action", json!({"action":"scope"}));
    let nodes = host.render();
    let options = node(&nodes, "scope").unwrap()["options"]
        .as_array()
        .unwrap();
    let i = options.iter().position(|s| s == "other.txt").unwrap();
    host.change("scope", json!(i));
    host.send(
        "submit",
        json!({"page":"svn","id":"message","value":"only one"}),
    );
    let prompt = host.render();
    assert!(prompt.to_string().contains("other.txt") && !prompt.to_string().contains(FILE));
    host.click("confirm");
    let status = repo.svn(&["status"]);
    assert!(status.contains(FILE) && !status.contains("other.txt"));
}

#[test]
fn file_menu_and_clicks_use_the_selected_row() {
    let repo = Repo::new();
    repo.write("other.txt", "new value");
    let mut host = Host::start(&repo);
    let nodes = host.render();
    let row = node(&nodes, "files").unwrap()["children"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|n| n["children"].as_array().into_iter().flatten())
        .find(|n| n["tooltip"] == "other.txt")
        .unwrap();
    let key = row["id"].as_str().unwrap().strip_prefix("check-").unwrap();
    let id = format!("file-{key}");
    host.send("click", json!({"page":"svn","id":id}));
    loop {
        let msg = host
            .out
            .recv_timeout(std::time::Duration::from_secs(4))
            .expect("expected file diff");
        if msg["method"] == "winc/showDiff" {
            assert_eq!(msg["params"]["left"]["text"], "base\n");
            assert_eq!(
                msg["params"]["right"]["path"],
                json!(repo.wc.join("other.txt"))
            );
            break;
        }
    }
    host.send("activate", json!({"page":"svn","id":id}));
    loop {
        let msg = host
            .out
            .recv_timeout(std::time::Duration::from_secs(4))
            .expect("expected file open");
        if msg["method"] == "winc/openFile" {
            assert_eq!(msg["params"]["path"], json!(repo.wc.join("other.txt")));
            break;
        }
    }
    let menu = format!("menu-{key}");
    let options = node(&nodes, &menu).unwrap()["options"].as_array().unwrap();
    let revert = options
        .iter()
        .position(|v| v.as_str().unwrap().contains("Revert"))
        .unwrap();
    host.send("change", json!({"page":"svn","id":menu,"value":revert}));
    let mut prompt = host.render();
    if node(&prompt, "cancel").is_none() {
        prompt = host.render()
    }
    assert!(node(&prompt, "cancel").is_some());
    host.click("cancel");
    assert!(repo.svn(&["status"]).contains("other.txt"));
}

#[test]
#[ignore = "run after packaging"]
fn packaged_entry_speaks_the_sidebar_protocol() {
    use std::path::Path;
    let repo = Repo::new();
    let prefix = format!(
        "winc-svn-plugin-{}-{}-",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS
    );
    let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../dist");
    let zip = std::fs::read_dir(dist)
        .unwrap()
        .flatten()
        .filter(|f| f.file_name().to_string_lossy().starts_with(&prefix))
        .max_by_key(|f| f.metadata().unwrap().modified().unwrap())
        .unwrap();
    let dir = repo.base.join("plugin with spaces");
    zip::ZipArchive::new(std::fs::File::open(zip.path()).unwrap())
        .unwrap()
        .extract(&dir)
        .unwrap();
    let m: Value =
        serde_json::from_slice(&std::fs::read(dir.join("plugin.json")).unwrap()).unwrap();
    let relative = format!("bin/winc-svn-ui{}", std::env::consts::EXE_SUFFIX);
    let exe = format!("${{plugin:dir}}/{relative}");
    assert_eq!(m["main"]["command"], format!("{exe} svn sidebar"));
    assert_eq!(m["permissions"][0]["command"], exe);
    let mut host = Host::launch(&repo, &dir.join(relative));
    assert!(host.render().to_string().contains("^/trunk"));
}

#[cfg(unix)]
#[test]
fn copy_address_uses_the_raw_url_and_failed_refresh_removes_copy_actions() {
    use std::os::unix::fs::PermissionsExt;
    let repo = Repo::new();
    let helper = repo.bin.join(if cfg!(target_os = "macos") {
        "pbcopy"
    } else {
        "wl-copy"
    });
    std::fs::write(&helper, "#!/bin/sh\n/bin/cat > copied\n").unwrap();
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut host = Host::start(&repo);
    host.render();
    let info = host.change("tabs", json!(3));
    assert!(node(&info, "copy-url").is_some());
    host.click("copy-url");
    assert_eq!(
        std::fs::read_to_string(repo.base.join("copied")).unwrap(),
        repo.svn(&["info", "--show-item", "url", "."]).trim()
    );
    std::fs::rename(repo.wc.join(".svn"), repo.wc.join(".backup")).unwrap();
    let failed = host.click("refresh");
    assert!(node(&failed, "copy-url").is_none() && !failed.to_string().contains("/trunk"));
}

#[test]
fn missing_files_require_confirmation_even_for_group_toggles() {
    let repo = Repo::new();
    std::fs::remove_file(repo.wc.join("other.txt")).unwrap();
    let mut host = Host::start(&repo);
    let nodes = host.render();
    let id = node(&nodes, "files").unwrap()["children"][0]["children"][0]["id"]
        .as_str()
        .unwrap();
    assert!(node(&host.change(id, json!(true)), "confirm").is_some());
    host.click("cancel");
    assert!(repo.svn(&["status"]).contains("!       other.txt"));
    host.change(id, json!(true));
    host.click("confirm");
    let status = repo.svn(&["status"]);
    assert!(status.contains("winc-staged") && status.contains("D       other.txt"));
}

#[test]
fn file_history_rejects_outside_and_metadata_paths_without_reusing_the_previous_file() {
    let repo = Repo::new();
    let mut host = Host::start(&repo);
    host.render();
    host.send(
        "action",
        json!({"action":"history","context":{"path":repo.wc.join(FILE)}}),
    );
    assert!(host.render().to_string().contains("initial"));
    for bad in ["../outside", ".svn/wc.db"] {
        host.send(
            "action",
            json!({"action":"history","context":{"path":repo.wc.join(bad)}}),
        );
        let error = host.render();
        assert!(error.to_string().contains("\"tone\":\"error\""));
        assert!(!error.to_string().contains("initial"));
    }
}
