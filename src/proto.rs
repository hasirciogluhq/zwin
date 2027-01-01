//! Wire format shared by the CLI and the server: frames of kind (u8), length (u32 LE), payload.
//! A connection starts with HELLO, which the server answers with OK, then one request.

use std::fs::{self, File};
use std::io::{self, Error, ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};

pub const HELLO: u8 = b'H'; // the token
pub const TOKEN: u8 = b'T'; // the same without an answer, as in version 0.1
pub const PING: u8 = b'?'; // the reply is "zwin <version>"; version 0.1 says "ok"
/// NUL-separated arguments. Kept as in version 0.1, so that update-guest works with every older server.
pub const RUN_DETACHED: u8 = b'D';
pub const EXEC: u8 = b'X'; // a `Request`; STDIN frames may follow
pub const STDIN: u8 = b'i';
pub const STDIN_END: u8 = b'j';
pub const LIST: u8 = b'L'; // the reply has a line per process: pid, parent pid, name
pub const KILL: u8 = b'K'; // NUL-separated names or pids
pub const REMOVE: u8 = b'U'; // NUL-separated paths; folders too
pub const REMOVE_FILE: u8 = b'u'; // the same, but refuses folders
pub const GROW: u8 = b'W'; // let C: use its whole disk
pub const PUSH: u8 = b'P'; // destination path, then a tree
pub const PUSH_NEW: u8 = b'N'; // the same, but refuses to replace something
pub const PULL: u8 = b'G'; // source path; the reply is a tree
pub const DIR: u8 = b'd'; // tree: folder, relative path
pub const FILE: u8 = b'f'; // tree: file, relative path; its DATA frames follow
pub const DATA: u8 = b'b';
pub const END: u8 = b'z'; // tree finished
pub const STDOUT: u8 = b'o';
pub const STDERR: u8 = b'x';
pub const EXIT: u8 = b'c'; // u32 LE exit code
pub const OK: u8 = b'k'; // finished, message
pub const ERROR: u8 = b'E'; // failed, message

pub const WRONG_TOKEN: &str = "wrong token";

const MAX_FRAME: usize = 1 << 20;

/// Folder in Windows for everything zwin copies there by itself.
pub const GUEST_DIR: &str = "C:\\zwin";

/// What an EXEC request runs. On the wire: NUL-separated `key=value` fields.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    /// The program and its arguments, or one whole command line when `line` is set.
    pub args: Vec<String>,
    pub line: bool,
    pub cwd: Option<String>,
    /// NAME=VALUE
    pub env: Vec<String>,
    pub timeout_ms: Option<u64>,
    pub detach: bool,
    pub stdin: bool,
    /// Paths to remove when the program has ended. What it left running is ended first.
    pub cleanup: Vec<String>,
}

impl Request {
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut fields: Vec<String> = Vec::new();
        fields.extend(self.args.iter().map(|a| format!("arg={a}")));
        fields.extend(self.env.iter().map(|e| format!("env={e}")));
        fields.extend(self.cleanup.iter().map(|p| format!("cleanup={p}")));
        fields.extend(self.cwd.iter().map(|d| format!("cwd={d}")));
        fields.extend(self.timeout_ms.iter().map(|t| format!("timeout={t}")));
        for (name, on) in [("line", self.line), ("detach", self.detach), ("stdin", self.stdin)] {
            if on {
                fields.push(format!("{name}=1"));
            }
        }
        let bytes = fields.join("\0").into_bytes();
        if bytes.len() > MAX_FRAME {
            return Err(Error::other("the command line is too long"));
        }
        Ok(bytes)
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn decode(payload: Vec<u8>) -> io::Result<Self> {
        let invalid = |what: &str| Error::new(ErrorKind::InvalidData, format!("invalid request: {what}"));
        let mut request = Self::default();
        for field in text(payload).split('\0') {
            let (key, value) = field.split_once('=').ok_or_else(|| invalid(field))?;
            let value = value.to_owned();
            match key {
                "arg" => request.args.push(value),
                "env" => request.env.push(value),
                "cleanup" => request.cleanup.push(value),
                "cwd" => request.cwd = Some(value),
                "timeout" => request.timeout_ms = Some(value.parse().map_err(|_| invalid(field))?),
                "line" => request.line = true,
                "detach" => request.detach = true,
                "stdin" => request.stdin = true,
                _ => return Err(invalid(field)),
            }
        }
        if request.args.is_empty() {
            return Err(invalid("no program"));
        }
        Ok(request)
    }
}

pub fn send(w: &mut impl Write, kind: u8, payload: &[u8]) -> io::Result<()> {
    let mut head = [kind, 0, 0, 0, 0];
    head[1..].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    w.write_all(&head)?;
    w.write_all(payload)
}

pub fn recv(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut head = [0; 5];
    r.read_exact(&mut head)?;
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > MAX_FRAME {
        return Err(Error::new(ErrorKind::InvalidData, "frame too large"));
    }
    let mut payload = vec![0; len];
    r.read_exact(&mut payload)?;
    Ok((head[0], payload))
}

pub fn text(payload: Vec<u8>) -> String {
    String::from_utf8_lossy(&payload).into_owned()
}

/// Names the path in the error, which `io::Error` does not do.
pub fn at<T>(path: &Path, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|e| Error::new(e.kind(), format!("{}: {e}", path.display())))
}

pub fn base_name(path: &Path) -> io::Result<String> {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| Error::other(format!("{}: has no file name", path.display())))
}

/// Like `cp`: an existing folder, or a path that ends with a separator, receives `name` inside it.
pub fn target(dst: &str, name: &str) -> PathBuf {
    let path = Path::new(dst);
    if path.is_dir() || dst.ends_with(std::path::is_separator) {
        path.join(name)
    } else {
        path.to_path_buf()
    }
}

/// Sends a file or folder. Relative paths start with the name of `src`.
pub fn send_tree(w: &mut impl Write, src: &Path) -> io::Result<()> {
    send_entry(w, src, &base_name(src)?)?;
    send(w, END, b"")
}

fn send_entry(w: &mut impl Write, path: &Path, rel: &str) -> io::Result<()> {
    if at(path, fs::metadata(path))?.is_dir() {
        send(w, DIR, rel.as_bytes())?;
        for entry in at(path, fs::read_dir(path))? {
            let entry = entry?;
            let name = entry.file_name();
            // Links inside a folder could point back up and never end.
            if !entry.file_type()?.is_symlink() {
                send_entry(w, &entry.path(), &format!("{rel}/{}", name.to_string_lossy()))?;
            }
        }
        return Ok(());
    }
    let mut file = at(path, File::open(path))?;
    send(w, FILE, rel.as_bytes())?;
    let mut buf = vec![0; 256 << 10];
    loop {
        let n = at(path, file.read(&mut buf))?;
        if n == 0 {
            return Ok(());
        }
        send(w, DATA, &buf[..n])?;
    }
}

/// Stores a tree at `dst` and returns the final path. Without `replace`, something that is there already is an error.
pub fn recv_tree(r: &mut impl Read, dst: &str, replace: bool) -> io::Result<PathBuf> {
    let mut root: Option<PathBuf> = None;
    let mut file: Option<(PathBuf, File)> = None;
    loop {
        let (kind, payload) = recv(r)?;
        match kind {
            DIR | FILE => {
                let rel = text(payload);
                let (top, rest) = rel.split_once('/').unwrap_or((&rel, ""));
                let safe = |p: &str| Path::new(p).components().all(|c| matches!(c, Component::Normal(_)));
                if top.is_empty() || !safe(top) || !safe(rest) {
                    return Err(Error::new(ErrorKind::InvalidData, format!("unsafe name {rel:?}")));
                }
                if root.is_none() {
                    let path = target(dst, top);
                    if !replace && path.symlink_metadata().is_ok() {
                        let message =
                            format!("{} exists already; use --persist to replace and keep it", path.display());
                        return Err(Error::new(ErrorKind::AlreadyExists, message));
                    }
                    root = Some(path);
                }
                let mut path = root.clone().unwrap_or_default();
                if !rest.is_empty() {
                    path.push(rest);
                }
                if kind == DIR {
                    at(&path, fs::create_dir_all(&path))?;
                    continue;
                }
                if let Some(parent) = path.parent() {
                    at(parent, fs::create_dir_all(parent))?;
                }
                let f = at(&path, File::create(&path))?;
                file = Some((path, f));
            }
            DATA => match &mut file {
                Some((path, f)) => at(path, f.write_all(&payload))?,
                None => return Err(Error::new(ErrorKind::InvalidData, "data without a file")),
            },
            END => return root.ok_or_else(|| Error::other("nothing was sent")),
            ERROR => return Err(Error::other(text(payload))),
            _ => return Err(Error::new(ErrorKind::InvalidData, "unexpected frame")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zwin-{name}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn requests_survive_the_wire() {
        let request = Request {
            args: vec!["C:\\a.exe".into(), "".into(), "k=v".into(), "line\nbreak ğ".into()],
            env: vec!["A=b=c".into()],
            cwd: Some("C:\\x".into()),
            timeout_ms: Some(1500),
            stdin: true,
            cleanup: vec!["C:\\x".into()],
            ..Default::default()
        };
        assert_eq!(Request::decode(request.encode().unwrap()).unwrap(), request);
        assert!(Request::decode(b"cwd=C:\\".to_vec()).is_err());
        assert!(Request::decode(b"nonsense".to_vec()).is_err());
    }

    #[test]
    fn frames_have_a_size_limit() {
        let mut wire = Vec::new();
        send(&mut wire, DATA, b"abc").unwrap();
        assert_eq!(recv(&mut &wire[..]).unwrap(), (DATA, b"abc".to_vec()));
        assert!(recv(&mut &[DATA, 0xff, 0xff, 0xff, 0xff][..]).is_err());
    }

    #[test]
    fn trees_are_copied() {
        let dir = temp("tree");
        fs::create_dir_all(dir.join("src/sub/empty")).unwrap();
        fs::write(dir.join("src/a.bin"), vec![7; 600_000]).unwrap();
        fs::write(dir.join("src/sub/b"), b"").unwrap();
        let mut wire = Vec::new();
        send_tree(&mut wire, &dir.join("src")).unwrap();
        let dst = dir.join("dst").display().to_string();
        let root = recv_tree(&mut &wire[..], &format!("{dst}/"), true).unwrap();
        assert_eq!(root, dir.join("dst/src"));
        assert_eq!(fs::read(root.join("a.bin")).unwrap(), vec![7; 600_000]);
        assert!(root.join("sub/empty").is_dir() && root.join("sub/b").is_file());
        let again = recv_tree(&mut &wire[..], &format!("{dst}/"), false).unwrap_err();
        assert_eq!(again.kind(), ErrorKind::AlreadyExists);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn names_cannot_leave_the_destination() {
        let dir = temp("unsafe");
        for name in ["../x", "a/../../x", "/etc/x", ".."] {
            let mut wire = Vec::new();
            send(&mut wire, FILE, name.as_bytes()).unwrap();
            send(&mut wire, END, b"").unwrap();
            assert!(recv_tree(&mut &wire[..], &dir.display().to_string(), true).is_err(), "{name}");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
