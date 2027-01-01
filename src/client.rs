//! Talks to `zwin serve` in Windows: running programs, copying files, processes.

use std::fs;
use std::io::{self, BufReader, BufWriter, Error, ErrorKind, IsTerminal, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::cli::{Exec, RunOptions};
use crate::paths::{is_drive_path, windows_line, windows_path};
use crate::proto::*;

const PATIENCE: Duration = Duration::from_secs(10);

pub struct Client {
    addr: String,
    token: String,
}

/// Result of a command whose output zwin reads itself.
pub struct Output {
    pub code: u32,
    pub text: String,
}

impl Client {
    pub fn new(addr: String, token: String) -> Self {
        Self { addr, token }
    }

    /// A server that the user named with --host.
    pub fn remote(host: &str) -> io::Result<Self> {
        let token = match (std::env::var("ZWIN_TOKEN"), std::env::var_os("ZWIN_TOKEN_FILE")) {
            (Ok(token), _) => token,
            (_, Some(path)) => at(Path::new(&path), fs::read_to_string(&path))?,
            _ => return Err(Error::other("--host needs the server's token in ZWIN_TOKEN or ZWIN_TOKEN_FILE")),
        };
        let addr = if host.contains(':') { host.to_owned() } else { format!("{host}:7777") };
        Ok(Self::new(addr, token.trim().to_owned()))
    }

    /// A connection that the server has answered on. QEMU takes connections before Windows does and resets some of
    /// them when many come at once. As no request was sent yet, trying again cannot run anything twice.
    fn connect(&self, patience: Duration) -> io::Result<TcpStream> {
        let began = Instant::now();
        loop {
            match self.connect_once() {
                Err(e) if was_dropped(&e) && began.elapsed() < patience => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                result => return result,
            }
        }
    }

    fn connect_once(&self) -> io::Result<TcpStream> {
        let stream = self.open(HELLO)?;
        stream.set_read_timeout(Some(Duration::from_secs(10))).map_err(dropped)?;
        let (kind, message) = recv(&mut &stream).map_err(lost)?;
        stream.set_read_timeout(None).map_err(dropped)?;
        if kind == OK {
            return Ok(stream);
        }
        // Version 0.1 does not know HELLO and gives the same answer to it as to a wrong token.
        let message = text(message);
        if message == WRONG_TOKEN {
            return self.open(TOKEN);
        }
        Err(refused(message))
    }

    fn open(&self, kind: u8) -> io::Result<TcpStream> {
        let named = |e: Error| Error::new(e.kind(), format!("no connection to Windows at {}: {e}", self.addr));
        let addr = self.addr.to_socket_addrs().map_err(named)?.next();
        let addr = addr.ok_or_else(|| Error::other(format!("{}: unknown address", self.addr)))?;
        let stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(named)?;
        stream.set_nodelay(true).map_err(|e| named(dropped(e)))?;
        send(&mut &stream, kind, self.token.as_bytes()).map_err(named)?;
        Ok(stream)
    }

    /// The version of the server.
    #[cfg_attr(windows, allow(dead_code))]
    pub fn ping(&self) -> io::Result<String> {
        let stream = self.connect(Duration::from_secs(1))?;
        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
        send(&mut &stream, PING, b"")?;
        let reply = finish(&stream)?;
        Ok(reply.strip_prefix("zwin ").unwrap_or("0.1.0").to_owned())
    }

    pub fn ask(&self, kind: u8, payload: &[u8]) -> io::Result<String> {
        let stream = self.connect(PATIENCE)?;
        send(&mut &stream, kind, payload)?;
        finish(&stream)
    }

    /// Runs a request and passes its output on. Returns the exit code.
    fn converse(&self, request: &Request, out: &mut dyn Write, err: &mut dyn Write) -> io::Result<u32> {
        let payload = request.encode()?;
        let stream = self.connect(PATIENCE)?;
        send(&mut &stream, EXEC, &payload)?;
        if request.stdin {
            forward_stdin(stream.try_clone()?);
        }
        let mut r = BufReader::new(&stream);
        loop {
            let (kind, payload) = recv(&mut r).map_err(lost)?;
            match kind {
                STDOUT => out.write_all(&payload).and_then(|()| out.flush())?,
                STDERR => err.write_all(&payload)?,
                EXIT => return Ok(payload.try_into().map(u32::from_le_bytes).unwrap_or(1)),
                OK => {
                    if !payload.is_empty() {
                        writeln!(out, "{}", text(payload))?;
                    }
                    return Ok(0);
                }
                _ => return Err(refused(text(payload))),
            }
        }
    }

    /// Runs a program with the terminal's input and output.
    fn attached(&self, request: &Request) -> io::Result<u8> {
        self.converse(request, &mut Stdout, &mut io::stderr()).map(exit_code)
    }

    /// Runs a program and keeps its output, standard error included.
    pub fn capture(&self, args: &[&str]) -> io::Result<Output> {
        let request = Request { args: args.iter().map(|a| (*a).to_owned()).collect(), ..Default::default() };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = self.converse(&request, &mut out, &mut err)?;
        out.extend(err);
        Ok(Output { code, text: text(out).replace('\r', "").trim().to_owned() })
    }

    /// Runs a program without input and shows its output.
    pub fn show(&self, args: Vec<String>) -> io::Result<u8> {
        self.attached(&Request { args, ..Default::default() })
    }

    pub fn run(&self, options: RunOptions, args: Vec<String>) -> io::Result<u8> {
        let mut request = request(&options);
        request.line = args.len() == 1 && args[0].contains(char::is_whitespace);
        request.args =
            if request.line { vec![windows_line(&args[0])] } else { args.iter().map(|a| windows_path(a)).collect() };
        self.attached(&request)
    }

    pub fn shell(&self, cwd: Option<String>) -> io::Result<u8> {
        let options = RunOptions { cwd, ..Default::default() };
        self.attached(&Request { args: vec!["cmd.exe".into()], ..request(&options) })
    }

    pub fn exec(&self, exec: Exec) -> io::Result<u8> {
        let (file, args) = exec.command.split_first().ok_or_else(|| Error::other("no program"))?;
        let file = PathBuf::from(file);
        let name = base_name(&file)?;
        if !at(&file, fs::metadata(&file))?.is_file() {
            return Err(Error::other(format!("{}: is a folder; name the program in it", file.display())));
        }
        check_program(&file)?;
        for path in &exec.with {
            if base_name(&full(path)?)?.eq_ignore_ascii_case(&name) {
                return Err(Error::other(format!("{}: has the same name as the program", path.display())));
            }
        }

        let temporary = exec.dir.is_none();
        let dir = match &exec.dir {
            Some(dir) => guest_path(dir).trim_end_matches('\\').to_owned(),
            None => temp_dir(),
        };
        // In a folder of the user, nothing that was there before may be replaced and then removed.
        let kind = if temporary || exec.persist { PUSH } else { PUSH_NEW };
        let mut copied = Vec::new();
        let sent = std::iter::once(&file).chain(&exec.with).try_for_each(|path| {
            copied.push(self.send_path(kind, path, &format!("{dir}\\"))?);
            Ok(())
        });
        let cleanup = match (exec.persist, temporary) {
            (true, _) => Vec::new(),
            (_, true) => vec![dir.clone()],
            _ => copied,
        };
        if let Err(e) = sent {
            self.remove(&cleanup, true).ok();
            return Err(e);
        }

        let mut request = request(&exec.options);
        request.cwd.get_or_insert_with(|| format!("{dir}\\"));
        request.args = vec![format!("{dir}\\{name}")];
        request.args.extend(args.iter().map(|a| windows_path(a)));
        if exec.fetch.is_empty() {
            request.cleanup = cleanup;
            let code = self.attached(&request);
            if exec.persist {
                eprintln!("zwin: kept in {dir}");
            }
            return code;
        }
        let code = self.attached(&request);
        let mut fetched = Ok(());
        if code.is_ok() {
            for path in &exec.fetch {
                let remote =
                    if is_drive_path(path) { guest_path(path) } else { format!("{dir}\\{}", path.replace('/', "\\")) };
                if let Err(e) = self.pull(&remote, ".") {
                    fetched = Err(e);
                }
            }
        }
        if exec.persist {
            eprintln!("zwin: kept in {dir}");
        }
        self.remove(&cleanup, true)?;
        let code = code?;
        // The program's own failure says more than a missing result file.
        if code == 0 {
            fetched?;
        } else if let Err(e) = fetched {
            eprintln!("zwin: {e}");
        }
        Ok(code)
    }

    /// Copies a file or folder to Windows and returns where it is there.
    pub fn send_path(&self, kind: u8, local: &Path, remote: &str) -> io::Result<String> {
        let local = full(local)?;
        at(&local, fs::metadata(&local))?;
        let stream = self.connect(PATIENCE)?;
        let mut w = BufWriter::with_capacity(64 << 10, &stream);
        let sent = send(&mut w, kind, guest_path(remote).as_bytes())
            .and_then(|()| send_tree(&mut w, &local))
            .and_then(|()| w.flush());
        drop(w.into_parts());
        if let Err(e) = sent {
            // The server may have refused and closed; its reason is better than "broken pipe".
            if !was_dropped(&e) {
                return Err(e);
            }
        }
        finish(&stream)
    }

    pub fn push(&self, mut paths: Vec<String>) -> io::Result<u8> {
        let remote = if paths.len() > 1 { paths.pop().unwrap_or_default() } else { "C:/".to_owned() };
        if paths.len() > 1 && !remote.ends_with(['/', '\\']) {
            return Err(Error::other(format!("several files need a folder as destination: {remote}/")));
        }
        for path in &paths {
            println!("{}", self.send_path(PUSH, Path::new(path), &remote)?);
        }
        Ok(0)
    }

    pub fn pull(&self, remote: &str, local: &str) -> io::Result<()> {
        let stream = self.connect(PATIENCE)?;
        send(&mut &stream, PULL, guest_path(remote).as_bytes())?;
        println!("{}", recv_tree(&mut BufReader::new(&stream), local, true)?.display());
        Ok(())
    }

    pub fn remove(&self, paths: &[String], folders: bool) -> io::Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let paths: Vec<String> = paths.iter().map(|p| guest_path(p)).collect();
        self.ask(if folders { REMOVE } else { REMOVE_FILE }, paths.join("\0").as_bytes()).map(|_| ())
    }

    /// Downloads on this computer, as the VM has no network, and copies the file to Windows.
    pub fn download(&self, url: &str, remote: &str, sha256: Option<&str>) -> io::Result<u8> {
        if !url.starts_with("https://") && !url.starts_with("http://") {
            return Err(Error::other(format!("{url}: not an http or https address")));
        }
        let dir = std::env::temp_dir().join(format!("zwin-{}", unique()));
        at(&dir, fs::create_dir(&dir))?;
        let result = self.download_in(&dir, url, remote, sha256);
        fs::remove_dir_all(&dir).ok();
        result
    }

    fn download_in(&self, dir: &Path, url: &str, remote: &str, sha256: Option<&str>) -> io::Result<u8> {
        let status = Command::new("curl")
            .args(["--fail", "--location", "--proto", "=http,https", "--retry", "3", "--progress-bar"])
            .args(["--remote-name", "--remote-header-name", "--", url])
            .current_dir(dir)
            .status()
            .map_err(|e| Error::new(e.kind(), format!("curl: {e}")))?;
        let file = match fs::read_dir(dir)?.next() {
            Some(entry) if status.success() => entry?.path(),
            _ => return Err(Error::other(format!("{url}: download failed"))),
        };
        if let Some(expected) = sha256 {
            let actual = sha256_of(&file)?;
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(Error::other(format!("{url}: SHA-256 is {actual}, expected {expected}")));
            }
        }
        println!("{}", self.send_path(PUSH, &file, remote)?);
        Ok(0)
    }

    pub fn processes(&self, filter: Option<&str>) -> io::Result<u8> {
        let filter = filter.unwrap_or_default().to_lowercase();
        let mut out = Stdout;
        writeln!(out, "{:>6} {:>6}  NAME", "PID", "PARENT")?;
        for line in self.ask(LIST, b"")?.lines() {
            if let [pid, parent, name] = line.splitn(3, '\t').collect::<Vec<_>>()[..] {
                if name.to_lowercase().contains(&filter) {
                    writeln!(out, "{pid:>6} {parent:>6}  {name}")?;
                }
            }
        }
        Ok(0)
    }

    pub fn kill(&self, targets: &[String]) -> io::Result<u8> {
        println!("{}", self.ask(KILL, targets.join("\0").as_bytes())?);
        Ok(0)
    }
}

/// Standard output whose reader may go away (zwin run ... | head): that ends zwin quietly, and with it the program.
struct Stdout;

impl Write for Stdout {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        quiet_end(io::stdout().write(buf))
    }

    fn flush(&mut self) -> io::Result<()> {
        quiet_end(io::stdout().flush())
    }
}

fn quiet_end<T>(result: io::Result<T>) -> io::Result<T> {
    if result.as_ref().is_err_and(|e| e.kind() == ErrorKind::BrokenPipe) {
        std::process::exit(141); // what a shell reports for SIGPIPE
    }
    result
}

fn request(options: &RunOptions) -> Request {
    Request {
        cwd: options.cwd.as_deref().map(guest_path),
        env: options.env.clone(),
        timeout_ms: options.timeout.map(|t| t.as_millis() as u64),
        detach: options.detach,
        stdin: !options.detach && !options.no_stdin && stdin_is_ours(),
        ..Default::default()
    }
}

/// A job in the background must not read the terminal: the system would stop it.
fn stdin_is_ours() -> bool {
    #[cfg(unix)]
    if io::stdin().is_terminal() {
        // SAFETY: both calls only read the state of this process.
        return unsafe { libc::tcgetpgrp(0) == libc::getpgrp() };
    }
    true
}

fn forward_stdin(stream: TcpStream) {
    std::thread::spawn(move || {
        let terminal = io::stdin().is_terminal();
        let mut buf = vec![0; 64 << 10];
        while let Ok(n @ 1..) = io::stdin().read(&mut buf) {
            // A terminal ends lines with \n, Windows programs expect \r\n. Files and pipes stay as they are.
            let typed = terminal && cfg!(unix);
            let data =
                if typed { text(buf[..n].to_vec()).replace('\n', "\r\n").into_bytes() } else { buf[..n].to_vec() };
            if send(&mut &stream, STDIN, &data).is_err() {
                return;
            }
        }
        send(&mut &stream, STDIN_END, b"").ok();
    });
}

fn finish(stream: &TcpStream) -> io::Result<String> {
    match recv(&mut &*stream).map_err(lost)? {
        (OK, message) => Ok(text(message)),
        (_, message) => Err(refused(text(message))),
    }
}

/// macOS says "invalid argument" when an option is set on a connection that the other side has closed.
fn dropped(e: Error) -> Error {
    Error::new(ErrorKind::ConnectionReset, e)
}

fn was_dropped(e: &Error) -> bool {
    use ErrorKind::*;
    matches!(e.kind(), ConnectionReset | ConnectionAborted | BrokenPipe | UnexpectedEof)
}

fn lost(e: Error) -> Error {
    Error::new(e.kind(), format!("connection to Windows lost: {e}"))
}

fn refused(message: String) -> Error {
    if message == "unknown request" {
        return Error::other("the server in Windows is older than this zwin; run: zwin update-guest");
    }
    Error::other(message)
}

fn exit_code(code: u32) -> u8 {
    u8::try_from(code).unwrap_or_else(|_| {
        eprintln!("zwin: exit code 0x{code:08X}{}", meaning(code));
        1
    })
}

fn meaning(code: u32) -> &'static str {
    match code {
        0xC000_0005 => " (access violation)",
        0xC000_001D => " (illegal instruction)",
        0xC000_0135 => " (a DLL was not found; send it along with: zwin exec --with FILE)",
        0xC000_0139 => " (a DLL lacks a function the program needs)",
        0xC000_0142 => " (a DLL failed to start)",
        0xC000_00FD => " (stack overflow)",
        0xC000_0409 => " (the program aborted itself)",
        0xC000_013A => " (ended by Ctrl-C)",
        _ => "",
    }
}

/// A full path in Windows; what has no drive is below C:\.
pub fn guest_path(path: &str) -> String {
    let path = path.replace('/', "\\");
    if is_drive_path(&path) || path.starts_with("\\\\") {
        path
    } else if path.len() == 2 && path.ends_with(':') {
        format!("{path}\\")
    } else {
        format!("C:\\{}", path.trim_start_matches('\\'))
    }
}

/// `.` and `..` have no name of their own; other paths keep theirs, also when they are links.
fn full(path: &Path) -> io::Result<PathBuf> {
    if path.file_name().is_some() {
        Ok(path.to_path_buf())
    } else {
        at(path, fs::canonicalize(path))
    }
}

fn check_program(path: &Path) -> io::Result<()> {
    let is_exe = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"));
    let mut magic = Vec::new();
    at(path, fs::File::open(path))?.take(2).read_to_end(&mut magic)?;
    if is_exe && magic != b"MZ" {
        return Err(Error::other(format!("{}: is not a Windows program", path.display())));
    }
    if !is_exe && path.extension().is_none() {
        return Err(Error::other(format!("{}: Windows needs a name with .exe, .cmd or .bat", path.display())));
    }
    Ok(())
}

/// A name no other zwin uses at the same time.
pub fn unique() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    format!("{:x}-{:x}", now.as_nanos(), std::process::id())
}

pub fn temp_dir() -> String {
    format!("{GUEST_DIR}\\tmp\\{}", unique())
}

fn sha256_of(file: &Path) -> io::Result<String> {
    for (program, args) in [("shasum", &["-a", "256"][..]), ("sha256sum", &[])] {
        if let Ok(out) = Command::new(program).args(args).arg(file).output() {
            if let Some(sum) = text(out.stdout).split_whitespace().next().filter(|_| out.status.success()) {
                return Ok(sum.trim_start_matches('\\').to_owned());
            }
        }
    }
    Err(Error::other("no shasum or sha256sum to check the file with"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_paths_are_absolute() {
        for (given, expected) in [
            ("C:/a/b", r"C:\a\b"),
            ("D:", r"D:\"),
            ("work/x", r"C:\work\x"),
            ("/work", r"C:\work"),
            ("//server/share", r"\\server\share"),
        ] {
            assert_eq!(guest_path(given), expected);
        }
    }

    #[test]
    fn large_exit_codes_are_failures() {
        assert_eq!(exit_code(0), 0);
        assert_eq!(exit_code(255), 255);
        assert_eq!(exit_code(256), 1);
        assert_eq!(exit_code(0xC000_0005), 1);
    }
}
