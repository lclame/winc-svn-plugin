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
        let nodes = self.next_render();
        if nodes[0]["loading"] == true {
            let ready = self.next_render();
            assert_ne!(ready[0]["loading"], true);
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
    let id = node(&view, "files").unwrap()["children"][0]["children"][0]["id"]
        .as_str()
        .unwrap();
    repo.svn(&["changelist", "different group", "other.txt"]);
    let view = host.change(id, json!(true));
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
    let row = &node(&view, "files").unwrap()["children"][1]["children"][1];
    host.click(row["id"].as_str().unwrap());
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
    let last = host.click("next-paths");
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
        assert_eq!(loading[0]["selected"], tab);
        assert_eq!(loading[0]["loading"], true);
        assert_eq!(node(&loading, "loading").unwrap()["kind"], "spinner");
        assert!(loading.to_string().contains(label));
        let done = host.next_render();
        assert_eq!(done[0]["selected"], tab);
        assert_ne!(done[0]["loading"], true);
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
    assert!(beta.to_string().contains("in-beta.txt") && !beta.to_string().contains("in-alpha.txt"));
    host.send(
        "input",
        json!({"page":"svn","id":"message","value":"draft in beta"}),
    );
    host.render();
    let alpha = host.change("working-copy", json!(1));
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
    repo.svn(&["commit", "-m", &message]);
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
    assert!(node(&selected, "path-diff").is_some());
}

#[test]
fn wide_sidebar_keeps_log_trees_in_the_content_column() {
    let repo = Repo::new();
    let mut host = Host::start(&repo);
    host.render();
    host.send("change", json!({"page":"svn","id":"tabs","value":1}));
    for _ in 0..2 {
        let frame = host.next_page_message();
        assert_eq!(frame["params"]["width"], "wide");
    }
    for (width, inset) in [(1200, true), (300, false)] {
        host.send("pageResized", json!({"page":"svn","width":width}));
        let nodes = host.next_render();
        for id in ["commits", "details"] {
            assert_eq!(node(&nodes, id).unwrap()["style"] == "flush", inset);
        }
        assert!(node(&nodes, "revisions").is_some());
    }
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
