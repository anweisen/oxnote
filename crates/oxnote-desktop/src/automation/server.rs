//! The automation listener: loopback TCP, a token per run, one client at a time. Requests go to the app's main
//! thread through a channel; each carries the sender for its response.

use std::fs::OpenOptions;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::protocol::{self, Request, Response};

/// Requests for the main thread, each with the sender for its response.
pub type Requests = Receiver<(Request, Sender<Response>)>;

/// Failed token checks after which the channel stops accepting until the app restarts.
pub const MAX_FAILURES: u32 = 3;
/// How long and how much a refused client may still send before the connection closes.
const REFUSE_DRAIN: Duration = Duration::from_millis(200);
const REFUSE_DRAIN_BYTES: u64 = 64 * 1024;

/// Bounds on what a client may send.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
  /// The whole token line must arrive within this, however it is split.
  pub auth_timeout: Duration,
  pub auth_max_bytes: usize,
  /// A longer request line is answered with an error and the connection closes.
  pub max_line: usize,
}

impl Default for Limits {
  fn default() -> Self {
    Limits {
      auth_timeout: Duration::from_secs(5),
      auth_max_bytes: 4096,
      max_line: 1 << 20,
    }
  }
}

pub struct Server {
  addr: SocketAddr,
  info_file: PathBuf,
  stop: Arc<AtomicBool>,
  written: Arc<Written>,
}

/// Responses written to clients so far, so `quit` can wait until its answer left before the process ends.
#[derive(Default)]
struct Written {
  count: Mutex<u64>,
  changed: Condvar,
}

impl Server {
  /// Binds `127.0.0.1:0`, writes `{"port","token","pid"}` to `info_file` (which must not exist yet) and starts the
  /// listener thread.
  pub fn start(info_file: &Path) -> io::Result<(Server, Requests)> {
    Server::start_with(info_file, Limits::default())
  }

  pub fn start_with(info_file: &Path, limits: Limits) -> io::Result<(Server, Requests)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let addr = listener.local_addr()?;
    if !addr.ip().is_loopback() {
      return Err(io::Error::other(format!("automation: refusing to listen on {addr}")));
    }
    let token = uuid::Uuid::new_v4().simple().to_string();
    write_info(info_file, addr.port(), &token)?;
    let (tx, rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let written = Arc::new(Written::default());
    let (thread_stop, thread_written) = (stop.clone(), written.clone());
    let spawned = std::thread::Builder::new()
      .name("oxnote-automation".into())
      .spawn(move || listen(listener, &token, limits, &tx, &thread_stop, &thread_written));
    if let Err(e) = spawned {
      let _ = std::fs::remove_file(info_file);
      return Err(e);
    }
    let server = Server {
      addr,
      info_file: info_file.to_path_buf(),
      stop,
      written,
    };
    Ok((server, rx))
  }

  pub fn local_addr(&self) -> SocketAddr {
    self.addr
  }

  /// Responses written to clients so far.
  pub fn replies(&self) -> u64 {
    *self.written.count.lock().unwrap_or_else(|e| e.into_inner())
  }

  /// Waits until `n` responses were written or `timeout` passed; true if they were.
  pub fn wait_replies(&self, n: u64, timeout: Duration) -> bool {
    let count = self.written.count.lock().unwrap_or_else(|e| e.into_inner());
    let (count, _) = self
      .written
      .changed
      .wait_timeout_while(count, timeout, |c| *c < n)
      .unwrap_or_else(|e| e.into_inner());
    *count >= n
  }
}

impl Drop for Server {
  fn drop(&mut self) {
    self.stop.store(true, Ordering::SeqCst);
    let _ = std::fs::remove_file(&self.info_file);
    // wakes the listener blocked in accept so its thread ends
    let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(100));
  }
}

fn write_info(path: &Path, port: u16, token: &str) -> io::Result<()> {
  let mut options = OpenOptions::new();
  options.write(true).create_new(true);
  #[cfg(unix)]
  {
    use std::os::unix::fs::OpenOptionsExt;
    options.mode(0o600);
  }
  let mut file = options.open(path)?;
  let info = serde_json::json!({"port": port, "token": token, "pid": std::process::id()});
  let written = file
    .write_all(info.to_string().as_bytes())
    .and_then(|_| file.sync_all());
  if written.is_err() {
    let _ = std::fs::remove_file(path);
  }
  written
}

/// Whether `line` is `{"token":"<token>"}`.
pub fn authenticate(line: &str, token: &str) -> bool {
  let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
    return false;
  };
  !token.is_empty() && map.len() == 1 && map.get("token").and_then(|t| t.as_str()) == Some(token)
}

enum Served {
  Unauthorized,
  Done,
  /// The app dropped its end of the channel: nothing can answer any more.
  AppGone,
}

fn listen(
  listener: TcpListener,
  token: &str,
  limits: Limits,
  tx: &Sender<(Request, Sender<Response>)>,
  stop: &AtomicBool,
  written: &Written,
) {
  let mut failures = 0;
  for stream in listener.incoming() {
    if stop.load(Ordering::SeqCst) {
      return;
    }
    let Ok(stream) = stream else { continue };
    match serve(stream, token, limits, tx, written) {
      Ok(Served::Unauthorized) => {
        failures += 1;
        if failures >= MAX_FAILURES {
          eprintln!("automation: {failures} failed token checks, no longer accepting connections");
          return;
        }
      }
      Ok(Served::AppGone) => return,
      Ok(Served::Done) | Err(_) => {}
    }
  }
}

enum Line {
  Text(String),
  Eof,
  TooLong,
  TimedOut,
}

/// One line of at most `max` bytes (newline included). With a `deadline` the whole line must arrive by then,
/// however the client splits it.
fn read_line(reader: &mut BufReader<TcpStream>, max: usize, deadline: Option<Instant>) -> io::Result<Line> {
  let mut buf = Vec::new();
  loop {
    if let Some(deadline) = deadline {
      let left = deadline.saturating_duration_since(Instant::now());
      if left.is_zero() {
        return Ok(Line::TimedOut);
      }
      reader.get_ref().set_read_timeout(Some(left))?;
    }
    let available = match reader.fill_buf() {
      Ok(b) => b,
      Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
      Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => return Ok(Line::TimedOut),
      Err(e) => return Err(e),
    };
    if available.is_empty() {
      return Ok(if buf.is_empty() {
        Line::Eof
      } else {
        Line::Text(String::from_utf8_lossy(&buf).into_owned())
      });
    }
    let (take, done) = match available.iter().position(|b| *b == b'\n') {
      Some(i) => (i + 1, true),
      None => (available.len(), false),
    };
    buf.extend_from_slice(&available[..take]);
    reader.consume(take);
    if buf.len() > max {
      return Ok(Line::TooLong);
    }
    if done {
      return Ok(Line::Text(String::from_utf8_lossy(&buf).into_owned()));
    }
  }
}

/// Answers and closes the connection. What the client still sends for a moment is read and dropped: closing with
/// unread data resets the connection (at once on Windows), and the client could lose the answer.
fn refuse(writer: &mut TcpStream, response: &Response) {
  let _ = writeln!(writer, "{}", response.to_line());
  let _ = writer.flush();
  let _ = writer.shutdown(Shutdown::Write);
  // one deadline for the whole drain, so a client sending a byte now and then cannot hold the listener
  let deadline = Instant::now() + REFUSE_DRAIN;
  let mut left = REFUSE_DRAIN_BYTES;
  let mut buf = [0u8; 4096];
  while left > 0 {
    let time = deadline.saturating_duration_since(Instant::now());
    if time.is_zero() || writer.set_read_timeout(Some(time)).is_err() {
      return;
    }
    match writer.read(&mut buf) {
      Ok(0) => return,
      Ok(n) => left = left.saturating_sub(n as u64),
      Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
      Err(_) => return,
    }
  }
}

fn serve(
  stream: TcpStream,
  token: &str,
  limits: Limits,
  tx: &Sender<(Request, Sender<Response>)>,
  written: &Written,
) -> io::Result<Served> {
  // an answer is several small writes, held back for 40 ms: a test with thousands of requests asks for them at once
  #[cfg(gui_test)]
  if std::env::var_os("OXNOTE_TEST_QUICK").is_some() {
    stream.set_nodelay(true)?;
  }
  let mut reader = BufReader::new(stream.try_clone()?);
  let mut writer = stream;
  let deadline = Instant::now() + limits.auth_timeout;
  match read_line(&mut reader, limits.auth_max_bytes, Some(deadline)) {
    Ok(Line::Text(line)) if authenticate(&line, token) => {}
    _ => {
      refuse(&mut writer, &Response::unauthorized());
      return Ok(Served::Unauthorized);
    }
  }
  // the auth deadline was set on the reader's handle; on Windows a cloned socket handle keeps its own timeout
  reader.get_ref().set_read_timeout(None)?;
  reply(&mut writer, &Response::ok(), written)?;
  loop {
    let line = match read_line(&mut reader, limits.max_line, None)? {
      Line::Text(line) => line,
      Line::Eof | Line::TimedOut => return Ok(Served::Done),
      Line::TooLong => {
        refuse(
          &mut writer,
          &Response::err(format!("request line too long (over {} bytes)", limits.max_line)),
        );
        return Ok(Served::Done);
      }
    };
    if line.trim().is_empty() {
      continue;
    }
    let response = match protocol::parse(&line) {
      Err(r) => r,
      Ok(request) => {
        let (reply_tx, reply_rx) = mpsc::channel();
        if tx.send((request, reply_tx)).is_err() {
          let _ = reply(&mut writer, &Response::err("the app is shutting down"), written);
          return Ok(Served::AppGone);
        }
        reply_rx
          .recv()
          .unwrap_or_else(|_| Response::err("the app dropped the request"))
      }
    };
    reply(&mut writer, &response, written)?;
  }
}

fn reply(writer: &mut TcpStream, response: &Response, written: &Written) -> io::Result<()> {
  writeln!(writer, "{}", response.to_line())?;
  writer.flush()?;
  *written.count.lock().unwrap_or_else(|e| e.into_inner()) += 1;
  written.changed.notify_all();
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::automation::protocol::Response;
  use std::io::{BufRead, BufReader, Write};
  use std::net::TcpStream;

  struct Info {
    port: u16,
    token: String,
    pid: u32,
  }

  /// Deleted when dropped.
  fn temp_dir(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
      .prefix(&format!("oxnote-automation-{name}-"))
      .tempdir()
      .unwrap()
  }

  fn read_info(path: &Path) -> Info {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    Info {
      port: v["port"].as_u64().unwrap() as u16,
      token: v["token"].as_str().unwrap().to_string(),
      pid: v["pid"].as_u64().unwrap() as u32,
    }
  }

  struct Client {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
  }

  impl Client {
    fn connect(port: u16) -> io::Result<Client> {
      let s = TcpStream::connect(("127.0.0.1", port))?;
      s.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
      Ok(Client {
        reader: BufReader::new(s.try_clone()?),
        writer: s,
      })
    }

    /// Sends one line and reads the answer; `None` when the server closed the connection.
    fn send(&mut self, line: &str) -> Option<serde_json::Value> {
      writeln!(self.writer, "{line}").ok()?;
      let mut answer = String::new();
      match self.reader.read_line(&mut answer) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(serde_json::from_str(&answer).unwrap()),
      }
    }

    fn closed(&mut self) -> bool {
      let mut rest = String::new();
      matches!(self.reader.read_line(&mut rest), Ok(0) | Err(_))
    }
  }

  /// Answers every request on the test thread: `stats` with a count, everything else with ok.
  fn stub_executor(rx: Receiver<(Request, Sender<Response>)>) {
    std::thread::spawn(move || {
      for (req, reply) in rx {
        let r = match req {
          Request::Stats { .. } => Response::ok_with(serde_json::json!({"frames": 7})),
          _ => Response::ok(),
        };
        let _ = reply.send(r);
      }
    });
  }

  #[test]
  fn token_check() {
    assert!(authenticate(r#"{"token":"abc"}"#, "abc"));
    assert!(authenticate("  {\"token\": \"abc\"}\r\n", "abc"));
    assert!(!authenticate(r#"{"token":"abcd"}"#, "abc"));
    assert!(!authenticate(r#"{"token":""}"#, ""), "an empty token never matches");
    assert!(!authenticate(r#"{"cmd":"stats"}"#, "abc"));
    assert!(!authenticate("abc", "abc"));
    assert!(
      !authenticate(r#"{"token":"abc","cmd":"quit"}"#, "abc"),
      "only the token line"
    );
  }

  #[test]
  fn binds_loopback_only() {
    let dir = temp_dir("bind");
    let (server, _rx) = Server::start(&dir.path().join("info.json")).unwrap();
    assert!(server.local_addr().ip().is_loopback());
    assert_eq!(server.local_addr().ip(), std::net::Ipv4Addr::LOCALHOST);
    assert_ne!(server.local_addr().port(), 0);
  }

  #[test]
  fn info_file_has_port_token_pid_and_is_new() {
    let dir = temp_dir("info");
    let path = dir.path().join("info.json");
    let (server, _rx) = Server::start(&path).unwrap();
    let info = read_info(&path);
    assert_eq!(info.port, server.local_addr().port());
    assert_eq!(info.pid, std::process::id());
    assert_eq!(info.token.len(), 32);
    assert!(info.token.chars().all(|c| c.is_ascii_hexdigit()));
    assert!(
      Server::start(&path).is_err(),
      "an existing info file is never overwritten"
    );
  }

  #[cfg(unix)]
  #[test]
  fn info_file_mode_0600() {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("mode");
    let path = dir.path().join("info.json");
    let (_server, _rx) = Server::start(&path).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
  }

  #[test]
  fn info_file_removed_on_drop() {
    let dir = temp_dir("drop");
    let path = dir.path().join("info.json");
    let (server, _rx) = Server::start(&path).unwrap();
    assert!(path.exists());
    drop(server);
    assert!(!path.exists());
  }

  #[test]
  fn stats_through_the_socket() {
    let dir = temp_dir("stats");
    let path = dir.path().join("info.json");
    let (_server, rx) = Server::start(&path).unwrap();
    stub_executor(rx);
    let info = read_info(&path);
    let mut c = Client::connect(info.port).unwrap();
    let auth = c.send(&format!(r#"{{"token":"{}"}}"#, info.token)).unwrap();
    assert_eq!(auth["ok"], true);
    let stats = c.send(r#"{"cmd":"stats"}"#).unwrap();
    assert_eq!(stats, serde_json::json!({"ok": true, "frames": 7}));
    // an unknown command is an error, not a disconnect
    let bad = c.send(r#"{"cmd":"explode"}"#).unwrap();
    assert_eq!(bad["ok"], false);
    assert_eq!(c.send(r#"{"cmd":"wait_idle"}"#).unwrap()["ok"], true);
  }

  #[test]
  fn wrong_token_unauthorized() {
    let dir = temp_dir("wrong");
    let path = dir.path().join("info.json");
    let (_server, rx) = Server::start(&path).unwrap();
    stub_executor(rx);
    let info = read_info(&path);

    let mut c = Client::connect(info.port).unwrap();
    let answer = c.send(r#"{"token":"0000"}"#).unwrap();
    assert_eq!(answer, serde_json::json!({"ok": false, "error": "unauthorized"}));
    assert!(c.closed(), "a wrong token closes the connection");

    // a request instead of the token line is refused the same way
    let mut c = Client::connect(info.port).unwrap();
    assert_eq!(c.send(r#"{"cmd":"stats"}"#).unwrap()["error"], "unauthorized");
    assert!(c.closed());

    // the next correct token still works
    let mut c = Client::connect(info.port).unwrap();
    assert_eq!(c.send(&format!(r#"{{"token":"{}"}}"#, info.token)).unwrap()["ok"], true);
    assert_eq!(c.send(r#"{"cmd":"stats"}"#).unwrap()["frames"], 7);
  }

  #[test]
  fn three_failures_stop_accepting() {
    let dir = temp_dir("three");
    let path = dir.path().join("info.json");
    let (_server, rx) = Server::start(&path).unwrap();
    stub_executor(rx);
    let info = read_info(&path);
    for _ in 0..MAX_FAILURES {
      let mut c = Client::connect(info.port).unwrap();
      assert_eq!(c.send(r#"{"token":"nope"}"#).unwrap()["error"], "unauthorized");
      assert!(c.closed());
    }
    // the listener is gone: the connection is refused, or closed before an answer
    if let Ok(mut c) = Client::connect(info.port) {
      assert_eq!(c.send(&format!(r#"{{"token":"{}"}}"#, info.token)), None);
    }
  }

  fn quick_limits() -> Limits {
    Limits {
      auth_timeout: Duration::from_millis(300),
      auth_max_bytes: 4096,
      max_line: 64,
    }
  }

  #[test]
  fn idle_after_auth_keeps_the_session() {
    let dir = temp_dir("idle");
    let path = dir.path().join("info.json");
    let limits = quick_limits();
    let idle = limits.auth_timeout * 2;
    let (_server, rx) = Server::start_with(&path, limits).unwrap();
    stub_executor(rx);
    let info = read_info(&path);
    let mut c = Client::connect(info.port).unwrap();
    assert_eq!(c.send(&format!(r#"{{"token":"{}"}}"#, info.token)).unwrap()["ok"], true);
    std::thread::sleep(idle);
    let answer = c
      .send(r#"{"cmd":"stats"}"#)
      .expect("the session outlives the auth timeout");
    assert_eq!(answer["frames"], 7);
  }

  #[test]
  fn auth_deadline_covers_the_whole_line() {
    let dir = temp_dir("trickle");
    let path = dir.path().join("info.json");
    let (_server, rx) = Server::start_with(&path, quick_limits()).unwrap();
    stub_executor(rx);
    let info = read_info(&path);
    // the server counts from accepting the connection
    let started = std::time::Instant::now();
    let mut c = Client::connect(info.port).unwrap();
    let line = format!("{{\"token\":\"{}\"}}\n", info.token);
    // each byte well within the timeout, the whole line not; stop once the server answered
    for b in line.as_bytes() {
      if c.writer.write_all(&[*b]).is_err() {
        break;
      }
      std::thread::sleep(Duration::from_millis(20));
      c.writer.set_read_timeout(Some(Duration::from_millis(1))).unwrap();
      let answered = matches!(c.writer.peek(&mut [0u8; 1]), Ok(n) if n > 0);
      c.writer.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
      if answered {
        break;
      }
    }
    let mut answer = String::new();
    c.reader.read_line(&mut answer).unwrap();
    assert!(started.elapsed() >= Duration::from_millis(300));
    let v: serde_json::Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(v["error"], "unauthorized", "{answer}");
    assert!(c.closed());
  }

  #[test]
  fn silent_client_times_out_unauthorized() {
    let dir = temp_dir("silent");
    let path = dir.path().join("info.json");
    let (_server, rx) = Server::start_with(&path, quick_limits()).unwrap();
    stub_executor(rx);
    let info = read_info(&path);
    let mut c = Client::connect(info.port).unwrap();
    let mut answer = String::new();
    c.reader.read_line(&mut answer).unwrap();
    assert!(answer.contains("unauthorized"), "{answer}");
    assert!(c.closed());
  }

  #[test]
  fn first_line_over_4_kib_is_unauthorized() {
    let dir = temp_dir("long-auth");
    let path = dir.path().join("info.json");
    let (_server, rx) = Server::start(&path).unwrap();
    stub_executor(rx);
    let info = read_info(&path);
    let mut c = Client::connect(info.port).unwrap();
    // valid JSON with the right token, padded past the limit
    let line = format!("{{\"token\":\"{}\"{}}}", info.token, " ".repeat(5000));
    let answer = c.send(&line).unwrap();
    assert_eq!(answer["error"], "unauthorized");
    // the same line within the limit is accepted
    let mut c = Client::connect(info.port).unwrap();
    let line = format!("{{\"token\":\"{}\"{}}}", info.token, " ".repeat(100));
    assert_eq!(c.send(&line).unwrap()["ok"], true);
  }

  #[test]
  fn request_line_over_the_cap_is_an_error_and_closes() {
    let dir = temp_dir("long-request");
    let path = dir.path().join("info.json");
    let (_server, rx) = Server::start_with(&path, quick_limits()).unwrap();
    stub_executor(rx);
    let info = read_info(&path);
    let mut c = Client::connect(info.port).unwrap();
    assert_eq!(c.send(&format!(r#"{{"token":"{}"}}"#, info.token)).unwrap()["ok"], true);
    assert_eq!(
      c.send(r#"{"cmd":"stats"}"#).unwrap()["frames"],
      7,
      "a short line is fine"
    );
    let answer = c
      .send(&format!(r#"{{"cmd":"stats","pad":"{}"}}"#, "x".repeat(200)))
      .unwrap();
    assert_eq!(answer["ok"], false);
    assert!(answer["error"].as_str().unwrap().contains("too long"), "{answer}");
    assert!(c.closed());
  }

  #[test]
  fn a_trickling_refused_client_does_not_hold_the_listener() {
    let dir = temp_dir("drain");
    let path = dir.path().join("info.json");
    let (_server, rx) = Server::start(&path).unwrap();
    stub_executor(rx);
    let info = read_info(&path);
    let mut c = Client::connect(info.port).unwrap();
    assert_eq!(c.send(r#"{"token":"nope"}"#).unwrap()["error"], "unauthorized");
    // keep sending one byte every 20 ms, each read of the drain well within its timeout
    let mut writer = c.writer;
    let trickle = std::thread::spawn(move || {
      for _ in 0..100 {
        if writer.write_all(b"x").is_err() {
          break;
        }
        std::thread::sleep(Duration::from_millis(20));
      }
    });
    let started = std::time::Instant::now();
    let mut c = Client::connect(info.port).unwrap();
    assert_eq!(c.send(&format!(r#"{{"token":"{}"}}"#, info.token)).unwrap()["ok"], true);
    let waited = started.elapsed();
    assert!(waited < Duration::from_secs(1), "the next client waited {waited:?}");
    trickle.join().unwrap();
  }
}
