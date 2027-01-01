//! The local VM: starts, stops and looks at QEMU.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Error, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::cli::Start;
use crate::client::Client;
use crate::proto::*;

/// The Windows build of this program, copied to the shared disk at each start.
const GUEST_EXE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/guest.exe"));
const SHARE_SH: &str = include_str!("guest/share.sh");
/// Port on this computer that leads to the server in Windows.
const PORT: u16 = 47777;
/// Where Homebrew puts QEMU's firmware, on Apple silicon and on Intel.
const FIRMWARE: [&str; 2] = ["/opt/homebrew/share/qemu", "/usr/local/share/qemu"];

pub struct Vm {
    pub root: PathBuf,
    port: u16,
    client: Client,
}

/// What differs between the VM of the user and the one that `zwin setup` builds with.
pub struct Machine<'a> {
    /// Its files are run/<name>.vars, .serial, .mon and .pid.
    pub name: &'a str,
    pub memory: &'a str,
    pub cpus: u8,
    pub display: &'a str,
    pub network: &'a str,
}

impl Vm {
    pub fn new() -> io::Result<Self> {
        let root = crate::home()?;
        let guest = root.join("run/guest");
        at(&guest, fs::create_dir_all(&guest))?;
        let path = guest.join("token");
        if !path.exists() {
            let mut bytes = [0u8; 24];
            File::open("/dev/urandom")?.read_exact(&mut bytes)?;
            let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            let mut file = at(&path, OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path))?;
            file.write_all(token.as_bytes())?;
        }
        let token = at(&path, fs::read_to_string(&path))?.trim().to_owned();
        let port = match std::env::var("ZWIN_PORT").ok().filter(|p| !p.is_empty()) {
            Some(port) => port.parse().map_err(|_| Error::other(format!("ZWIN_PORT: {port:?} is not a port")))?,
            None => PORT,
        };
        Ok(Self { root, port, client: Client::new(format!("127.0.0.1:{port}"), token) })
    }

    pub fn pid(&self) -> Option<String> {
        let pid = fs::read_to_string(self.root.join("run/vm.pid")).ok()?.trim().to_owned();
        let out = Command::new("ps").args(["-o", "comm=", "-p", &pid]).output().ok()?;
        String::from_utf8_lossy(&out.stdout).contains("qemu-system").then_some(pid)
    }

    /// Whether the running QEMU was started without a window.
    fn is_headless(&self) -> bool {
        let Some(pid) = self.pid() else { return false };
        Command::new("ps")
            .args(["-ww", "-o", "args=", "-p", &pid])
            .output()
            .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("-display none"))
    }

    /// The version of the server in Windows, when it answers.
    pub fn answers(&self) -> Option<String> {
        self.pid()?;
        self.client.ping().ok()
    }

    /// The connection to Windows; starts the VM when it is off.
    pub fn ready(&self) -> io::Result<&Client> {
        if self.pid().is_none() {
            eprintln!("zwin: the VM is off, starting it");
            self.start(&Start::default())?;
        }
        Ok(&self.client)
    }

    fn share(&self, direction: &str) -> io::Result<()> {
        let status =
            Command::new("sh").args(["-c", SHARE_SH, "share.sh", direction]).env("ZWIN_ROOT", &self.root).status()?;
        if status.success() {
            return Ok(());
        }
        let what = if direction == "in" { "fill" } else { "read" };
        Err(Error::other(format!("could not {what} the shared disk {}", self.root.join("img/shared.dmg").display())))
    }

    /// The common settings of every VM of zwin. Drives are added by the caller.
    pub fn qemu(&self, machine: &Machine) -> io::Result<Command> {
        let run = self.root.join("run");
        let file = |extension: &str| run.join(format!("{}.{extension}", machine.name));
        let firmware = FIRMWARE
            .iter()
            .map(Path::new)
            .find(|dir| dir.join("edk2-x86_64-code.fd").exists())
            .ok_or_else(|| Error::other("QEMU is not installed; run: zwin setup --deps-only"))?;
        let vars = file("vars");
        if !vars.exists() {
            at(&vars, fs::copy(firmware.join("edk2-i386-vars.fd"), &vars))?;
            at(&vars, fs::set_permissions(&vars, fs::Permissions::from_mode(0o600)))?;
        }
        fs::remove_file(file("serial")).ok();
        let mut qemu = Command::new("qemu-system-x86_64");
        qemu.args(["-name", &format!("zwin-{}", machine.name), "-machine", "q35"])
            .args(["-accel", "tcg,thread=multi,tb-size=256", "-cpu", "max,la57=off"])
            .args(["-smp", &format!("{0},sockets=1,cores={0}", machine.cpus), "-m", machine.memory])
            .args(["-rtc", "base=localtime", "-vga", "std", "-display", machine.display, "-nic", machine.network])
            .arg("-drive")
            .arg(format!("if=pflash,format=raw,readonly=on,file={}/edk2-x86_64-code.fd", firmware.display()))
            .arg("-drive")
            .arg(format!("if=pflash,format=raw,file={}", vars.display()))
            .arg("-serial")
            .arg(format!("file:{}", file("serial").display()))
            .arg("-monitor")
            .arg(format!("unix:{},server,nowait", file("mon").display()))
            .arg("-pidfile")
            .arg(file("pid"))
            .stdin(Stdio::null());
        Ok(qemu)
    }

    pub fn start(&self, options: &Start) -> io::Result<u8> {
        let headless = options.headless;
        if self.pid().is_some() {
            let now_headless = self.is_headless();
            if now_headless == headless {
                println!("already running ({})", mode(headless));
                return Ok(0);
            }
            // QEMU cannot add or remove its window while it runs.
            let flag = if headless { " --headless" } else { "" };
            return Err(Error::other(format!(
                "the VM runs in {} mode; to switch: zwin stop && zwin start{flag}",
                mode(now_headless)
            )));
        }
        if GUEST_EXE.is_empty() {
            return Err(Error::other("this zwin was built without its Windows side; build it with scripts/build.sh"));
        }
        let run = self.root.join("run");
        let disk = self.root.join("img/vm.qcow2");
        if !self.root.join("img/win.raw").exists() {
            return Err(Error::other("there is no Windows yet; get it with: zwin setup"));
        }
        let size = fs::read_to_string(self.disk_size_file()).ok();
        let mut grow = self.root.join("img/grow").exists();
        let first = !disk.exists() || self.root.join("img/setup-unfinished").exists();
        if !disk.exists() {
            let mut create = Command::new("qemu-img");
            create.args(["create", "-q", "-f", "qcow2", "-b", "win.raw", "-F", "raw"]).arg(&disk);
            if let Some(size) = &size {
                create.arg(size.trim());
                grow = true;
            }
            run_tool(&mut create)?;
        }
        let exe = run.join("guest/zwin.exe");
        at(&exe, fs::write(&exe, GUEST_EXE))?;
        self.share("in")?;

        let log = File::create(run.join("vm.log"))?;
        let began = Instant::now();
        // restrict=on: only the CLI's port gets in, and Windows reaches nothing outside.
        let network = format!("user,model=e1000e,restrict=on,hostfwd=tcp:127.0.0.1:{}-:7777", self.port);
        let mut qemu = self
            .qemu(&Machine {
                name: "vm",
                memory: &options.memory,
                cpus: options.cpus,
                display: if headless { "none" } else { "cocoa" },
                network: &network,
            })?
            .arg("-drive")
            .arg(format!("format=qcow2,file={}", disk.display()))
            .arg("-drive")
            .arg(format!("format=raw,file={}", self.root.join("img/shared.dmg").display()))
            .stdout(log.try_clone()?)
            .stderr(log)
            .process_group(0)
            .spawn()
            .map_err(missing_qemu)?;
        // At its first start Windows finishes the installation of its packages, and that is slow when emulated.
        let limit = Duration::from_secs(if first { 3600 } else { 180 });
        if first {
            println!("the first start takes several minutes");
        }
        while began.elapsed() < limit {
            if qemu.try_wait()?.is_some() {
                let log = fs::read_to_string(run.join("vm.log")).unwrap_or_default();
                let log = match log.trim() {
                    "" => "Windows switched itself off while starting; try again, or zwin reset if it happens always",
                    log => log,
                };
                return Err(Error::other(format!("QEMU stopped: {log}")));
            }
            if self.answers().is_some() {
                println!("ready in {} s ({})", began.elapsed().as_secs(), mode(headless));
                if grow {
                    println!("{}", self.client.ask(GROW, b"")?);
                    fs::remove_file(self.root.join("img/grow")).ok();
                }
                return Ok(0);
            }
            sleep(Duration::from_secs(1));
        }
        Err(Error::other(format!(
            "the VM runs but does not answer after {} s; look at it with: zwin shot",
            limit.as_secs()
        )))
    }

    fn wait_off(&self, seconds: u64) -> bool {
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(seconds) {
            if self.pid().is_none() {
                return true;
            }
            sleep(Duration::from_millis(300));
        }
        false
    }

    pub fn stop(&self, force: bool) -> io::Result<u8> {
        let Some(pid) = self.pid() else {
            println!("not running");
            return Ok(0);
        };
        if force {
            // A busy QEMU may not read its monitor.
            if self.monitor("vm", "quit").is_err() || !self.wait_off(5) {
                run_tool(Command::new("kill").args(["-9", &pid]))?;
            }
        } else {
            self.client.ask(RUN_DETACHED, b"shutdown.exe\0/s\0/f\0/t\x000")?;
        }
        if !self.wait_off(90) {
            return Err(Error::other("Windows did not shut down; use: zwin stop --force"));
        }
        self.share("out")?;
        println!("stopped");
        Ok(0)
    }

    pub fn status(&self) -> io::Result<u8> {
        let Some(pid) = self.pid() else {
            println!("off");
            return Ok(1);
        };
        let version = self.answers();
        let answers = if version.is_some() { "answers" } else { "does not answer" };
        let out = Command::new("ps").args(["-o", "rss=,%cpu=,etime=", "-p", &pid]).output()?;
        let line = String::from_utf8_lossy(&out.stdout).into_owned();
        let f: Vec<&str> = line.split_whitespace().collect();
        if let [rss, cpu, time] = f[..] {
            let mb = rss.parse::<u64>().unwrap_or(0) / 1024;
            let mode = mode(self.is_headless());
            println!("on ({mode}), {answers}, pid {pid}, {mb} MB RAM, {cpu}% CPU, up {time}");
        }
        if version.is_some_and(|v| v != env!("CARGO_PKG_VERSION")) {
            println!("the server in Windows has another version; renew it with: zwin update-guest");
        }
        Ok(0)
    }

    pub fn restart(&self, force: bool) -> io::Result<u8> {
        let headless = self.pid().is_none() || self.is_headless();
        self.stop(force)?;
        self.start(&Start { headless, ..Default::default() })
    }

    pub fn update_guest(&self) -> io::Result<u8> {
        if GUEST_EXE.is_empty() {
            return Err(Error::other("this zwin was built without its Windows side; build it with scripts/build.sh"));
        }
        let client = self.ready()?;
        let exe = self.root.join("run/guest/zwin.exe");
        at(&exe, fs::write(&exe, GUEST_EXE))?;
        let sent = client.send_path(PUSH, &exe, &format!("{GUEST_DIR}\\update\\"))?;
        let token = format!("{GUEST_DIR}\\token");
        client.ask(RUN_DETACHED, [&sent, "replace-server", "--token-file", &token].join("\0").as_bytes())?;
        sleep(Duration::from_secs(1)); // the old server answers until the new one ends it
        let began = Instant::now();
        while began.elapsed() < Duration::from_secs(30) {
            if self.answers().as_deref() == Some(env!("CARGO_PKG_VERSION")) {
                println!("Windows has zwin {} now", env!("CARGO_PKG_VERSION"));
                return Ok(0);
            }
            sleep(Duration::from_millis(500));
        }
        Err(Error::other("the new server does not answer; run: zwin restart"))
    }

    fn disk_size_file(&self) -> PathBuf {
        self.root.join("img/disk-size")
    }

    /// Keeps the size for every new disk, also after a reset.
    pub fn set_disk_size(&self, gib: u64) -> io::Result<()> {
        let path = self.disk_size_file();
        at(&path, fs::write(&path, format!("{gib}G")))
    }

    pub fn disk_info(&self) -> io::Result<u8> {
        let disk = self.root.join("img/vm.qcow2");
        let base = self.root.join("img/win.raw");
        if !base.exists() {
            return Err(Error::other("there is no Windows yet; get it with: zwin setup"));
        }
        let used = |path: &Path| fs::metadata(path).map_or(0, |m| m.blocks() * 512) as f64 / (1u64 << 30) as f64;
        println!("size in Windows     {} GB", self.disk_gib()?);
        println!("Windows itself      {:.1} GB on this Mac", used(&base));
        println!("changes since reset {:.1} GB on this Mac", used(&disk));
        Ok(0)
    }

    fn disk_gib(&self) -> io::Result<u64> {
        let disk = self.root.join("img/vm.qcow2");
        let path = if disk.exists() { disk } else { self.root.join("img/win.raw") };
        let out =
            Command::new("qemu-img").args(["info", "-U", "--output=json"]).arg(&path).output().map_err(missing_qemu)?;
        let json = text(out.stdout);
        // The first one is the size of this file; backing files follow.
        json.lines()
            .filter_map(|line| line.trim().strip_prefix("\"virtual-size\":"))
            .filter_map(|n| n.trim().trim_end_matches(',').parse::<u64>().ok())
            .max()
            .map(|bytes| bytes >> 30)
            .ok_or_else(|| Error::other(format!("{}: size unknown", path.display())))
    }

    pub fn disk_resize(&self, gib: u64) -> io::Result<u8> {
        let now = self.disk_gib()?;
        if gib <= now {
            return Err(Error::other(format!("the disk has {now} GB; it can only become larger")));
        }
        let was_on = self.pid().is_some();
        let headless = !was_on || self.is_headless();
        if was_on {
            self.stop(false)?;
        }
        let disk = self.root.join("img/vm.qcow2");
        if disk.exists() {
            run_tool(Command::new("qemu-img").args(["resize", "-q"]).arg(&disk).arg(format!("{gib}G")))?;
        }
        self.set_disk_size(gib)?;
        // Windows takes the new space at the next start, which is now.
        let grow = self.root.join("img/grow");
        at(&grow, fs::write(&grow, b""))?;
        self.start(&Start { headless, ..Default::default() })
    }

    /// Sends a command to the monitor of a running QEMU.
    pub fn monitor(&self, machine: &str, command: &str) -> io::Result<()> {
        let mut s = UnixStream::connect(self.root.join(format!("run/{machine}.mon")))?;
        s.set_read_timeout(Some(Duration::from_secs(5)))?;
        let prompt = |s: &mut UnixStream| -> io::Result<()> {
            let (mut seen, mut buf) = (Vec::new(), [0; 4096]);
            while !seen.ends_with(b"(qemu) ") {
                match s.read(&mut buf)? {
                    0 => break, // QEMU has quit
                    n => seen.extend_from_slice(&buf[..n]),
                }
            }
            Ok(())
        };
        prompt(&mut s)?;
        writeln!(s, "{command}")?;
        prompt(&mut s)
    }

    pub fn shot(&self, file: &Path) -> io::Result<u8> {
        if self.pid().is_none() {
            return Err(Error::other("the VM is off"));
        }
        let tmp = self.root.join("run/shot.png");
        fs::remove_file(&tmp).ok();
        self.monitor("vm", &format!("screendump {} -f png", tmp.display()))?;
        at(file, fs::copy(&tmp, file))?;
        println!("{}", file.display());
        Ok(0)
    }

    pub fn reset(&self) -> io::Result<u8> {
        if self.pid().is_some() {
            return Err(Error::other("the VM is on; stop it first: zwin stop"));
        }
        let disk = self.root.join("img/vm.qcow2");
        if disk.exists() {
            at(&disk, fs::remove_file(&disk))?;
        }
        println!("Windows is back to its first state");
        Ok(0)
    }
}

fn mode(headless: bool) -> &'static str {
    if headless {
        "headless"
    } else {
        "gui"
    }
}

/// Runs a program of this Mac that must succeed.
pub fn run_tool(command: &mut Command) -> io::Result<()> {
    let name = command.get_program().to_string_lossy().into_owned();
    let status = command.status().map_err(|e| match e.kind() {
        io::ErrorKind::NotFound if name.starts_with("qemu") => missing_qemu(e),
        kind => Error::new(kind, format!("{name}: {e}")),
    })?;
    if status.success() {
        Ok(())
    } else {
        Err(Error::other(format!("{name} failed")))
    }
}

fn missing_qemu(e: Error) -> Error {
    match e.kind() {
        io::ErrorKind::NotFound => Error::other("QEMU is not installed; run: zwin setup --deps-only"),
        _ => e,
    }
}
