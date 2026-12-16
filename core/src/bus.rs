//! The session bus connection. A worker thread owns it and does every write, so the compositor never waits on D-Bus; a
//! reader thread handles replies and signals. Both are joined when the `Bus` is dropped (plugin unload), so no code from
//! the plugin library can still be running once it is unmapped.

use crate::wire::{self, Call, Reader, Writer};
use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

pub const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const NOTIFICATIONS_PATH: &str = "/org/freedesktop/Notifications";
const DBUS: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";

/// Generous for a local socket; only a wedged bus would hit them.
const IO_TIMEOUT: Duration = Duration::from_secs(2);
const RETRY_MIN: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);

/// One notification, ready to send.
#[derive(Clone, Debug, PartialEq)]
pub struct Notify {
    pub app_name: String,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub urgency: u8,
    /// ms; -1 leaves it to the notification daemon
    pub timeout: i32,
}

impl Notify {
    /// The body of an `org.freedesktop.Notifications.Notify` call (`susssasa{sv}i`).
    pub fn marshal(&self) -> Vec<u8> {
        let mut w = Writer::default();
        w.str(&self.app_name);
        w.u32(0); // replaces_id
        w.str(&self.app_icon);
        w.str(&self.summary);
        w.str(&self.body);
        w.array(4, |_| {}); // actions
        w.array(8, |w| {
            // hints: { "urgency": <byte> }
            w.pad(8);
            w.str("urgency");
            w.sig("y");
            w.byte(self.urgency);
        });
        w.i32(self.timeout);
        w.buf
    }
}

enum Cmd {
    Notify(u64, Notify),
    Close(u64),
    /// Close by daemon id: a token closed before its Notify reply came back.
    CloseId(u32),
    /// The reader lost the connection.
    Lost,
    Shutdown,
}

/// What a sent call's reply is for.
enum Pending {
    Notify(u64),
    HasOwner,
    Activatable,
}

#[derive(Default)]
struct State {
    pending: HashMap<u32, Pending>,
    /// token -> daemon id, for notifications that may still be on screen
    ids: HashMap<u64, u32>,
    /// tokens closed before their id was known
    closing: HashSet<u64>,
    owner: bool,
    activatable: bool,
}

struct Shared {
    connected: AtomicBool,
    available: AtomicBool,
    state: Mutex<State>,
}

impl Shared {
    fn refresh(&self, st: &State) {
        let up = self.connected.load(Ordering::Acquire) && (st.owner || st.activatable);
        self.available.store(up, Ordering::Release);
    }
}

pub struct Bus {
    tx: Sender<Cmd>,
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl Bus {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared { connected: AtomicBool::new(false), available: AtomicBool::new(false), state: Mutex::default() });
        let worker = {
            let (tx, shared) = (tx.clone(), shared.clone());
            thread::Builder::new().name("dbus-notify".into()).spawn(move || Worker::new(tx, rx, shared).run()).ok()
        };
        Self { tx, shared, worker }
    }

    /// Connected, and a notification daemon is running (or can be started by the bus).
    pub fn available(&self) -> bool {
        self.worker.is_some() && self.shared.available.load(Ordering::Acquire)
    }

    pub fn notify(&self, token: u64, n: Notify) {
        let _ = self.tx.send(Cmd::Notify(token, n));
    }

    pub fn close(&self, token: u64) {
        let _ = self.tx.send(Cmd::Close(token));
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

struct Conn {
    stream: UnixStream,
    reader: Option<JoinHandle<()>>,
}

impl Conn {
    fn shut(mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
        if let Some(r) = self.reader.take() {
            let _ = r.join();
        }
    }
}

struct Worker {
    tx: Sender<Cmd>,
    rx: Receiver<Cmd>,
    shared: Arc<Shared>,
    conn: Option<Conn>,
    serial: u32,
    retry: Duration,
}

impl Worker {
    fn new(tx: Sender<Cmd>, rx: Receiver<Cmd>, shared: Arc<Shared>) -> Self {
        Self { tx, rx, shared, conn: None, serial: 0, retry: RETRY_MIN }
    }

    fn run(mut self) {
        self.connect();
        loop {
            // while disconnected, wake up now and then to retry (no daemon means no traffic to trigger it)
            let cmd = if self.conn.is_some() {
                self.rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                self.rx.recv_timeout(self.retry)
            };
            match cmd {
                Ok(Cmd::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    self.retry = (self.retry * 2).min(RETRY_MAX);
                    self.connect();
                }
                Ok(Cmd::Lost) => {
                    self.drop_conn();
                    self.connect();
                }
                Ok(Cmd::Notify(token, n)) => {
                    let body = n.marshal();
                    let call = Call { dest: NOTIFICATIONS, path: NOTIFICATIONS_PATH, iface: NOTIFICATIONS, member: "Notify" };
                    self.call(&call, "susssasa{sv}i", &body, Some(Pending::Notify(token)));
                }
                Ok(Cmd::Close(token)) => {
                    let id = {
                        let mut st = self.lock();
                        let id = st.ids.remove(&token);
                        if id.is_none() && st.pending.values().any(|p| matches!(p, Pending::Notify(t) if *t == token)) {
                            st.closing.insert(token);
                        }
                        id
                    };
                    if let Some(id) = id {
                        self.close_id(id);
                    }
                }
                Ok(Cmd::CloseId(id)) => self.close_id(id),
            }
        }
        self.drop_conn();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.shared.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn close_id(&mut self, id: u32) {
        let mut w = Writer::default();
        w.u32(id);
        let call = Call { dest: NOTIFICATIONS, path: NOTIFICATIONS_PATH, iface: NOTIFICATIONS, member: "CloseNotification" };
        self.call(&call, "u", &w.buf, None);
    }

    /// Sends a method call; `pending` says what its reply is for (None: no reply wanted).
    fn call(&mut self, call: &Call, signature: &str, body: &[u8], pending: Option<Pending>) {
        let Some(conn) = &mut self.conn else { return };
        self.serial = self.serial.checked_add(1).unwrap_or(1);
        let flags = if pending.is_none() { wire::NO_REPLY_EXPECTED } else { 0 };
        let msg = wire::method_call(self.serial, call, flags, signature, body);
        if let Some(p) = pending {
            self.shared.state.lock().unwrap_or_else(|e| e.into_inner()).pending.insert(self.serial, p);
        }
        if conn.stream.write_all(&msg).is_err() {
            self.drop_conn();
        }
    }

    fn bus_call(&mut self, member: &str, arg: Option<&str>, pending: Option<Pending>) {
        let call = Call { dest: DBUS, path: DBUS_PATH, iface: DBUS, member };
        let mut w = Writer::default();
        if let Some(a) = arg {
            w.str(a);
        }
        self.call(&call, if arg.is_some() { "s" } else { "" }, &w.buf, pending);
    }

    fn connect(&mut self) {
        if self.conn.is_some() {
            return;
        }
        let Ok(stream) = open() else { return };
        let Ok(read_half) = stream.try_clone() else { return };
        let reader = {
            let (tx, shared) = (self.tx.clone(), self.shared.clone());
            thread::Builder::new().name("dbus-notify-rx".into()).spawn(move || read_loop(read_half, tx, shared)).ok()
        };
        if reader.is_none() {
            return;
        }
        self.conn = Some(Conn { stream, reader });
        self.serial = 0;
        self.retry = RETRY_MIN;
        self.shared.connected.store(true, Ordering::Release);

        // Hello first, as the spec requires; the rest can follow without waiting for its reply
        self.bus_call("Hello", None, None);
        let owner_rule = format!(
            "type='signal',sender='{DBUS}',interface='{DBUS}',member='NameOwnerChanged',arg0='{NOTIFICATIONS}'"
        );
        self.bus_call("AddMatch", Some(&owner_rule), None);
        let closed_rule = format!("type='signal',interface='{NOTIFICATIONS}',member='NotificationClosed'");
        self.bus_call("AddMatch", Some(&closed_rule), None);
        self.bus_call("NameHasOwner", Some(NOTIFICATIONS), Some(Pending::HasOwner));
        self.bus_call("ListActivatableNames", None, Some(Pending::Activatable));
    }

    fn drop_conn(&mut self) {
        self.shared.connected.store(false, Ordering::Release);
        self.shared.available.store(false, Ordering::Release);
        if let Some(c) = self.conn.take() {
            c.shut();
        }
        let mut st = self.lock();
        *st = State::default();
    }
}

/// Connects to the session bus and authenticates.
fn open() -> io::Result<UnixStream> {
    let stream = addresses().into_iter().find_map(|a| a.connect().ok()).ok_or(io::ErrorKind::NotFound)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;

    let uid = std::fs::metadata("/proc/self")?.uid();
    let hex: String = uid.to_string().bytes().map(|b| format!("{b:02x}")).collect();
    (&stream).write_all(format!("\0AUTH EXTERNAL {hex}\r\n").as_bytes())?;

    // read the reply a byte at a time: nothing past its line may be consumed before BEGIN
    let mut line = Vec::new();
    let mut r = BufReader::with_capacity(1, &stream);
    r.read_until(b'\n', &mut line)?;
    if !line.starts_with(b"OK ") {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    (&stream).write_all(b"BEGIN\r\n")?;

    stream.set_read_timeout(None)?; // the reader blocks until data comes or the stream is shut down
    Ok(stream)
}

#[derive(Debug, PartialEq)]
enum Address {
    Path(String),
    Abstract(String),
}

impl Address {
    fn connect(&self) -> io::Result<UnixStream> {
        match self {
            Address::Path(p) => UnixStream::connect(p),
            Address::Abstract(name) => {
                use std::os::linux::net::SocketAddrExt;
                let addr = std::os::unix::net::SocketAddr::from_abstract_name(name.as_bytes())?;
                UnixStream::connect_addr(&addr)
            }
        }
    }
}

fn addresses() -> Vec<Address> {
    let mut out = std::env::var("DBUS_SESSION_BUS_ADDRESS").map(|a| parse_addresses(&a)).unwrap_or_default();
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        out.push(Address::Path(format!("{dir}/bus")));
    }
    out
}

/// The unix: entries of a D-Bus address list, such as `unix:path=/run/user/1000/bus;unix:abstract=/tmp/dbus-x`.
fn parse_addresses(s: &str) -> Vec<Address> {
    s.split(';')
        .filter_map(|entry| {
            let rest = entry.strip_prefix("unix:")?;
            rest.split(',').find_map(|kv| {
                let (k, v) = kv.split_once('=')?;
                let v = unescape(v)?;
                match k {
                    "path" => Some(Address::Path(v)),
                    "abstract" => Some(Address::Abstract(v)),
                    _ => None,
                }
            })
        })
        .collect()
}

fn unescape(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn read_loop(mut stream: UnixStream, tx: Sender<Cmd>, shared: Arc<Shared>) {
    loop {
        let mut pre = [0u8; 16];
        if stream.read_exact(&mut pre).is_err() {
            break;
        }
        let Some(p) = wire::prelude(&pre) else { break };
        let mut rest = vec![0u8; p.remaining];
        if stream.read_exact(&mut rest).is_err() {
            break;
        }
        let Some(m) = wire::parse(&pre, &rest, p.big_endian) else { break };
        handle(&m, &tx, &shared);
    }
    // a shutdown from the worker lands here too; it ignores Lost once it has let go of the connection
    if shared.connected.load(Ordering::Acquire) {
        let _ = tx.send(Cmd::Lost);
    }
}

fn handle(m: &wire::Message, tx: &Sender<Cmd>, shared: &Shared) {
    let mut st = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    let mut r = Reader::new(&m.body, m.big_endian);
    match m.kind {
        wire::METHOD_RETURN | wire::ERROR => {
            let Some(p) = m.reply_serial.and_then(|s| st.pending.remove(&s)) else { return };
            let ok = m.kind == wire::METHOD_RETURN;
            match p {
                Pending::Notify(token) => {
                    let id = if ok && m.signature == "u" { r.u32() } else { None };
                    let closing = st.closing.remove(&token);
                    match (id, closing) {
                        (Some(id), true) => drop(tx.send(Cmd::CloseId(id))),
                        (Some(id), false) => drop(st.ids.insert(token, id)),
                        _ => {}
                    }
                }
                Pending::HasOwner => {
                    st.owner = ok && m.signature == "b" && r.bool().unwrap_or(false);
                }
                Pending::Activatable => {
                    st.activatable = ok && m.signature == "as" && r.str_array().is_some_and(|v| v.iter().any(|n| n == NOTIFICATIONS));
                }
            }
        }
        wire::SIGNAL => match (m.interface.as_str(), m.member.as_str(), m.signature.as_str()) {
            (DBUS, "NameOwnerChanged", "sss") => {
                let (Some(name), Some(_old), Some(new)) = (r.str(), r.str(), r.str()) else { return };
                if name == NOTIFICATIONS {
                    st.owner = !new.is_empty();
                    if !st.owner {
                        st.ids.clear(); // the daemon is gone and took its notifications with it
                    }
                }
            }
            (NOTIFICATIONS, "NotificationClosed", "uu") => {
                if let Some(id) = r.u32() {
                    st.ids.retain(|_, v| *v != id);
                }
            }
            _ => {}
        },
        _ => {}
    }
    shared.refresh(&st);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_addresses() {
        assert_eq!(
            parse_addresses("unix:path=/run/user/1000/bus;tcp:host=x,port=1;unix:guid=ab,abstract=/tmp/dbus%2dx"),
            vec![Address::Path("/run/user/1000/bus".into()), Address::Abstract("/tmp/dbus-x".into())]
        );
        assert!(parse_addresses("unix:path=%zz").is_empty());
    }

    #[test]
    fn notify_body_layout() {
        let n = Notify { app_name: "H".into(), app_icon: "".into(), summary: "S".into(), body: "B".into(), urgency: 2, timeout: 5000 };
        let b = n.marshal();
        let mut r = Reader::new(&b, false);
        assert_eq!(r.str().unwrap(), "H");
        assert_eq!(r.u32().unwrap(), 0);
        assert_eq!(r.str().unwrap(), "");
        assert_eq!(r.str().unwrap(), "S");
        assert_eq!(r.str().unwrap(), "B");
        assert!(r.str_array().unwrap().is_empty());
        let hints_len = r.u32().unwrap();
        assert_eq!(hints_len, (4 + 7 + 1) + (1 + 1 + 1) + 1); // "urgency" string, "y" signature, the byte
        // one dict entry, starting 8-aligned
        let key_at = b.len() - 4 - 16; // the entry is 16 bytes, so the timeout follows it unpadded
        let mut e = Reader::new(&b[key_at..], false);
        assert_eq!(e.str().unwrap(), "urgency");
        assert_eq!(e.sig().unwrap(), "y");
        assert_eq!(e.byte().unwrap(), 2);
        // the i32 timeout is the last 4 bytes
        assert_eq!(&b[b.len() - 4..], &5000i32.to_le_bytes());
    }

    /// Sends a real notification over the session bus: `cargo test -- --ignored live`.
    #[test]
    #[ignore]
    fn live() {
        let bus = Bus::new();
        for _ in 0..50 {
            if bus.available() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(bus.available(), "no session bus or notification daemon");
        let n = Notify {
            app_name: "Hyprland".into(),
            app_icon: "dialog-information".into(),
            summary: "Hyprland".into(),
            body: "hypr-dbus-notifications: live test &amp; &lt;escaped&gt;".into(),
            urgency: 1,
            timeout: 4000,
        };
        bus.notify(1, n);
        thread::sleep(Duration::from_millis(300));
        assert!(bus.shared.state.lock().unwrap().ids.contains_key(&1), "the daemon did not answer with an id");
    }
}
