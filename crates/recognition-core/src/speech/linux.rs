//! Local Speech Dispatcher SSIP. A private Unix socket lets us cancel only
//! our own message, with no daemon launch or network fallback.
use std::{
    io::{self, BufRead, BufReader, ErrorKind, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

struct Connection(BufReader<UnixStream>);

impl Connection {
    fn open() -> io::Result<Self> {
        let path = match std::env::var("SPEECHD_ADDRESS") {
            Ok(address) => PathBuf::from(
                address
                    .strip_prefix("unix_socket:")
                    .ok_or(ErrorKind::Unsupported)?,
            ),
            Err(_) => directories::BaseDirs::new()
                .and_then(|dirs| {
                    dirs.runtime_dir()
                        .map(|p| p.join("speech-dispatcher/speechd.sock"))
                })
                .ok_or(ErrorKind::NotFound)?,
        };
        let stream = UnixStream::connect(path)?;
        stream.set_read_timeout(Some(Duration::from_secs(1)))?;
        stream.set_write_timeout(Some(Duration::from_secs(1)))?;
        let mut conn = Self(BufReader::new(stream));
        conn.command("SET SELF CLIENT_NAME local:RitsukageCapture:speech")?;
        Ok(conn)
    }

    fn command(&mut self, cmd: &str) -> io::Result<Vec<String>> {
        write!(self.0.get_mut(), "{cmd}\r\n")?;
        let mut values = Vec::new();
        loop {
            let mut line = String::new();
            self.0.read_line(&mut line)?;
            if !line.starts_with('2') {
                return Err(ErrorKind::InvalidData.into());
            }
            match line.as_bytes().get(3) {
                Some(b'-') => values.push(line[4..].trim_end().into()),
                Some(b' ') => return Ok(values),
                _ => return Err(ErrorKind::InvalidData.into()),
            }
        }
    }

    fn speak(&mut self, language: &str, text: &str, cancel: &AtomicBool) -> io::Result<()> {
        if !language.is_empty() {
            self.command(&format!("SET SELF LANGUAGE {language}"))?;
        }
        self.command("SET SELF SSML_MODE off")?;
        self.command("SET SELF PRIORITY TEXT")?;
        self.command("SET SELF NOTIFICATION END on")?;
        self.command("SET SELF NOTIFICATION CANCEL on")?;
        let mut body = String::with_capacity(text.len());
        for line in text.lines() {
            // A leading dot is escaped in the SSIP data block.
            if line.starts_with('.') {
                body.push('.');
            }
            body.push_str(&line.replace(['\r', '\0'], " "));
            body.push_str("\r\n");
        }
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        self.command("SPEAK")?;
        body.push('.');
        self.command(&body)?;
        self.0
            .get_mut()
            .set_read_timeout(Some(Duration::from_millis(30)))?;
        let mut line = Vec::new();
        while !cancel.load(Ordering::Acquire) {
            match self.0.read_until(b'\n', &mut line) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(_) if line.starts_with(b"702 ") || line.starts_with(b"703 ") => return Ok(()),
                Ok(_) => line.clear(),
                Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {}
                Err(e) => return Err(e),
            }
        }
        self.0.get_mut().write_all(b"CANCEL SELF\r\n")
    }
}

pub(super) struct Engine(Vec<String>);

impl Engine {
    pub(super) fn open() -> Option<Self> {
        let mut conn = Connection::open().ok()?;
        let mut tags = vec![String::new()];
        for voice in conn.command("LIST SYNTHESIS_VOICES").ok()? {
            if let Some(tag) = voice.split('\t').nth(1) {
                if !tag.is_empty()
                    && tag
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                {
                    tags.push(tag.replace('_', "-"));
                }
            }
        }
        (tags.len() > 1).then_some(Self(tags))
    }

    pub(super) fn languages(&self) -> Vec<String> {
        self.0.clone()
    }

    pub(super) fn play(&mut self, voice: usize, text: &str, cancel: &AtomicBool) -> bool {
        Connection::open()
            .and_then(|mut conn| conn.speak(&self.0[voice], text, cancel))
            .is_ok()
    }
}
