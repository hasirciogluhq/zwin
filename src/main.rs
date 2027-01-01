//! zwin: one program for the Mac side (everything the user types) and the Windows side (serve).

mod cli;
mod client;
mod paths;
mod proto;
mod registry;
mod services;

#[cfg(unix)]
mod gpt;
#[cfg(windows)]
mod serve;
#[cfg(unix)]
mod setup;
#[cfg(unix)]
mod vm;
#[cfg(windows)]
mod win;

use std::io::{self, Error};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{CommandFactory, Parser};

use cli::{Cli, Cmd, Exec};
use client::Client;

/// The folder with the VM and the signing certificate.
fn home() -> io::Result<PathBuf> {
    if let Some(dir) = std::env::var_os("ZWIN_HOME").filter(|d| !d.is_empty()) {
        return std::path::absolute(dir);
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    Ok(PathBuf::from(home.ok_or_else(|| Error::other("the home folder is unknown; set ZWIN_HOME"))?).join(".window-vm"))
}

/// Commands for a Windows that runs somewhere.
fn in_windows(client: &Client, command: Cmd) -> io::Result<u8> {
    match command {
        Cmd::Exec(exec) => client.exec(exec),
        Cmd::Run { options, args } => {
            if is_local_program(&args[0]) {
                let (with, fetch) = (Vec::new(), Vec::new());
                return client.exec(Exec { options, dir: None, persist: false, with, fetch, command: args });
            }
            client.run(options, args)
        }
        Cmd::Shell { cwd } => client.shell(cwd),
        Cmd::Push { paths } => client.push(paths),
        Cmd::Pull { remote, local } => client.pull(&remote, &local).map(|()| 0),
        Cmd::Download { url, remote, sha256 } => client.download(&url, &remote, sha256.as_deref()),
        Cmd::Rm { recursive, paths } => client.remove(&paths, recursive).map(|()| 0),
        Cmd::Sc { command } => services::run(client, command),
        Cmd::Reg { command } => registry::run(client, command),
        Cmd::Ps { name } => client.processes(name.as_deref()),
        Cmd::Kill { targets } => client.kill(&targets),
        _ => Err(Error::other("this command is for the local VM and does not work with --host")),
    }
}

/// ./app.exe, ../app.exe or /Users/me/app.exe; not /s, and not a bare name, which is one in Windows.
fn is_local_program(arg: &str) -> bool {
    ["./", "../", "/"].iter().any(|p| arg.starts_with(p)) && Path::new(arg).is_file()
}

#[cfg(unix)]
fn on_this_computer(command: Cmd) -> io::Result<u8> {
    let vm = vm::Vm::new()?;
    match command {
        Cmd::Setup(options) => setup::run(&vm, &options),
        Cmd::Doctor => setup::doctor(&vm),
        Cmd::Start(options) => vm.start(&options),
        Cmd::Stop { force } => vm.stop(force),
        Cmd::Restart { force } => vm.restart(force),
        Cmd::Status => vm.status(),
        Cmd::Disk { command: None } => vm.disk_info(),
        Cmd::Disk { command: Some(cli::Disk::Resize { size }) } => vm.disk_resize(size),
        Cmd::Shot { file } => vm.shot(&file),
        Cmd::Reset => vm.reset(),
        Cmd::UpdateGuest => vm.update_guest(),
        Cmd::Serve(_) | Cmd::ReplaceServer(_) => Err(Error::other("this command runs inside Windows only")),
        other => in_windows(vm.ready()?, other),
    }
}

#[cfg(windows)]
fn on_this_computer(command: Cmd) -> io::Result<u8> {
    match command {
        Cmd::Serve(options) => serve::serve(&options).map(|()| 0),
        Cmd::ReplaceServer(options) => serve::replace(&options).map(|()| 0),
        _ => Err(Error::other("inside Windows only serve works without --host")),
    }
}

fn dispatch(cli: Cli) -> io::Result<u8> {
    if let Cmd::Completions { shell } = cli.command {
        clap_complete::generate(shell, &mut Cli::command(), "zwin", &mut io::stdout());
        return Ok(0);
    }
    match cli.host.filter(|h| !h.is_empty()) {
        Some(host) => in_windows(&Client::remote(&host)?, cli.command),
        None => on_this_computer(cli.command),
    }
}

fn main() -> ExitCode {
    match dispatch(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("zwin: {e}");
            ExitCode::FAILURE
        }
    }
}
