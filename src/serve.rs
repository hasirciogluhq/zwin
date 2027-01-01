//! The server side: `zwin serve` runs inside Windows.

use std::fs;
use std::io::{self, BufReader, BufWriter, Error, ErrorKind, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::cli::Serve;
use crate::paths::cmd_quote;
use crate::proto::*;
use crate::win;

pub fn serve(options: &Serve) -> io::Result<()> {
    let token = at(&options.token_file, fs::read_to_string(&options.token_file))?.trim().to_owned();
    if token.is_empty() {
        return Err(Error::other("empty token"));
    }
    win::use_utf8();
    let listener = TcpListener::bind((options.listen.as_str(), options.port))?;
    println!("zwin serve: {}", listener.local_addr()?);
    thread::spawn(remove_leftovers);
    for stream in listener.incoming() {
        let token = token.clone();
        thread::spawn(move || {
            if let Err(e) = stream.and_then(|s| handle(s, &token)) {
                eprintln!("zwin serve: {e}");
            }
        });
    }
    Ok(())
}

/// What an update or a Windows that was switched off left behind. Only the installed server owns these folders.
fn remove_leftovers() {
    let dir = Path::new(GUEST_DIR);
    if std::env::current_exe().is_ok_and(|exe| exe.parent() == Some(dir)) {
        for name in ["update", "tmp.old"] {
            remove_soon(&dir.join(name)).ok();
        }
    }
}

/// Takes the place of the server that started this program: ends it, copies this file over it and starts it again.
pub fn replace(options: &Serve) -> io::Result<()> {
    let me = std::process::id();
    let all = win::processes()?;
    let parent = all.iter().find(|p| p.pid == me).map(|p| p.parent);
    let old = all.iter().find(|p| Some(p.pid) == parent && p.name.eq_ignore_ascii_case("zwin.exe"));
    let old = old.ok_or_else(|| Error::other("replace-server must be started by a zwin server"))?;
    win::terminate(old.pid)?;

    let dir = Path::new(GUEST_DIR);
    let exe = dir.join("zwin.exe");
    let this = std::env::current_exe()?;
    // Programs cut off by the end of the old server leave their files; the folder in use from now on is a new one.
    fs::rename(dir.join("tmp"), dir.join("tmp.old")).ok();
    // The old file stays locked until the process is gone.
    let copied = retry(|| fs::copy(&this, &exe).map(|_| ()));
    // Even when the copy failed there must be a server again.
    let mut line = format!("start \"zwin serve\" /min \"{}\" serve", exe.display());
    line += &format!(" --listen {} --port {}", options.listen, options.port);
    line += &format!(" --token-file \"{}\"", options.token_file.display());
    shell(&line).current_dir(dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    at(&exe, copied)
}

/// Windows holds the file of a program a moment longer than the program lives.
fn retry(mut action: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let began = Instant::now();
    loop {
        match action() {
            Err(_) if began.elapsed() < Duration::from_secs(5) => thread::sleep(Duration::from_millis(50)),
            result => return result,
        }
    }
}

/// Takes the same time wherever the first difference is.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn handle(stream: TcpStream, token: &str) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let mut r = BufReader::new(stream.try_clone()?);
    let mut w = BufWriter::new(stream.try_clone()?);
    let (kind, given) = recv(&mut r)?;
    if !matches!(kind, HELLO | TOKEN) || !same(&given, token.as_bytes()) {
        send(&mut w, ERROR, WRONG_TOKEN.as_bytes())?;
        return close(w, r, &stream);
    }
    if kind == HELLO {
        send(&mut w, OK, b"")?;
        w.flush()?;
    }
    let (kind, payload) = recv(&mut r)?;
    let names = |payload| text(payload).split('\0').map(str::to_owned).collect::<Vec<_>>();
    let result = match kind {
        PING => Ok(format!("zwin {}", env!("CARGO_PKG_VERSION"))),
        EXEC | RUN_DETACHED => {
            let request = if kind == EXEC {
                match Request::decode(payload) {
                    Ok(request) => request,
                    Err(e) => {
                        send(&mut w, ERROR, e.to_string().as_bytes())?;
                        return close(w, r, &stream);
                    }
                }
            } else {
                Request { args: names(payload), detach: true, ..Default::default() }
            };
            let cleanup = Cleanup(request.cleanup.clone());
            if !request.line && matches!(request.args[0].as_str(), "cp" | "mv") {
                copy_move(&request.args).map(|()| String::new())
            } else {
                match Running::start(&request) {
                    Ok(running) if request.detach => {
                        send(&mut w, OK, format!("started, pid {}", running.child.id()).as_bytes())?;
                        close(w, r, &stream)?;
                        drop(stream);
                        return running.detached(cleanup);
                    }
                    Ok(running) => return running.attached(cleanup, request.timeout_ms, r, &stream),
                    Err(e) => Err(e),
                }
            }
        }
        PUSH | PUSH_NEW => recv_tree(&mut r, &text(payload), kind == PUSH).map(|p| p.display().to_string()),
        PULL => match send_tree(&mut w, Path::new(&text(payload))) {
            Ok(()) => return w.flush(),
            Err(e) => Err(e),
        },
        LIST => win::processes().map(|all| {
            let lines: Vec<String> = all.iter().map(|p| format!("{}\t{}\t{}", p.pid, p.parent, p.name)).collect();
            lines.join("\n")
        }),
        KILL => kill(&names(payload)),
        REMOVE | REMOVE_FILE => {
            names(payload).iter().try_for_each(|p| remove(p, kind == REMOVE)).map(|()| String::new())
        }
        GROW => win::grow_system_disk(),
        _ => Err(Error::other("unknown request")),
    };
    match result {
        Ok(message) => send(&mut w, OK, message.as_bytes())?,
        Err(e) => send(&mut w, ERROR, e.to_string().as_bytes())?,
    }
    close(w, r, &stream)
}

/// A failed push leaves unread data; closing at once would reset the connection and lose the answer.
fn close(mut w: impl Write, mut r: impl Read, stream: &TcpStream) -> io::Result<()> {
    w.flush()?;
    stream.shutdown(Shutdown::Write)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    io::copy(&mut r, &mut io::sink()).ok();
    Ok(())
}

fn kill(targets: &[String]) -> io::Result<String> {
    let me = std::process::id();
    let all = win::processes()?;
    let mut done = Vec::new();
    for target in targets {
        let pid: Option<u32> = target.parse().ok();
        let wanted = target.to_lowercase();
        let is_wanted = |p: &win::Process| {
            let name = p.name.to_lowercase();
            pid == Some(p.pid) || name == wanted || name.strip_suffix(".exe") == Some(&wanted)
        };
        let found: Vec<_> = all.iter().filter(|p| is_wanted(p)).collect();
        if found.is_empty() {
            return Err(Error::other(format!("{target}: no such process")));
        }
        for p in found {
            if p.pid == me {
                return Err(Error::other("this is the zwin server itself"));
            }
            win::terminate(p.pid).map_err(|e| Error::new(e.kind(), format!("{} ({}): {e}", p.name, p.pid)))?;
            done.push(format!("ended {} ({})", p.name, p.pid));
        }
    }
    Ok(done.join("\n"))
}

fn remove(path: &str, folders: bool) -> io::Result<()> {
    let path = Path::new(path);
    let parts: Vec<_> = path.components().collect();
    let vital = match &parts[..] {
        [Component::Prefix(_), Component::RootDir, rest @ ..] => match rest {
            [] => true,
            [Component::Normal(name)] => name.eq_ignore_ascii_case("Windows"),
            _ => rest.contains(&Component::ParentDir),
        },
        _ => true,
    };
    if vital {
        return Err(Error::other(format!("{}: will not be removed", path.display())));
    }
    if !folders && path.is_dir() {
        return Err(Error::other(format!("{}: is a folder; add -r to remove it", path.display())));
    }
    at(path, remove_soon(path))
}

fn remove_soon(path: &Path) -> io::Result<()> {
    let info = match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(e),
        other => other?,
    };
    retry(|| {
        let removed = if info.is_dir() { fs::remove_dir_all(path) } else { fs::remove_file(path) };
        match removed {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            other => other,
        }
    })
}

/// Paths that go when this value goes, whatever happened before.
struct Cleanup(Vec<String>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        for path in &self.0 {
            if let Err(e) = remove(path, true) {
                if e.kind() != ErrorKind::NotFound {
                    eprintln!("zwin serve: {e}");
                }
            }
        }
    }
}

fn shell(line: &str) -> Command {
    let mut cmd = Command::new("cmd.exe");
    cmd.raw_arg(format!("/d /s /c \"{line}\""));
    cmd
}

/// Commands that cmd.exe has itself. A program of the same name on PATH must not win over them.
const BUILTINS: &str = " assoc break call cd chdir cls copy date del dir echo endlocal erase exit for ftype goto if \
    md mkdir mklink move path pause popd prompt pushd rd rem ren rename rmdir set setlocal shift start time title type \
    ver verify vol ";

fn command(request: &Request) -> Command {
    let args = &request.args;
    if request.line {
        return shell(&args[0]);
    }
    let has_operator = args.iter().any(|a| matches!(a.as_str(), "|" | "||" | "&" | "&&" | "<" | ">" | ">>" | "2>&1"));
    let is_builtin = BUILTINS.contains(&format!(" {} ", args[0].to_lowercase()));
    if !has_operator && !is_builtin {
        // Started directly, a program gets its arguments exactly as they were given.
        if let Some(program) = find_program(&args[0]) {
            let mut cmd = Command::new(program);
            cmd.args(&args[1..]);
            return cmd;
        }
    }
    let words: Vec<String> = args.iter().map(|a| cmd_quote(a)).collect();
    shell(&words.join(" "))
}

/// The .exe or .com file behind a name; none for scripts and unknown names, which are left to cmd.exe.
fn find_program(name: &str) -> Option<PathBuf> {
    let ends = |s: &str, ext: &str| s.len() > ext.len() && s.to_lowercase().ends_with(ext);
    if ends(name, ".exe") || ends(name, ".com") {
        return Some(name.into()); // Command looks through PATH itself
    }
    let dirs: Vec<PathBuf> = if name.contains(['\\', '/', ':']) {
        vec![PathBuf::new()]
    } else {
        std::env::split_paths(&std::env::var_os("PATH")?).collect()
    };
    for dir in dirs {
        // The order of cmd.exe: a script earlier on PATH wins over a program later on it.
        for ext in ["com", "exe", "bat", "cmd"] {
            let path = dir.join(format!("{name}.{ext}"));
            if path.is_file() {
                return (ext == "com" || ext == "exe").then_some(path);
            }
        }
    }
    None
}

struct Running {
    child: Child,
    job: win::Job,
}

impl Running {
    fn start(request: &Request) -> io::Result<Self> {
        let program = Path::new(&request.args[0]);
        let cwd = match (&request.cwd, program.parent()) {
            (Some(dir), _) => PathBuf::from(dir),
            (None, Some(dir)) if !request.line && program.is_absolute() && dir.is_dir() => dir.to_path_buf(),
            _ => PathBuf::from("C:\\"),
        };
        if !cwd.is_dir() {
            return Err(Error::other(format!("{}: no such folder", cwd.display())));
        }
        let mut cmd = command(request);
        cmd.current_dir(cwd);
        for pair in &request.env {
            let (name, value) = pair.split_once('=').ok_or_else(|| Error::other(format!("{pair}: not NAME=VALUE")))?;
            cmd.env(name, value);
        }
        cmd.stdin(if request.stdin { Stdio::piped() } else { Stdio::null() });
        let output = || if request.detach { Stdio::null() } else { Stdio::piped() };
        cmd.stdout(output()).stderr(output());
        let job = win::Job::new()?;
        let child = at(program, cmd.spawn())?;
        job.assign(&child);
        Ok(Self { child, job })
    }

    fn stop(&mut self) {
        self.job.terminate();
        // It may have started before it was in the job.
        self.child.kill().ok();
        self.child.wait().ok();
    }

    fn detached(mut self, cleanup: Cleanup) -> io::Result<()> {
        self.child.wait()?;
        self.clean(cleanup);
        Ok(())
    }

    /// Files cannot be removed while something still runs from them.
    fn clean(&self, cleanup: Cleanup) {
        if !cleanup.0.is_empty() {
            self.job.terminate();
        }
        drop(cleanup);
    }

    /// Carries input and output until the program ends, the time is up or the other side goes away.
    fn attached(
        mut self,
        cleanup: Cleanup,
        timeout_ms: Option<u64>,
        mut r: BufReader<TcpStream>,
        stream: &TcpStream,
    ) -> io::Result<()> {
        let began = Instant::now();
        let out = Arc::new(Mutex::new(stream.try_clone()?));
        let flow = Arc::new(Flow::default());
        let pumps = [
            pump(self.child.stdout.take().unwrap(), STDOUT, &out, &flow),
            pump(self.child.stderr.take().unwrap(), STDERR, &out, &flow),
        ];

        // The end of the stream means Ctrl-C on the other side.
        let gone = Arc::new(AtomicBool::new(false));
        let mut input = self.child.stdin.take();
        let reader = {
            let gone = gone.clone();
            thread::spawn(move || {
                while let Ok((kind, data)) = recv(&mut r) {
                    // A program that does not read its input is no error.
                    let open = kind == STDIN && input.as_mut().is_some_and(|i| i.write_all(&data).is_ok());
                    if !open {
                        input = None;
                    }
                }
                gone.store(true, Ordering::Relaxed);
            })
        };
        // Input that the program does not take keeps the reader from seeing the end; writing notices it too.
        let over = Arc::new(AtomicBool::new(false));
        {
            let (out, gone, over) = (out.clone(), gone.clone(), over.clone());
            thread::spawn(move || {
                while !over.load(Ordering::Relaxed) {
                    if send(&mut *out.lock().unwrap(), STDOUT, b"").is_err() {
                        gone.store(true, Ordering::Relaxed);
                        break;
                    }
                    thread::sleep(Duration::from_secs(1));
                }
            });
        }

        let code = loop {
            if win::wait(&self.child, 20) {
                break self.child.wait()?.code().unwrap_or(1) as u32;
            }
            if gone.load(Ordering::Relaxed) {
                over.store(true, Ordering::Relaxed);
                self.stop();
                drop(cleanup);
                return Ok(());
            }
            if let Some(ms) = timeout_ms.filter(|ms| began.elapsed() >= Duration::from_millis(*ms)) {
                self.stop();
                let message = format!("zwin: stopped after {} s\n", ms as f64 / 1000.0);
                send(&mut *out.lock().unwrap(), STDERR, message.as_bytes())?;
                break 124;
            }
        };

        // A program left running by the child may keep the pipes open: stop once output is quiet.
        let (mut last, mut since) = (flow.sent.load(Ordering::Relaxed), Instant::now());
        while !pumps.iter().all(|p| p.is_finished()) && !gone.load(Ordering::Relaxed) {
            let now = flow.sent.load(Ordering::Relaxed);
            if now != last || flow.sending.load(Ordering::Relaxed) > 0 {
                (last, since) = (now, Instant::now());
            }
            if since.elapsed() > Duration::from_millis(500) {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        over.store(true, Ordering::Relaxed);
        // Before the exit code, so that the files are gone when zwin returns.
        self.clean(cleanup);
        {
            let mut out = out.lock().unwrap();
            send(&mut *out, EXIT, &code.to_le_bytes())?;
            out.shutdown(Shutdown::Write)?;
        }
        // Unread input would reset the connection and lose the exit code: let the other side close first.
        let closing = Instant::now();
        while !reader.is_finished() && closing.elapsed() < Duration::from_secs(5) {
            thread::sleep(Duration::from_millis(20));
        }
        stream.shutdown(Shutdown::Both).ok();
        Ok(())
    }
}

#[derive(Default)]
struct Flow {
    sent: AtomicU64,
    /// Pumps that hold output the other side has not taken yet.
    sending: AtomicU64,
}

fn pump(
    mut pipe: impl Read + Send + 'static,
    kind: u8,
    out: &Arc<Mutex<TcpStream>>,
    flow: &Arc<Flow>,
) -> thread::JoinHandle<()> {
    let (out, flow) = (out.clone(), flow.clone());
    thread::spawn(move || {
        let mut buf = vec![0; 64 << 10];
        while let Ok(n) = pipe.read(&mut buf) {
            if n == 0 {
                break;
            }
            flow.sending.fetch_add(1, Ordering::Relaxed);
            let sent = send(&mut *out.lock().unwrap(), kind, &buf[..n]);
            flow.sent.fetch_add(n as u64, Ordering::Relaxed);
            flow.sending.fetch_sub(1, Ordering::Relaxed);
            if sent.is_err() {
                break;
            }
        }
    })
}

fn copy_move(args: &[String]) -> io::Result<()> {
    let [verb, sources @ .., dst] = args else { unreachable!("args is never empty") };
    if sources.is_empty() {
        return Err(Error::other(format!("usage: {verb} <source>... <destination>")));
    }
    if sources.len() > 1 && !Path::new(dst).is_dir() {
        return Err(Error::other(format!("{dst}: not a folder")));
    }
    for src in sources {
        let src = Path::new(src);
        let full = at(src, fs::canonicalize(src))?;
        let to = target(dst, &base_name(src)?);
        let parent = to.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        at(parent, fs::create_dir_all(parent))?;
        let full_to = fs::canonicalize(parent)?.join(base_name(&to)?);
        let same = fs::canonicalize(&to).is_ok_and(|t| t == full);
        if same || full_to.starts_with(&full) {
            return Err(Error::other(format!("{}: source and destination overlap", src.display())));
        }
        if verb == "mv" && fs::rename(src, &to).is_ok() {
            continue;
        }
        copy_tree(src, &to)?;
        if verb == "mv" {
            at(src, if src.is_dir() { fs::remove_dir_all(src) } else { fs::remove_file(src) })?;
        }
    }
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path) -> io::Result<()> {
    if !src.is_dir() {
        return at(src, fs::copy(src, dst)).map(|_| ());
    }
    at(dst, fs::create_dir_all(dst))?;
    for entry in at(src, fs::read_dir(src))? {
        let entry = entry?;
        copy_tree(&entry.path(), &dst.join(entry.file_name()))?;
    }
    Ok(())
}
