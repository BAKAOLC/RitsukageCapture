use super::super::wire::Connection;
use super::{Receiver, POLL};
use ritsukage_locale::tr;
use std::{
    ffi::CStr,
    io,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::{
        LocalFree, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE,
        INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidA, ConvertStringSecurityDescriptorToSecurityDescriptorA,
            SDDL_REVISION_1,
        },
        GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE, TOKEN_QUERY,
        TOKEN_USER,
    },
    Storage::FileSystem::{
        ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
        PIPE_ACCESS_DUPLEX,
    },
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_REJECT_REMOTE_CLIENTS,
        },
        Threading::{
            CreateEventW, GetCurrentProcess, OpenProcessToken, ResetEvent, WaitForSingleObject,
        },
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
    },
};

pub(crate) struct Pipe {
    handle: OwnedHandle,
    event: OwnedHandle,
}

fn user_acl() -> io::Result<Vec<u8>> {
    #[repr(C)]
    struct User {
        token: TOKEN_USER,
        sid: [u8; SECURITY_MAX_SID_SIZE as usize],
    }
    let mut user = User {
        token: TOKEN_USER::default(),
        sid: [0; SECURITY_MAX_SID_SIZE as usize],
    };
    let mut token = null_mut();
    let mut size = 0;
    let mut sid = null_mut();
    // TokenUser writes the SID after TOKEN_USER in the same aligned allocation.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle::from_raw_handle(token);
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            std::ptr::from_mut(&mut user).cast(),
            size_of::<User>() as u32,
            &mut size,
        ) == 0
            || ConvertSidToStringSidA(user.token.User.Sid, &mut sid) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let text = CStr::from_ptr(sid.cast()).to_string_lossy();
        let acl = format!("D:P(A;;GA;;;{text})\0").into_bytes();
        LocalFree(sid.cast());
        Ok(acl)
    }
}

impl Pipe {
    pub fn bind(name: &str) -> io::Result<Self> {
        let path: Vec<u16> = format!(r"\\.\pipe\{name}")
            .encode_utf16()
            .chain([0])
            .collect();
        let acl = user_acl()?;
        let mut attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            ..Default::default()
        };
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorA(
                acl.as_ptr(),
                SDDL_REVISION_1,
                &mut attrs.lpSecurityDescriptor,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let raw = CreateNamedPipeW(
                path.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65536,
                65536,
                0,
                &attrs,
            );
            let handle = if raw == INVALID_HANDLE_VALUE {
                Err(io::Error::last_os_error())
            } else {
                Ok(OwnedHandle::from_raw_handle(raw))
            };
            LocalFree(attrs.lpSecurityDescriptor);
            let handle = handle?;
            let event = CreateEventW(null(), 1, 0, null());
            if event.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                handle,
                event: OwnedHandle::from_raw_handle(event),
            })
        }
    }

    pub fn accept(&self, receiver: &Receiver) -> io::Result<()> {
        let mut client = Client {
            pipe: self,
            receiver,
        };
        let result = client
            .run(None, |handle, operation| unsafe {
                ConnectNamedPipe(handle, operation)
            })
            .and_then(|_| receiver.serve(&mut client));
        unsafe {
            DisconnectNamedPipe(self.handle.as_raw_handle());
        }
        result
    }
}

struct Client<'a> {
    pipe: &'a Pipe,
    receiver: &'a Receiver,
}

impl Client<'_> {
    // Each pipe has one outstanding operation. On timeout or shutdown, wait for
    // cancellation to finish before releasing the buffer and OVERLAPPED.
    fn run(
        &self,
        deadline: Option<Instant>,
        start: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> io::Result<usize> {
        let handle = self.pipe.handle.as_raw_handle();
        let event = self.pipe.event.as_raw_handle();
        let mut op = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut transferred = 0;
        unsafe {
            ResetEvent(event);
            if start(handle, &mut op) == 0 {
                let error = io::Error::last_os_error();
                match error.raw_os_error().map(|v| v as u32) {
                    Some(ERROR_PIPE_CONNECTED) if deadline.is_none() => return Ok(0),
                    Some(ERROR_IO_PENDING) => {}
                    _ => return Err(error),
                }
                loop {
                    let wait = deadline.map_or(POLL, |at| {
                        at.saturating_duration_since(Instant::now()).min(POLL)
                    });
                    let error = if self.receiver.stopped() {
                        io::ErrorKind::Interrupted.into()
                    } else if wait.is_zero() {
                        io::Error::new(io::ErrorKind::TimedOut, tr!(input_pipe_read_timed_out))
                    } else {
                        match WaitForSingleObject(event, wait.as_millis().max(1) as u32) {
                            WAIT_OBJECT_0 => break,
                            WAIT_TIMEOUT => continue,
                            _ => io::Error::last_os_error(),
                        }
                    };
                    CancelIoEx(handle, &op);
                    // A read can finish between the wait and cancellation.
                    // Preserve those bytes when polling an MPEG-TS stream.
                    if GetOverlappedResult(handle, &op, &mut transferred, 1) != 0 {
                        return Ok(transferred as usize);
                    }
                    return Err(error);
                }
            }
            if GetOverlappedResult(handle, &op, &mut transferred, 0) == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(transferred as usize)
    }
}

impl Connection for Client<'_> {
    fn greet(&mut self, greeting: &[u8]) -> io::Result<()> {
        let deadline = Instant::now() + self.receiver.timeout;
        let sent = self.run(Some(deadline), |h, op| unsafe {
            WriteFile(h, greeting.as_ptr(), greeting.len() as u32, null_mut(), op)
        })?;
        if sent != greeting.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }
    fn receive(&mut self, bytes: &mut [u8], deadline: Instant) -> io::Result<usize> {
        match self.run(Some(deadline), |h, op| unsafe {
            ReadFile(h, bytes.as_mut_ptr(), bytes.len() as u32, null_mut(), op)
        }) {
            Err(error) if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
            result => result,
        }
    }
}
