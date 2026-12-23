//! Requests over the internet, with the proxy settings and certificates that Windows has.

use std::ffi::c_void;
use windows::Win32::Networking::WinHttp::*;
use windows::core::{Error, HSTRING, PCWSTR, w};

pub struct Response {
    pub status: u32,
    /// Where a redirect leads that was not followed.
    pub location: Option<String>,
    pub body: Vec<u8>,
}

struct Handle(*mut c_void);

impl Handle {
    fn new(handle: *mut c_void) -> Result<Self, String> {
        if handle.is_null() {
            Err(unreachable(&Error::from_thread()))
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: This value owns the handle.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn unreachable(error: &Error) -> String {
    let code = error.code().0 & 0xffff;
    format!("The server could not be reached (error {code}). Check the internet connection.")
}

/// Fetches an address, following redirects only if asked to, and never to an insecure one.
/// Bodies of more than `limit` bytes are an error.
pub fn get(address: &str, follow: bool, limit: usize) -> Result<Response, String> {
    let (secure, host, port, path) = split(address).ok_or("This is not a valid web address.")?;
    let flags = if secure {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS::default()
    };
    // SAFETY: Each handle outlives those made from it, because they are dropped in reverse
    // order. All strings and buffers outlive the calls, which are synchronous.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("SpaceViewer"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000)
            .map_err(|error| unreachable(&error))?;
        let connection = Handle::new(WinHttpConnect(session.0, &HSTRING::from(host), port, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &HSTRING::from(path),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        ))?;
        if !follow {
            WinHttpSetOption(
                Some(request.0.cast_const()),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&WINHTTP_DISABLE_REDIRECTS.to_ne_bytes()),
            )
            .map_err(|error| unreachable(&error))?;
        }
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)
            .and_then(|()| WinHttpReceiveResponse(request.0, std::ptr::null_mut()))
            .map_err(|error| unreachable(&error))?;

        let mut status = 0_u32;
        let mut size = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status).cast()),
            &mut size,
            std::ptr::null_mut(),
        )
        .map_err(|error| unreachable(&error))?;
        let mut location = [0_u16; 2048];
        let mut size = size_of_val(&location) as u32;
        let location = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_LOCATION,
            PCWSTR::null(),
            Some(location.as_mut_ptr().cast()),
            &mut size,
            std::ptr::null_mut(),
        )
        .ok()
        .map(|()| super::from_wide(&location));

        let mut body = Vec::new();
        let mut chunk = vec![0_u8; 1 << 16];
        loop {
            let mut read = 0;
            WinHttpReadData(
                request.0,
                chunk.as_mut_ptr().cast(),
                chunk.len() as u32,
                &mut read,
            )
            .map_err(|error| unreachable(&error))?;
            if read == 0 {
                break;
            }
            if body.len() + read as usize > limit {
                return Err("The server sent more than expected.".into());
            }
            body.extend_from_slice(&chunk[..read as usize]);
        }
        Ok(Response {
            status,
            location,
            body,
        })
    }
}

/// Whether the address is secure, its host, port and path. Only tests may do without security.
fn split(address: &str) -> Option<(bool, &str, u16, &str)> {
    let (secure, rest) = match address.strip_prefix("https://") {
        Some(rest) => (true, rest),
        None if cfg!(test) => (false, address.strip_prefix("http://")?),
        None => return None,
    };
    let (host, path) = rest.split_at(rest.find('/')?);
    let (host, port) = match host.split_once(':') {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (host, if secure { 443 } else { 80 }),
    };
    (!host.is_empty() && !host.contains('@')).then_some((secure, host, port, path))
}

/// The part of an address that names the server.
pub fn origin(address: &str) -> &str {
    let host = address.find("://").map_or(0, |scheme| scheme + 3);
    let end = address[host..]
        .find('/')
        .map_or(address.len(), |slash| host + slash);
    &address[..end]
}
