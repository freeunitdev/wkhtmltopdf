//! Minimal Chrome DevTools Protocol (CDP) client over a pipe.
//!
//! Chromium starts with `--remote-debugging-pipe`. It reads commands from
//! file descriptor 3 and writes replies and events to file descriptor 4.
//! Each message is one JSON object followed by a `\0` byte.
//!
//! [`CdpClient`] sends commands, waits for the reply with the same `id`,
//! and keeps events that arrive in the meantime. One deadline limits the
//! total time of all calls.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Instant;

use serde_json::{json, Value};

/// Errors of the CDP client.
#[derive(Debug, thiserror::Error)]
pub enum CdpError {
    #[error("CDP timeout while waiting for {0}")]
    Timeout(String),
    #[error("Chromium closed the DevTools pipe while waiting for {0}")]
    Closed(String),
    #[error("CDP command {method} failed: {message}")]
    Command { method: String, message: String },
    #[error("CDP I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("CDP protocol error: {0}")]
    Protocol(String),
}

/// One CDP connection: a writer for commands and a reader thread for replies.
pub struct CdpClient<W: Write> {
    writer: W,
    rx: Receiver<Result<Value, String>>,
    next_id: u64,
    events: VecDeque<Value>,
    deadline: Instant,
}

impl<W: Write> CdpClient<W> {
    /// Create a client. A background thread reads `\0`-separated messages
    /// from `reader` until end of file.
    pub fn new<R: Read + Send + 'static>(writer: W, reader: R, deadline: Instant) -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(reader);
            loop {
                let mut buf = Vec::new();
                match reader.read_until(0, &mut buf) {
                    Ok(0) => break,
                    Ok(_) => {
                        if buf.last() == Some(&0) {
                            buf.pop();
                        }
                        let msg = serde_json::from_slice::<Value>(&buf)
                            .map_err(|e| format!("invalid JSON from Chromium: {e}"));
                        if tx.send(msg).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            writer,
            rx,
            next_id: 0,
            events: VecDeque::new(),
            deadline,
        }
    }

    /// Receive the next message before the deadline.
    fn recv(&mut self, waiting_for: &str) -> Result<Value, CdpError> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        match self.rx.recv_timeout(left) {
            Ok(Ok(msg)) => Ok(msg),
            Ok(Err(e)) => Err(CdpError::Protocol(e)),
            Err(RecvTimeoutError::Timeout) => Err(CdpError::Timeout(waiting_for.into())),
            Err(RecvTimeoutError::Disconnected) => Err(CdpError::Closed(waiting_for.into())),
        }
    }

    /// Send a command and return its `result` object.
    ///
    /// `session` is the `sessionId` from `Target.attachToTarget`. Use
    /// `None` for browser-level commands.
    pub fn call(
        &mut self,
        method: &str,
        params: Value,
        session: Option<&str>,
    ) -> Result<Value, CdpError> {
        self.next_id += 1;
        let id = self.next_id;
        let mut msg = json!({ "id": id, "method": method, "params": params });
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        let mut bytes = serde_json::to_vec(&msg).expect("serialize CDP command");
        bytes.push(0);
        self.writer.write_all(&bytes)?;
        self.writer.flush()?;

        loop {
            let msg = self.recv(method)?;
            if msg.get("id").and_then(Value::as_u64) != Some(id) {
                if msg.get("method").is_some() {
                    self.events.push_back(msg);
                }
                continue;
            }
            if let Some(err) = msg.get("error") {
                let message = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_string();
                return Err(CdpError::Command {
                    method: method.into(),
                    message,
                });
            }
            return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
        }
    }

    /// Wait for the event `method` of `session` and return its `params`.
    /// Events that arrived during earlier calls count too.
    pub fn wait_event(&mut self, method: &str, session: Option<&str>) -> Result<Value, CdpError> {
        self.wait_event_where(method, session, |_| true)
    }

    /// Like [`wait_event`](Self::wait_event), but only an event whose
    /// `params` satisfy `accept` counts. Other events stay queued.
    pub fn wait_event_where(
        &mut self,
        method: &str,
        session: Option<&str>,
        accept: impl Fn(&Value) -> bool,
    ) -> Result<Value, CdpError> {
        self.wait_any(&[method], session, |_, p| accept(p))
            .map(|(_, params)| params)
    }

    /// Wait for the first event of `session` with a method from `methods`
    /// whose method and `params` satisfy `accept`. Return the method and
    /// the `params`. Other events stay queued.
    pub fn wait_any(
        &mut self,
        methods: &[&str],
        session: Option<&str>,
        accept: impl Fn(&str, &Value) -> bool,
    ) -> Result<(String, Value), CdpError> {
        let matches = |msg: &Value| {
            msg.get("method").and_then(Value::as_str).is_some_and(|m| {
                methods.contains(&m) && accept(m, msg.get("params").unwrap_or(&Value::Null))
            }) && msg.get("sessionId").and_then(Value::as_str) == session
        };
        let split = |msg: Value| {
            let method = msg["method"].as_str().unwrap_or_default().to_string();
            (method, msg.get("params").cloned().unwrap_or(Value::Null))
        };
        if let Some(pos) = self.events.iter().position(matches) {
            return Ok(split(self.events.remove(pos).expect("event index")));
        }
        loop {
            let msg = self.recv(methods.join(", ").as_str())?;
            if matches(&msg) {
                return Ok(split(msg));
            }
            if msg.get("method").is_some() {
                self.events.push_back(msg);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tests: a fake Chromium on a pair of pipes
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{PipeReader, PipeWriter};
    use std::time::Duration;

    /// Start a fake browser. `script` gets each command and returns the raw
    /// messages to send back.
    fn fake<F>(script: F, timeout: Duration) -> CdpClient<PipeWriter>
    where
        F: Fn(&Value) -> Vec<String> + Send + 'static,
    {
        let (cmd_r, cmd_w) = std::io::pipe().unwrap();
        let (resp_r, resp_w) = std::io::pipe().unwrap();
        std::thread::spawn(move || serve(cmd_r, resp_w, script));
        CdpClient::new(cmd_w, resp_r, Instant::now() + timeout)
    }

    fn serve<F: Fn(&Value) -> Vec<String>>(cmd_r: PipeReader, mut resp_w: PipeWriter, script: F) {
        let mut reader = BufReader::new(cmd_r);
        loop {
            let mut buf = Vec::new();
            if reader.read_until(0, &mut buf).unwrap_or(0) == 0 {
                return;
            }
            buf.pop();
            let cmd: Value = serde_json::from_slice(&buf).unwrap();
            for out in script(&cmd) {
                if out == "CLOSE" {
                    return;
                }
                resp_w.write_all(out.as_bytes()).unwrap();
                resp_w.write_all(&[0]).unwrap();
            }
        }
    }

    fn id(cmd: &Value) -> u64 {
        cmd["id"].as_u64().unwrap()
    }

    #[test]
    fn reply_is_matched_by_id() {
        let mut c = fake(
            |cmd| {
                vec![
                    format!(r#"{{"id":{},"result":{{"other":true}}}}"#, id(cmd) + 100),
                    format!(r#"{{"id":{},"result":{{"ok":{}}}}}"#, id(cmd), id(cmd)),
                ]
            },
            Duration::from_secs(5),
        );
        assert_eq!(c.call("A.one", json!({}), None).unwrap()["ok"], 1);
        assert_eq!(c.call("A.two", json!({}), None).unwrap()["ok"], 2);
    }

    #[test]
    fn command_carries_session_id() {
        let mut c = fake(
            |cmd| {
                vec![format!(
                    r#"{{"id":{},"result":{{"session":{}}}}}"#,
                    id(cmd),
                    cmd["sessionId"]
                )]
            },
            Duration::from_secs(5),
        );
        let r = c.call("Page.enable", json!({}), Some("S1")).unwrap();
        assert_eq!(r["session"], "S1");
    }

    #[test]
    fn event_before_reply_is_kept() {
        let mut c = fake(
            |cmd| {
                vec![
                    r#"{"method":"Page.loadEventFired","sessionId":"S1","params":{"timestamp":1}}"#
                        .into(),
                    format!(r#"{{"id":{},"result":{{}}}}"#, id(cmd)),
                ]
            },
            Duration::from_secs(5),
        );
        c.call("Page.navigate", json!({"url": "about:blank"}), Some("S1"))
            .unwrap();
        let ev = c.wait_event("Page.loadEventFired", Some("S1")).unwrap();
        assert_eq!(ev["timestamp"], 1);
    }

    #[test]
    fn event_of_other_session_is_ignored() {
        let mut c = fake(
            |cmd| {
                vec![
                    format!(r#"{{"id":{},"result":{{}}}}"#, id(cmd)),
                    r#"{"method":"Page.loadEventFired","sessionId":"S2","params":{"n":2}}"#.into(),
                    r#"{"method":"Page.loadEventFired","sessionId":"S1","params":{"n":1}}"#.into(),
                ]
            },
            Duration::from_secs(5),
        );
        c.call("Page.navigate", json!({}), Some("S1")).unwrap();
        let ev = c.wait_event("Page.loadEventFired", Some("S1")).unwrap();
        assert_eq!(ev["n"], 1);
    }

    #[test]
    fn event_is_filtered_by_params() {
        let mut c = fake(
            |cmd| {
                vec![
                    r#"{"method":"Page.lifecycleEvent","sessionId":"S1","params":{"loaderId":"old"}}"#
                        .into(),
                    r#"{"method":"Page.lifecycleEvent","sessionId":"S1","params":{"loaderId":"new"}}"#
                        .into(),
                    format!(r#"{{"id":{},"result":{{}}}}"#, id(cmd)),
                ]
            },
            Duration::from_secs(5),
        );
        c.call("Page.navigate", json!({}), Some("S1")).unwrap();
        let ev = c
            .wait_event_where("Page.lifecycleEvent", Some("S1"), |p| {
                p["loaderId"] == "new"
            })
            .unwrap();
        assert_eq!(ev["loaderId"], "new");
    }

    #[test]
    fn error_reply_is_an_error() {
        let mut c = fake(
            |cmd| {
                vec![format!(
                    r#"{{"id":{},"error":{{"code":-32000,"message":"No target"}}}}"#,
                    id(cmd)
                )]
            },
            Duration::from_secs(5),
        );
        match c.call("Target.attachToTarget", json!({}), None) {
            Err(CdpError::Command { method, message }) => {
                assert_eq!(method, "Target.attachToTarget");
                assert_eq!(message, "No target");
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn closed_pipe_is_an_error() {
        let mut c = fake(|_| vec!["CLOSE".into()], Duration::from_secs(5));
        assert!(matches!(
            c.call("Browser.getVersion", json!({}), None),
            Err(CdpError::Closed(_))
        ));
    }

    #[test]
    fn missing_reply_times_out() {
        let mut c = fake(|_| vec![], Duration::from_millis(200));
        let start = Instant::now();
        assert!(matches!(
            c.call("Browser.getVersion", json!({}), None),
            Err(CdpError::Timeout(_))
        ));
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn invalid_json_is_an_error() {
        let mut c = fake(|_| vec!["not json".into()], Duration::from_secs(5));
        assert!(matches!(
            c.call("Browser.getVersion", json!({}), None),
            Err(CdpError::Protocol(_))
        ));
    }
}
