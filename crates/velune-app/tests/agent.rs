//! Runs the real binary the way agents and the UI do.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Proc(Child);
impl Drop for Proc {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn home(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("velune-app-test-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn velune(args: &[&str], home: &PathBuf) -> Proc {
    let mut c = Command::new(env!("CARGO_BIN_EXE_velune"));
    c.args(args).env("VELUNE_HOME", home).stdin(Stdio::piped()).stdout(Stdio::piped());
    Proc(c.spawn().unwrap())
}

/// A minimal MCP client over stdio.
struct Client {
    _proc: Proc,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    id: u64,
}

impl Client {
    fn start(args: &[&str], home: &PathBuf) -> Client {
        let mut p = velune(args, home);
        let (input, output) = (p.0.stdin.take().unwrap(), BufReader::new(p.0.stdout.take().unwrap()));
        let mut c = Client { _proc: p, input, output, id: 0 };
        let r = c.request("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "tester", "version": "1"}}));
        assert_eq!(r["serverInfo"]["name"], "velune");
        writeln!(c.input, "{}", json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).unwrap();
        c
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        writeln!(self.input, "{}", json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": params})).unwrap();
        loop {
            let mut line = String::new();
            assert!(self.output.read_line(&mut line).unwrap() > 0, "server closed");
            let v: Value = serde_json::from_str(&line).unwrap();
            if v["id"] == self.id {
                assert!(v["error"].is_null(), "{v}");
                return v["result"].clone();
            }
        }
    }

    fn tool(&mut self, name: &str, args: Value) -> Result<Value, String> {
        let r = self.request("tools/call", json!({"name": name, "arguments": args}));
        let text = r["content"].as_array().unwrap().iter().find_map(|c| c["text"].as_str()).unwrap_or("").to_string();
        if r["isError"] == true { Err(text) } else { Ok(serde_json::from_str(&text).unwrap_or_else(|_| r["content"].clone())) }
    }
}

fn cube(id: &str) -> Value {
    json!({"commands": [{"cmd": "add_object", "id": id, "nodes": [{"op": "box", "size": [1, 1, 1]}]}]})
}

#[test]
fn agent_works_alone_over_stdio() {
    let home = home("alone");
    let mut c = Client::start(&["mcp", "--headless"], &home);
    let tools = c.request("tools/list", json!({}));
    assert_eq!(tools["tools"].as_array().unwrap().len(), 9);
    assert!(c.tool("guide", json!({})).unwrap()[0]["text"].as_str().unwrap().contains("recipe"));
    assert_eq!(c.tool("apply", cube("a")).unwrap()["objects"][0]["volume"], 1.0);
    assert!(c.tool("apply", cube("a")).unwrap_err().contains("already used"));
    let path = home.join("out.glb");
    assert_eq!(c.tool("file", json!({"action": "export", "path": path})).unwrap()["status"], "exported");
    assert_eq!(&std::fs::read(path).unwrap()[..4], b"glTF");
    assert_eq!(c.tool("history", json!({"action": "undo"})).unwrap()["status"], "undone");
    assert!(c.tool("scene", json!({})).unwrap()["objects"].as_array().unwrap().is_empty());
}

#[test]
fn agent_sees_pictures() {
    let mut c = Client::start(&["mcp", "--headless"], &home("pictures"));
    c.tool("apply", cube("a")).unwrap();
    match c.tool("render", json!({"views": ["iso", "front"], "width": 200, "height": 150})) {
        Ok(v) => assert!(v[0]["mimeType"] == "image/png" && v[0]["data"].as_str().unwrap().len() > 1000),
        Err(e) if e.contains("no GPU adapter") => eprintln!("skipped: {e}"),
        Err(e) => panic!("{e}"),
    }
}

/// An agent animates, looks at several moments and delivers a video and a model.
#[test]
fn agent_delivers_an_animation() {
    let home = home("film");
    let mut c = Client::start(&["mcp", "--headless"], &home);
    let commands = json!([
        {"cmd": "add_object", "id": "a", "nodes": [{"op": "box", "size": [1, 1, 1]}]},
        {"cmd": "animate", "target": "a.position.x", "keys": [[0, 0], [0.5, 3]]},
        {"cmd": "motion", "ids": ["a"], "motion": "spin"}, {"cmd": "set_timeline", "duration": 0.5, "fps": 20}
    ]);
    c.tool("apply", json!({"commands": commands})).unwrap();
    assert_eq!(c.tool("inspect", json!({"object": "a", "time": 0.5})).unwrap()["position"], Value::Null);
    let glb = home.join("a.glb");
    c.tool("file", json!({"action": "export", "path": glb})).unwrap();
    assert!(String::from_utf8_lossy(&std::fs::read(glb).unwrap()).contains("\"animations\""));
    if let Err(e) = c.tool("render", json!({"times": [0, 0.25, 0.5], "width": 100, "height": 80})) {
        assert!(e.contains("no GPU adapter"), "{e}");
        return eprintln!("skipped: {e}");
    }
    let mp4 = home.join("a.mp4");
    let r = c.tool("file", json!({"action": "export", "path": mp4, "width": 321, "height": 180})).unwrap();
    assert_eq!((&r["frames"], &r["size"]), (&json!(10), &json!([320, 180])));
    let bytes = std::fs::read(&mp4).unwrap();
    assert!(&bytes[4..8] == b"ftyp" && bytes.windows(4).any(|w| w == b"avcC"));
    assert!(c.tool("file", json!({"action": "export", "path": mp4})).unwrap_err().contains("already exists"));
}

/// The central promise: an agent on stdio and a person in the app edit one document.
#[test]
fn agent_joins_a_running_app() {
    let home = home("joined");
    let mut app = velune(&["serve", "--port", "0"], &home);
    let mut out = BufReader::new(app.0.stdout.take().unwrap());
    let mut text = String::new();
    while !text.contains("MCP") {
        assert!(out.read_line(&mut text).unwrap() > 0);
    }
    let url = text.lines().find_map(|l| l.trim().strip_prefix("UI")).unwrap().trim().to_string();
    let (base, token) = url.split_once("/#").unwrap();
    let person = |method: &str, body: Value| -> (u16, Value) {
        let mut r = ureq::post(format!("{base}/api/{method}")).header("Authorization", format!("Bearer {token}"))
            .config().http_status_as_error(false).build().send_json(body).unwrap();
        (r.status().as_u16(), r.body_mut().read_json().unwrap())
    };
    let mut c = Client::start(&["mcp"], &home);
    c.tool("apply", cube("a")).unwrap();
    assert_eq!(person("document", Value::Null).1["history"]["done"][0]["by"], json!({"agent": "tester"}));
    assert_eq!(person("apply", json!({"commands": [{"cmd": "update_object", "id": "a", "position": [5, 0, 0]}]})).0, 200);
    let grow = json!({"commands": [{"cmd": "update_node", "object": "a", "node": "box1", "set": {"size": [2, 2, 2]}}]});
    assert!(c.tool("apply", grow.clone()).unwrap_err().contains("changed by a person"));
    assert_eq!(c.tool("scene", json!({})).unwrap()["objects"][0]["min"][0], 4.5);
    person("policy", json!({"mode": "approve"}));
    let p = c.tool("apply", grow).unwrap();
    assert_eq!(p["status"], "awaiting_approval");
    assert_eq!(person("approve", json!({"id": p["proposal"]})).1["status"], "approved");
    assert_eq!(c.tool("history", json!({"action": "proposal", "id": p["proposal"], "wait": 5})).unwrap()["status"], "approved");

    // The agent token must not open the person's doors, nor may a foreign page.
    let note: Value = serde_json::from_slice(&std::fs::read(home.join("instance.json")).unwrap()).unwrap();
    let status = |path: &str, token: &str, host: Option<&str>| {
        let mut r = ureq::post(format!("{base}{path}")).header("Authorization", format!("Bearer {token}"));
        if let Some(h) = host {
            r = r.header("Host", h);
        }
        r.config().http_status_as_error(false).build().send_json(Value::Null).unwrap().status().as_u16()
    };
    assert_eq!(status("/api/document", note["token"].as_str().unwrap(), None), 401);
    assert_eq!(status("/agent", token, None), 401);
    assert_eq!(status("/api/document", token, Some("evil.example")), 403);
}
