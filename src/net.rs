//! The few requests PixelPerch makes to the internet, each for something the
//! user asked for (lyrics, weather, wallpapers). No cookies and nothing in
//! Windows' web cache; what is kept, the callers keep in the data folder.

use windows::Foundation::Uri;
use windows::Storage::Streams::{DataReader, InputStreamOptions};
use windows::Web::Http::Filters::{HttpBaseProtocolFilter, HttpCacheReadBehavior, HttpCacheWriteBehavior, HttpCookieUsageBehavior};
use windows::Web::Http::{HttpClient, HttpCompletionOption, HttpResponseMessage};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::core::{HSTRING, Result};

use crate::log;
use std::time::{Duration, Instant};

/// Only updater requests have a deadline. Convert the stream to an agile
/// DataReader on the completion thread before crossing the channel.
macro_rules! receive {
    ($op:expr, $deadline:expr, $convert:expr) => {
        receive!($op, $deadline, $convert, || false)
    };
    ($op:expr, $deadline:expr, $convert:expr, $stop:expr) => {{
        let op = $op?;
        if let Some(end) = $deadline {
            let (tx, rx) = std::sync::mpsc::channel();
            op.when(move |result| {
                let _ = tx.send(result.and_then($convert));
            })?;
            let end = end.min(Instant::now() + Duration::from_secs(45));
            loop {
                let left = end.saturating_duration_since(Instant::now());
                let stopped = ($stop)();
                if stopped || left.is_zero() {
                    let _ = op.Cancel();
                    let code = if stopped {
                        windows::Win32::Foundation::ERROR_CANCELLED
                    } else {
                        windows::Win32::Foundation::ERROR_TIMEOUT
                    };
                    return Err(code.to_hresult().into());
                }
                match rx.recv_timeout(left.min(Duration::from_millis(150))) {
                    Ok(value) => break value?,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => return Err(windows::Win32::Foundation::E_FAIL.into()),
                }
            }
        } else {
            op.join().and_then($convert)?
        }
    }};
}

pub struct Stream {
    response: HttpResponseMessage,
    reader: Option<DataReader>,
    deadline: Instant,
}

impl Stream {
    pub fn status(&self) -> Result<i32> {
        Ok(self.response.StatusCode()?.0)
    }
    pub fn range(&self) -> Result<(u64, u64, u64)> {
        let range = self.response.Content()?.Headers()?.ContentRange()?;
        Ok((
            range.FirstBytePosition()?.Value()?,
            range.LastBytePosition()?.Value()?,
            range.Length()?.Value()?,
        ))
    }
    pub fn next(&mut self, stop: impl Fn() -> bool) -> Result<Vec<u8>> {
        if self.reader.is_none() {
            let reader = receive!(
                self.response.Content()?.ReadAsInputStreamAsync(),
                Some(self.deadline),
                |stream| DataReader::CreateDataReader(&stream),
                stop
            );
            reader.SetInputStreamOptions(InputStreamOptions::Partial)?;
            self.reader = Some(reader);
        }
        let reader = self.reader.as_ref().unwrap();
        let n = receive!(reader.LoadAsync(PIECE), Some(self.deadline), Ok, stop);
        let mut bytes = vec![0; n as usize];
        reader.ReadBytes(&mut bytes)?;
        Ok(bytes)
    }
}

const USER_AGENT: &str = "PixelPerch";
/// Larger answers are refused.
const MAX_BYTES: u32 = 40 * 1024 * 1024;

pub struct Net(HttpClient);

impl Net {
    pub fn new() -> Result<Net> {
        let filter = HttpBaseProtocolFilter::new()?;
        filter.SetAllowUI(false)?;
        // Windows' own unpacking fails on the weather service's compressed
        // answers (0x80072F8F: decoding failed), so plain ones are asked for.
        filter.SetAutomaticDecompression(false)?;
        filter.SetCookieUsageBehavior(HttpCookieUsageBehavior::NoCookies)?;
        let cache = filter.CacheControl()?;
        cache.SetReadBehavior(HttpCacheReadBehavior::NoCache)?;
        cache.SetWriteBehavior(HttpCacheWriteBehavior::NoCache)?;
        let client = HttpClient::Create(&filter)?;
        client
            .DefaultRequestHeaders()?
            .UserAgent()?
            .TryParseAdd(&HSTRING::from(USER_AGENT))?;
        Ok(Net(client))
    }

    pub fn stream(self, url: &str, offset: u64, deadline: Instant, stop: impl Fn() -> bool) -> Result<Stream> {
        if offset > 0
            && !self
                .0
                .DefaultRequestHeaders()?
                .TryAppendWithoutValidation(&HSTRING::from("Range"), &HSTRING::from(format!("bytes={offset}-")))?
        {
            return Err(windows::Win32::Foundation::E_INVALIDARG.into());
        }
        let response = receive!(
            self.0
                .GetWithOptionAsync(&Uri::CreateUri(&HSTRING::from(url))?, HttpCompletionOption::ResponseHeadersRead),
            Some(deadline),
            Ok,
            stop
        );
        Ok(Stream {
            response,
            reader: None,
            deadline,
        })
    }

    /// The answer, when the server gave one ("not found" and the like: `None`).
    fn get(&self, url: &str) -> Result<Option<HttpResponseMessage>> {
        let resp = self.0.GetAsync(&Uri::CreateUri(&HSTRING::from(url))?)?.join()?;
        Ok(resp.IsSuccessStatusCode()?.then_some(resp))
    }

    pub fn json(&self, url: &str) -> Result<Option<serde_json::Value>> {
        let Some(resp) = self.get(url)? else { return Ok(None) };
        let body = resp.Content()?.ReadAsStringAsync()?.join()?;
        Ok(serde_json::from_str(&body.to_string_lossy()).ok())
    }

    pub fn bytes(&self, url: &str) -> Result<Option<Vec<u8>>> {
        self.bytes_up_to(url, MAX_BYTES)
    }

    /// The answer's bytes, when there are at most `most` of them.
    pub fn bytes_up_to(&self, url: &str, most: u32) -> Result<Option<Vec<u8>>> {
        self.download(url, most, None, |_| {})
    }

    pub fn download(&self, url: &str, most: u32, deadline: Option<Instant>, mut progress: impl FnMut(u32)) -> Result<Option<Vec<u8>>> {
        // Only the headers first: the body is read below, a piece at a time.
        let resp = receive!(
            self.0
                .GetWithOptionAsync(&Uri::CreateUri(&HSTRING::from(url))?, HttpCompletionOption::ResponseHeadersRead),
            deadline,
            Ok
        );
        if !resp.IsSuccessStatusCode()? {
            return Ok(None);
        }
        // Refused before reading, when the server says how long it is.
        let said = resp.Content()?.Headers()?.ContentLength().ok().and_then(|n| n.Value().ok());
        if said.is_some_and(|n| n > u64::from(most)) {
            return Ok(None);
        }
        let reader = receive!(resp.Content()?.ReadAsInputStreamAsync(), deadline, |stream| {
            DataReader::CreateDataReader(&stream)
        });
        let mut received = 0;
        reader.SetInputStreamOptions(InputStreamOptions::Partial)?;
        read_capped(
            || {
                let n = receive!(reader.LoadAsync(PIECE), deadline, Ok);
                let mut piece = vec![0u8; n as usize];
                reader.ReadBytes(&mut piece)?;
                received += n;
                progress(received);
                Ok(piece)
            },
            most,
        )
    }
}

/// How much of an answer is read at a time.
const PIECE: u32 = 64 * 1024;

/// The pieces `next` gives until an empty one, or `None` as soon as they
/// come to more than `most` bytes (the rest is never read).
fn read_capped(mut next: impl FnMut() -> Result<Vec<u8>>, most: u32) -> Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    loop {
        let piece = next()?;
        if piece.is_empty() {
            return Ok(Some(out));
        }
        out.extend_from_slice(&piece);
        if out.len() > most as usize {
            return Ok(None);
        }
    }
}

/// Runs `job` on a thread of its own, ready for `Net`.
pub fn spawn(name: &str, job: impl FnOnce() + Send + 'static) {
    let spawned = std::thread::Builder::new().name(name.into()).spawn(move || {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        job();
    });
    if let Err(e) = spawned {
        log::debug(&format!("{name} thread failed: {e}"));
    }
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_stream_reports_bytes_and_cancels_a_stalled_read() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
        }
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", server.local_addr().unwrap());
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            for stall in [false, true] {
                let (mut socket, _) = server.accept().unwrap();
                let mut request = [0; 4096];
                let _ = socket.read(&mut request).unwrap();
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\nConnection: close\r\n\r\nabc")
                    .unwrap();
                if stall {
                    let _ = wait.recv_timeout(Duration::from_secs(5));
                } else {
                    socket.write_all(b"def").unwrap();
                }
            }
        });
        let net = Net::new().unwrap();
        let mut bytes = 0;
        let end = || Some(Instant::now() + Duration::from_secs(2));
        assert_eq!(net.download(&url, 6, end(), |n| bytes = n).unwrap().unwrap(), b"abcdef");
        assert_eq!(bytes, 6);
        let error = net.download(&url, 6, end(), |n| bytes = n).unwrap_err();
        assert_eq!(error.code(), windows::Win32::Foundation::ERROR_TIMEOUT.to_hresult());
        assert_eq!(bytes, 3);
        drop(done);
        worker.join().unwrap();
    }

    #[test]
    fn an_answer_too_long_is_given_up_without_reading_the_rest() {
        let mut asked = 0;
        let got = read_capped(
            || {
                asked += 1;
                Ok(vec![7u8; 4])
            },
            10,
        );
        assert_eq!(got.unwrap(), None);
        assert_eq!(asked, 3, "stopped at the chunk that went over");
        let mut parts = vec![vec![1u8, 2], vec![3], vec![]].into_iter();
        assert_eq!(
            read_capped(|| Ok(parts.next().unwrap_or_default()), 3).unwrap(),
            Some(vec![1, 2, 3]),
            "exactly the most is fine"
        );
    }

    #[test]
    fn query_values_are_percent_encoded() {
        assert_eq!(url_encode("AC/DC & Me ü"), "AC%2FDC%20%26%20Me%20%C3%BC");
        assert_eq!(url_encode("a-b_c.d~"), "a-b_c.d~");
    }
}
