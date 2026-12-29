use anyhow::{Context, Result};
use std::{
  io::Read,
  sync::{
    LazyLock,
    atomic::{AtomicUsize, Ordering},
  },
  time::Duration,
};
use ureq::{Agent, config::Config};

use crate::{constants::BASE_URL, fetch};

const TIMEOUT_RESOLVE: Duration = Duration::from_secs(15);
const TIMEOUT_CONNECT: Duration = Duration::from_secs(15);
const TIMEOUT_SEND_REQUEST: Duration = Duration::from_secs(15);
const TIMEOUT_RECV_RESPONSE: Duration = Duration::from_secs(15);
const TIMEOUT_PER_READ: Duration = Duration::from_secs(30);

static BASE_URL_INDEX: AtomicUsize = AtomicUsize::new(0);
static HTTP_AGENT: LazyLock<Agent> = LazyLock::new(|| build_agent(TIMEOUT_PER_READ));

fn build_agent(timeout_per_read: Duration) -> Agent {
  Config::builder()
    .timeout_resolve(Some(TIMEOUT_RESOLVE))
    .timeout_connect(Some(TIMEOUT_CONNECT))
    .timeout_send_request(Some(TIMEOUT_SEND_REQUEST))
    .timeout_recv_response(Some(TIMEOUT_RECV_RESPONSE))
    .timeout_per_read(Some(timeout_per_read))
    .build()
    .new_agent()
}

fn base_url<'a>(base_urls: &[&'a str], index: &AtomicUsize) -> &'a str {
  let idx = index.load(Ordering::Relaxed);
  base_urls[idx.min(base_urls.len() - 1)]
}

/// Advances to the next fallback base URL, leaving the index unchanged at the last URL.
fn switch_to_next_base_url(base_urls: &[&str], index: &AtomicUsize) {
  index
    .try_update(Ordering::Relaxed, Ordering::Relaxed, |idx| {
      let max_index = base_urls.len() - 1;
      if idx < max_index { Some(idx + 1) } else { None }
    })
    .ok();
}

/// Executes `op` against the active base URL, switching to the next fallback mirror on any error.
fn fetch_with_fallback<T>(
  base_urls: &[&str],
  index: &AtomicUsize,
  path: &str,
  op: impl Fn(&str) -> Result<T>,
) -> Result<T> {
  loop {
    let current_base = base_url(base_urls, index);
    let url = format!("{current_base}{path}");

    match op(&url) {
      Ok(value) => return Ok(value),
      Err(err) => {
        if base_url(base_urls, index) == current_base {
          switch_to_next_base_url(base_urls, index);
        }
        if base_url(base_urls, index) == current_base {
          return Err(err.context(url));
        }
      }
    }
  }
}

fn read_json<T: for<'de> serde::Deserialize<'de>>(url: &str) -> Result<T> {
  let res = HTTP_AGENT.get(url).call().map_err(anyhow::Error::from)?;
  serde_json::from_reader(res.into_body().into_reader()).with_context(|| format!("Invalid metadata from {url}"))
}

pub fn fetch_json<T: for<'de> serde::Deserialize<'de>>(path: &str) -> Result<T> {
  fetch_with_fallback(&BASE_URL, &BASE_URL_INDEX, path, read_json)
}

pub fn fetch_optional_json<T: for<'de> serde::Deserialize<'de>>(path: &str) -> Result<T> {
  let local_index = AtomicUsize::new(BASE_URL_INDEX.load(Ordering::Relaxed));
  fetch_with_fallback(&BASE_URL, &local_index, path, read_json)
}

pub fn fetch_bytes(path: &str) -> Result<Vec<u8>> {
  fetch_with_fallback(&BASE_URL, &BASE_URL_INDEX, path, |url| {
    let res = HTTP_AGENT.get(url).call().map_err(anyhow::Error::from)?;
    let mut bytes = Vec::new();
    res
      .into_body()
      .into_reader()
      .read_to_end(&mut bytes)
      .with_context(|| format!("Read response from {url}"))?;
    Ok(bytes)
  })
}

pub fn download_bytes(url: &str) -> Result<Vec<u8>> {
  fetch::fetch_bytes(url).with_context(|| format!("Download {url}"))
}

pub fn verify_checksum(expected: u32, actual: u32) -> Result<()> {
  anyhow::ensure!(
    actual == expected,
    "CRC32 mismatch (expected {expected:08x}, got {actual:08x})"
  );
  Ok(())
}

pub fn write_atomic(path: &std::path::Path, data: &[u8]) -> Result<()> {
  use std::io::Write;

  let write = || -> Result<()> {
    let parent = path
      .parent()
      .context("Destination has no parent directory")?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(data)?;
    match std::fs::metadata(path) {
      Ok(metadata) => file.as_file().set_permissions(metadata.permissions())?,
      Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
      Err(err) => return Err(err.into()),
    }
    file.persist(path)?;
    Ok(())
  };
  write().with_context(|| format!("Write {}", path.display()))
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::{io::Write, net::TcpListener, thread};

  #[test]
  fn http_agent_timeouts() {
    let config = HTTP_AGENT.config();
    let timeouts = config.timeouts();
    assert_eq!(timeouts.resolve, Some(TIMEOUT_RESOLVE));
    assert_eq!(timeouts.connect, Some(TIMEOUT_CONNECT));
    assert_eq!(timeouts.send_request, Some(TIMEOUT_SEND_REQUEST));
    assert_eq!(timeouts.recv_response, Some(TIMEOUT_RECV_RESPONSE));
    assert_eq!(timeouts.recv_body, None);
    assert_eq!(timeouts.global, None);
    assert_eq!(config.timeout_per_read(), Some(TIMEOUT_PER_READ));
  }

  #[test]
  fn fetch_switches_to_fallback_on_stalled_body_read() {
    let stalled_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let stalled_addr = stalled_listener.local_addr().unwrap();
    let stalled_handle = thread::spawn(move || {
      let (mut stream, _) = stalled_listener.accept().unwrap();
      let mut buf = [0u8; 512];
      let _ = stream.read(&mut buf);
      let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhello");
      let _ = stream.flush();
      thread::sleep(Duration::from_millis(400));
    });

    let ok_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let ok_addr = ok_listener.local_addr().unwrap();
    let ok_handle = thread::spawn(move || {
      let (mut stream, _) = ok_listener.accept().unwrap();
      let mut buf = [0u8; 512];
      let _ = stream.read(&mut buf);
      let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\nok-mirror");
      let _ = stream.flush();
    });

    let base_urls = [format!("http://{stalled_addr}"), format!("http://{ok_addr}")];
    let base_url_refs = [base_urls[0].as_str(), base_urls[1].as_str()];
    let index = AtomicUsize::new(0);
    let agent = build_agent(Duration::from_millis(100));

    let body = fetch_with_fallback(&base_url_refs, &index, "/test", |url| {
      let res = agent.get(url).call().map_err(anyhow::Error::from)?;
      let mut bytes = Vec::new();
      res.into_body().into_reader().read_to_end(&mut bytes)?;
      Ok(bytes)
    })
    .unwrap();

    assert_eq!(body, b"ok-mirror");
    assert_eq!(index.load(Ordering::Relaxed), 1);

    stalled_handle.join().unwrap();
    ok_handle.join().unwrap();
  }
}
