//! Drive the real plugin entry point with a simulated Winc host and throwaway SVN WC.
mod support;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;
use support::Repo;

struct Host {
    child: Child,
    output: Receiver<Value>,
}
impl Drop for Host {
    fn drop(&mut self) {
        self.child.stdin.take();
        let _ = self.child.wait();
    }
}
fn caps() -> Value {
    json!({"revision":50,"notifications":["winc/setLineMarks"],"events":["winc/documentOpened","winc/documentChanged","winc/documentSaved","winc/documentClosed"],"requests":["winc/getEditor","winc/readFile","winc/applyEdit","winc/showPick"]})
}
fn reference(remote: bool, repo: &Repo) -> Value {
    if remote {
        json!({"remote":{"host":"build","path":"/test-wc/other.txt"}})
    } else {
        json!({"path":repo.wc.join("other.txt")})
    }
}
impl Host {
    fn start(repo: &Repo, remote: bool, capabilities: Value, marks: bool) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_winc-svn-ui"))
            .args(["svn", "sidebar"])
            .current_dir(&repo.base)
            .env("PATH", &repo.bin)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap());
        let (tx, output) = mpsc::channel();
        std::thread::spawn(move || {
            let mut header = String::new();
            while reader.read_line(&mut header).unwrap_or(0) > 0 {
                if !header.starts_with("Content-Length: ") {
                    break;
                }
                let size = header
                    .trim()
                    .split_once(": ")
                    .unwrap()
                    .1
                    .parse::<usize>()
                    .unwrap();
                header.clear();
                reader.read_line(&mut header).unwrap();
                header.clear();
                let mut body = vec![0; size];
                std::io::Read::read_exact(&mut reader, &mut body).unwrap();
                if tx.send(serde_json::from_slice(&body).unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut h = Self { child, output };
        let workspace = if remote {
            json!({"remote":{"host":"build","path":"/test-wc"}})
        } else {
            json!({"path":repo.wc})
        };
        h.event("initialize",json!({"workspace":workspace,"capabilities":capabilities,"settings":{"messageLanguage":"en-US","logLimit":1,"lineMarks":marks}}));
        h
    }
    fn write(&mut self, msg: Value) {
        let body = msg.to_string();
        let input = self.child.stdin.as_mut().unwrap();
        write!(input, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
        input.flush().unwrap();
    }
    fn event(&mut self, method: &str, params: Value) {
        self.write(json!({"jsonrpc":"2.0","method":format!("winc/{method}"),"params":params}))
    }
    fn reply(&mut self, req: &Value, result: Value) {
        self.write(json!({"jsonrpc":"2.0","id":req["id"],"result":result}))
    }
    fn next(&self) -> Value {
        self.output
            .recv_timeout(Duration::from_secs(12))
            .expect("plugin reply")
    }
    fn until(&mut self, method: &str) -> Value {
        loop {
            let v = self.next();
            if v["method"] == method {
                return v;
            }
            if v["method"] == "winc/watchFiles" {
                self.reply(&v, Value::Null)
            } else {
                panic!("unexpected protocol: {v}")
            }
        }
    }
    fn barrier(&mut self) {
        self.event("action", json!({"action":"log","context":{}}));
        let msg = self.until("winc/notify");
        assert_ne!(msg["params"]["level"], "error");
    }
}
fn editor(place: &Value, revision: u64, text: &str, dirty: bool) -> Value {
    let mut p = json!({"document":39,"revision":revision,"text":text,"modified":dirty,"readOnly":false,
        "selections":[{"start":{"line":1,"column":1},"end":{"line":1,"column":1}}]});
    p.as_object_mut()
        .unwrap()
        .extend(place.as_object().unwrap().clone());
    p
}
#[test]
fn line_marks_follow_saved_revision_clear_on_dirty_and_ignore_stale() {
    let repo = Repo::new();
    repo.write("other.txt", "changed\n");
    let place = reference(false, &repo);
    let mut h = Host::start(&repo, false, caps(), true);
    h.event("documentOpened", editor(&place, 1, "changed\n", false));
    let req = h.until("winc/readFile");
    assert_eq!(req["params"], place);
    h.reply(&req, json!({"text":"changed\n"}));
    let mark = h.until("winc/setLineMarks");
    assert_eq!(
        mark["params"],
        json!({"document":39,"revision":1,"marks":[{"kind":"modified","start":1,"end":1}]})
    );
    h.event(
        "documentChanged",
        json!({"document":39,"revision":2,"modified":true,"text":"new unsaved\n"}),
    );
    let cleared = h.until("winc/setLineMarks");
    assert_eq!(
        cleared["params"],
        json!({"document":39,"revision":2,"marks":[]})
    );
    h.event(
        "documentSaved",
        json!({"document":39,"revision":1,"path":repo.wc.join("other.txt")}),
    );
    h.barrier();
    h.event(
        "settingsChanged",
        json!({"settings":{"lineMarks":false,"messageLanguage":"en-US"}}),
    );
    h.event("documentOpened", editor(&place, 3, "changed\n", false));
    h.barrier();
}
#[test]
fn old_or_disabled_host_does_not_request_document_text() {
    for (c, enabled) in [(Value::Null, true), (caps(), false)] {
        let repo = Repo::new();
        repo.write("other.txt", "changed\n");
        let mut h = Host::start(&repo, false, c, enabled);
        h.event(
            "documentOpened",
            editor(&reference(false, &repo), 1, "changed\n", false),
        );
        h.barrier();
    }
}

#[cfg(target_os = "linux")]
fn remote_run(repo: &Repo, req: &Value) -> Value {
    assert_eq!(
        req["params"]["cwd"],
        json!({"remote":{"host":"build","path":"/test-wc"}})
    );
    let argv: Vec<_> = req["params"]["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    match argv[0] {
        "stat" => assert_eq!(&argv[1..3], ["--format=%f:%s:%y|%z|%i|%n", "--"]),
        "svn" => assert!(
            ["status", "proplist", "info", "cat"].contains(&argv[2]),
            "unexpected write: {argv:?}"
        ),
        x => panic!("unexpected host program {x}"),
    }
    let out = Command::new(argv[0])
        .args(&argv[1..])
        .current_dir(&repo.wc)
        .output()
        .unwrap();
    json!({"code":out.status.code().unwrap_or(1),"stdout":String::from_utf8_lossy(&out.stdout),"stderr":String::from_utf8_lossy(&out.stderr),"stdoutTruncated":false,"stderrTruncated":false,"timedOut":false})
}
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq)]
enum Outcome {
    Apply,
    Cancel,
    Stale,
    Dirty,
    Gbk,
}
#[cfg(target_os = "linux")]
fn rollback_case(outcome: Outcome, crlf: bool) {
    let repo = Repo::new();
    repo.write("other.txt", "first\nkeep-a\nkeep-b\nlast\n");
    repo.svn(&["commit", "-m", "test baseline", "other.txt"]);
    let text = if crlf {
        "changed\r\nkeep-a\r\nkeep-b\r\nchanged-last\r\n"
    } else {
        "changed\nkeep-a\nkeep-b\nchanged-last\n"
    };
    if outcome == Outcome::Gbk {
        std::fs::write(repo.wc.join("other.txt"), [0xd6, 0xd0, 0xce, 0xc4, 0x0a]).unwrap();
    } else {
        repo.write("other.txt", text)
    }
    let before = std::fs::read(repo.wc.join("other.txt")).unwrap();
    let place = reference(true, &repo);
    let mut h = Host::start(&repo, true, caps(), false);
    h.event(
        "action",
        json!({"action":"remote-rollback","context":place}),
    );
    // A subsequent explicit action is the completion barrier, queued behind the rollback.
    h.event("action", json!({"action":"log","context":{}}));
    let mut reads = 0;
    let mut edits = 0;
    let mut confirms = 0;
    let mut errors = 0;
    loop {
        let req = h.next();
        match req["method"].as_str().unwrap() {
            "winc/run" => {
                let result = remote_run(&repo, &req);
                h.reply(&req, result)
            }
            "winc/getEditor" => {
                reads += 1;
                let revision = if outcome == Outcome::Stale && reads > 1 {
                    2
                } else {
                    1
                };
                let buffer = if outcome == Outcome::Gbk {
                    "中文\n"
                } else {
                    text
                };
                h.reply(
                    &req,
                    editor(&place, revision, buffer, outcome == Outcome::Dirty),
                );
            }
            "winc/readFile" => {
                assert_eq!(req["params"], place);
                let r = if outcome == Outcome::Gbk {
                    json!({"base64":"1tDOxAo="})
                } else {
                    json!({"text":text})
                };
                h.reply(&req, r);
            }
            "winc/showPick" => {
                confirms += 1;
                h.reply(
                    &req,
                    json!({"index":if outcome==Outcome::Cancel {1}else{0}}),
                );
            }
            "winc/applyEdit" => {
                assert_eq!(outcome, Outcome::Apply);
                edits += 1;
                assert_eq!(
                    req["params"],
                    json!({"document":39,"revision":1,"edits":[{"start":{"line":1,"column":1},"end":{"line":2,"column":1},"text":"first\n"}]})
                );
                assert_eq!(std::fs::read(repo.wc.join("other.txt")).unwrap(), before);
                h.reply(&req, json!({"applied":true}));
            }
            "winc/notify" if req["params"]["level"] == "error" => errors += 1,
            "winc/notify" => break,
            _ => panic!("unexpected request: {req}"),
        }
    }
    assert_eq!(edits, usize::from(outcome == Outcome::Apply));
    assert_eq!(
        confirms,
        usize::from(matches!(
            outcome,
            Outcome::Apply | Outcome::Cancel | Outcome::Stale
        ))
    );
    assert_eq!(
        errors,
        usize::from(matches!(
            outcome,
            Outcome::Stale | Outcome::Dirty | Outcome::Gbk
        ))
    );
    assert_eq!(std::fs::read(repo.wc.join("other.txt")).unwrap(), before);
}
#[cfg(target_os = "linux")]
#[test]
fn remote_utf8_and_crlf_revert_exact_hunk_without_saving() {
    rollback_case(Outcome::Apply, false);
    rollback_case(Outcome::Apply, true);
}
#[cfg(target_os = "linux")]
#[test]
fn remote_canceled_stale_dirty_or_gbk_never_apply_edit() {
    for outcome in [
        Outcome::Cancel,
        Outcome::Stale,
        Outcome::Dirty,
        Outcome::Gbk,
    ] {
        rollback_case(outcome, false)
    }
}
