//! Stands in for `src/net.rs`: what the client sends lands in queues the model drains.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

#[allow(dead_code)]
pub enum Inbound {
    Connecting { attempt: u32 },
    Connected,
    Frame(Value),
    Disconnected { reason: String, retry_in: Option<Duration> },
    Http { id: u64, result: Option<Result<Value, String>> },
}

pub struct HttpCall {
    pub id: u64,
    pub path: String,
    /// Still in its debounce wait: a newer debounced call drops it, as `Net::http` does.
    pub waiting: bool,
}

#[derive(Default)]
pub struct Wire {
    pub frames: Vec<Value>,
    pub http: Vec<HttpCall>,
    /// Debounced calls a newer one superseded.
    pub dropped: Vec<u64>,
}

#[derive(Clone, Default)]
pub struct Net(pub Arc<Mutex<Wire>>);

impl Net {
    pub fn send(&self, frame: &Value) { self.0.lock().unwrap().frames.push(frame.clone()); }

    pub fn http(&self, id: u64, _method: &'static str, path: String, _body: Option<Value>, debounce: Option<Duration>) {
        let mut w = self.0.lock().unwrap();
        if debounce.is_some() {
            let old: Vec<u64> = w.http.iter().filter(|c| c.waiting).map(|c| c.id).collect();
            w.http.retain(|c| !c.waiting);
            w.dropped.extend(old);
        }
        w.http.push(HttpCall { id, path, waiting: debounce.is_some() });
    }

    pub fn http_after(&self, id: u64, method: &'static str, path: String, _wait: Duration) { self.http(id, method, path, None, None); }
}
