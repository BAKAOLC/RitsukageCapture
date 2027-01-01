use super::{Receiver, POLL};
use ritsukage_locale::tr;
use std::{
    fs, io,
    os::unix::{
        fs::PermissionsExt,
        io::AsRawFd,
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
};

pub(crate) struct Pipe {
    socket: UnixListener,
    path: PathBuf,
}

impl Pipe {
    pub fn bind(name: &str) -> io::Result<Self> {
        // .NET NamedPipeClientStream resolves a relative pipe name this way.
        let path = std::env::temp_dir().join(format!("CoreFxPipe_{name}"));
        let socket = UnixListener::bind(&path)?;
        let server = Self { socket, path };
        fs::set_permissions(&server.path, fs::Permissions::from_mode(0o600))?;
        server.socket.set_nonblocking(true)?;
        Ok(server)
    }

    pub fn accept(&self, receiver: &Receiver) -> io::Result<()> {
        let (mut stream, _) = self.socket.accept()?;
        if peer_uid(&stream)? != unsafe { libc::geteuid() } {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr!(input_pipe_current_user_only),
            ));
        }
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(POLL))?;
        stream.set_write_timeout(Some(POLL))?;
        receiver.serve(&mut stream)
    }
}

impl Drop for Pipe {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(target_os = "linux")]
fn peer_uid(stream: &UnixStream) -> io::Result<libc::uid_t> {
    let mut cred = std::mem::MaybeUninit::<libc::ucred>::uninit();
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SO_PEERCRED fills a ucred for the connected peer, even if it disconnects.
    unsafe {
        if libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            cred.as_mut_ptr().cast(),
            &mut len,
        ) != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(cred.assume_init().uid)
    }
}

#[cfg(not(target_os = "linux"))]
fn peer_uid(stream: &UnixStream) -> io::Result<libc::uid_t> {
    let mut uid = 0;
    let mut gid = 0;
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &mut uid, &mut gid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(uid)
}
