use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

static MANIFEST: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../plugins/winc-svn-plugin/plugin.json")).unwrap()
});

fn items<'a>(record: &'a Value, key: &str) -> &'a [Value] {
    record[key].as_array().unwrap()
}

fn field<'a>(record: &'a Value, key: &str) -> &'a str {
    record[key].as_str().unwrap()
}

#[test]
fn translations_and_ui_references() {
    let english: BTreeMap<String, String> = serde_json::from_str(include_str!(
        "../../plugins/winc-svn-plugin/locales/en-US.json"
    ))
    .unwrap();
    let chinese: BTreeMap<String, String> = serde_json::from_str(include_str!(
        "../../plugins/winc-svn-plugin/locales/zh-CN.json"
    ))
    .unwrap();
    assert!(english.keys().eq(chinese.keys()));
    let fields = |s: &str| {
        s.split('{')
            .skip(1)
            .filter_map(|s| s.split_once('}').map(|(k, _)| k.to_owned()))
            .collect::<BTreeSet<_>>()
    };
    for (key, label) in &english {
        assert!(!label.is_empty() && !chinese[key].is_empty(), "{key}");
        assert_eq!(fields(label), fields(&chinese[key]), "{key}");
    }
    for key in MANIFEST
        .to_string()
        .split('"')
        .filter_map(|s| s.strip_prefix('%')?.strip_suffix('%'))
    {
        assert!(english.contains_key(key), "{key}");
    }
    let ui = &MANIFEST["contributes"];
    let commands: BTreeMap<_, _> = items(ui, "commands")
        .iter()
        .map(|c| (field(c, "id"), c))
        .collect();
    assert_eq!(commands.len(), items(ui, "commands").len());
    let mut targets: BTreeSet<String> = commands.keys().map(|s| s.to_string()).collect();
    targets.insert("page:lizhian.svn.svn".into());
    for name in [
        "commit",
        "scope",
        "log",
        "history",
        "info",
        "search",
        "remote-compare",
        "remote-stage",
        "remote-unstage",
        "remote-revert",
        "remote-update",
        "remote-rollback",
        "remote-resolve-working",
    ] {
        targets.insert(format!("main:lizhian.svn.{name}"));
    }
    assert!(ui.get("dialogs").is_none());
    for section in ["buttons", "menus", "keybindings"] {
        for item in items(ui, section) {
            assert!(targets.contains(field(item, "command")));
        }
    }
}

#[test]
fn scoped_process_permissions_and_command_safety() {
    let helper = "${plugin:dir}/.winc-bin/bin/winc-svn-ui";
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(MANIFEST["version"], version);
    assert!(
        MANIFEST["main"].get("binaries").is_none(),
        "fork must not install upstream prebuilt release"
    );
    assert_eq!(MANIFEST["main"]["documents"], json!(["*"]));
    assert!(
        MANIFEST["main"]["documentPatterns"]
            .as_array()
            .is_some_and(|a| !a.is_empty() && !a.contains(&json!("*")))
    );

    assert_eq!(
        MANIFEST["permissions"],
        json!([
            {"kind":"process","command":helper,"args":["svn"]},
            {"kind":"process","command":"svn"},
            {"kind":"process","command":"stat","args":["--format=%f:%s:%y|%z|%i|%n","--"]},
            {"kind":"process","command":"python3","args":["-I","-S","-c",include_str!("../src/sidebar/remote.rs").replace("\r\n","\n").split_once("GBK_PREVIEW: &str = r#\"").unwrap().1.split_once("\"#;").unwrap().0]},
            "file"
        ])
    );
    assert_eq!(items(&MANIFEST, "requires").len(), 1);
    assert_eq!(MANIFEST["requires"][0]["program"], "svn");
    // Source builds use the locally installed helper until the release archives
    // are available. A registry manifest must pin all six targets together.
    if let Some(binaries) = MANIFEST["main"].get("binaries") {
        assert_eq!(binaries.as_object().unwrap().len(), 6);
        for system in ["linux", "macos", "windows"] {
            for arch in ["arm64", "x64"] {
                let binary = &binaries[format!("{system}-{arch}")];
                let suffix = if system == "macos" { "universal" } else { arch };
                assert_eq!(
                    binary["url"],
                    format!(
                        "https://github.com/lizhian/winc-svn-plugin/releases/download/v{version}/winc-svn-plugin-{version}-{system}-{suffix}.zip"
                    )
                );
                assert!(binary["size"].as_u64().unwrap() > 0);
                let digest = field(binary, "sha256");
                assert!(digest.len() == 64 && digest.bytes().all(|c| c.is_ascii_hexdigit()));
            }
        }
    }
    let ui = &MANIFEST["contributes"];
    let commands = items(ui, "commands");
    let find = |id: &str| commands.iter().find(|v| v["id"] == id).unwrap();
    let inputs = items(ui, "inputs");
    let discover = inputs
        .iter()
        .filter_map(|i| i.get("discover").map(|d| &d["command"]));
    assert_eq!(discover.clone().count(), 3);
    for cmd in commands.iter().chain(discover) {
        assert_eq!(cmd["shell"], false);
        assert!(!items(cmd, "args").contains(&json!("--force")));
        if cmd["command"] == helper {
            assert_eq!(cmd["args"][0], "svn");
            assert_eq!(
                cmd["env"]["SVN_PLUGIN_LANGUAGE"],
                "${setting:messageLanguage}"
            );
        } else {
            assert_eq!(cmd["command"], "svn");
        }
        if let Some(id) = cmd["id"].as_str()
            && !matches!(id, "authenticate" | "checkout")
        {
            assert_eq!(cmd["when"]["projectFiles"], json!([".svn"]));
        }
    }
    for id in [
        "commit",
        "delete",
        "revert",
        "revert-selected",
        "rollback",
        "resolve",
        "create-branch",
        "switch",
        "merge-branch",
    ] {
        assert!(!field(find(id), "confirm").is_empty(), "{id}");
    }
    assert_eq!(find("rollback")["stdin"], "document");
    assert_eq!(find("rollback")["output"], "replaceDocument");
    assert_eq!(
        inputs.iter().find(|i| i["key"] == "message").unwrap()["remember"],
        false
    );
    assert_eq!(MANIFEST["winc"], ">=0.4.0");
    assert_eq!(MANIFEST["type"], "code");
    assert_eq!(MANIFEST["main"]["command"], format!("{helper} svn sidebar"));
    assert_eq!(items(ui, "pages").len(), 1);
    assert_eq!(ui["pages"][0]["where"], "sidebar");
    assert_eq!(ui["pages"][0]["id"], "svn");
    assert_eq!(ui["pages"][0]["icon"], "svn.svg");
    let svg = include_str!("../../plugins/winc-svn-plugin/svn.svg");
    assert_eq!(
        roxmltree::Document::parse(svg)
            .unwrap()
            .root_element()
            .tag_name()
            .name(),
        "svg"
    );
    assert!(commands.iter().all(|c| c["args"][1] != "panel"));
    let buttons = items(ui, "buttons");
    let sidebar = buttons
        .iter()
        .find(|b| b["command"] == "page:lizhian.svn.svn")
        .unwrap();
    assert_eq!(
        ui["pages"][0]["when"],
        json!({"projectFiles": sidebar["when"]["projectFiles"]})
    );
    let status: Vec<_> = buttons
        .iter()
        .filter(|b| b["where"] == "statusBar")
        .map(|b| field(b, "command"))
        .collect();
    assert_eq!(status, ["main:lizhian.svn.info"]);
    assert_eq!(find("info-remote")["output"], "newDocument");
    assert_eq!(find("info-remote")["when"]["remote"], true);
    for bar in ["toolbar", "tabBar", "statusBar"] {
        for remote in [false, true] {
            assert!(
                buttons
                    .iter()
                    .filter(|b| b["where"] == bar
                        && (b["when"]["remote"].is_null() || b["when"]["remote"] == remote))
                    .count()
                    <= 4
            );
        }
    }
    // The old remote Update toolbar button keeps working, but it now routes
    // through the guarded sidebar action rather than a separate CLI command.
    assert!(
        buttons
            .iter()
            .any(|b| b["command"] == "main:lizhian.svn.remote-update"
                && b["where"] == "toolbar"
                && b["when"]["remote"] == true)
    );
    assert!(buttons.iter().any(|b| b["command"] == "update"
        && b["where"] == "toolbar"
        && b["when"]["remote"] == false));
}

#[test]
fn keys_follow_git_on_each_platform_and_target_the_sidebar() {
    let ui = &MANIFEST["contributes"];
    let bindings = items(ui, "keybindings");
    for item in bindings
        .iter()
        .chain(items(ui, "buttons"))
        .chain(items(ui, "menus"))
    {
        let command = field(item, "command");
        let paths = &item["when"]["projectFiles"];
        if command.starts_with("main:lizhian.svn.remote-") {
            assert_eq!(paths, &json!([".svn"]));
            assert_eq!(item["when"]["remote"], true);
        } else if command.starts_with("page:") || command.starts_with("main:") {
            assert_eq!(paths[0], ".svn/wc.db");
            assert_eq!(paths[1], "*/.svn/wc.db");
            assert!(item["when"]["remote"].is_null());
        } else {
            // Standalone CLI commands run in the project root, never a guessed child.
            assert_eq!(paths, &json!([".svn"]));
        }
    }
    for (system, cmd, alt) in [
        ("macos", "cmd", "cmd"),
        ("linux", "ctrl", "alt"),
        ("windows", "ctrl", "alt"),
    ] {
        let mut keys = BTreeMap::new();
        let mut remote_keys = BTreeMap::new();
        for b in bindings {
            if items(b, "platforms").contains(&json!(system)) {
                assert_eq!(b["when"]["settings"], json!({"gitKeys":true}));
                let map = if b["when"]["remote"] == true {
                    &mut remote_keys
                } else {
                    &mut keys
                };
                assert!(map.insert(field(b, "key"), field(b, "command")).is_none());
            }
        }
        let key = |k: String| keys.get(k.as_str()).copied().unwrap_or("");
        assert_eq!(key(format!("{alt}+0")), "page:lizhian.svn.svn");
        assert_eq!(key(format!("{alt}+9")), "main:lizhian.svn.log");
        assert_eq!(key(format!("{cmd}+k")), "main:lizhian.svn.commit");
        assert_eq!(key(format!("{cmd}+shift+k")), "main:lizhian.svn.scope");
        assert_eq!(key(format!("{cmd}+t")), "update");
        assert_eq!(key(format!("{cmd}+alt+z")), "rollback");
        assert_eq!(keys.len(), 6);
        assert_eq!(
            remote_keys.get(format!("{cmd}+t").as_str()),
            Some(&"main:lizhian.svn.remote-update")
        );
        assert_eq!(
            remote_keys.get(format!("{cmd}+alt+z").as_str()),
            Some(&"main:lizhian.svn.remote-rollback")
        );
        assert_eq!(remote_keys.len(), 2);
    }
}
