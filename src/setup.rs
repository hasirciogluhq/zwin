//! `zwin setup`: installs QEMU, downloads Windows Validation OS and prepares it. `zwin doctor` checks the result.
//!
//! Packages can only be added to a Windows that does not run. So a VM with the original disk starts, and adds them to
//! a copy on a second disk; build.cmd is what it does there.

use std::fs::{self, File};
use std::io::{self, Error, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::cli::{Setup, Start};
use crate::gpt;
use crate::proto::at;
use crate::vm::{run_tool, Machine, Vm};

const BUILD_CMD: &str = include_str!("guest/build.cmd");
const VMSTART_CMD: &str = include_str!("guest/vmstart.cmd");
const PACKAGES: &str = include_str!("guest/packages.txt");
const GIB: u64 = 1 << 30;

pub fn run(vm: &Vm, options: &Setup) -> io::Result<u8> {
    install_tools()?;
    if options.deps_only {
        return Ok(0);
    }
    let img = vm.root.join("img");
    at(&img, fs::create_dir_all(&img))?;
    // Exists from the moment win.raw is in place until Windows has started once.
    let unfinished = img.join("setup-unfinished");
    let windows = img.join("win.raw");
    if windows.exists() && !options.force && !unfinished.exists() {
        println!("Windows is there already; start it with: zwin start. To make it anew: zwin setup --force");
        return Ok(0);
    }
    if vm.pid().is_some() {
        return Err(Error::other("the VM is on; stop it first: zwin stop"));
    }
    if options.force || !windows.exists() {
        let work = vm.root.join("setup");
        at(&work, fs::create_dir_all(&work))?;
        let made = make_windows(vm, options, &work)?;
        at(&unfinished, fs::write(&unfinished, b""))?;
        for old in ["vm.qcow2", "disk-size", "grow"] {
            fs::remove_file(img.join(old)).ok();
        }
        fs::remove_file(vm.root.join("run/vm.vars")).ok();
        at(&made, fs::rename(&made, &windows))?;
        if options.keep_iso && options.iso.is_none() {
            println!("the image is {}", work.join("windows.iso").display());
        } else {
            at(&work, fs::remove_dir_all(&work))?;
        }
    }
    first_start(vm)?;
    if options.disk > 32 {
        vm.set_disk_size(options.disk)?;
    }
    at(&unfinished, fs::remove_file(&unfinished))?;
    println!("Windows is ready. Start it with: zwin start");
    Ok(0)
}

fn step(text: &str) {
    println!("==> {text}");
}

fn found(program: &str) -> bool {
    Command::new(program).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

fn install_tools() -> io::Result<()> {
    let missing: Vec<&str> = [("qemu-system-x86_64", "qemu"), ("qemu-img", "qemu"), ("osslsigncode", "osslsigncode")]
        .iter()
        .filter(|(program, _)| !found(program))
        .map(|(_, formula)| *formula)
        .collect();
    if missing.is_empty() {
        println!("QEMU and osslsigncode are installed");
        return Ok(());
    }
    if !found("brew") {
        return Err(Error::other(format!(
            "Homebrew is needed to install {}, and it is not there. Get it from https://brew.sh and run zwin setup again",
            missing.join(" ")
        )));
    }
    let mut formulas = missing;
    formulas.dedup();
    step(&format!("brew install {}", formulas.join(" ")));
    run_tool(Command::new("brew").arg("install").args(formulas))
}

fn free_bytes(dir: &Path) -> Option<u64> {
    let out = Command::new("df").args(["-k", "-P"]).arg(dir).output().ok()?;
    let out = String::from_utf8_lossy(&out.stdout).into_owned();
    out.lines().nth(1)?.split_whitespace().nth(3)?.parse::<u64>().ok().map(|kib| kib * 1024)
}

/// Returns the finished system disk, still in the working folder.
fn make_windows(vm: &Vm, options: &Setup, work: &Path) -> io::Result<PathBuf> {
    let downloaded = work.join("windows.iso");
    let needed = if options.iso.is_some() || downloaded.exists() { 8 } else { 11 };
    if let Some(free) = free_bytes(work).filter(|free| *free < needed * GIB) {
        return Err(Error::other(format!(
            "{} GB are needed on this Mac while Windows is made, {:.1} GB are free",
            needed,
            free as f64 / GIB as f64
        )));
    }
    let iso = match &options.iso {
        Some(iso) => at(iso, fs::canonicalize(iso))?,
        None => {
            if !downloaded.exists() {
                download(&options.url, &downloaded)?;
            }
            downloaded
        }
    };

    let (base, target, packages) = (work.join("base.raw"), work.join("win.raw"), work.join("packages.dmg"));
    for old in [&base, &target, &packages] {
        fs::remove_file(old).ok();
    }
    {
        step("Reading the Windows image");
        let image = Mounted::new(&iso, &work.join("iso"), true)?;
        let vhdx = image.0.join("ValidationOS.vhdx");
        if !vhdx.exists() {
            return Err(Error::other(format!("{}: no ValidationOS.vhdx in it", iso.display())));
        }
        run_tool(Command::new("qemu-img").args(["convert", "-O", "raw"]).arg(&vhdx).arg(&base))?;
        pack(&image.0, &packages, &work.join("disk"))?;
    }
    if options.iso.is_none() && !options.keep_iso {
        fs::remove_file(&iso).ok(); // its space is needed now
    }
    at(&target, fs::copy(&base, &target))?; // shares its blocks with the original on APFS
    gpt::toggle_ids(&target)?;
    add_packages(vm, &base, &target, &packages, work)?;
    gpt::toggle_ids(&target)?;
    Ok(target)
}

fn download(url: &str, to: &Path) -> io::Result<()> {
    step("Downloading Windows Validation OS from Microsoft");
    let part = to.with_extension("part");
    let status = Command::new("curl")
        .args(["--fail", "--location", "--proto", "=https", "--retry", "5", "--continue-at", "-", "--progress-bar"])
        .arg("--output")
        .arg(&part)
        .arg("--")
        .arg(url)
        .status()?;
    if !status.success() {
        return Err(Error::other("the download failed; zwin setup goes on where it stopped"));
    }
    at(&part, fs::rename(&part, to))
}

/// Makes the disk with DISM, the packages and build.cmd.
fn pack(image: &Path, disk: &Path, mount_point: &Path) -> io::Result<()> {
    run_tool(
        Command::new("hdiutil")
            .args([
                "create",
                "-quiet",
                "-size",
                "420m",
                "-layout",
                "MBRSPUD",
                "-fs",
                "MS-DOS FAT32",
                "-volname",
                "WORK",
            ])
            .arg(disk),
    )?;
    let mounted = Mounted::new(disk, mount_point, false)?;
    let to = &mounted.0;
    let copy = |from: &Path, to: &Path| {
        // Without the extra files macOS makes for its own attributes on FAT.
        run_tool(Command::new("cp").env("COPYFILE_DISABLE", "1").arg("-RX").arg(from).arg(to))
    };
    copy(&image.join("GenImage/Tools/DISM/amd64"), &to.join("DISM"))?;
    for (folder, language) in [("neutral", "neutral"), ("lang", "en-us")] {
        let folder = to.join(folder);
        at(&folder, fs::create_dir(&folder))?;
        for package in PACKAGES.lines() {
            let (set, name) = package.split_once('/').unwrap_or(("Common", package));
            copy(&image.join("cabs").join(set).join(language).join(name), &folder)?;
        }
    }
    for (name, script) in [("build.cmd", BUILD_CMD), ("vmstart.cmd", VMSTART_CMD)] {
        let path = to.join(name);
        at(&path, fs::write(&path, script.replace('\n', "\r\n")))?;
    }
    Ok(())
}

fn add_packages(vm: &Vm, base: &Path, target: &Path, packages: &Path, work: &Path) -> io::Result<()> {
    step("Adding packages to Windows; this takes about half an hour");
    let run = vm.root.join("run");
    let serial = run.join("setup.serial");
    fs::remove_file(run.join("setup.vars")).ok();
    let log = File::create(run.join("setup.log"))?;
    let machine = Machine { name: "setup", memory: "3G", cpus: 2, display: "none", network: "none" };
    // snapshot=on: the original is not changed.
    let child = vm
        .qemu(&machine)?
        .arg("-drive")
        .arg(format!("format=raw,snapshot=on,file={}", base.display()))
        .arg("-drive")
        .arg(format!("format=raw,file={}", packages.display()))
        .arg("-drive")
        .arg(format!("format=raw,cache=unsafe,file={}", target.display()))
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    let mut qemu = Ended(child);
    let said = |what: &str| fs::read(&serial).is_ok_and(|s| String::from_utf8_lossy(&s).contains(what));

    let began = Instant::now();
    let mut typed = Instant::now();
    let mut reported = 0;
    let mut started = false;
    while qemu.0.try_wait()?.is_none() {
        sleep(Duration::from_secs(1));
        if !started {
            started = said("ZWIN-BEGIN");
            // Nothing tells when the console is ready, so the command is typed until it runs.
            if !started && typed.elapsed() > Duration::from_secs(20) {
                type_line(vm, "for %d in (D E F G) do if exist %d:\\build.cmd call %d:\\build.cmd").ok();
                typed = Instant::now();
            }
        }
        let limit = Duration::from_secs(if started { 3 * 3600 } else { 15 * 60 });
        if began.elapsed() > limit {
            let shot = run.join("setup.png");
            vm.monitor("setup", &format!("screendump {} -f png", shot.display())).ok();
            return Err(Error::other(format!("the setup VM does not get on; its screen is in {}", shot.display())));
        }
        let minutes = began.elapsed().as_secs() / 60;
        if minutes >= reported + 5 {
            reported = minutes;
            println!("    still working, {minutes} minutes so far");
        }
    }
    if said("ZWIN-RESULT=0;") {
        return Ok(());
    }
    // Keep what Windows said; the disk itself is made anew next time.
    let details = run.join("setup-windows.log");
    if let Ok(disk) = Mounted::new(packages, &work.join("disk"), true) {
        fs::copy(disk.0.join("log.txt"), &details).ok();
    }
    let qemu_log = fs::read_to_string(run.join("setup.log")).unwrap_or_default();
    Err(Error::other(format!("adding the packages failed; see {} {}", details.display(), qemu_log.trim())))
}

/// Types a line on the keyboard of the setup VM.
fn type_line(vm: &Vm, line: &str) -> io::Result<()> {
    for c in line.chars() {
        let key = match c {
            'a'..='z' | '0'..='9' => c.to_string(),
            'A'..='Z' => format!("shift-{}", c.to_ascii_lowercase()),
            ' ' => "spc".to_owned(),
            '%' => "shift-5".to_owned(),
            '(' => "shift-9".to_owned(),
            ')' => "shift-0".to_owned(),
            ':' => "shift-semicolon".to_owned(),
            '\\' => "backslash".to_owned(),
            '.' => "dot".to_owned(),
            _ => return Err(Error::other(format!("no key for {c:?}"))),
        };
        vm.monitor("setup", &format!("sendkey {key} 20"))?;
        sleep(Duration::from_millis(40));
    }
    vm.monitor("setup", "sendkey ret")
}

/// Starts the new Windows once, to turn test signing on for every later start and reset.
fn first_start(vm: &Vm) -> io::Result<()> {
    step("Starting Windows for the first time");
    vm.start(&Start { headless: true, ..Default::default() })?;
    let client = vm.ready()?;
    for args in [["/set", "{current}", "testsigning", "on"], ["/set", "{bootmgr}", "timeout", "0"]] {
        let out = client.capture(&[&["bcdedit.exe"][..], &args].concat())?;
        if out.code != 0 {
            return Err(Error::other(format!("bcdedit {}: {}", args.join(" "), out.text)));
        }
    }
    vm.stop(false)?;
    // Into the original, so that zwin reset keeps it.
    let disk = vm.root.join("img/vm.qcow2");
    run_tool(Command::new("qemu-img").args(["commit", "-q"]).arg(&disk))?;
    at(&disk, fs::remove_file(&disk))
}

/// Ends the VM when setup ends early.
struct Ended(Child);

impl Drop for Ended {
    fn drop(&mut self) {
        self.0.kill().ok();
        self.0.wait().ok();
    }
}

/// A disk image, mounted until it goes out of scope.
struct Mounted(PathBuf);

impl Mounted {
    fn new(image: &Path, mount_point: &Path, read_only: bool) -> io::Result<Self> {
        at(mount_point, fs::create_dir_all(mount_point))?;
        let mut attach = Command::new("hdiutil");
        attach.args(["attach", "-quiet", "-nobrowse", "-noautoopen"]);
        if read_only {
            attach.arg("-readonly");
        }
        run_tool(attach.arg("-mountpoint").arg(mount_point).arg(image))?;
        Ok(Self(mount_point.to_path_buf()))
    }
}

impl Drop for Mounted {
    fn drop(&mut self) {
        for args in [&["detach", "-quiet"][..], &["detach", "-quiet", "-force"]] {
            if Command::new("hdiutil").args(args).arg(&self.0).status().is_ok_and(|s| s.success()) {
                return;
            }
            sleep(Duration::from_secs(1));
        }
        eprintln!("zwin: {} is still mounted", self.0.display());
    }
}

pub fn doctor(vm: &Vm) -> io::Result<u8> {
    let windows = vm.root.join("img/win.raw").exists() && !vm.root.join("img/setup-unfinished").exists();
    let mut checks = vec![
        ("Homebrew", found("brew"), "get it from https://brew.sh"),
        ("QEMU", found("qemu-system-x86_64") && found("qemu-img"), "zwin setup --deps-only"),
        ("osslsigncode (sc create --sign)", found("osslsigncode"), "zwin setup --deps-only"),
        ("Windows", windows, "zwin setup"),
    ];
    if vm.pid().is_some() {
        let version = vm.answers();
        checks.push(("server in Windows", version.is_some(), "look at it with zwin shot, or: zwin restart --force"));
        if let Some(version) = version {
            checks.push(("same version in Windows", version == env!("CARGO_PKG_VERSION"), "zwin update-guest"));
        }
    }
    let mut out = io::stdout();
    let mut all = true;
    for (name, good, help) in checks {
        all &= good;
        if good {
            writeln!(out, "ok       {name}")?;
        } else {
            writeln!(out, "missing  {name}: {help}")?;
        }
    }
    writeln!(out, "VM       {}, files in {}", if vm.pid().is_some() { "on" } else { "off" }, vm.root.display())?;
    if let Some(free) = free_bytes(&vm.root) {
        writeln!(out, "space    {:.1} GB free", free as f64 / GIB as f64)?;
    }
    Ok(u8::from(!all))
}
