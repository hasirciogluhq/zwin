//! Runs the real program against a real Windows.
//!
//! On Windows the tests start a server of their own. Elsewhere they use the one that ZWIN_TEST_HOST names, with its
//! token in ZWIN_TOKEN_FILE, and pass without doing anything when it is not set (scripts/test-vm.sh sets it).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const ZWIN: &str = env!("CARGO_BIN_EXE_zwin");

struct Server {
    host: String,
    token_file: PathBuf,
}

fn server() -> Option<&'static Server> {
    static SERVER: OnceLock<Option<Server>> = OnceLock::new();
    SERVER.get_or_init(start_server).as_ref()
}

#[cfg(not(windows))]
fn start_server() -> Option<Server> {
    let host = std::env::var("ZWIN_TEST_HOST").ok()?;
    Some(Server { host, token_file: std::env::var_os("ZWIN_TOKEN_FILE").expect("ZWIN_TOKEN_FILE").into() })
}

#[cfg(windows)]
#[allow(clippy::zombie_processes)] // it serves until the tests have ended
fn start_server() -> Option<Server> {
    let token_file = std::env::temp_dir().join(format!("zwin-token-{}", std::process::id()));
    fs::write(&token_file, "test-token").unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    // A copy, as the tests end and the file under test must not stay in use.
    let exe = std::env::temp_dir().join(format!("zwin-server-{}.exe", std::process::id()));
    fs::copy(ZWIN, &exe).unwrap();
    Command::new(exe)
        .args(["serve", "--listen", "127.0.0.1", "--port", &port.to_string(), "--token-file"])
        .arg(&token_file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let began = Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(began.elapsed() < Duration::from_secs(20), "the server does not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    Some(Server { host: format!("127.0.0.1:{port}"), token_file })
}

fn zwin(args: &[&str]) -> Command {
    let server = server().unwrap();
    let mut cmd = Command::new(ZWIN);
    cmd.args(args).env("ZWIN_HOST", &server.host).env("ZWIN_TOKEN_FILE", &server.token_file).env_remove("ZWIN_TOKEN");
    cmd.stdin(Stdio::null());
    cmd
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).replace('\r', "").trim().to_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn run(args: &[&str]) -> Output {
    zwin(args).output().unwrap()
}

/// The output of a command that must succeed.
fn ok(args: &[&str]) -> String {
    let o = run(args);
    assert!(o.status.success(), "zwin {args:?}: {}\n{}{}", o.status, out(&o), err(&o));
    out(&o)
}

fn with_input(args: &[&str], input: &[u8]) -> Output {
    let mut child = zwin(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&input).ok());
    let o = child.wait_with_output().unwrap();
    writer.join().unwrap();
    o
}

/// A folder on this computer and one in Windows, both removed at the end.
struct Dirs {
    local: PathBuf,
    remote: String,
}

impl Dirs {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!("zwin-test-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let local = std::env::temp_dir().join(&name);
        fs::create_dir_all(&local).unwrap();
        Self { local, remote: format!("C:/{name}") }
    }

    fn file(&self, name: &str, content: impl AsRef<[u8]>) -> String {
        let path = self.local.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path.display().to_string()
    }

    fn exists(&self, name: &str) -> bool {
        exists(&format!("{}/{name}", self.remote))
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.local).ok();
        run(&["rm", "-r", &self.remote]);
    }
}

fn exists(path: &str) -> bool {
    ok(&["run", &format!("if exist \"{path}\" (echo yes) else (echo no)")]) == "yes"
}

/// A Windows program on this computer.
fn windows_exe() -> PathBuf {
    if cfg!(windows) {
        ZWIN.into()
    } else {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("target/x86_64-pc-windows-msvc/release/zwin.exe")
    }
}

macro_rules! windows_tests {
    ($(fn $name:ident() $body:block)*) => {$(
        #[test]
        fn $name() {
            if server().is_none() {
                eprintln!("skipped: no Windows to test with");
                return;
            }
            $body
        }
    )*};
}

windows_tests! {
    fn run_passes_output_and_exit_code() {
        assert_eq!(ok(&["run", "echo", "hello"]), "hello");
        let o = run(&["run", "echo problem>&2 & exit 7"]);
        assert_eq!((o.status.code(), err(&o).trim()), (Some(7), "problem"));
    }

    fn run_takes_a_whole_command_line() {
        assert_eq!(ok(&["run", "(echo one& echo two) | findstr two"]), "two");
    }

    fn run_sets_folder_and_environment() {
        assert_eq!(ok(&["run", "--cwd", "C:/Windows", "cd"]).to_lowercase(), r"c:\windows");
        assert_eq!(ok(&["run", "--env", "ZWIN_A=b=c", "echo %ZWIN_A% ."]), "b=c .");
        let o = run(&["run", "--cwd", "C:/does-not-exist", "cd"]);
        assert!(!o.status.success() && err(&o).contains("no such folder"), "{}", err(&o));
    }

    fn input_reaches_the_program() {
        let o = with_input(&["run", "sort"], b"pear\r\napple\r\n");
        assert_eq!(out(&o), "apple\npear", "{}", err(&o));
    }

    fn large_input_and_output_arrive_complete() {
        let lines: String = (0..40_000).map(|i| format!("{i:06} some text to make it longer\r\n")).collect();
        let o = with_input(&["run", "sort"], lines.as_bytes());
        assert_eq!(String::from_utf8_lossy(&o.stdout).len(), lines.len());
        assert!(o.stdout == lines.as_bytes());
    }

    fn a_program_that_ignores_its_input_still_ends() {
        let o = with_input(&["run", "echo", "done"], &vec![b'x'; 4 << 20]);
        assert_eq!((o.status.code(), out(&o).as_str()), (Some(0), "done"));
    }

    fn shell_runs_what_it_is_given() {
        let o = with_input(&["shell", "--cwd", "C:/Windows"], b"echo in-%CD%\r\nexit 5\r\n");
        assert_eq!(o.status.code(), Some(5));
        assert!(out(&o).to_lowercase().contains(r"in-c:\windows"), "{}", out(&o));
    }

    fn timeout_ends_the_whole_tree() {
        let began = Instant::now();
        let o = run(&["run", "--timeout", "2s", "ping -n 60 127.0.0.1"]);
        assert_eq!(o.status.code(), Some(124), "{}", err(&o));
        assert!(began.elapsed() < Duration::from_secs(20));
    }

    fn exec_runs_a_local_program_and_cleans_up() {
        let exe = windows_exe();
        let version = ok(&["exec", exe.to_str().unwrap(), "--version"]);
        assert_eq!(version, format!("zwin {}", env!("CARGO_PKG_VERSION")));

        let dirs = Dirs::new();
        let script = dirs.file("where.cmd", "@echo %~dp0 %1\r\n@exit /b 3\r\n");
        let o = run(&["exec", &script, "C:/a b"]);
        assert_eq!(o.status.code(), Some(3), "{}", err(&o));
        let text = out(&o);
        let (dir, arg) = text.split_once(' ').unwrap();
        assert!(dir.starts_with(r"C:\zwin\tmp\") && arg == "\"C:\\a b\"", "{text}");
        assert!(!exists(dir), "{dir} is left over");
    }

    fn run_sends_a_local_program_too() {
        let dirs = Dirs::new();
        let script = dirs.file("hi.cmd", "@echo hi from %~nx0\r\n");
        if Path::new(&script).is_absolute() && script.starts_with('/') {
            assert_eq!(ok(&["run", &script]), "hi from hi.cmd");
        }
    }

    fn exec_in_a_folder_removes_only_its_own_files() {
        let dirs = Dirs::new();
        let script = dirs.file("job.cmd", "@type data\\in.txt & @echo made> made.txt\r\n");
        dirs.file("data/in.txt", "from data\r\n");
        let data = dirs.local.join("data").display().to_string();
        let o = ok(&["exec", "--dir", &dirs.remote, "--with", &data, &script]);
        assert_eq!(o, "from data");
        assert!(dirs.exists("made.txt") && !dirs.exists("job.cmd") && !dirs.exists("data"));

        ok(&["exec", "--dir", &dirs.remote, "--with", &data, "--persist", &script]);
        assert!(dirs.exists("job.cmd") && dirs.exists("data/in.txt"));

        // What is there now is the user's: it must be neither replaced nor removed.
        let o = run(&["exec", "--dir", &dirs.remote, &script]);
        assert!(!o.status.success() && err(&o).contains("exists already"), "{}", err(&o));
        assert!(dirs.exists("job.cmd"));
    }

    fn exec_fetches_results() {
        let dirs = Dirs::new();
        let script = dirs.file("report.cmd", "@echo result> report.txt\r\n");
        let o = zwin(&["exec", "--fetch", "report.txt", &script]).current_dir(&dirs.local).output().unwrap();
        assert!(o.status.success(), "{}", err(&o));
        assert_eq!(fs::read_to_string(dirs.local.join("report.txt")).unwrap().trim(), "result");
    }

    fn exec_refuses_what_windows_cannot_run() {
        let dirs = Dirs::new();
        let o = run(&["exec", &dirs.file("fake.exe", "#!/bin/sh\n")]);
        assert!(err(&o).contains("not a Windows program"), "{}", err(&o));
    }

    fn push_pull_and_rm() {
        let dirs = Dirs::new();
        let content: Vec<u8> = (0..1_500_000u32).map(|i| (i * 7) as u8).collect();
        dirs.file("tree/big.bin", &content);
        dirs.file("tree/sub/empty", "");
        ok(&["push", dirs.local.join("tree").to_str().unwrap(), &format!("{}/", dirs.remote)]);
        let back = dirs.local.join("back");
        ok(&["pull", &format!("{}/tree", dirs.remote), back.to_str().unwrap()]);
        assert!(fs::read(back.join("big.bin")).unwrap() == content && back.join("sub/empty").is_file());

        let o = run(&["rm", &format!("{}/tree", dirs.remote)]);
        assert!(err(&o).contains("add -r"), "{}", err(&o));
        ok(&["rm", "-r", &format!("{}/tree", dirs.remote)]);
        assert!(!dirs.exists("tree"));
        assert!(!run(&["rm", "-r", "C:/"]).status.success());
    }

    fn registry_values() {
        let dirs = Dirs::new();
        let key = format!("HKCU/Software/{}", dirs.remote.trim_start_matches("C:/"));
        ok(&["reg", "set", &key, "Name", "two words"]);
        ok(&["reg", "set", &key, "Level", "42", "--type", "dword"]);
        assert!(ok(&["reg", "get", &key, "Name"]).contains("two words"));
        assert!(ok(&["reg", "get", &key]).contains("0x2a"));

        let file = dirs.local.join("key.reg").display().to_string();
        ok(&["reg", "export", &key, &file]);
        ok(&["reg", "delete", &key, "--recursive"]);
        assert!(!run(&["reg", "get", &key]).status.success());
        ok(&["reg", "import", &file]);
        assert!(ok(&["reg", "get", &key, "Level"]).contains("0x2a"));
        ok(&["reg", "delete", &key, "Level"]);
        assert!(!run(&["reg", "get", &key, "Level"]).status.success());
        ok(&["reg", "delete", &key, "-r"]);
    }

    fn services() {
        // A path with a drive means a file in Windows, and on Windows a full local path has one too.
        let exe = windows_exe();
        let create = |args: &[&str]| {
            let args = [&["sc", "create", "./zwin.exe"][..], args].concat();
            zwin(&args).current_dir(exe.parent().unwrap()).output().unwrap()
        };
        let name = format!("zwin-test-{}", std::process::id());
        let o = create(&["--name", &name, "--no-start"]);
        assert!(o.status.success(), "{}", err(&o));
        assert!(ok(&["sc", "status", &name]).contains("STOPPED"));
        assert!(ok(&["sc", "qc", &name]).contains(&format!(r"C:\zwin\services\{name}\zwin.exe")));
        assert!(ok(&["sc", "list", "--all"]).contains(&name));
        let running = ok(&["sc", "list"]);
        assert!(running.contains("RUNNING") && !running.contains(&name), "{running}");
        assert!(ok(&["sc", "list", "--drivers"]).contains("RUNNING"));

        let again = create(&["--name", &name, "--no-start"]);
        assert!(err(&again).contains("--replace"), "{}", err(&again));
        // zwin.exe is no service, so the start fails and the reason is explained.
        let o = create(&["--name", &name, "--replace"]);
        assert!(!o.status.success() && err(&o).contains("does not act as a Windows service"), "{}", err(&o));

        ok(&["sc", "delete", &name]);
        assert!(!exists(&format!("C:/zwin/services/{name}")));
        assert!(!run(&["sc", "status", &name]).status.success());
    }

    fn processes_are_listed_and_ended() {
        let started = ok(&["run", "--detach", "ping", "-n", "120", "127.0.0.1"]);
        assert!(started.starts_with("started, pid "), "{started}");
        // Only this one: the other tests run ping at the same time.
        let pid = started.rsplit(' ').next().unwrap();
        let listed = || ok(&["ps", "ping"]).lines().any(|l| l.split_whitespace().next() == Some(pid));
        assert!(listed());
        ok(&["kill", pid]);
        assert!(!listed());
        assert!(!run(&["kill", "no-such-program"]).status.success());
    }

    fn many_at_once_all_arrive() {
        std::thread::scope(|s| {
            for i in 0..24 {
                s.spawn(move || {
                    let o = with_input(&["run", "sort"], format!("line {i}\r\n").as_bytes());
                    assert_eq!(out(&o), format!("line {i}"), "{}", err(&o));
                });
            }
        });
    }

    fn a_wrong_token_is_refused() {
        let o = zwin(&["run", "echo", "x"]).env("ZWIN_TOKEN", "wrong").output().unwrap();
        assert!(!o.status.success() && !out(&o).contains('x'), "{}", err(&o));
    }
}
