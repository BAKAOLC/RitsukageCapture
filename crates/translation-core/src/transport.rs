use super::{check_cancelled, oversized, TranslationError as Error, MAX_RESPONSE_BYTES};
use ritsukage_locale::tr;
use std::{
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

pub use ritsukage_http_client::ProxyClient;
use ritsukage_http_client::{agent, HttpError};

pub fn open_media_uri(
    location: &str,
    proxy: Option<&ProxyClient>,
) -> Result<Box<dyn std::io::Read + Send>, String> {
    let invalid = tr!(unsupported_media_location);
    let url = url::Url::parse(location).map_err(|_| invalid)?;
    match url.scheme() {
        "file" if url.host_str().is_none() && !url.path().starts_with("//") => {
            let path = url.to_file_path().map_err(|_| invalid)?;
            return Ok(Box::new(
                std::fs::File::open(path).map_err(|e| e.to_string())?,
            ));
        }
        "http" | "https" => {}
        _ => return Err(invalid.into()),
    }
    let agent = agent(proxy)?;
    let response = agent
        .get(url.as_str())
        .timeout(Duration::from_secs(30))
        .call()
        .map_err(|error| match error {
            HttpError::Status(code, _) => format!("HTTP {code}"),
            _ => tr!(media_download_failed).into(),
        })?;
    if !(200..300).contains(&response.status()) {
        return Err(format!("HTTP {}", response.status()));
    }
    Ok(response.into_reader())
}

fn read_body(
    status: u32,
    deadline: Instant,
    cancel: &AtomicBool,
    mut read: impl FnMut(&mut [u8]) -> Result<usize, Error>,
) -> Result<Vec<u8>, Error> {
    if !(200..300).contains(&status) {
        return Err(Error::Http(status));
    }
    let mut buffer = [0; 16 * 1024];
    let mut output = Vec::new();
    loop {
        check_cancelled(cancel)?;
        if Instant::now() >= deadline {
            return Err(Error::TimedOut);
        }
        let n = read(&mut buffer)?;
        if n == 0 {
            return Ok(output);
        }
        if output.len() + n > MAX_RESPONSE_BYTES {
            return Err(oversized());
        }
        output.extend_from_slice(&buffer[..n]);
    }
}

pub(super) fn post(
    proxy: Option<&ProxyClient>,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, Error> {
    use std::io::Read;
    let deadline = Instant::now() + timeout;
    #[cfg(windows)]
    if proxy.is_none() {
        return windows::post(url, headers, body, timeout, cancel);
    }
    let mut request = agent(proxy)
        .map_err(Error::Unavailable)?
        .post(url)
        .timeout(timeout);
    for (name, value) in headers {
        request = request.set(name, value);
    }
    check_cancelled(cancel)?;
    let response = request.send_bytes(body).map_err(|e| match e {
        HttpError::Status(code, _) => Error::Http(code.into()),
        _ if Instant::now() >= deadline => Error::TimedOut,
        _ => Error::Unavailable(tr!(network_service_connection_failed).into()),
    })?;
    let status = response.status();
    let mut reader = response.into_reader();
    read_body(status.into(), deadline, cancel, |buffer| {
        reader.read(buffer).map_err(|e| {
            if e.kind() == std::io::ErrorKind::TimedOut {
                Error::TimedOut
            } else {
                Error::Unavailable(tr!(translation_read_response_failed).into())
            }
        })
    })
}

#[cfg(windows)]
mod windows {
    use super::*;
    use ritsukage_locale::tr;
    use std::{
        ffi::c_void,
        ptr::{null, null_mut},
    };
    use windows_sys::{core::w, Win32::Networking::WinHttp::*};

    struct Handle(*mut c_void);

    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }

    fn last_error() -> Error {
        let code = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or_default();
        if code as u32 == ERROR_WINHTTP_TIMEOUT {
            Error::TimedOut
        } else {
            Error::Unavailable(tr!(network_windows_http_error, code))
        }
    }

    fn handle(value: *mut c_void) -> Result<Handle, Error> {
        if value.is_null() {
            Err(last_error())
        } else {
            Ok(Handle(value))
        }
    }

    fn check(ok: i32) -> Result<(), Error> {
        if ok == 0 {
            Err(last_error())
        } else {
            Ok(())
        }
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain([0]).collect()
    }

    pub(crate) fn post(
        url: &str,
        headers: &[(String, String)],
        body: &[u8],
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Vec<u8>, Error> {
        let endpoint = url::Url::parse(url)
            .map_err(|_| Error::InvalidRequest(tr!(invalid_service_url).into()))?;
        let host = wide(
            endpoint
                .host_str()
                .ok_or_else(|| Error::InvalidRequest(tr!(network_service_host_missing).into()))?,
        );
        let path = wide(&endpoint[url::Position::BeforePath..]);
        let port = endpoint
            .port_or_known_default()
            .ok_or_else(|| Error::InvalidRequest(tr!(invalid_service_port).into()))?;
        let flags = if endpoint.scheme() == "https" {
            WINHTTP_FLAG_SECURE
        } else {
            0
        };
        let mut header = String::new();
        for (name, value) in headers {
            header.push_str(name);
            header.push_str(": ");
            header.push_str(value);
            header.push_str("\r\n");
        }
        let header = wide(&header);
        let millis = timeout.as_millis() as i32;
        let deadline = Instant::now() + timeout;

        // WinHTTP uses the platform TLS verifier. Keep session, connection,
        // request, UTF-16 strings and POST storage alive until the read ends.
        unsafe {
            let session = handle(WinHttpOpen(
                w!("RitsukageCapture"),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                null(),
                null(),
                0,
            ))?;
            check(WinHttpSetTimeouts(
                session.0, millis, millis, millis, millis,
            ))?;
            let connection = handle(WinHttpConnect(session.0, host.as_ptr(), port, 0))?;
            let request = handle(WinHttpOpenRequest(
                connection.0,
                w!("POST"),
                path.as_ptr(),
                null(),
                null(),
                null(),
                flags,
            ))?;
            let disabled = WINHTTP_DISABLE_REDIRECTS
                | WINHTTP_DISABLE_COOKIES
                | WINHTTP_DISABLE_AUTHENTICATION;
            check(WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_DISABLE_FEATURE,
                std::ptr::from_ref(&disabled).cast(),
                4,
            ))?;
            check_cancelled(cancel)?;
            check(WinHttpSendRequest(
                request.0,
                header.as_ptr(),
                (header.len() - 1) as u32,
                body.as_ptr().cast(),
                body.len() as u32,
                body.len() as u32,
                0,
            ))?;
            check_cancelled(cancel)?;
            check(WinHttpReceiveResponse(request.0, null_mut()))?;
            let mut code = 0u32;
            let mut len = 4;
            check(WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                std::ptr::from_mut(&mut code).cast(),
                &mut len,
                null_mut(),
            ))?;
            read_body(code, deadline, cancel, |buffer| {
                let mut n = 0;
                check(WinHttpReadData(
                    request.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut n,
                ))?;
                Ok(n as usize)
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_redirects_and_large_streams_before_parsing() {
        let until = Instant::now() + Duration::from_secs(5);
        let cancel = AtomicBool::new(false);
        assert!(matches!(
            read_body(307, until, &cancel, |_| unreachable!()),
            Err(Error::Http(307))
        ));
        assert!(matches!(
            read_body(200, until, &cancel, |bytes| Ok(bytes.len())),
            Err(Error::InvalidResponse(_))
        ));
    }
}
