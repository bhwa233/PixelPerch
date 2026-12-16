use std::{cell::UnsafeCell, ffi::c_void, io, mem, ptr};
use url::{Position, Url};
use windows_sys::{
    Win32::{Foundation::ERROR_IO_PENDING, Networking::WinHttp::*},
    core::w,
};

pub struct Response {
    request: Handle,
    _connection: Handle,
    _session: Handle,
    events: async_channel::Receiver<io::Result<Completion>>,
    buffer: usize,
    pub status: u32,
}

const READ_BUFFER_SIZE: usize = 8192;

struct Callback {
    events: async_channel::Sender<io::Result<Completion>>,
    buffer: UnsafeCell<[u8; READ_BUFFER_SIZE]>,
    headers: Vec<u16>,
    body: Vec<u8>,
}

enum Completion {
    Ready,
    Available(u32),
    Data(Vec<u8>),
}

// WinHTTP owns the callback context until HANDLE_CLOSING, including the
// request body and the buffer that WinHttpReadData may still be writing.
unsafe extern "system" fn callback(
    _: *mut c_void,
    context: usize,
    status: u32,
    info: *mut c_void,
    length: u32,
) {
    if context == 0 {
        return;
    }
    let context = context as *mut Callback;
    if status == WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING {
        unsafe { drop(Box::from_raw(context)) };
        return;
    }
    let event = match status {
        WINHTTP_CALLBACK_STATUS_REQUEST_ERROR => {
            let result = unsafe { &*info.cast::<WINHTTP_ASYNC_RESULT>() };
            Err(io::Error::from_raw_os_error(result.dwError as i32))
        }
        WINHTTP_CALLBACK_STATUS_DATA_AVAILABLE => {
            Ok(Completion::Available(unsafe { *info.cast::<u32>() }))
        }
        WINHTTP_CALLBACK_STATUS_READ_COMPLETE => Ok(Completion::Data(if length == 0 {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(info.cast::<u8>(), length as usize) }.to_vec()
        })),
        WINHTTP_CALLBACK_STATUS_SENDREQUEST_COMPLETE
        | WINHTTP_CALLBACK_STATUS_HEADERS_AVAILABLE => Ok(Completion::Ready),
        _ => return,
    };
    let _ = unsafe { &(*context).events }.try_send(event);
}

// These WinHTTP handles can move between threads. Each request issues one
// operation at a time and closes its handle when the owning future is dropped.
struct Handle(usize);

impl Handle {
    fn new(raw: *mut c_void) -> io::Result<Self> {
        if raw.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(raw as usize))
        }
    }

    fn raw(&self) -> *mut c_void {
        self.0 as *mut c_void
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.raw()) };
    }
}

pub async fn request(
    url: &Url,
    method: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
    proxy: Option<&str>,
) -> io::Result<Response> {
    // API authorization belongs to the configured origin.
    request_with_policy(
        url,
        method,
        headers,
        body,
        proxy,
        WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
    )
    .await
}

pub async fn download(url: &Url, user_agent: &str) -> io::Result<Response> {
    request_with_policy(
        url,
        "GET",
        &[("User-Agent", user_agent)],
        Vec::new(),
        None,
        WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
    )
    .await
}

async fn request_with_policy(
    url: &Url,
    method: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
    proxy: Option<&str>,
    redirect_policy: u32,
) -> io::Result<Response> {
    let host = url
        .host_str()
        .ok_or_else(|| io::Error::other("The HTTP address has no hostname"))?;
    let port = url
        .port_or_known_default()
        .ok_or_else(|| io::Error::other("The HTTP address has no port"))?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Use an HTTP or HTTPS address without embedded credentials",
        ));
    }
    let proxy = proxy.map(wide);
    let mode = if proxy.is_some() {
        WINHTTP_ACCESS_TYPE_NAMED_PROXY
    } else {
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
    };
    let host = wide(host);
    let endpoint = wide(&url[Position::BeforePath..Position::AfterQuery]);
    let method = wide(method);
    let headers = headers
        .iter()
        .map(|(name, value)| {
            if name.contains(['\r', '\n', '\0']) || value.contains(['\r', '\n', '\0']) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Invalid HTTP header",
                ));
            }
            Ok(format!("{name}: {value}\r\n"))
        })
        .collect::<io::Result<String>>()?;
    let body_len = u32::try_from(body.len()).map_err(io::Error::other)?;
    let (sender, events) = async_channel::unbounded();
    let state = Box::new(Callback {
        events: sender,
        buffer: UnsafeCell::new([0; READ_BUFFER_SIZE]),
        headers: wide(&headers),
        body,
    });

    let session = Handle::new(unsafe {
        WinHttpOpen(
            w!("Pane"),
            mode,
            proxy.as_ref().map_or(ptr::null(), |value| value.as_ptr()),
            ptr::null(),
            WINHTTP_FLAG_ASYNC,
        )
    })?;
    let connection = Handle::new(unsafe { WinHttpConnect(session.raw(), host.as_ptr(), port, 0) })?;
    let flags = if url.scheme() == "https" {
        WINHTTP_FLAG_SECURE
    } else {
        0
    };
    let request = Handle::new(unsafe {
        WinHttpOpenRequest(
            connection.raw(),
            method.as_ptr(),
            endpoint.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            flags,
        )
    })?;
    set_option(&request, WINHTTP_OPTION_REDIRECT_POLICY, &redirect_policy)?;
    let state = Box::into_raw(state);
    let buffer = unsafe { (*state).buffer.get() } as usize;
    let context = state as usize;
    let callback_flags = WINHTTP_CALLBACK_STATUS_HANDLE_CLOSING
        | WINHTTP_CALLBACK_FLAG_SENDREQUEST_COMPLETE
        | WINHTTP_CALLBACK_FLAG_HEADERS_AVAILABLE
        | WINHTTP_CALLBACK_FLAG_READ_COMPLETE
        | WINHTTP_CALLBACK_FLAG_REQUEST_ERROR
        | WINHTTP_CALLBACK_FLAG_DATA_AVAILABLE;
    if let Err(error) = set_option(&request, WINHTTP_OPTION_CONTEXT_VALUE, &context) {
        unsafe { drop(Box::from_raw(state)) };
        return Err(error);
    }
    let previous =
        unsafe { WinHttpSetStatusCallback(request.raw(), Some(callback), callback_flags, 0) };
    if previous.is_some_and(|callback| callback as usize == usize::MAX) {
        unsafe { drop(Box::from_raw(state)) };
        return Err(io::Error::last_os_error());
    }
    let mut response = Response {
        request,
        _connection: connection,
        _session: session,
        events,
        buffer,
        status: 0,
    };
    let sent = unsafe {
        WinHttpSendRequest(
            response.request.raw(),
            (*state).headers.as_ptr(),
            ((*state).headers.len() - 1) as u32,
            (*state).body.as_ptr().cast(),
            body_len,
            body_len,
            context,
        )
    };
    response.complete(sent).await?;
    let received = unsafe { WinHttpReceiveResponse(response.request.raw(), ptr::null_mut()) };
    response.complete(received).await?;
    let mut bytes = size_of::<u32>() as u32;
    check(unsafe {
        WinHttpQueryHeaders(
            response.request.raw(),
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            (&mut response.status as *mut u32).cast(),
            &mut bytes,
            ptr::null_mut(),
        )
    })?;
    Ok(response)
}

impl Response {
    pub fn content_length(&self) -> io::Result<Option<u64>> {
        let mut length = 0_u64;
        match check(unsafe {
            WinHttpQueryHeaders(
                self.request.raw(),
                WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
                ptr::null(),
                ptr::from_mut(&mut length).cast(),
                &mut (size_of::<u64>() as u32),
                ptr::null_mut(),
            )
        }) {
            Ok(()) => Ok(Some(length)),
            Err(error) if error.raw_os_error() == Some(ERROR_WINHTTP_HEADER_NOT_FOUND as i32) => {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    pub async fn read_all(&mut self) -> io::Result<Vec<u8>> {
        let mut all = Vec::new();
        loop {
            let chunk = self.read().await?;
            if chunk.is_empty() {
                break;
            }
            all.extend_from_slice(&chunk);
        }
        Ok(all)
    }

    pub async fn read(&mut self) -> io::Result<Vec<u8>> {
        let queried = unsafe { WinHttpQueryDataAvailable(self.request.raw(), ptr::null_mut()) };
        let Completion::Available(available) = self.complete(queried).await? else {
            unreachable!("WinHTTP returned a completion for a different operation");
        };
        if available == 0 {
            return Ok(Vec::new());
        }
        let started = unsafe {
            WinHttpReadData(
                self.request.raw(),
                self.buffer as *mut c_void,
                available.min(READ_BUFFER_SIZE as u32),
                ptr::null_mut(),
            )
        };
        let Completion::Data(bytes) = self.complete(started).await? else {
            unreachable!("WinHTTP returned a completion for a different operation");
        };
        Ok(bytes)
    }

    async fn complete(&mut self, started: i32) -> io::Result<Completion> {
        if let Err(error) = check(started)
            && error.raw_os_error() != Some(ERROR_IO_PENDING as i32)
        {
            return Err(error);
        }
        self.events.recv().await.map_err(io::Error::other)?
    }
}

fn set_option<T>(request: &Handle, option: u32, value: &T) -> io::Result<()> {
    check(unsafe {
        WinHttpSetOption(
            request.raw(),
            option,
            ptr::from_ref(value).cast(),
            mem::size_of::<T>() as u32,
        )
    })
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain([0]).collect()
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
