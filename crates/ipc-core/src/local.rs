use ritsukage_locale::tr;
use serde_json::Value;
#[cfg(unix)]
use std::os::unix::net::{UnixListener, UnixStream};
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Duration,
};
#[cfg(windows)]
use uds_windows::{UnixListener, UnixStream};

pub struct Request {
    pub args: Vec<String>,
    pub reply: Sender<Value>,
}

fn line(stream: &mut UnixStream) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    BufReader::new(stream.take(super::MAX_MESSAGE_BYTES as u64 + 1))
        .read_until(b'\n', &mut bytes)?;
    if bytes.pop() != Some(b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            tr!(ipc_command_incomplete),
        ));
    }
    Ok(bytes)
}
fn send(stream: &mut UnixStream, value: impl serde::Serialize) -> io::Result<()> {
    let mut data = serde_json::to_vec(&value)?;
    data.push(b'\n');
    stream.write_all(&data)
}
pub fn connect(dir: &Path) -> io::Result<Client> {
    UnixStream::connect(dir.join("control.sock")).map(Client)
}
pub struct Client(UnixStream);
impl Client {
    pub fn call(mut self, args: &[String]) -> io::Result<Value> {
        send(&mut self.0, args)?;
        Ok(serde_json::from_slice(&line(&mut self.0)?)?)
    }
}

/// The OS releases the lease even if a capture process crashes.
pub fn acquire(dir: &Path, name: &str) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(name))?;
    file.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => {
            io::Error::new(io::ErrorKind::WouldBlock, tr!(capture_source_in_use))
        }
        std::fs::TryLockError::Error(e) => e,
    })?;
    Ok(file)
}

type Wake = std::sync::Arc<std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>>;
pub struct Server {
    wake: Wake,
    pub inbox: Receiver<Request>,
    _lease: File,
    socket: PathBuf,
}
impl Server {
    pub fn set_waker(&self, notify: impl Fn() + Send + Sync + 'static) {
        let _ = self.wake.set(Box::new(notify));
    }
    pub fn listen(dir: &Path) -> io::Result<Self> {
        let lease = acquire(dir, "app.lock")?;
        let socket = dir.join("control.sock");
        if socket.exists() {
            fs::remove_file(&socket)?;
        }
        let listener = UnixListener::bind(&socket)?;
        let (tx, inbox) = mpsc::sync_channel(16);
        let wake = Wake::default();
        let wakeup = wake.clone();
        thread::Builder::new()
            .name("local-commands".into())
            .spawn(move || {
                for mut stream in listener.incoming().flatten() {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                    let Ok(bytes) = line(&mut stream) else {
                        continue;
                    };
                    let Ok(args) = serde_json::from_slice::<Vec<String>>(&bytes) else {
                        continue;
                    };
                    let (reply, response) = mpsc::channel();
                    if tx.send(Request { args, reply }).is_err() {
                        break;
                    }
                    if let Some(notify) = wakeup.get() {
                        notify();
                    }
                    // Long-running commands must not block stop/status on the same socket.
                    thread::spawn(move || {
                        if let Ok(value) = response.recv() {
                            let _ = send(&mut stream, value);
                        }
                    });
                }
            })?;
        Ok(Self {
            wake,
            inbox,
            _lease: lease,
            socket,
        })
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
    }
}
