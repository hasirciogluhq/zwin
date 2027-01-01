//! `zwin sc`: drivers and services, through sc.exe in Windows.

use std::fs;
use std::io::{self, Error};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use crate::cli::{Sc, ScCreate, ServiceType, StartType};
use crate::client::{unique, Client, Output};
use crate::paths::{is_drive_path, windows_path};
use crate::proto::{at, base_name, GUEST_DIR, PUSH};

const NOT_FOUND: u32 = 1060;
const NOT_ACTIVE: u32 = 1062;
const ALREADY_RUNNING: u32 = 1056;
const MARKED_FOR_DELETE: u32 = 1072;

pub fn run(client: &Client, command: Sc) -> io::Result<u8> {
    match command {
        Sc::Create(create) => return self::create(client, create),
        Sc::Start { name } => start(client, &name)?,
        Sc::Stop { name } => stop(client, &name)?,
        Sc::Restart { name } => {
            stop(client, &name)?;
            start(client, &name)?;
        }
        Sc::Status { name } => return client.show(sc(&["queryex", &name])),
        Sc::List { drivers, all } => {
            let kind = if drivers { "driver" } else { "service" };
            // Only the running ones is what sc.exe does without state=.
            let state: &[&str] = if all { &["state=", "all"] } else { &[] };
            return list(client, &[&["query", "type=", kind][..], state, &["bufsize=", "200000"]].concat());
        }
        Sc::Delete { name } => delete(client, &name)?,
        Sc::Other(args) => {
            let args: Vec<String> = args.iter().map(|a| windows_path(a)).collect();
            return client.show(sc(&args.iter().map(String::as_str).collect::<Vec<_>>()));
        }
    }
    Ok(0)
}

fn sc(args: &[&str]) -> Vec<String> {
    std::iter::once(&"sc.exe").chain(args).map(|a| (*a).to_owned()).collect()
}

fn capture(client: &Client, args: &[&str]) -> io::Result<Output> {
    let args: Vec<&str> = std::iter::once("sc.exe").chain(args.iter().copied()).collect();
    client.capture(&args)
}

fn create(client: &Client, create: ScCreate) -> io::Result<u8> {
    // zwin sc create NAME type= kernel binPath= C:/a.sys, as one would write it for sc.exe.
    if create.args.iter().any(|a| a.to_ascii_lowercase().starts_with("binpath=")) {
        let mut args = vec!["create".to_owned(), create.file];
        args.extend(create.args.iter().map(|a| windows_path(a)));
        return client.show(sc(&args.iter().map(String::as_str).collect::<Vec<_>>()));
    }

    let in_windows = is_drive_path(&create.file);
    let file_name = create.file.rsplit(['/', '\\']).next().unwrap_or_default().to_owned();
    let (stem, extension) = file_name.rsplit_once('.').unwrap_or((&file_name, ""));
    let kind = match (create.kind, extension.to_ascii_lowercase().as_str()) {
        (Some(kind), _) => kind,
        (None, "sys") => ServiceType::Kernel,
        (None, "exe") => ServiceType::Own,
        _ => return Err(Error::other(format!("{}: neither .sys nor .exe; say what it is with --type", create.file))),
    };
    if kind != ServiceType::Own && !create.args.is_empty() {
        return Err(Error::other("a driver takes no arguments"));
    }
    if create.sign && in_windows {
        return Err(Error::other("--sign needs a file on this computer"));
    }
    let name = create.name.as_deref().unwrap_or(stem);
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\', ':', '"', '*', '?']) {
        return Err(Error::other(format!("{name:?} cannot be the name of a service; choose one with --name")));
    }
    if !in_windows {
        at(Path::new(&create.file), fs::metadata(&create.file))?;
    }

    if capture(client, &["query", name])?.code != NOT_FOUND {
        if !create.replace {
            return Err(Error::other(format!("the service {name} exists already; add --replace to replace it")));
        }
        remove_service(client, name)?;
    }

    let path = if in_windows {
        windows_path(&create.file)
    } else {
        let dir = format!("{}\\", service_dir(name));
        if create.sign {
            let signed = sign(Path::new(&create.file), &file_name)?;
            let sent = client.send_path(PUSH, &signed, &dir);
            fs::remove_dir_all(signed.parent().unwrap_or(&signed)).ok();
            sent?
        } else {
            client.send_path(PUSH, Path::new(&create.file), &dir)?
        }
    };
    let mut command = if path.contains(' ') || !create.args.is_empty() { format!("\"{path}\"") } else { path.clone() };
    for arg in &create.args {
        let arg = windows_path(arg);
        command += &if arg.is_empty() || arg.contains([' ', '\t']) { format!(" \"{arg}\"") } else { format!(" {arg}") };
    }
    let kind = match kind {
        ServiceType::Kernel => "kernel",
        ServiceType::Filesys => "filesys",
        ServiceType::Own => "own",
    };
    let start_type = match create.start {
        StartType::Demand => "demand",
        StartType::Auto => "auto",
        StartType::System => "system",
        StartType::Boot => "boot",
        StartType::Disabled => "disabled",
    };
    let made = capture(client, &["create", name, "type=", kind, "start=", start_type, "binPath=", &command])?;
    if made.code != 0 {
        if !in_windows {
            client.remove(&[service_dir(name)], true).ok();
        }
        return Err(failure("create", name, &made));
    }
    println!("created {name}: {path}");
    if create.no_start || create.start == StartType::Disabled {
        return Ok(0);
    }
    if let Err(e) = start(client, name) {
        return Err(Error::other(format!("{e}\nThe service stays; remove it with: zwin sc delete {name}")));
    }
    Ok(0)
}

fn service_dir(name: &str) -> String {
    format!("{GUEST_DIR}\\services\\{name}")
}

fn start(client: &Client, name: &str) -> io::Result<()> {
    let out = capture(client, &["start", name])?;
    match out.code {
        0 => {
            // A service reports START_PENDING first and may still fail.
            let state = wait_while(client, name, "START_PENDING")?;
            if !state.contains("RUNNING") {
                return Err(Error::other(format!("{name} started and stopped again:\n{state}")));
            }
            println!("started {name}");
            Ok(())
        }
        ALREADY_RUNNING => {
            println!("{name} runs already");
            Ok(())
        }
        _ => Err(failure("start", name, &out)),
    }
}

fn stop(client: &Client, name: &str) -> io::Result<()> {
    let out = capture(client, &["stop", name])?;
    match out.code {
        0 => {
            let state = wait_while(client, name, "STOP_PENDING")?;
            if !state.contains("STOPPED") {
                return Err(Error::other(format!("{name} does not stop:\n{state}")));
            }
            println!("stopped {name}");
            Ok(())
        }
        NOT_ACTIVE => Ok(()),
        _ => Err(failure("stop", name, &out)),
    }
}

/// Waits up to 30 s for a state to pass and returns what sc.exe says then. State names are the same in every language.
fn wait_while(client: &Client, name: &str, pending: &str) -> io::Result<String> {
    let began = Instant::now();
    loop {
        let out = capture(client, &["query", name])?;
        if !out.text.contains(pending) || began.elapsed() > Duration::from_secs(30) {
            return Ok(out.text);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn remove_service(client: &Client, name: &str) -> io::Result<()> {
    let stopped = stop(client, name);
    let out = capture(client, &["delete", name])?;
    if out.code != 0 && out.code != MARKED_FOR_DELETE {
        return Err(failure("delete", name, &out));
    }
    if let Err(e) = stopped {
        return Err(Error::other(format!("{e}\n{name} is gone after a restart of Windows: zwin restart")));
    }
    Ok(())
}

fn delete(client: &Client, name: &str) -> io::Result<()> {
    remove_service(client, name)?;
    // Only what `create` copied; a file of the user stays.
    let dir = service_dir(name);
    let listed = client.capture(&["cmd.exe", "/c", "dir", "/b", &dir])?;
    if listed.code == 0 {
        client.remove(&[dir], true)?;
    }
    println!("deleted {name}");
    Ok(())
}

fn list(client: &Client, args: &[&str]) -> io::Result<u8> {
    let out = capture(client, args)?;
    if out.code != 0 {
        return Err(failure("list", "services", &out));
    }
    let mut name = "";
    for line in out.text.lines() {
        if let Some(n) = line.strip_prefix("SERVICE_NAME:") {
            name = n.trim();
        } else if line.trim_start().starts_with("STATE") {
            println!("{:<16} {name}", line.split_whitespace().last().unwrap_or_default());
        }
    }
    Ok(0)
}

fn failure(verb: &str, name: &str, out: &Output) -> Error {
    let hint = match out.code {
        2 | 3 => "the file of the service is not there",
        193 | 216 => "the file is not a 64-bit Windows program or driver",
        NOT_FOUND => "see the names with: zwin sc list --all (--drivers)",
        1052 => "it cannot be stopped; a driver needs an unload routine for that",
        1053 => "the program does not act as a Windows service; run a normal program with: zwin exec",
        1275 => "Windows blocks this driver",
        577 => {
            "the driver has no valid signature. Use --sign, with test signing on in Windows:\n\
             zwin run bcdedit /set testsigning on && zwin restart"
        }
        _ => "",
    };
    let detail: Vec<&str> = out.text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let hint = if hint.is_empty() { String::new() } else { format!("\nHint: {hint}") };
    Error::other(format!("cannot {verb} {name}: {}{hint}", detail.join(" ")))
}

/// Test-signs a copy of the file and returns it, in a new folder of its own.
fn sign(file: &Path, name: &str) -> io::Result<PathBuf> {
    let cert = crate::home()?.join("cert");
    at(&cert, fs::create_dir_all(&cert))?;
    let (key, crt) = (cert.join("test.key"), cert.join("test.crt"));
    if !key.exists() || !crt.exists() {
        tool(
            Command::new("openssl")
                .args(["req", "-x509", "-newkey", "rsa:2048", "-sha256", "-nodes", "-days", "3650"])
                .args(["-subj", "/CN=zwin test signing", "-addext", "basicConstraints=critical,CA:FALSE"])
                .args(["-addext", "keyUsage=critical,digitalSignature", "-addext", "extendedKeyUsage=codeSigning"])
                .arg("-keyout")
                .arg(&key)
                .arg("-out")
                .arg(&crt),
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            at(&key, fs::set_permissions(&key, fs::Permissions::from_mode(0o600)))?;
        }
    }
    let dir = std::env::temp_dir().join(format!("zwin-{}", unique()));
    at(&dir, fs::create_dir(&dir))?;
    let signed = dir.join(name);
    let result = tool(
        Command::new("osslsigncode")
            .args(["sign", "-h", "sha256", "-certs"])
            .arg(&crt)
            .arg("-key")
            .arg(&key)
            .arg("-in")
            .arg(file)
            .arg("-out")
            .arg(&signed),
    );
    if let Err(e) = result {
        fs::remove_dir_all(&dir).ok();
        return Err(e);
    }
    println!("signed {} with {}", base_name(file)?, crt.display());
    Ok(signed)
}

fn tool(command: &mut Command) -> io::Result<()> {
    let name = command.get_program().to_string_lossy().into_owned();
    let out = command.output().map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => Error::other(format!("{name} is not installed; run: zwin setup --deps-only")),
        kind => Error::new(kind, format!("{name}: {e}")),
    })?;
    if out.status.success() {
        return Ok(());
    }
    let message = [out.stdout, out.stderr].concat();
    Err(Error::other(format!("{name} failed: {}", String::from_utf8_lossy(&message).trim())))
}
