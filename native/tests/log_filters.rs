//! Structured filters exercise the real sidebar process with a private SVN repo.
mod support;

use chrono::Local;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::Duration,
};
use support::Repo;

struct Host(Child, Receiver<Value>);
impl Drop for Host {
    fn drop(&mut self) {
        self.0.stdin.take();
        self.0.wait().unwrap();
    }
}
impl Host {
    fn new(repo: &Repo) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_winc-svn-ui"))
            .env("PATH", &repo.bin)
            .args(["svn", "sidebar"])
            .current_dir(&repo.base)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stream = BufReader::new(child.stdout.take().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            loop {
                let mut line = String::new();
                if stream.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                let size = line
                    .trim()
                    .strip_prefix("Content-Length: ")
                    .unwrap()
                    .parse::<usize>()
                    .unwrap();
                line.clear();
                stream.read_line(&mut line).unwrap();
                let mut body = vec![0; size];
                stream.read_exact(&mut body).unwrap();
                if tx.send(serde_json::from_slice(&body).unwrap()).is_err() {
                    break;
                }
            }
        });
        let mut h = Self(child, rx);
        h.send("initialize", json!({"workspace":{"path":repo.wc,"remote":null},"settings":{"messageLanguage":"en-US","logLimit":1}}));
        h.send(
            "pageOpened",
            json!({"page":"svn","tab":7,"width":576,"height":710}),
        );
        h.render();
        h.send("change", json!({"page":"svn","id":"tabs","value":1}));
        h.render();
        h
    }
    fn send(&mut self, method: &str, params: Value) {
        let body =
            json!({"jsonrpc":"2.0","method":format!("winc/{method}"),"params":params}).to_string();
        write!(
            self.0.stdin.as_mut().unwrap(),
            "Content-Length: {}\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
    }
    fn render(&self) -> Value {
        loop {
            let msg = self.1.recv_timeout(Duration::from_secs(20)).unwrap();
            if msg["method"] == "winc/render" {
                let nodes = msg["params"]["nodes"].clone();
                if node(&nodes, "tabs").is_some_and(|n| n["loading"] == true) {
                    continue;
                }
                return nodes;
            }
        }
    }
    fn search(&mut self, query: &str) -> Value {
        self.send("submit", json!({"page":"svn","id":"query","value":query}));
        self.render()
    }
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

#[test]
fn filters_paginate_and_clear_to_latest_without_widening_scope() {
    let repo = Repo::new();
    // Two matching changes with a newer unrelated one.
    for (name, message, writer, content) in [
        ("other.txt", "filter older", "alice", "one"),
        ("other.txt", "filter newest", "alice", "two"),
        (support::FILE, "irrelevant", "bob", "three"),
    ] {
        repo.write(name, content);
        repo.svn(&[
            "commit",
            "--username",
            writer,
            "-m",
            message,
            "--",
            &format!("{name}@"),
        ]);
    }
    // Local file:// implementations may normalize the author; read the actual
    // revision's author rather than assuming the requested username was honored.
    let xml = repo.svn(&["log", "-r", "4", "--xml"]);
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let author = doc
        .descendants()
        .find(|n| n.has_tag_name("author"))
        .unwrap()
        .text()
        .unwrap();
    let date = Local::now().format("%Y-%m-%d");
    let query =
        format!("author:{author}; from:{date}; to:{date}; path:/trunk/other.txt; text:filter");
    let mut host = Host::new(&repo);
    let result = host.search(&query);
    assert!(result.to_string().contains("filter newest"), "{result}");
    assert!(!result.to_string().contains("irrelevant"));
    assert!(node(&result, "older").is_some());
    host.send("click", json!({"page":"svn","id":"older"}));
    let more = host.render();
    assert!(more.to_string().contains("filter older"), "{more}");
    assert!(node(&more, "older").is_none());
    let bad = host.search("from:2026-02-30");
    assert!(bad.to_string().contains("Invalid log filter"), "{bad}");
    host.send("input", json!({"page":"svn","id":"query","value":""}));
    let latest = host.render();
    assert!(latest.to_string().contains("irrelevant"), "{latest}");
    assert!(host.search("r3").to_string().contains("filter older"));
}
