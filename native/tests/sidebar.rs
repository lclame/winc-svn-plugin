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
        Self::launch_config(repo, exe, Value::Null, false, true)
    }

    fn configured(repo: &Repo, caps: Value, marks: bool, open: bool) -> Self {
        Self::launch_config(
            repo,
            std::path::Path::new(env!("CARGO_BIN_EXE_winc-svn-ui")),
            caps,
            marks,
            open,
        )
    }

    fn launch_config(
        repo: &Repo,
        exe: &std::path::Path,
        caps: Value,
        marks: bool,
        open: bool,
    ) -> Self {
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
        host.send("initialize",json!({"workspace":{"path":repo.wc,"remote":null},"capabilities":caps,"settings":{"messageLanguage":"en-US","logLimit":1,"explorerMarks":marks}}));
        if open {
            host.send(
                "pageOpened",
                json!({"page":"svn","tab":7,"width":576,"height":710}),
            );
        }
        host
    }

    fn send(&mut self, method: &str, params: Value) {
        self.write_message(
            json!({"jsonrpc":"2.0","method":format!("winc/{method}"),"params":params}),
        );
    }

    fn splitter_frame(&mut self, initial: bool, events: Value) -> Value {
        self.write_message(
            json!({"jsonrpc":"2.0","id":99,"method":"winc/canvasFrame","params":{
                "id":"history-split","page":"svn","tab":7,"width":552,"height":192,"scale":2,
                "format":"rgbaBase64","initial":initial,"events":events
            }}),
        );
        let msg = self
            .out
            .recv_timeout(std::time::Duration::from_secs(4))
            .unwrap();
        assert_eq!(msg["id"], 99, "{msg}");
        msg["result"].clone()
    }

    fn write_message(&mut self, msg: Value) {
        let data = msg.to_string();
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
        let nodes = self.next_render();
        if node(&nodes, "tabs").is_some_and(|tabs| tabs["loading"] == true) {
            let ready = self.next_render();
            assert_ne!(node(&ready, "tabs").unwrap()["loading"], true);
            return ready;
        }
        nodes
    }

    fn next_render(&mut self) -> Value {
        let msg = self.next_page_message();
        assert_eq!(msg["method"], "winc/render");
        msg["params"]["nodes"].clone()
    }

    fn next_page_message(&mut self) -> Value {
        loop {
            let v = self
                .out
                .recv_timeout(std::time::Duration::from_secs(12))
                .expect("expected a Winc response");
            if v["method"] == "winc/render" || v["method"] == "winc/update" {
                assert_eq!(v["params"]["page"], "svn");
                return v;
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
        node(&nodes, "tabs").unwrap()["titles"],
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
            node(&n["children"], id).or_else(|| node(&n["hotspots"], id))
        }
    })
}

impl Host {
    fn change(&mut self, id: &str, value: Value) -> Value {
        self.send("change",json!({"page":"svn","tab":7,"id":id,"property":if id=="tabs" {"selected"} else {"value"},"value":value}));
        self.render()
    }
    fn click_path(&mut self, item: &Value) {
        self.send("click", json!({"page":"svn","id":"paths","item":item}));
    }
    fn expect_path_spinner(&mut self, item: &Value) {
        let msg = self.next_page_message();
        assert_eq!(msg["method"], "winc/update");
        assert_eq!(msg["params"]["id"], "paths");
        let rows = msg["params"]["node"]["children"].as_array().unwrap();
        for tree in rows {
            let tree = if tree["direction"] == "row" {
                &tree["children"][0]
            } else {
                tree
            };
            assert_eq!(tree["scrollX"], true);
        }
        let row = rows.iter().find(|row| row["direction"] == "row").unwrap();
        assert_eq!(row["children"][0]["selected"], *item);
        assert_eq!(row["children"][0]["items"].as_array().unwrap().len(), 1);
        assert!(row["children"][0]["items"][0].get("mark").is_none());
        assert_eq!(row["children"][1]["kind"], "spinner");
        assert_eq!(msg.to_string().matches("spinner").count(), 1);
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
    assert!(!nodes.to_string().contains("checkbox"));
    let id = select_file(&mut host, &nodes, "other.txt");
    let nodes = host.render();
    let menu = id.replace("file-", "menu-");
    assert!(node(&nodes, &menu).is_some());
    host.choose_file_action(&menu, "Stage");
    let staged = host.render();
    assert!(node(&staged, &menu).is_some());
    host.cancel_file_menu(&menu, "Unstage");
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
    assert_eq!(node(&log, "tabs").unwrap()["selected"], 1);
    assert!(log.to_string().contains("only other"));
    host.send("submit", json!({"page":"svn","id":"query","value":"r2"}));
    assert!(host.render().to_string().contains("initial"));
    host.send(
        "action",
        json!({"action":"history","context":{"path":repo.wc.join(FILE)}}),
    );
    let history = host.render();
    assert_eq!(node(&history, "tabs").unwrap()["selected"], 2);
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
    let id = select_file(&mut host, &nodes, "other.txt");
    let nodes = host.render();
    let key = id.strip_prefix("file-").unwrap();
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
    assert!(node(&nodes, &menu).is_some());
    host.choose_file_action(&menu, "Revert");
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
    let dist = std::env::var_os("WINC_SVN_DIST")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../dist"));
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
    assert_eq!(m["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(m["main"]["command"], format!("{exe} svn sidebar"));
    assert!(m["main"].get("binaries").is_none());
    assert!(!m.to_string().contains(".winc-bin/"));
    let icon = m["contributes"]["pages"][0]["icon"].as_str().unwrap();
    assert_eq!(
        std::fs::read(dir.join(icon)).unwrap(),
        include_bytes!("../../plugins/winc-svn-plugin/svn.svg")
    );
    assert_eq!(m["permissions"][0]["command"], exe);
    let mut host = Host::launch(&repo, &dir.join(relative));
    assert!(host.render().to_string().contains("^/trunk"));
    let log = host.change("tabs", json!(1));
    for id in ["revisions", "paths"] {
        assert_eq!(node(&log, id).unwrap()["scrollX"], true);
    }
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
    let id = node(&nodes, "files").unwrap()["children"][0]["children"][1]["id"]
        .as_str()
        .unwrap();
    assert!(node(&host.change(id, json!(0)), "confirm").is_some());
    host.click("cancel");
    assert!(repo.svn(&["status"]).contains("!       other.txt"));
    host.change(id, json!(0));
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

#[test]
fn clearing_a_revision_search_restores_the_latest_page() {
    let repo = Repo::new();
    let mut host = Host::start(&repo);
    host.render();
    host.change("tabs", json!(1));
    host.send("submit", json!({"page":"svn","id":"query","value":"r1"}));
    assert!(!host.render().to_string().contains("initial"));
    host.send("input", json!({"page":"svn","id":"query","value":""}));
    let latest = host.render();
    assert!(latest.to_string().contains("initial") && node(&latest, "older").is_some());
    let path = node(&latest, "paths").unwrap()["items"][0]["id"].clone();
    let selected = host.change("paths", path);
    host.send("click", json!({"page":"svn","id":"older"}));
    let progress = host.next_page_message();
    assert_eq!(progress["method"], "winc/update");
    assert_eq!(progress["params"]["id"], "older");
    assert_eq!(progress["params"]["node"]["children"][0]["kind"], "spinner");
    let appended = host.next_render();
    assert!(appended.to_string().contains("r1  init"));
    assert_eq!(node(&appended, "details"), node(&selected, "details"));
    assert!(node(&appended, "older").is_none());
}

#[test]
fn rejected_stage_rereads_the_working_copy() {
    let repo = Repo::new();
    repo.write("other.txt", "working");
    let mut host = Host::start(&repo);
    let view = host.render();
    let id = node(&view, "files").unwrap()["children"][0]["children"][1]["id"]
        .as_str()
        .unwrap();
    repo.svn(&["changelist", "different group", "other.txt"]);
    let view = host.change(id, json!(0));
    assert!(view.to_string().contains("different group"));
    assert!(view.to_string().contains("\"tone\":\"error\""));
}

#[cfg(unix)]
#[test]
fn escaped_diff_over_one_mib_keeps_its_base_until_editor_close() {
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        time::{Duration, Instant},
    };
    let repo = Repo::new();
    repo.write("other.txt", &"\"".repeat(550_000));
    repo.svn(&["commit", "-m", "large base"]);
    repo.write("other.txt", "new");
    let fake = repo.bin.join("winc");
    fs::write(
        &fake,
        r#"#!/bin/sh
printf '%s' "$3" > "$4.base"
i=0
while test ! -e "$4.close" && test "$i" -lt 120; do /bin/sleep 0.1; i=$((i+1)); done
"#,
    )
    .unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
    let mut host = Host::start(&repo);
    let view = host.render();
    select_file(&mut host, &view, "other.txt");
    host.render();
    let start = Instant::now();
    let read = repo.wc.join("other.txt.base");
    while !read.exists() {
        if let Ok(v) = host.out.recv_timeout(Duration::from_millis(50)) {
            assert_ne!(v["method"], "winc/showDiff", "oversized frame")
        }
        assert!(start.elapsed() < Duration::from_secs(8));
    }
    drop(host);
    let base = std::path::PathBuf::from(fs::read_to_string(read).unwrap());
    assert!(base.is_file());
    repo.write("other.txt.close", "");
    while base.exists() {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn long_revision_lists_paths_in_reachable_batches() {
    let repo = Repo::new();
    std::fs::create_dir(repo.wc.join("many")).unwrap();
    for i in 0..260 {
        repo.write(&format!("many/item{i:03}.txt"), "sample");
    }
    repo.svn(&["add", "many"]);
    repo.svn(&["commit", "-m", "batch"]);
    let mut host = Host::start(&repo);
    host.render();
    let first = host.change("tabs", json!(1));
    assert!(node(&first, "next-paths").is_some());
    assert_eq!(node(&first, "path-count").unwrap()["text"], "261");
    let last = host.click("next-paths");
    assert_eq!(node(&last, "path-count").unwrap()["text"], "261");
    assert!(
        node(&last, "paths")
            .unwrap()
            .to_string()
            .contains("item259.txt")
    );
    assert!(node(&last, "prev-paths").is_some());
}

#[test]
fn tab_switch_and_refresh_show_progress_until_success_or_error() {
    let repo = Repo::new();
    let mut host = Host::start(&repo);
    let check = |host: &mut Host, tab: usize, label: &str, method: &str, params: Value| {
        host.send(method, params);
        let loading = host.next_render();
        assert_eq!(node(&loading, "tabs").unwrap()["selected"], tab);
        assert_eq!(node(&loading, "tabs").unwrap()["loading"], true);
        assert_eq!(node(&loading, "loading").unwrap()["kind"], "spinner");
        assert!(loading.to_string().contains(label));
        let done = host.next_render();
        assert_eq!(node(&done, "tabs").unwrap()["selected"], tab);
        assert_ne!(node(&done, "tabs").unwrap()["loading"], true);
        assert!(node(&done, "loading").is_none());
        done
    };
    // Consume the initial Changes render before exercising the switcher.
    host.render();
    for (tab, label) in [
        (1, "Loading log"),
        (2, "Loading file history"),
        (3, "Loading repository information"),
        (0, "Loading changes"),
    ] {
        if tab == 2 {
            host.send("activeEditorChanged", json!({"path":repo.wc.join(FILE)}));
        }
        check(
            &mut host,
            tab,
            label,
            "change",
            json!({"page":"svn","id":"tabs","property":"selected","value":tab}),
        );
        check(
            &mut host,
            tab,
            label,
            "click",
            json!({"page":"svn","id":"refresh"}),
        );
    }
    std::fs::rename(repo.wc.join(".svn"), repo.wc.join(".backup")).unwrap();
    let error = check(
        &mut host,
        0,
        "Loading changes",
        "click",
        json!({"page":"svn","id":"refresh"}),
    );
    assert!(error.to_string().contains("\"tone\":\"error\""));
}

#[test]
fn sidebar_scopes_changes_to_the_opened_versioned_subdirectory() {
    let repo = Repo::new();
    let folder = repo.wc.join("src");
    std::fs::create_dir(&folder).unwrap();
    repo.write("src/inside.txt", "inside");
    repo.svn(&["add", "src"]);
    repo.write("other.txt", "outside");
    let mut host = Host::start(&repo);
    host.render();
    host.send("workspaceChanged", json!({"path":folder}));
    let view = host.render().to_string();
    assert!(
        view.contains("inside.txt") && !view.contains("other.txt"),
        "{view}"
    );
}

#[test]
fn nested_working_copies_are_selectable_and_plain_folders_have_no_svn_controls() {
    let repo = Repo::new();
    let project = repo.base.join("workspace");
    std::fs::create_dir_all(project.join("nested")).unwrap();
    let mut host = Host::start(&repo);
    host.render();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&repo.wc, project.join("linked")).unwrap();
    host.send("workspaceChanged", json!({"path":project}));
    let empty = host.render();
    assert!(node(&empty, "tabs").is_none() && node(&empty, "message").is_none());
    repo.svn_at(
        &project,
        &["checkout", &format!("{}/trunk", repo.url), "nested/alpha"],
    );
    std::fs::write(project.join("nested/alpha/in-alpha.txt"), "alpha").unwrap();
    host.send("workspaceChanged", json!({"path":project}));
    let one = host.render();
    assert!(!one.to_string().contains("in-alpha.txt"));
    let one = host.click(untracked_fold(&one));
    assert!(one.to_string().contains("in-alpha.txt"));
    repo.svn_at(
        &project,
        &["checkout", &format!("{}/trunk", repo.url), "beta"],
    );
    std::fs::write(project.join("beta/in-beta.txt"), "beta").unwrap();
    host.send("workspaceChanged", json!({"path":project}));
    let many = host.render();
    let select = node(&many, "working-copy").unwrap();
    assert_eq!(select["options"].as_array().unwrap().len(), 2);
    assert!(node(&many, "message").is_none());
    let beta = host.change("working-copy", json!(0));
    let beta = host.click(untracked_fold(&beta));
    assert!(beta.to_string().contains("in-beta.txt") && !beta.to_string().contains("in-alpha.txt"));
    host.send(
        "input",
        json!({"page":"svn","id":"message","value":"draft in beta"}),
    );
    host.render();
    let alpha = host.change("working-copy", json!(1));
    let alpha = host.click(untracked_fold(&alpha));
    assert!(
        alpha.to_string().contains("in-alpha.txt") && !alpha.to_string().contains("in-beta.txt")
    );
    assert_eq!(node(&alpha, "message").unwrap()["value"], "");
    let beta = host.change("working-copy", json!(0));
    assert_eq!(node(&beta, "message").unwrap()["value"], "draft in beta");
}

#[test]
fn local_metadata_changes_recheck_sidebar_availability() {
    let repo = Repo::new();
    let mut host = Host::start(&repo);
    host.render();
    let admin = repo.wc.join(".svn");
    let backup = repo.wc.join(".backup");
    let changed = json!({"files":[{"path":admin}],"rescan":false});
    std::fs::rename(&admin, &backup).unwrap();
    host.send("filesChanged", changed.clone());
    assert!(node(&host.render(), "tabs").is_none());
    std::fs::rename(&backup, &admin).unwrap();
    host.send("filesChanged", changed);
    assert!(node(&host.render(), "tabs").is_some());
}

#[test]
fn clipped_history_rows_use_winc_native_hover_text() {
    let repo = Repo::new();
    let name = format!("{}-end.txt", "docs-".repeat(15));
    repo.write(&name, "new");
    repo.svn(&["add", "--", &name]);
    let message = format!("{}-summary-end", "更新部署说明".repeat(38));
    // Windows SVN may convert argv through a non-Unicode system code page.
    std::fs::write(repo.base.join("message.txt"), &message).unwrap();
    repo.svn(&["commit", "--encoding", "UTF-8", "-F", "../message.txt"]);
    let mut host = Host::start(&repo);
    host.render();
    let log = host.change("tabs", json!(1));
    let revision = &node(&log, "revisions").unwrap()["items"][0];
    let path = &node(&log, "paths").unwrap()["items"][0];
    // Winc only generates a tip for clipped rows without an explicit tooltip.
    assert!(revision.get("tooltip").is_none());
    assert!(revision["text"].as_str().unwrap().ends_with(&message));
    assert!(revision["detail"].is_string());
    assert!(path.get("tooltip").is_none());
    assert!(path["text"].as_str().unwrap().ends_with(&name));
    let selected = host.change("paths", path["id"].clone());
    assert_eq!(node(&selected, "paths").unwrap()["selected"], path["id"]);
    for id in ["path-diff", "selected-diff", "revision-diff"] {
        assert!(node(&selected, id).is_none());
    }
    assert_eq!(path["mark"], "added");
    assert_eq!(path["text"], path["file"]);
    assert_eq!(
        node(&selected, "details")
            .unwrap()
            .to_string()
            .matches(&name)
            .count(),
        2
    ); // tree text and file icon only
}

#[test]
fn sidebar_uses_native_margins_and_only_contains_trees_at_the_width_cap() {
    let repo = Repo::new();
    let mut host = Host::start(&repo);
    host.render();
    let initial = host.change("tabs", json!(1));
    let check = |nodes: &Value, capped: bool| {
        let header = &nodes[0];
        assert_eq!(header["gap"], 0);
        assert_eq!(header["children"][0]["type"], "tabs");
        assert_eq!(header["children"][1]["children"][0]["id"], "query");
        let split = &nodes[1];
        assert_eq!(split["gap"], 0);
        assert_eq!(split["children"][0]["id"], "commits");
        assert_eq!(split["children"][1]["maxHeight"], 12);
        assert_eq!(split["children"][2]["id"], "history-bottom");
        for id in ["commits", "details"] {
            let pane = node(nodes, id).unwrap();
            if id == "commits" {
                assert!(pane["maxHeight"].is_number());
            } else {
                assert_eq!(pane["grow"], true);
            }
            assert_eq!(pane["style"] == "flush", capped);
        }
        assert_eq!(
            node(nodes, "revisions").unwrap()["selected"],
            node(&initial, "revisions").unwrap()["selected"]
        );
    };
    check(&initial, false);
    for width in [527, 601, 1199, 1200, 700] {
        host.send("pageResized", json!({"page":"svn","width":width}));
    }
    check(&host.next_render(), true);
    check(&host.next_render(), false);
    host.send("click", json!({"page":"svn","id":"refresh"}));
    let loading = host.next_page_message();
    assert_eq!(loading["params"]["width"], "wide");
    assert_eq!(
        loading["params"]["nodes"][0]["children"][0]["loading"],
        true
    );
    assert_eq!(
        loading["params"]["nodes"][0]["children"][1]["children"][0]["id"],
        "query"
    );
    check(&host.next_render(), false);
}

#[test]
fn older_failure_keeps_entries_and_allows_retry() {
    let repo = Repo::new();
    let mut host = Host::start(&repo);
    host.render();
    let original = host.change("tabs", json!(1));
    let admin = repo.wc.join(".svn");
    let backup = repo.wc.join(".svn-backup");
    std::fs::rename(&admin, &backup).unwrap();
    host.send("click", json!({"page":"svn","id":"older"}));
    assert_eq!(host.next_page_message()["method"], "winc/update");
    let failed = host.next_render();
    assert!(failed.to_string().contains("\"tone\":\"error\""));
    for id in ["revisions", "details", "older"] {
        assert_eq!(node(&failed, id), node(&original, id));
    }
    std::fs::rename(backup, admin).unwrap();
    host.send("click", json!({"page":"svn","id":"older"}));
    assert_eq!(host.next_page_message()["method"], "winc/update");
    let retried = host.next_render();
    assert!(retried.to_string().contains("r1  init"));
    assert!(!retried.to_string().contains("\"tone\":\"error\""));
}

#[test]
fn log_and_history_compare_committed_snapshots_in_the_editor() {
    let repo = Repo::new();
    repo.write(FILE, "committed\n");
    repo.svn(&["commit", "-m", "edit"]);
    repo.write(FILE, "local only\n");
    let mut host = Host::start(&repo);
    host.render();
    host.send("activeEditorChanged", json!({"path":repo.wc.join(FILE)}));
    for tab in [1, 2] {
        let view = host.change("tabs", json!(tab));
        for id in ["revisions", "paths"] {
            assert_eq!(node(&view, id).unwrap()["scrollX"], true, "{id}");
        }
        let path = &node(&view, "paths").unwrap()["items"][0];
        let details = &node(&view, "details").unwrap()["children"];
        assert_eq!(details[0]["text"], "edit");
        assert_eq!(details[1]["direction"], "row");
        let meta = &details[1]["children"];
        assert_eq!(meta[0]["text"], "0m");
        assert_eq!(meta[1]["text"], "1");
        // Both the tree and its loading replacement stay in the same column.
        assert_eq!(details[2]["direction"], "row");
        assert_eq!(details[2]["gap"], 0);
        assert_eq!(details[2]["children"][0]["id"], "paths");
        assert_eq!(details[2]["children"][1]["width"], 1);
        assert_eq!(path["mark"], "modified");
        assert_eq!(path["text"], path["file"]);
        if tab == 1 {
            host.change("paths", path["id"].clone());
        } else {
            assert_eq!(node(&view, "paths").unwrap()["selected"], path["id"]);
        }
        host.click_path(&path["id"]);
        host.expect_path_spinner(&path["id"]);
        let msg = host
            .out
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        assert_eq!(msg["method"], "winc/showDiff", "{msg}");
        let diff = &msg["params"];
        assert_eq!(diff["left"]["text"], "一\n二\n三\n四\n");
        assert_eq!(diff["right"]["text"], "committed\n");
        for (side, rev) in [("left", "r2"), ("right", "r3")] {
            assert!(diff[side]["title"].as_str().unwrap().contains(rev));
            assert!(diff[side].get("path").is_none());
        }
        let restored = host.render();
        assert_eq!(node(&restored, "paths").unwrap()["items"][0], *path);
        assert!(!restored.to_string().contains("spinner"));
    }
}

#[test]
fn binary_history_shows_repository_sizes_and_clears_when_selection_changes() {
    let repo = Repo::new();
    repo.write("report.pdf", "%PDF-1.7\n");
    repo.svn(&["add", "report.pdf"]);
    repo.svn(&["commit", "-m", "add"]);
    repo.write("report.pdf", "%PDF-1.7\n12345");
    repo.write("other.txt", "changed");
    repo.svn(&["commit", "-m", "modify"]);
    repo.write("report.pdf", "uncommitted");
    let mut host = Host::start(&repo);
    host.render();
    let log = host.change("tabs", json!(1));
    let paths = &node(&log, "paths").unwrap()["items"];
    let id = |name: &str| {
        paths
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["file"].as_str().unwrap().ends_with(name))
            .unwrap()["id"]
            .clone()
    };
    // Stale clicks and keyboard selection changes must not load a diff.
    host.click_path(&json!("3:0"));
    let selected = host.change("paths", id("other.txt"));
    assert!(node(&selected, "file-sizes").is_none());
    host.change("paths", id("report.pdf"));
    host.click_path(&id("report.pdf"));
    host.expect_path_spinner(&id("report.pdf"));
    let msg = host
        .out
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap();
    assert_eq!(msg["method"], "winc/render");
    let lower = node(&msg["params"]["nodes"], "history-bottom").unwrap();
    assert_eq!(lower["id"], "history-bottom");
    assert_eq!(lower["grow"], true);
    let footer = lower["children"].as_array().unwrap().last().unwrap();
    assert_eq!(footer["style"], "card");
    assert_eq!(lower["children"][0]["id"], "details");
    assert_eq!(lower["children"][0]["grow"], true);
    assert_eq!(
        node(&msg["params"]["nodes"], "commits"),
        node(&log, "commits")
    );
    let summary = node(&footer["children"], "file-sizes").unwrap()["text"]
        .as_str()
        .unwrap();
    assert!(
        summary.contains("r3") && summary.contains("9 B"),
        "{summary}"
    );
    assert!(
        summary.contains("r4") && summary.contains("14 B") && summary.contains("+5 B"),
        "{summary}"
    );
    let other = host.change("paths", id("other.txt"));
    assert!(node(&other, "file-sizes").is_none());

    repo.svn(&["delete", "--force", "report.pdf"]);
    repo.svn(&["commit", "-m", "remove"]);
    let refreshed = host.click("refresh");
    let removed = &node(&refreshed, "paths").unwrap()["items"][0];
    assert_eq!(removed["mark"], "deleted");
    assert_eq!(removed["text"], removed["file"]);
    host.change("paths", removed["id"].clone());
    host.click_path(&removed["id"]);
    host.expect_path_spinner(&removed["id"]);
    let deleted = host.render();
    let summary = node(&deleted, "file-sizes").unwrap()["text"]
        .as_str()
        .unwrap();
    assert!(
        summary.contains("r5") && summary.contains("Not present") && summary.contains("-14 B"),
        "{summary}"
    );
}

#[test]
fn failed_comparison_clears_only_the_busy_row_and_keeps_selection() {
    let repo = Repo::new();
    let mut host = Host::start(&repo);
    host.render();
    let log = host.change("tabs", json!(1));
    let item = &node(&log, "paths").unwrap()["items"][0]["id"];
    host.change("paths", item.clone());
    std::fs::rename(repo.wc.join(".svn"), repo.wc.join(".backup")).unwrap();
    host.click_path(item);
    host.expect_path_spinner(item);
    let failed = host.next_render();
    assert_eq!(node(&failed, "paths").unwrap()["selected"], *item);
    assert!(failed.to_string().contains("\"tone\":\"error\""));
    assert!(!failed.to_string().contains("spinner"));
}

#[test]
fn drag_log_splitter_resizes_without_reloading_and_preserves_selection() {
    let repo = Repo::new();
    let mut host = Host::start(&repo);
    host.render();
    let log = host.change("tabs", json!(1));
    assert_eq!(node(&log, "history-split").unwrap()["type"], "canvas");
    let top = |view: &Value| {
        node(view, "commits").unwrap()["maxHeight"]
            .as_u64()
            .unwrap()
    };
    let initial = host.splitter_frame(true, json!([]));
    assert!(initial["data"].as_str().unwrap().len() > 16);
    let result = host.splitter_frame(
        false,
        json!([
            {"type":"down","button":"left","y":6},
            {"type":"move","y":36,"buttons":["left"]},
            {"type":"up","button":"left","y":46}
        ]),
    );
    assert_eq!(result["unchanged"], true);
    let resized = host.next_render();
    assert_eq!(top(&resized), top(&log) + 40);
    assert_eq!(node(&resized, "revisions"), node(&log, "revisions"));
    assert_eq!(node(&resized, "details"), node(&log, "details"));
    host.splitter_frame(false, json!([{"type":"key","key":"ArrowUp"}]));
    assert_eq!(top(&host.next_render()), top(&resized) - 12);
    host.splitter_frame(
        false,
        json!([{"type":"down","button":"left","clicks":2,"y":6}]),
    );
    assert_eq!(top(&host.next_render()), top(&log));
    host.send(
        "pageResized",
        json!({"page":"svn","height":450,"width":276}),
    );
    let smaller = host.next_render();
    assert!(top(&smaller) < top(&resized));
    host.splitter_frame(
        false,
        json!([{"type":"down","button":"left","y":5},{"type":"up","button":"left","y":-1000}]),
    );
    let minimum = host.next_render();
    assert!(top(&minimum) >= 48 && top(&minimum) < top(&smaller));
}

#[test]
fn splitter_highlights_on_hover_and_drag_without_reloading() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    let repo = Repo::new();
    let mut host = Host::start(&repo);
    host.render();
    let log = host.change("tabs", json!(1));
    assert_eq!(node(&log, "history-split").unwrap()["hover"], true);
    let idle = host.splitter_frame(true, json!([]));
    let active = host.splitter_frame(false, json!([{"type":"move","buttons":[],"y":6}]));
    let pixel = |frame: &Value| {
        let data = STANDARD.decode(frame["data"].as_str().unwrap()).unwrap();
        let width = frame["width"].as_u64().unwrap() as usize;
        let row = &data[6 * width * 4..7 * width * 4];
        assert_eq!(width, 1);
        assert_eq!(
            data.as_chunks::<4>().0.iter().filter(|p| p[3] != 0).count(),
            8
        );
        row[..4].to_vec()
    };
    let idle_color = pixel(&idle);
    let blue = pixel(&active);
    assert!(blue[2] > blue[0] && blue[3] > idle_color[3]);
    let redraw = host
        .out
        .recv_timeout(std::time::Duration::from_secs(3))
        .unwrap();
    assert_eq!(redraw["method"], "winc/redrawCanvas");
    assert_eq!(redraw["params"]["id"], "history-split");
    assert_eq!(host.splitter_frame(false, json!([])), idle);
    assert_eq!(
        host.splitter_frame(false, json!([{"type":"down","button":"left","y":5}])),
        active
    );
    assert_eq!(
        host.splitter_frame(false, json!([{"type":"move","buttons":["left"],"y":25}]))["unchanged"],
        true
    );
    host.next_render();
    assert_eq!(
        host.splitter_frame(false, json!([{"type":"up","button":"left","y":5}])),
        idle
    );
}

// Simulate Winc's transport only. Execute SVN against a disposable real repository.
impl Host {
    fn ssh(&mut self, repo: &Repo, until: &str) -> Value {
        self.ssh_with(repo, until, |_| None)
    }

    fn ssh_with(
        &mut self,
        repo: &Repo,
        until: &str,
        mut respond: impl FnMut(&Value) -> Option<Value>,
    ) -> Value {
        loop {
            let m = self
                .out
                .recv_timeout(std::time::Duration::from_secs(15))
                .unwrap();
            if m["method"] == until {
                if until == "winc/render" {
                    let nodes = &m["params"]["nodes"];
                    if node(nodes, "tabs").is_some_and(|n| n["loading"] == true) {
                        continue;
                    }
                    return nodes.clone();
                }
                return m;
            }
            if m["method"] != "winc/run" {
                if let Some(result) = respond(&m) {
                    self.write_message(json!({"jsonrpc":"2.0","id":m["id"],"result":result}));
                }
                continue;
            }
            let p = &m["params"];
            assert_eq!(
                p["cwd"],
                json!({"remote":{"host":"test","path":"/work dir"}})
            );
            let args: Vec<_> = p["argv"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap())
                .collect();
            let out = if args[0] == "python3" {
                let manifest: Value =
                    serde_json::from_str(include_str!("../../plugins/winc-svn-plugin/plugin.json"))
                        .unwrap();
                assert_eq!(
                    json!(args[1..].to_vec()),
                    manifest["permissions"][3]["args"]
                );
                let (rev, target) = p["stdin"].as_str().unwrap().split_once('\n').unwrap();
                if rev == "BASE" {
                    assert_eq!(target, FILE);
                    "中文\n".to_string()
                } else {
                    assert!(target.starts_with("^/trunk/") && target.ends_with(&format!("@{rev}")));
                    let result = Command::new("svn")
                        .current_dir(&repo.wc)
                        .args(["cat", "-r", rev, "--", target])
                        .output()
                        .unwrap();
                    assert!(result.status.success());
                    match result.stdout.as_slice() {
                        b"\xd6\xd0\xce\xc4\n" => "中文\n".into(),
                        b"\xd6\xd0\xce\xc4\xb8\xc4\n" => "中文改\n".into(),
                        other => panic!("unexpected GBK bytes: {other:?}"),
                    }
                }
            } else if args[0] == "stat" {
                assert_eq!(args[1..3], ["--format=%f:%s:%y|%z|%i|%n", "--"]);
                args[3..]
                    .iter()
                    .map(|path| {
                        let meta = repo.wc.join(path).symlink_metadata().unwrap();
                        format!(
                            "{}:{}:{:?}|z|i|{path}\n",
                            if meta.is_dir() { "41ed" } else { "81a4" },
                            meta.len(),
                            meta.modified().unwrap()
                        )
                    })
                    .collect::<String>()
            } else {
                assert_eq!(args[..2], ["svn", "--non-interactive"]);
                let mut child = Command::new("svn")
                    .current_dir(&repo.wc)
                    .args(&args[1..])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(p["stdin"].as_str().unwrap().as_bytes())
                    .unwrap();
                let result = child.wait_with_output().unwrap();
                assert!(
                    result.status.success(),
                    "{args:?}: {}",
                    String::from_utf8_lossy(&result.stderr)
                );
                let text = String::from_utf8_lossy(&result.stdout).into_owned();
                if args.contains(&"--xml") {
                    text.replace(repo.wc.to_str().unwrap(), "/work dir")
                } else {
                    text
                }
            };
            self.write_message(json!({"jsonrpc":"2.0","id":m["id"],"result":{
                "code":0,"stdout":out,"stderr":"","stdoutTruncated":false,"stderrTruncated":false,"timedOut":false
            }}));
        }
    }

    fn ssh_page(&mut self, repo: &Repo) -> Value {
        self.ssh(repo, "winc/render")
    }
    fn switch_to_ssh(&mut self, repo: &Repo) -> Value {
        self.render();
        self.send(
            "workspaceChanged",
            json!({"remote":{"host":"test","path":"/work dir"}}),
        );
        self.ssh_page(repo)
    }
}

#[test]
fn ssh_incoming_is_pinned_separate_and_read_only() {
    let repo = Repo::new();
    let peer = repo.base.join("peer");
    repo.svn_at(
        &repo.base,
        &["checkout", &format!("{}/trunk", repo.url), "peer"],
    );
    std::fs::write(peer.join(FILE), "server\n").unwrap();
    std::fs::write(peer.join("new.txt"), "added\n").unwrap();
    repo.svn_at(&peer, &["add", "new.txt"]);
    repo.svn_at(&peer, &["delete", "other.txt"]);
    repo.svn_at(&peer, &["commit", "-m", "peer"]);
    repo.write(FILE, "local\n");
    let mut h = Host::start(&repo);
    h.switch_to_ssh(&repo);
    let page = loop {
        let page = h.ssh_page(&repo);
        if node(&page, "incoming-count").is_some() {
            break page;
        }
    };
    assert_eq!(node(&page, "incoming-count").unwrap()["text"], "↓ 3");
    assert!(node(&page, "incoming-tree-0").is_none());
    let page = h.click("incoming-fold");
    let items = node(&page, "incoming-tree-0").unwrap()["items"]
        .as_array()
        .unwrap();
    std::fs::write(peer.join(FILE), "later\n").unwrap();
    repo.svn_at(&peer, &["commit", "-m", "later"]);
    for (name, expected) in [
        (FILE, "server\n"),
        ("new.txt", "added\n"),
        ("other.txt", ""),
    ] {
        let item = items.iter().find(|item| item["file"] == name).unwrap();
        assert_eq!(item["text"].as_str().unwrap().contains('⚠'), name == FILE);
        h.send(
            "click",
            json!({"page":"svn","id":"incoming-tree-0","item":item["id"]}),
        );
        let diff = h.ssh(&repo, "winc/showDiff");
        assert_eq!(diff["params"]["left"]["text"], expected);
        assert_eq!(
            diff["params"]["right"]["remote"].is_object(),
            name != "new.txt"
        );
    }
    assert_eq!(
        std::fs::read_to_string(repo.wc.join(FILE)).unwrap(),
        "local\n"
    );
    assert!(repo.wc.join("other.txt").exists());
    assert!(!repo.wc.join("new.txt").exists());
}

#[test]
fn ssh_incoming_handles_timeout_and_retry() {
    let repo = Repo::new();
    let mut h = Host::start(&repo);
    h.switch_to_ssh(&repo);
    let request = h.ssh(&repo, "winc/run");
    assert!(
        request["params"]["argv"]
            .to_string()
            .contains("--show-updates")
    );
    h.write_message(json!({"jsonrpc":"2.0","id":request["id"],"result":{"timedOut":true}}));
    assert_eq!(node(&h.render(), "incoming-count").unwrap()["text"], "↓ ?");
    h.click("incoming-count");
    let page = h.ssh_page(&repo);
    assert!(node(&page, "incoming-count").is_none());
}

#[test]
fn ssh_reuses_tabs_diff_history_and_selected_commit() {
    let repo = Repo::new();
    repo.write(FILE, "edited\n");
    repo.write("other.txt", "keep\n");
    repo.write("new.txt", "untracked\n");
    let mut h = Host::start(&repo);
    let files = h.switch_to_ssh(&repo);
    assert!(node(&files, "update").is_some());
    h.send("click", json!({"page":"svn","id":"update"}));
    assert!(node(&h.ssh_page(&repo), "confirm").is_some());
    h.click("cancel");
    assert_eq!(
        node(&files, "tabs").unwrap()["titles"],
        json!(["Changes", "Log", "History", "Info"])
    );
    let check = select_file(&mut h, &files, FILE);
    let files = h.ssh_page(&repo);
    let diff = h.ssh(&repo, "winc/showDiff");
    assert_eq!(
        diff["params"]["right"],
        json!({"remote":{"host":"test","path":format!("/work dir/{FILE}")}})
    );
    assert!(
        diff["params"]["left"]["text"]
            .as_str()
            .unwrap()
            .contains("一")
    );
    let menu = check.replace("file-", "menu-");
    assert!(node(&files, &menu).is_some());
    h.choose_file_action(&menu, "Stage");
    assert!(node(&h.ssh_page(&repo), &menu).is_some());
    h.cancel_file_menu(&menu, "Unstage");
    h.send(
        "input",
        json!({"page":"svn","id":"message","value":"ssh commit"}),
    );
    h.ssh_page(&repo);
    for tab in [1, 2, 3, 0] {
        h.send(
            "activeEditorChanged",
            json!({"remote":{"host":"test","path":format!("/work dir/{FILE}")}}),
        );
        h.send("change", json!({"page":"svn","id":"tabs","value":tab}));
        let page = h.ssh_page(&repo);
        assert_eq!(node(&page, "tabs").unwrap()["selected"], tab);
        match tab {
            1 | 2 => assert!(page.to_string().contains("initial"), "{page}"),
            3 => assert!(page.to_string().contains("trunk")),
            _ => assert_eq!(node(&page, "message").unwrap()["value"], "ssh commit"),
        }
    }
    h.send("click", json!({"page":"svn","id":"commit"}));
    let review = h.ssh_page(&repo);
    assert!(node(&review, "confirm").is_some());
    assert!(review.to_string().contains(FILE));
    assert!(!review.to_string().contains("other.txt"));
    h.send("click", json!({"page":"svn","id":"confirm"}));
    let page = h.ssh_page(&repo);
    assert!(page.to_string().contains("other.txt"));
    assert!(!page.to_string().contains(FILE));
    assert!(
        repo.svn(&["log", "-l", "1", "-r", "HEAD"])
            .contains("ssh commit")
    );
}

#[test]
fn ssh_gbk_decodes_only_base_and_keeps_remote_editor() {
    let repo = Repo::new();
    std::fs::write(repo.wc.join(FILE), b"\xd6\xd0\xce\xc4\n").unwrap();
    repo.svn(&["commit", "-m", "GBK"]);
    std::fs::write(repo.wc.join(FILE), b"\xd6\xd0\xce\xc4\xb8\xc4\n").unwrap();
    let mut h = Host::start(&repo);
    let files = h.switch_to_ssh(&repo);
    select_file(&mut h, &files, FILE);
    let diff = h.ssh(&repo, "winc/showDiff");
    assert_eq!(diff["params"]["left"]["text"], "中文\n");
    assert_eq!(
        diff["params"]["right"],
        json!({"remote":{"host":"test","path":format!("/work dir/{FILE}")}})
    );
}

#[test]
fn ssh_log_and_file_history_decode_gbk_at_pinned_revisions() {
    let repo = Repo::new();
    for bytes in [
        b"\xd6\xd0\xce\xc4\n".as_slice(),
        b"\xd6\xd0\xce\xc4\xb8\xc4\n".as_slice(),
    ] {
        std::fs::write(repo.wc.join(FILE), bytes).unwrap();
        repo.svn(&["commit", "-m", "GBK"]);
    }
    repo.write(FILE, "not committed\n");
    for tab in [1, 2] {
        let mut h = Host::start(&repo);
        h.switch_to_ssh(&repo);
        h.send(
            "activeEditorChanged",
            json!({"remote":{"host":"test","path":format!("/work dir/{FILE}")}}),
        );
        h.send("change", json!({"page":"svn","id":"tabs","value":tab}));
        let page = h.ssh_page(&repo);
        let item = &node(&page, "paths").unwrap()["items"][0]["id"];
        h.click_path(item);
        let diff = h.ssh(&repo, "winc/showDiff");
        h.ssh_page(&repo);
        h.click_path(item);
        h.expect_path_spinner(item);
        let repeat = h
            .out
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert_eq!(
            repeat["method"], "winc/showDiff",
            "cached history should need no RPC"
        );
        for (side, rev, text) in [("left", "r3", "中文\n"), ("right", "r4", "中文改\n")] {
            let value = &diff["params"][side];
            assert_eq!(value["text"], text);
            assert!(value["title"].as_str().unwrap().starts_with(rev));
            assert!(value.get("remote").is_none());
        }
    }
}

#[test]
fn ssh_deferred_stats_reuse_and_same_size_edit() {
    let repo = Repo::new();
    repo.write("other.txt", "aaaa\n");
    let mut h = Host::start(&repo);
    let first = h.switch_to_ssh(&repo);
    assert!(!first.to_string().contains("  +1"));
    let stats = h.ssh(&repo, "winc/update");
    assert_eq!(stats["params"]["id"], "files");
    assert!(stats.to_string().contains("  +1"));
    h.send("click", json!({"page":"svn","id":"refresh"}));
    assert!(h.ssh_page(&repo).to_string().contains("  +1"));
    repo.write("other.txt", "a\naa\n");
    h.send("click", json!({"page":"svn","id":"refresh"}));
    assert!(!h.ssh_page(&repo).to_string().contains("  +1"));
    assert!(h.ssh(&repo, "winc/update").to_string().contains("  +2"));
}

#[test]
fn ssh_disconnect_cancels_review_and_discards_old_responses() {
    let repo = Repo::new();
    repo.write("other.txt", "edited");
    repo.svn(&["changelist", "winc-staged", "other.txt"]);
    let mut h = Host::start(&repo);
    h.switch_to_ssh(&repo);
    h.send(
        "submit",
        json!({"page":"svn","id":"message","value":"do not commit"}),
    );
    assert!(node(&h.ssh_page(&repo), "confirm").is_some());
    h.send("connectionChanged", json!({"host":"test","state":"lost"}));
    assert!(node(&h.render(), "confirm").is_none());
    h.send(
        "connectionChanged",
        json!({"host":"test","state":"connected"}),
    );
    let req = h.ssh(&repo, "winc/run");
    h.send("workspaceChanged", json!({"path":repo.wc}));
    h.write_message(json!({"jsonrpc":"2.0","id":req["id"],"result":{"code":0,"stdout":"stale"}}));
    h.next_render();
    assert!(h.render().to_string().contains("other.txt"));
    assert!(repo.svn(&["status"]).contains("other.txt"));
}

fn select_file(host: &mut Host, nodes: &Value, path: &str) -> String {
    for tree in node(nodes, "files").unwrap()["children"]
        .as_array()
        .unwrap()
    {
        let tree = if tree["type"] == "tree" {
            tree
        } else {
            &tree["children"][0]
        };
        if let Some(item) = tree["items"].as_array().into_iter().flatten().find(|item| {
            let tip = item["tooltip"].as_str().unwrap_or_default();
            tip == path || tip.strip_prefix(path).is_some_and(|v| v.starts_with("  +"))
        }) {
            host.send(
                "click",
                json!({"page":"svn","id":tree["id"],"item":item["id"]}),
            );
            return item["id"].as_str().unwrap().to_string();
        }
    }
    panic!("missing tree item: {path}");
}

impl Host {
    fn file_pick(&mut self, id: &str, label: &str) -> (Value, usize) {
        self.send("click", json!({"page":"svn","id":id}));
        loop {
            let req = self
                .out
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            if req["method"] == "winc/showPick" {
                let index = req["params"]["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .position(|v| v["label"].as_str().unwrap().contains(label))
                    .unwrap();
                return (req["id"].clone(), index);
            }
            assert_ne!(req["method"], "winc/notify", "{req}");
        }
    }
    fn choose_file_action(&mut self, id: &str, label: &str) {
        let (id, index) = self.file_pick(id, label);
        self.write_message(json!({"jsonrpc":"2.0","id":id,"result":{"index":index}}));
    }
    fn cancel_file_menu(&mut self, id: &str, label: &str) {
        let (id, _) = self.file_pick(id, label);
        self.write_message(json!({"jsonrpc":"2.0","id":id,"result":{"index":null}}));
    }
}

#[test]
fn ssh_save_merges_paths_and_reset_requires_review() {
    let repo = Repo::new();
    repo.write(FILE, "first");
    let mut h = Host::start(&repo);
    h.switch_to_ssh(&repo);
    repo.write("other.txt", "second");
    repo.write("new.txt", "keep until scan");
    let save = json!({"remote":{"host":"test","path":"/work dir/other.txt"}});
    h.send("documentSaved", save.clone());
    let view = h.ssh_page(&repo);
    assert!(view.to_string().contains(FILE));
    assert!(!view.to_string().contains("new.txt"));
    let reset = select_file(&mut h, &view, "other.txt").replace("file-", "reset-");
    let selected = h.ssh_page(&repo);
    assert!(node(&selected, &reset).is_some());
    h.send("click", json!({"page":"svn","id":reset}));
    assert!(node(&h.ssh_page(&repo), "confirm").is_some());
    h.click("cancel");
    assert_eq!(
        std::fs::read_to_string(repo.wc.join("other.txt")).unwrap(),
        "second"
    );
    repo.svn(&["revert", "other.txt"]);
    h.send("documentSaved", save);
    let view = h.ssh_page(&repo);
    assert!(!view.to_string().contains("other.txt"));
    assert!(view.to_string().contains(FILE));
    h.send("click", json!({"page":"svn","id":"refresh"}));
    let refreshed = h.ssh_page(&repo);
    assert!(!refreshed.to_string().contains("new.txt"));
    let fold = untracked_fold(&refreshed);
    h.send("click", json!({"page":"svn","id":fold}));
    assert!(h.ssh_page(&repo).to_string().contains("new.txt"));
}

fn untracked_fold(view: &Value) -> &str {
    node(view, "files").unwrap()["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["children"][0])
        .find(|title| title.to_string().contains("▸  Untracked files"))
        .unwrap()["id"]
        .as_str()
        .unwrap()
}

#[test]
fn change_list_scrolls_without_checkboxes_or_pages() {
    let repo = Repo::new();
    for n in 0..700 {
        repo.write(&format!("file{n:03}.txt"), "new");
    }
    let mut h = Host::start(&repo);
    let view = h.render();
    assert!(!view.to_string().contains("file000.txt"));
    let expanded = h.click(untracked_fold(&view));
    assert!(expanded.to_string().contains("file000.txt"));
    let view = h.click("refresh");
    let list = node(&view, "files").unwrap().to_string();
    assert!(list.contains("file000.txt") && list.contains("file699.txt"));
    assert!(!list.contains("checkbox"));
    assert!(node(&view, "next-files").is_none());
    assert!(list.contains("status-"));
    for n in 700..1400 {
        repo.write(&format!("file{n:03}.txt"), "new");
    }
    let large = h.click("refresh");
    let list = node(&large, "files").unwrap().to_string();
    assert!(list.contains("? file000.txt") && list.contains("? file1399.txt"));
    let file = select_file(&mut h, &large, "file1399.txt");
    let selected = h.render();
    assert_eq!(
        node(&selected, &file.replace("file-", "status-")).unwrap()["alt"],
        "?"
    );
    assert!(node(&selected, &file.replace("file-", "reset-")).is_none());
    let active = node(&selected, "files").unwrap()["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["children"][0]["id"] == file)
        .unwrap();
    assert!(active.get("maxHeight").is_none());
    assert_eq!(active["children"][1]["height"], 24);
}

#[test]
fn compact_changes_show_paths_and_trailing_status() {
    let repo = Repo::new();
    for parent in ["lib", "src"] {
        std::fs::create_dir(repo.wc.join(parent)).unwrap();
        repo.write(&format!("{parent}/Packet.h"), "new");
        repo.svn(&["add", parent]);
    }
    repo.write("other.txt", "changed");
    let mut h = Host::start(&repo);
    h.render();
    h.send(
        "pageResized",
        json!({"page":"svn","width":320.5,"height":900}),
    );
    let nodes = h.render();
    let list = nodes.as_array().unwrap();
    let at = |id: &str| list.iter().position(|n| n["id"] == id).unwrap();
    assert!(at("message") < at("files"));
    assert_eq!(node(&nodes, "message").unwrap()["minLines"], 1);
    let rows = node(&nodes, "files").unwrap().to_string();
    for parent in ["lib", "src"] {
        assert!(rows.contains(&format!("\"detail\":\"{parent}\"")));
    }
    let file = select_file(&mut h, &nodes, "other.txt");
    let selected = h.render();
    assert_eq!(
        node(&selected, &file.replace("file-", "status-")).unwrap()["alt"],
        "M"
    );
    assert!(node(&nodes, "commit").unwrap()["compact"] == true);
}

#[test]
fn selected_actions_keep_native_status_at_every_width() {
    fn check_row_heights(view: &Value) {
        let rows = node(view, "files").unwrap()["children"].as_array().unwrap();
        let mut files = 0;
        for row in rows.iter().filter(|r| r["children"][0]["type"] == "tree") {
            assert!(row.get("maxHeight").is_none());
            for part in row["children"].as_array().unwrap().iter().skip(1) {
                assert_eq!(part["type"], "svg");
                assert_eq!(part["height"], 24);
                assert!(part["source"].as_str().unwrap().contains("currentColor"));
            }
            files += 1;
        }
        assert_eq!(files, 2);
    }
    let repo = Repo::new();
    repo.write("other.txt", "change");
    repo.write(FILE, "second");
    let mut h = Host::start(&repo);
    let nodes = h.render();
    check_row_heights(&nodes);
    let initial = node(&nodes, "files").unwrap().to_string();
    assert!(!initial.contains("reset-") && !initial.contains("menu-"));
    assert!(!initial.contains("\"mark\""));
    let id = select_file(&mut h, &nodes, "other.txt");
    let mut view = h.render();
    let menu = id.replace("file-", "menu-");
    for width in [320, 680, 240] {
        h.send("pageResized", json!({"page":"svn","width":width}));
        view = h.render();
        check_row_heights(&view);
        let list = node(&view, "files").unwrap();
        let row = list["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["children"][0]["id"] == id)
            .unwrap();
        let parts = row["children"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "tree");
        assert_eq!(parts[1]["hotspots"][0]["id"], id.replace("file-", "reset-"));
        assert_eq!(parts[2]["hotspots"][0]["id"], menu);
        assert!(parts[0]["items"][0].get("mark").is_none());
        assert_eq!(parts.len(), 4);
        assert!(parts[3].get("hotspots").is_none());
        assert_eq!(parts[3]["alt"], "M");
        assert_eq!(
            &parts[3],
            node(&nodes, &id.replace("file-", "status-")).unwrap()
        );
        assert_eq!(view.to_string().matches(&menu).count(), 1);
        assert!(!view.to_string().contains("reveal"));
        assert!(list.to_string().contains(FILE));
    }
    let (pending, index) = h.file_pick(&menu, "Revert");
    let other = select_file(&mut h, &view, FILE);
    let switched = h.render();
    check_row_heights(&switched);
    assert!(node(&switched, &menu).is_none());
    assert!(node(&switched, &other.replace("file-", "menu-")).is_some());
    h.write_message(json!({"jsonrpc":"2.0","id":pending,"result":{"index":index}}));
    h.send("pageResized", json!({"page":"svn","width":146}));
    let narrow = h.render();
    assert!(node(&narrow, "confirm").is_none());
    let rows = node(&narrow, "files").unwrap()["children"]
        .as_array()
        .unwrap();
    for row in rows.iter().filter(|r| r["children"][0]["type"] == "svg") {
        let parts = row["children"].as_array().unwrap();
        assert_eq!(
            parts
                .iter()
                .map(|n| n["width"].as_u64().unwrap())
                .sum::<u64>(),
            146
        );
        assert!(parts.iter().all(|n| n["height"] == 24));
    }
    assert!(node(&narrow, &other).is_some());
}

fn modern_capabilities() -> Value {
    json!({
        "notifications":["winc/setFileMarks"],
        "requests":["winc/showPage"],
        "events":["winc/nodeMenu"],
        "nodeProperties":{"tree":["items.menu","menus"]},
        "fileMarkRemoval":true,
        "limits":{"marks":1000,"fileMarks":10000}
    })
}

impl Host {
    fn until(&mut self, method: &str) -> Value {
        loop {
            let msg = self
                .out
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            if msg["method"] == method {
                return msg;
            }
        }
    }
}

#[test]
fn native_marks_are_opt_in_and_follow_saved_clean_paths_and_mixed_git() {
    let repo = Repo::new();
    repo.write("other.txt", "edit");
    let mut h = Host::configured(&repo, modern_capabilities(), true, false);
    let first = h.until("winc/setFileMarks");
    assert_eq!(first["params"]["replace"], true);
    assert_eq!(
        first["params"]["marks"],
        json!([{"path":repo.wc.join("other.txt"),"kind":"modified"}])
    );
    repo.svn(&["revert", "other.txt"]);
    h.send("documentSaved", json!({"path":repo.wc.join("other.txt")}));
    let clean = h.until("winc/setFileMarks");
    assert_eq!(
        clean["params"]["marks"],
        json!([{"path":repo.wc.join("other.txt"),"kind":null}])
    );
    repo.write("other.txt", "edit again");
    h.send("documentSaved", json!({"path":repo.wc.join("other.txt")}));
    assert_eq!(
        h.until("winc/setFileMarks")["params"]["marks"][0]["kind"],
        "modified"
    );
    std::fs::create_dir(repo.wc.join(".git")).unwrap();
    h.send("filesChanged", json!({"rescan":true}));
    assert_eq!(
        h.until("winc/setFileMarks")["params"]["marks"][0]["kind"],
        Value::Null
    );
    std::fs::remove_dir(repo.wc.join(".git")).unwrap();
    h.send("filesChanged", json!({"rescan":true}));
    assert_eq!(
        h.until("winc/setFileMarks")["params"]["marks"][0]["kind"],
        "modified"
    );
    h.send(
        "settingsChanged",
        json!({"settings":{"messageLanguage":"en-US","explorerMarks":false}}),
    );
    let off = h.until("winc/setFileMarks");
    assert_eq!(off["params"], json!({"replace":true,"marks":[]}));
}

#[test]
fn remote_marks_use_remote_refs_and_clear_on_disconnect() {
    let repo = Repo::new();
    repo.write("other.txt", "edit");
    let mut h = Host::configured(&repo, modern_capabilities(), true, false);
    h.until("winc/setFileMarks");
    h.send(
        "workspaceChanged",
        json!({"remote":{"host":"test","path":"/work dir"}}),
    );
    let clear = h.until("winc/setFileMarks");
    assert_eq!(clear["params"], json!({"replace":true,"marks":[]}));
    let marks = h.ssh(&repo, "winc/setFileMarks");
    assert_eq!(
        marks["params"]["marks"],
        json!([{"remote":{"host":"test","path":"/work dir/other.txt"},"kind":"modified"}])
    );
    h.send("connectionChanged", json!({"host":"test","state":"lost"}));
    assert_eq!(
        h.until("winc/setFileMarks")["params"],
        json!({"replace":true,"marks":[]})
    );
}

#[test]
fn action_opens_own_sidebar_on_capable_host_and_falls_back_on_old_host() {
    let repo = Repo::new();
    let mut modern = Host::configured(&repo, modern_capabilities(), false, false);
    modern.send("action", json!({"action":"commit"}));
    let req = modern.until("winc/showPage");
    assert_eq!(req["params"], json!({"page":"svn","focus":true}));
    modern.send(
        "pageOpened",
        json!({"page":"svn","tab":7,"width":576,"height":710}),
    );
    modern.write_message(json!({"jsonrpc":"2.0","id":req["id"],"result":null}));
    assert!(node(&modern.render(), "message").is_some());
    assert_eq!(modern.until("winc/focus")["params"]["id"], "message");

    let mut old = Host::configured(&repo, Value::Null, false, false);
    old.send("action", json!({"action":"commit"}));
    assert!(
        old.until("winc/notify")["params"]["message"]
            .as_str()
            .unwrap()
            .contains("sidebar")
    );
}

#[test]
fn native_context_menu_dispatches_to_exact_current_row() {
    let repo = Repo::new();
    repo.write("other.txt", "edit");
    let mut h = Host::configured(&repo, modern_capabilities(), false, true);
    let view = h.render();
    let tree = node(&view, "files").unwrap()["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["children"][0])
        .find(|r| r["items"][0]["text"] == "other.txt")
        .unwrap();
    let item = &tree["items"][0];
    let menu = &tree["menus"][item["menu"].as_str().unwrap()];
    let stage = menu
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["title"] == "Stage")
        .unwrap();
    h.send(
        "nodeMenu",
        json!({"page":"svn","id":tree["id"],"item":item["id"],"entry":stage["id"]}),
    );
    let view = h.render();
    assert!(view.to_string().contains("✓ other.txt"));
    assert!(repo.svn(&["status"]).contains("winc-staged"));
}

#[test]
fn saved_edits_or_properties_after_review_require_another_commit_approval() {
    let repo = Repo::new();
    repo.write("other.txt", "one");
    repo.svn(&["changelist", "winc-staged", "other.txt"]);
    let mut h = Host::start(&repo);
    h.render();
    h.send(
        "input",
        json!({"page":"svn","id":"message","value":"reviewed only"}),
    );
    h.render();
    assert!(node(&h.click("commit"), "confirm").is_some());
    repo.write("other.txt", "two"); // same status, same size
    h.click("confirm");
    assert!(!repo.svn(&["log", "-r", "HEAD"]).contains("reviewed only"));
    assert!(node(&h.click("commit"), "confirm").is_some());
    repo.svn(&["propset", "test:approval", "changed", "other.txt"]);
    h.click("confirm");
    assert!(!repo.svn(&["log", "-r", "HEAD"]).contains("reviewed only"));
    h.click("refresh");
    assert!(node(&h.click("commit"), "confirm").is_some());
    h.click("confirm");
    assert!(repo.svn(&["log", "-r", "HEAD"]).contains("reviewed only"));
}

#[test]
fn remote_actions_capture_path_and_recheck_revert_and_update() {
    let repo = Repo::new();
    repo.write("other.txt", "one");
    let mut h = Host::start(&repo);
    h.switch_to_ssh(&repo);
    let context = json!({"remote":{"host":"test","path":"/work dir/other.txt"}});
    h.send("action", json!({"action":"remote-stage","context":context}));
    assert!(h.ssh_page(&repo).to_string().contains("✓ other.txt"));
    h.send(
        "action",
        json!({"action":"remote-revert","context":context}),
    );
    assert!(node(&h.ssh_page(&repo), "confirm").is_some());
    repo.write("other.txt", "two");
    h.send("click", json!({"page":"svn","id":"confirm"}));
    h.ssh_page(&repo);
    assert_eq!(
        std::fs::read_to_string(repo.wc.join("other.txt")).unwrap(),
        "two"
    );
    h.send("action", json!({"action":"remote-update","context":{}}));
    assert!(node(&h.ssh_page(&repo), "confirm").is_some());
    repo.write("other.txt", "new");
    h.send("click", json!({"page":"svn","id":"confirm"}));
    let result = h.ssh_page(&repo);
    assert!(result.to_string().contains("changed"));
    assert_eq!(
        std::fs::read_to_string(repo.wc.join("other.txt")).unwrap(),
        "new"
    );
}

#[test]
fn property_comparison_is_read_only_and_shows_working_values() {
    let repo = Repo::new();
    repo.svn(&["propset", "test:mode", "before", "other.txt"]);
    repo.svn(&["commit", "-m", "base property", "other.txt"]);
    repo.svn(&["propset", "test:mode", "after", "other.txt"]);
    let mut h = Host::configured(&repo, modern_capabilities(), false, true);
    let view = h.render();
    let tree = node(&view, "files").unwrap()["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["children"][0])
        .find(|r| r["items"][0]["text"] == "other.txt")
        .unwrap();
    let item = &tree["items"][0];
    let menu = &tree["menus"][item["menu"].as_str().unwrap()];
    let properties = menu
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["title"] == "Compare SVN properties")
        .unwrap();
    h.send(
        "nodeMenu",
        json!({"page":"svn","id":tree["id"],"item":item["id"],"entry":properties["id"]}),
    );
    let diff = h.until("winc/showDiff");
    assert_eq!(diff["params"]["id"], "svn-properties");
    assert!(
        diff["params"]["left"]["text"]
            .as_str()
            .unwrap()
            .contains("before")
    );
    assert!(
        diff["params"]["right"]["text"]
            .as_str()
            .unwrap()
            .contains("after")
    );
    assert!(diff["params"]["right"].get("path").is_none());
    assert_eq!(
        repo.svn(&["propget", "test:mode", "other.txt"]).trim(),
        "after"
    );
}

fn rev49_capabilities() -> Value {
    let mut caps = modern_capabilities();
    caps["revision"] = json!(49);
    caps["nodeProperties"]["tree"] = json!(["selected", "items.items", "items.menu", "menus"]);
    caps["limits"]["treeItems"] = json!(5000);
    caps["limits"]["treeDepth"] = json!(32);
    caps
}
fn tree_item<'a>(tree: &'a Value, test: &impl Fn(&Value) -> bool) -> Option<&'a Value> {
    tree["items"]
        .as_array()?
        .iter()
        .find_map(|i| if test(i) { Some(i) } else { tree_item(i, test) })
}

#[test]
fn native_tree_layout_multi_selection_is_snapshot_bound_and_not_staging() {
    let repo = Repo::new();
    std::fs::create_dir(repo.wc.join("dir")).unwrap();
    for n in ["a.txt", "b.txt", "c.txt"] {
        repo.write(&format!("dir/{n}"), "base\n");
    }
    repo.svn(&["add", "dir"]);
    repo.svn(&["commit", "-m", "tree"]);
    repo.write("dir/a.txt", "a changed");
    repo.write("dir/b.txt", "b changed");
    let mut host = Host::configured(&repo, rev49_capabilities(), false, true);
    let view = host.render();
    let native = |v: &Value| {
        node(v, "files").unwrap()["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| {
                n["id"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("changes-native-"))
            })
            .unwrap()
            .clone()
    };
    let tree = native(&view);
    assert_eq!(tree["selected"], json!([]));
    let folder = tree_item(&tree, &|i| i["text"] == "dir").unwrap();
    assert_eq!(folder["items"].as_array().unwrap().len(), 2);
    host.send(
        "change",
        json!({"page":"svn","id":tree["id"],"property":"selected","value":[folder["id"]]}),
    );
    let count = host.until("winc/update");
    assert!(
        count["params"]["node"]["text"]
            .as_str()
            .unwrap()
            .contains("2 selected")
    );
    assert!(!repo.svn(&["status"]).contains("winc-staged"));
    // External change after choosing a directory must not join the old selection.
    repo.write("dir/c.txt", "new change");
    let refreshed = host.click("refresh");
    let new_tree = native(&refreshed);
    assert_ne!(tree["id"], new_tree["id"]);
    let c = tree_item(&new_tree, &|i| {
        i["text"].as_str().is_some_and(|s| s.ends_with("c.txt"))
    })
    .unwrap();
    host.send(
        "change",
        json!({"page":"svn","id":tree["id"],"property":"selected","value":[c["id"]]}),
    );
    let staged = host.change("bulk", json!(5));
    assert!(staged.to_string().contains("✓ M a.txt"));
    assert!(staged.to_string().contains("✓ M b.txt"));
    assert!(!staged.to_string().contains("✓ M c.txt"));
    let status = repo.svn(&["status", "--changelist", "winc-staged"]);
    assert!(
        status.contains("dir/a.txt")
            && status.contains("dir/b.txt")
            && !status.contains("dir/c.txt"),
        "{status}"
    );
    let flat = native(&host.change("bulk", json!(7)));
    assert!(tree_item(&flat, &|i| i["text"] == "dir").is_none());
    assert!(
        tree_item(&flat, &|i| i["text"]
            .as_str()
            .is_some_and(|s| s.ends_with("c.txt")))
        .is_some()
    );
    host.send(
        "pageResized",
        json!({"page":"svn","width":160,"height":710}),
    );
    assert!(!host.render().to_string().contains("changes-native-"));
}

#[cfg(target_os = "linux")]
fn make_text_conflict(repo: &Repo) {
    let second = repo.base.join("peer");
    repo.svn_at(
        &repo.base,
        &[
            "checkout",
            &format!("{}/trunk", repo.url),
            second.to_str().unwrap(),
        ],
    );
    repo.write("other.txt", "mine\n");
    std::fs::write(second.join("other.txt"), "theirs\n").unwrap();
    repo.svn_at(&second, &["commit", "-m", "incoming"]);
    repo.svn(&["update", "--accept", "postpone"]);
    let status = repo.svn(&["status", "--xml"]);
    assert!(status.contains("item=\"conflicted\""), "{status}");
}

#[cfg(target_os = "linux")]
fn conflict_host_result(repo: &Repo, msg: &Value, diffs: &mut Vec<Value>) -> Option<Value> {
    match msg["method"].as_str()? {
        "winc/readFile" => {
            let p = &msg["params"]["remote"];
            assert_eq!(p["host"], "test");
            let path = p["path"]
                .as_str()
                .unwrap()
                .strip_prefix("/work dir/")
                .unwrap();
            assert!(!path.contains(".."));
            let text = std::fs::read_to_string(repo.wc.join(path)).unwrap();
            Some(json!({"text":text}))
        }
        "winc/getEditor" => Some(json!({
            "document":91,"revision":7,"remote":{"host":"test","path":"/work dir/other.txt"},
            "readOnly":false,"modified":false,"text":std::fs::read_to_string(repo.wc.join("other.txt")).unwrap()
        })),
        "winc/showDiff" => {
            diffs.push(msg["params"].clone());
            Some(json!({"document":92}))
        }
        _ => None,
    }
}

#[test]
#[cfg(target_os = "linux")]
fn ssh_text_conflict_sources_review_and_explicit_resolution() {
    let repo = Repo::new();
    make_text_conflict(&repo);
    let mut host = Host::configured(&repo, modern_capabilities(), false, true);
    let view = host.switch_to_ssh(&repo);
    assert!(view.to_string().contains("Text conflict"), "{view}");
    let tree = node(&view, "files").unwrap()["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["children"][0])
        .find(|r| r["items"][0]["text"] == "other.txt")
        .unwrap();
    let item = &tree["items"][0];
    let menu = tree["menus"][item["menu"].as_str().unwrap()]
        .as_array()
        .unwrap();
    let mut diffs = Vec::new();
    for title in [
        "Compare pre-update BASE → MINE (read-only)",
        "Compare pre-update BASE → THEIRS (read-only)",
    ] {
        let entry = menu.iter().find(|m| m["title"] == title).unwrap();
        host.send(
            "nodeMenu",
            json!({"page":"svn","id":tree["id"],"item":item["id"],"entry":entry["id"]}),
        );
        host.ssh_with(&repo, "winc/render", |m| {
            conflict_host_result(&repo, m, &mut diffs)
        });
    }
    assert_eq!(diffs.len(), 2);
    assert_eq!(diffs[0]["left"]["text"], "base\n");
    assert_eq!(diffs[0]["right"]["text"], "mine\n");
    assert_eq!(diffs[1]["left"]["text"], "base\n");
    assert_eq!(diffs[1]["right"]["text"], "theirs\n");
    assert!(diffs[0]["right"].get("remote").is_none());
    let context = json!({"remote":{"host":"test","path":"/work dir/other.txt"}});
    let action = json!({"action":"remote-resolve-working","context":context});
    host.send("action", action.clone());
    let rejected = host.ssh_with(&repo, "winc/render", |m| {
        conflict_host_result(&repo, m, &mut diffs)
    });
    assert!(node(&rejected, "confirm").is_none());
    assert!(
        repo.svn(&["status", "--xml"])
            .contains("item=\"conflicted\"")
    );
    repo.write("other.txt", "manual merge\n");
    for approve in ["cancel", "stale", "source-stale", "confirm"] {
        host.send("action", action.clone());
        let view = host.ssh_with(&repo, "winc/render", |m| {
            conflict_host_result(&repo, m, &mut diffs)
        });
        assert!(node(&view, "confirm").is_some(), "{view}");
        if approve == "stale" {
            repo.write("other.txt", "changed after review\n");
        }
        if approve == "source-stale" {
            // svn resolve removes these backup artifacts, so changes also
            // invalidate the approval even when the working file is untouched.
            repo.write("other.txt.mine", "changed conflict backup\n");
        }
        host.send(
            "click",
            json!({"page":"svn","id":if approve=="cancel"{"cancel"}else{"confirm"}}),
        );
        host.ssh_with(&repo, "winc/render", |m| {
            conflict_host_result(&repo, m, &mut diffs)
        });
        let status = repo.svn(&["status", "--xml"]);
        assert_eq!(
            status.contains("item=\"conflicted\""),
            approve != "confirm",
            "{status}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(repo.wc.join("other.txt")).unwrap(),
        "changed after review\n"
    );
}

#[test]
fn property_conflict_classified_without_text_merge_actions() {
    let repo = Repo::new();
    repo.svn(&["propset", "test:color", "base", "other.txt"]);
    repo.svn(&["commit", "-m", "base property", "other.txt"]);
    let second = repo.base.join("peer");
    repo.svn_at(
        &repo.base,
        &[
            "checkout",
            &format!("{}/trunk", repo.url),
            second.to_str().unwrap(),
        ],
    );
    repo.svn(&["propset", "test:color", "mine", "other.txt"]);
    repo.svn_at(&second, &["propset", "test:color", "theirs", "other.txt"]);
    repo.svn_at(&second, &["commit", "-m", "incoming prop"]);
    repo.svn(&["update", "--accept", "postpone"]);
    let mut h = Host::configured(&repo, modern_capabilities(), false, true);
    let view = h.render();
    assert!(view.to_string().contains("Property conflict"), "{view}");
    let tree = node(&view, "files").unwrap()["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["children"][0])
        .find(|r| r["items"][0]["text"] == "other.txt")
        .unwrap();
    let item = &tree["items"][0];
    let menu = &tree["menus"][item["menu"].as_str().unwrap()];
    assert!(!menu.to_string().contains("resolve-working"));
    assert!(!menu.to_string().contains("conflict-mine"));
}
