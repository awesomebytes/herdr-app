//! A loopback origin with a fresh capability per view. Open through the
//! directory handle even after checking names, so a rename cannot escape it.
use anyhow::{Result, ensure};
use cap_std::{ambient_authority, fs::Dir};
use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{Arc, Weak},
    time::Duration,
};

pub(super) struct Local {
    base: url::Url,
    _lease: Arc<()>,
}

impl Local {
    pub fn start(path: &Path) -> Result<Self> {
        ensure!(path.is_absolute(), "Web root must be absolute");
        let dir = Arc::new(Dir::open_ambient_dir(path, ambient_authority())?);
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let token = format!("/{}/", uuid::Uuid::new_v4().simple());
        let base = url::Url::parse(&format!("http://{addr}{token}"))?;
        let lease = Arc::new(());
        let weak = Arc::downgrade(&lease);
        listener.set_nonblocking(true)?;
        std::thread::spawn(move || {
            while Weak::strong_count(&weak) != 0 {
                match listener.accept() {
                    Ok((stream, _)) if Arc::strong_count(&dir) <= 16 => {
                        let (dir, token) = (dir.clone(), token.clone());
                        std::thread::spawn(move || {
                            let _ = serve(stream, &dir, &addr.to_string(), &token);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(15))
                    }
                    Err(_) => break,
                    _ => {}
                }
            }
        });
        Ok(Self {
            base,
            _lease: lease,
        })
    }

    pub fn resolve(&self, input: &str) -> Result<String> {
        let path = if input.is_empty() {
            "index.html"
        } else {
            input
        };
        let url = self.base.join(path)?;
        ensure!(
            url.as_str().starts_with(self.base.as_str()),
            "Outside web root"
        );
        Ok(url.into())
    }
}

fn relative(raw: &str) -> Result<String> {
    let bytes = raw.as_bytes();
    for (index, &byte) in bytes.iter().enumerate() {
        if byte == b'%' {
            ensure!(
                bytes
                    .get(index + 1..index + 3)
                    .is_some_and(|s| s.iter().all(u8::is_ascii_hexdigit)),
                "Invalid escape"
            );
        }
    }
    let mut path = String::new();
    for part in raw.split('/') {
        let part = percent_encoding::percent_decode_str(part).decode_utf8()?;
        ensure!(
            !matches!(&*part, "." | "..") && !part.contains(['/', '\\', '\0']),
            "Invalid path"
        );
        if !part.is_empty() {
            if !path.is_empty() {
                path.push('/');
            }
            path.push_str(&part);
        }
    }
    if raw.ends_with('/') || path.is_empty() {
        if !path.is_empty() {
            path.push('/');
        }
        path.push_str("index.html");
    }
    Ok(path)
}

fn serve(mut stream: TcpStream, dir: &Dir, host: &str, token: &str) -> Result<()> {
    use std::io::Read;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(15)))?;
    let mut input = BufReader::new((&stream).take(16384));
    let mut line = String::new();
    input.read_line(&mut line)?;
    let mut request = line.split_whitespace();
    let verb = request.next().unwrap_or("");
    let target = request.next().unwrap_or("").split('?').next().unwrap_or("");
    let mut valid = false;
    loop {
        let mut header = String::new();
        ensure!(input.read_line(&mut header)? > 0, "Incomplete request");
        if header == "\r\n" {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("host")
        {
            ensure!(!valid && value.trim() == host, "Invalid host");
            valid = true;
        }
    }
    let result = (|| -> Result<_> {
        ensure!(valid && matches!(verb, "GET" | "HEAD"), "Invalid request");
        let path = relative(
            target
                .strip_prefix(token)
                .ok_or_else(|| anyhow::anyhow!("Missing token"))?,
        )?;
        ensure!(dir.metadata(&path)?.is_file(), "Not a file");
        let file = dir.open(&path)?;
        let meta = file.metadata()?;
        ensure!(meta.is_file(), "Not a file");
        Ok((
            file,
            meta.len(),
            mime_guess::from_path(path).first_or_octet_stream(),
        ))
    })();
    if let Ok((mut file, size, mime)) = result {
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {size}\r\nReferrer-Policy: no-referrer\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n"
        )?;
        if verb == "GET" {
            std::io::copy(&mut file, &mut stream)?;
        }
    } else {
        stream.write_all(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )?;
    }
    Ok(())
}
