//! Web requests through WinHTTP, which brings the system's proxy and
//! certificates along.

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Networking::WinHttp::*;

use crate::win::wide;

pub(crate) struct Request<'a> {
    pub(crate) method: &'a str,
    pub(crate) host: &'a str,
    pub(crate) port: u16,
    pub(crate) secure: bool,
    pub(crate) path: &'a str,
    pub(crate) headers: &'a str, // "Name: value" lines
    pub(crate) body: &'a [u8],
    /// Off for requests that carry a secret: it must not go anywhere else.
    pub(crate) redirects: bool,
    pub(crate) max_bytes: usize,
}

/// A WinHTTP handle, closed when dropped.
struct Http(*mut c_void);

impl Http {
    fn new(h: *mut c_void) -> Result<Http, String> {
        if h.is_null() { Err(error()) } else { Ok(Http(h)) }
    }
}

impl Drop for Http {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn error() -> String {
    format!("인터넷에 연결하지 못했어요 (오류 {}).", unsafe { GetLastError() })
}

/// The status and body of the answer. Redirects from https stay on https.
pub(crate) fn send(r: &Request) -> Result<(u32, Vec<u8>), String> {
    unsafe {
        let session = Http::new(WinHttpOpen(wide("bashtab").as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, null(), null(), 0))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 10_000, 30_000);
        let server = Http::new(WinHttpConnect(session.0, wide(r.host).as_ptr(), r.port, 0))?;
        let flags = if r.secure { WINHTTP_FLAG_SECURE } else { 0 };
        let request = Http::new(WinHttpOpenRequest(
            server.0, wide(r.method).as_ptr(), wide(r.path).as_ptr(), null(), null(), null(), flags,
        ))?;
        if !r.redirects {
            let never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            if WinHttpSetOption(request.0, WINHTTP_OPTION_REDIRECT_POLICY, &never as *const u32 as _, 4) == 0 {
                return Err(error());
            }
        }
        let headers = wide(r.headers);
        let (headers, headers_len) = if r.headers.is_empty() { (null(), 0) } else { (headers.as_ptr(), headers.len() as u32 - 1) };
        let len = r.body.len() as u32;
        let body = if len == 0 { null() } else { r.body.as_ptr() as *const c_void };
        if WinHttpSendRequest(request.0, headers, headers_len, body, len, len, 0) == 0 || WinHttpReceiveResponse(request.0, null_mut()) == 0 {
            return Err(error());
        }
        let (mut status, mut len) = (0u32, 4u32);
        let what = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
        if WinHttpQueryHeaders(request.0, what, null(), &mut status as *mut u32 as _, &mut len, null_mut()) == 0 {
            return Err(error());
        }
        let mut out = Vec::new();
        let mut buf = vec![0u8; 64 << 10];
        loop {
            let mut n = 0u32;
            if WinHttpReadData(request.0, buf.as_mut_ptr() as _, buf.len() as u32, &mut n) == 0 {
                return Err(error());
            }
            if n == 0 {
                return Ok((status, out));
            }
            out.extend_from_slice(&buf[..n as usize]);
            if out.len() > r.max_bytes {
                return Err("받은 파일이 너무 커요.".into());
            }
        }
    }
}
