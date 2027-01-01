use super::{hub, name_error, valid_name, wire::Receiver, POLL};
use ritsukage_locale::tr;
use std::{
    io,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener},
    sync::atomic::{AtomicU64, Ordering},
    thread,
};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix::Pipe;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows::Pipe;

pub(super) enum Server {
    Tcp(TcpListener),
    Pipe(Pipe),
}

fn address(endpoint: &str) -> io::Result<SocketAddr> {
    let text = endpoint.trim();
    let port = text.strip_prefix("localhost:").unwrap_or(text);
    if let Ok(number) = port.parse::<u16>() {
        return Ok(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), number));
    }
    text.parse::<SocketAddr>()
        .ok()
        .filter(|addr| addr.ip().is_loopback())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, tr!(input_tcp_loopback_only)))
}

pub(super) fn bind(kind: &str, endpoint: Option<&str>) -> io::Result<(Server, String)> {
    if kind == "tcp" {
        let listener = TcpListener::bind(address(endpoint.unwrap_or("127.0.0.1:0"))?)?;
        listener.set_nonblocking(true)?;
        let endpoint = listener.local_addr()?.to_string();
        return Ok((Server::Tcp(listener), endpoint));
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let name = match endpoint {
        Some(name) if valid_name(name) => name.to_owned(),
        Some(_) => return Err(io::Error::new(io::ErrorKind::InvalidInput, name_error())),
        None => format!(
            "rginput-{:x}-{:x}-{:x}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ),
    };
    Ok((Server::Pipe(Pipe::bind(&name)?), name))
}

impl Server {
    pub fn run(self, receiver: Receiver) {
        while !receiver.stopped() {
            match self.accept(&receiver) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    thread::park_timeout(POLL)
                }
                Err(error) => {
                    hub::disconnected(&receiver.name, Some(error.to_string()));
                    thread::park_timeout(POLL);
                }
                Ok(()) => hub::disconnected(&receiver.name, None),
            }
        }
    }

    fn accept(&self, receiver: &Receiver) -> io::Result<()> {
        match self {
            Self::Tcp(socket) => {
                let (mut stream, _) = socket.accept()?;
                stream.set_nonblocking(false)?;
                stream.set_nodelay(true)?;
                stream.set_read_timeout(Some(POLL))?;
                stream.set_write_timeout(Some(receiver.timeout.min(POLL)))?;
                receiver.serve(&mut stream)
            }
            Self::Pipe(pipe) => pipe.accept(receiver),
        }
    }
}
