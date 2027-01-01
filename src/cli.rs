//! The command line: every command, its options and its help.

use std::path::PathBuf;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};

const EXAMPLES: &str = "\
Examples:
  First time
    zwin setup                                   install QEMU and Windows

  Run a program of this computer in Windows
    zwin exec ./app.exe                          copy, run, show the output, clean up
    zwin exec ./app.exe --verbose C:/data        with arguments
    zwin exec --dir C:/work --persist ./app.exe  run in C:/work and leave it there

  Run what is already in Windows
    zwin run C:/tools/app.exe --flag
    zwin run dir C:/
    zwin run \"type C:/log.txt | find \\\"error\\\"\"
    zwin shell

  Load a driver, make a service
    zwin sc create ./hello.sys                   copy, create, start
    zwin sc create ./hello.sys --sign --replace  test-sign it and replace the old one
    zwin sc delete hello                         stop, delete, remove the file

  Registry
    zwin reg get HKLM/SOFTWARE/MyApp
    zwin reg set HKLM/SOFTWARE/MyApp Level 3 --type dword

  Files and the VM
    zwin push ./folder C:/
    zwin pull C:/log.txt .
    zwin download https://example.com/tool.exe C:/tools/
    zwin disk resize 64
    zwin start --headless
    zwin shot screen.png

Windows paths: write C:/dir/file; the slashes are turned around for you. With backslashes the shell
needs quotes: 'C:\\dir\\file'.
Every command has its own examples: zwin <command> --help";

#[derive(Parser)]
#[command(version, about = "Run programs, load drivers and edit the registry in a Windows test VM", after_help = EXAMPLES)]
pub struct Cli {
    /// Use a `zwin serve` at this address instead of the local VM; the token comes from ZWIN_TOKEN or ZWIN_TOKEN_FILE
    #[arg(long, global = true, env = "ZWIN_HOST", value_name = "HOST:PORT")]
    pub host: Option<String>,
    #[command(subcommand)]
    pub command: Cmd,
}

#[derive(Subcommand)]
pub enum Cmd {
    /// Install everything: QEMU with Homebrew, Windows from Microsoft, and the disk
    #[command(after_help = "\
Downloads Windows Validation OS (about 2.5 GB) from Microsoft and prepares it: packages for network, graphics and
drivers, test signing for drivers, and the zwin server. Needs Homebrew and about 11 GB of free space while it works,
6 GB afterwards. It takes a while, as the VM is emulated. A stopped download goes on where it was.

Examples:
  zwin setup
  zwin setup --disk 64                a disk of 64 GB instead of 32
  zwin setup --iso ~/Downloads/ValidationOS.iso
  zwin setup --deps-only              only QEMU and the signing tool
  zwin setup --force                  make Windows anew; everything inside it is lost")]
    Setup(Setup),
    /// Check what zwin needs on this Mac
    Doctor,
    /// Start the VM with a window, or in the background with --headless
    #[command(after_help = "\
Examples:
  zwin start
  zwin start --headless
  zwin start --headless --memory 6G --cpus 4")]
    Start(Start),
    /// Shut Windows down and copy the shared disk's out folder back
    #[command(after_help = "\
Examples:
  zwin stop
  zwin stop --force      for a hung or crashed Windows")]
    Stop {
        /// Switch the VM off at once, for a hung or crashed Windows
        #[arg(long)]
        force: bool,
    },
    /// Stop the VM and start it again in the same mode
    Restart {
        /// Switch the VM off at once instead of shutting Windows down
        #[arg(long)]
        force: bool,
    },
    /// Show whether the VM runs and answers
    Status,
    /// Copy a program to Windows, run it there, show its output and remove it again
    #[command(
        visible_alias = "x",
        after_help = "\
The program runs in a new folder below C:/zwin/tmp, which is removed when it ends. Its output and exit code
become those of zwin. Ctrl-C stops it in Windows too. Options of zwin stand before the file; everything after
the file goes to the program.

Examples:
  zwin exec ./app.exe
  zwin exec ./app.exe --flag value C:/input.txt
  zwin exec --with ./helper.dll --with ./assets ./app.exe
  zwin exec --dir C:/work ./app.exe               run in C:/work, remove only what was copied
  zwin exec --dir C:/work --persist ./app.exe     run in C:/work and keep it
  zwin exec --timeout 30s ./test.exe              exit code 124 when the time is over
  zwin exec --fetch report.json ./test.exe        bring report.json back before the clean-up
  zwin exec --env LOG=debug --env MODE=fast ./app.exe
  zwin exec --detach ./window.exe                 do not wait; cleaned up when it ends
  zwin exec ./script.cmd one two
  echo hello | zwin exec ./reads-stdin.exe"
    )]
    Exec(Exec),
    /// Run a program or command that is in Windows
    #[command(after_help = "\
Options of zwin stand before the program; everything after it goes to the program. One quoted argument with
spaces is a whole command line for cmd.exe, so pipes and redirection work in it. A program of this computer
(./app.exe) is run as with zwin exec.

Examples:
  zwin run C:/tools/app.exe --flag \"two words\"
  zwin run dir C:/Windows
  zwin run \"dir C:/ | find \\\"sys\\\"\"
  zwin run \"echo hi > C:/hi.txt\"
  zwin run --cwd C:/work app.exe
  zwin run --timeout 1m C:/tests.exe
  zwin run --detach C:/window.exe
  zwin run cp C:/a.txt D:/b.txt
  zwin run mv C:/old C:/new
  printf 'line 1\\nline 2\\n' | zwin run sort

Input: what you type or pipe in goes to the program. In a shell loop that reads its own input, add -n:
  while read -r f; do zwin run -n type \"$f\"; done < list.txt")]
    Run {
        #[command(flatten)]
        options: RunOptions,
        /// The program or command, then its arguments
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true, value_name = "COMMAND")]
        args: Vec<String>,
    },
    /// Open a command prompt in Windows; end it with `exit` or Ctrl-D
    #[command(after_help = "\
Examples:
  zwin shell
  zwin shell --cwd C:/work
  zwin shell < commands.txt")]
    Shell {
        /// Folder to start in
        #[arg(long, value_name = "DIR")]
        cwd: Option<String>,
    },
    /// Copy files or folders to Windows
    #[command(after_help = "\
An existing folder, or a path that ends with /, receives the files inside it. With more than two paths the
last one is the destination.

Examples:
  zwin push ./app.exe                   to C:/app.exe
  zwin push ./app.exe C:/tools/new.exe
  zwin push ./folder C:/work/
  zwin push a.dll b.dll C:/tools/")]
    Push {
        /// Files or folders, then the destination (C:/ when it is left out)
        #[arg(required = true, value_name = "PATH")]
        paths: Vec<String>,
    },
    /// Copy a file or folder from Windows
    #[command(after_help = "\
Examples:
  zwin pull C:/log.txt
  zwin pull C:/Windows/Minidump ./dumps
  zwin pull C:/log.txt ./today.txt")]
    Pull {
        remote: String,
        #[arg(default_value = ".")]
        local: String,
    },
    /// Download a file from the internet into Windows
    #[command(
        visible_alias = "dl",
        after_help = "\
This Mac downloads the file and copies it to Windows, as the VM has no access to the internet.

Examples:
  zwin download https://example.com/tool.exe
  zwin download https://example.com/tool.exe C:/tools/
  zwin download https://example.com/latest C:/tools/tool.exe
  zwin download https://example.com/tool.exe --sha256 2cf24dba5fb0a30e..."
    )]
    Download {
        url: String,
        /// Destination in Windows; a path that ends with / is a folder
        #[arg(default_value = "C:/")]
        remote: String,
        /// Refuse the file when its SHA-256 is another one
        #[arg(long, value_name = "HEX")]
        sha256: Option<String>,
    },
    /// Delete files in Windows
    #[command(after_help = "\
Examples:
  zwin rm C:/log.txt C:/old.exe
  zwin rm -r C:/work")]
    Rm {
        /// Also delete folders and everything in them
        #[arg(short, long)]
        recursive: bool,
        #[arg(required = true)]
        paths: Vec<String>,
    },
    /// Drivers and services: copy, create and start in one step
    #[command(
        visible_alias = "service",
        after_help = "\
Any other verb goes to sc.exe as it is.

Examples:
  zwin sc create ./hello.sys
  zwin sc create ./hello.sys --sign --replace
  zwin sc create ./agent.exe --name agent --start auto
  zwin sc status hello
  zwin sc restart hello
  zwin sc list --drivers
  zwin sc delete hello
  zwin sc qc hello"
    )]
    Sc {
        #[command(subcommand)]
        command: Sc,
    },
    /// Read and change the registry
    #[command(
        visible_alias = "regedit",
        after_help = "\
Keys may be written with / instead of \\. Any other verb goes to reg.exe as it is.

Examples:
  zwin reg get HKLM/SOFTWARE/MyApp
  zwin reg get HKLM/SOFTWARE/MyApp Level
  zwin reg set HKLM/SOFTWARE/MyApp Level 3 --type dword
  zwin reg set HKLM/SOFTWARE/MyApp Name \"My app\"
  zwin reg delete HKLM/SOFTWARE/MyApp Level
  zwin reg delete HKLM/SOFTWARE/MyApp --recursive
  zwin reg export HKLM/SOFTWARE/MyApp ./myapp.reg
  zwin reg import ./myapp.reg"
    )]
    Reg {
        #[command(subcommand)]
        command: Reg,
    },
    /// List the processes in Windows
    #[command(after_help = "\
Examples:
  zwin ps
  zwin ps app          only names that contain \"app\"")]
    Ps {
        /// Show only processes whose name contains this text
        name: Option<String>,
    },
    /// End processes in Windows, by name or number
    #[command(after_help = "\
Examples:
  zwin kill app.exe
  zwin kill 1234 5678")]
    Kill {
        #[arg(required = true, value_name = "NAME|PID")]
        targets: Vec<String>,
    },
    /// Show or change the size of the Windows disk
    #[command(after_help = "\
Examples:
  zwin disk
  zwin disk resize 64        64 GB; restarts the VM, files stay")]
    Disk {
        #[command(subcommand)]
        command: Option<Disk>,
    },
    /// Save a screenshot of the VM
    Shot {
        #[arg(default_value = "zwin.png")]
        file: PathBuf,
    },
    /// Put Windows back to its first state; everything changed inside it is lost
    Reset,
    /// Put this version's server into the running VM, without a restart; programs started by zwin may end
    UpdateGuest,
    /// Print the completion script of a shell
    #[command(after_help = "\
Examples:
  zwin completions zsh > ~/.zfunc/_zwin
  zwin completions bash > ~/.local/share/bash-completion/completions/zwin")]
    Completions { shell: clap_complete::Shell },
    /// Serve requests; runs inside Windows
    #[command(hide = cfg!(unix))]
    Serve(Serve),
    /// Replaces the running server with this file; started by update-guest
    #[command(hide = true)]
    ReplaceServer(Serve),
}

#[derive(clap::Args)]
pub struct Setup {
    /// Size of the Windows disk in GB; it grows on this Mac only as it is filled
    #[arg(long, value_name = "GB", default_value_t = 32, value_parser = clap::value_parser!(u64).range(32..=2048))]
    pub disk: u64,
    /// Use this Validation OS image instead of downloading it
    #[arg(long, value_name = "FILE")]
    pub iso: Option<PathBuf>,
    /// Where to download the image from
    #[arg(long, default_value = "https://aka.ms/DownloadValidationOS", conflicts_with = "iso")]
    pub url: String,
    /// Keep the downloaded image
    #[arg(long)]
    pub keep_iso: bool,
    /// Install QEMU and the signing tool only
    #[arg(long)]
    pub deps_only: bool,
    /// Make Windows anew; everything inside the present one is lost
    #[arg(long)]
    pub force: bool,
}

#[derive(Subcommand)]
pub enum Disk {
    /// Make the disk larger
    Resize {
        #[arg(value_name = "GB", value_parser = clap::value_parser!(u64).range(33..=2048))]
        size: u64,
    },
}

#[derive(clap::Args)]
pub struct Start {
    /// Run in the background without a window
    #[arg(long)]
    pub headless: bool,
    /// Memory of the VM
    #[arg(long, env = "ZWIN_MEMORY", default_value = "3G")]
    pub memory: String,
    /// Processor cores of the VM
    #[arg(long, env = "ZWIN_CPUS", default_value_t = 2, value_parser = clap::value_parser!(u8).range(1..=64))]
    pub cpus: u8,
}

/// The defaults of the command line, with the settings from the environment.
impl Default for Start {
    fn default() -> Self {
        let var = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
        Self {
            headless: false,
            memory: var("ZWIN_MEMORY").unwrap_or_else(|| "3G".to_owned()),
            cpus: var("ZWIN_CPUS").and_then(|v| v.parse().ok()).unwrap_or(2),
        }
    }
}

#[derive(clap::Args)]
pub struct Serve {
    /// Address to listen on. The connection is not encrypted: use it on a trusted network only
    #[arg(long, default_value = "0.0.0.0")]
    pub listen: String,
    #[arg(long, default_value_t = 7777)]
    pub port: u16,
    /// File with the secret that clients must send
    #[arg(long)]
    pub token_file: PathBuf,
}

#[derive(clap::Args, Default)]
pub struct RunOptions {
    /// Do not wait for it to end (for programs with a window)
    #[arg(short, long)]
    pub detach: bool,
    /// Folder in Windows to run in
    #[arg(long, value_name = "DIR")]
    pub cwd: Option<String>,
    /// Set an environment variable; may be repeated
    #[arg(short, long, value_name = "NAME=VALUE", value_parser = env_pair)]
    pub env: Vec<String>,
    /// Stop it after this time (500ms, 30s, 5m, 1h) with exit code 124
    #[arg(short, long, value_name = "TIME", value_parser = duration, conflicts_with = "detach")]
    pub timeout: Option<Duration>,
    /// Give the program no input
    #[arg(short = 'n', long)]
    pub no_stdin: bool,
}

#[derive(clap::Args)]
pub struct Exec {
    #[command(flatten)]
    pub options: RunOptions,
    /// Folder in Windows to copy to and run in, instead of a temporary one
    #[arg(long, value_name = "DIR")]
    pub dir: Option<String>,
    /// Leave the copied files in Windows
    #[arg(short, long, visible_alias = "keep")]
    pub persist: bool,
    /// Copy this file or folder next to the program; may be repeated
    #[arg(short, long, value_name = "PATH")]
    pub with: Vec<PathBuf>,
    /// Bring this file or folder back when the program ends; relative to its folder; may be repeated
    #[arg(short, long, value_name = "PATH", conflicts_with = "detach")]
    pub fetch: Vec<String>,
    /// The program or script on this computer, then its arguments
    // One list: with a field of its own for the file, clap takes the first option after it for zwin.
    #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true, value_name = "FILE")]
    pub command: Vec<String>,
}

#[derive(Subcommand)]
pub enum Sc {
    /// Copy a driver (.sys) or service (.exe) to Windows, create its service and start it
    #[command(after_help = "\
The file goes to C:/zwin/services/<name>/. A path that is in Windows already (C:/...) is used where it is.
Windows loads only signed drivers; with test signing on in the VM, --sign is enough.

Examples:
  zwin sc create ./hello.sys
  zwin sc create ./hello.sys --sign --replace
  zwin sc create ./hello.sys --name demo --no-start
  zwin sc create C:/drivers/hello.sys
  zwin sc create ./filter.sys --type filesys
  zwin sc create ./agent.exe --start auto -- --port 9000
  zwin sc create hello type= kernel binPath= C:/hello.sys     the form of sc.exe works too")]
    Create(ScCreate),
    /// Start a service or driver
    Start { name: String },
    /// Stop a service or driver
    Stop { name: String },
    /// Stop a service or driver and start it again
    Restart { name: String },
    /// Show the state of a service or driver
    #[command(visible_alias = "query")]
    Status { name: String },
    /// List services, or drivers with --drivers
    List {
        /// List drivers instead of services
        #[arg(long)]
        drivers: bool,
        /// Also list stopped ones
        #[arg(short, long)]
        all: bool,
    },
    /// Stop and delete a service or driver, with the file `sc create` copied
    #[command(visible_alias = "rm")]
    Delete { name: String },
    #[command(external_subcommand)]
    Other(Vec<String>),
}

#[derive(clap::Args)]
pub struct ScCreate {
    /// The .sys or .exe: on this computer, or in Windows when it starts with a drive (C:/...)
    pub file: String,
    /// Name of the service; the file name without its extension when left out
    #[arg(long)]
    pub name: Option<String>,
    /// Kind of service; kernel for .sys and own for .exe when left out
    #[arg(long = "type", value_enum)]
    pub kind: Option<ServiceType>,
    /// When Windows starts it
    #[arg(long, value_enum, default_value = "demand")]
    pub start: StartType,
    /// Create it only
    #[arg(long)]
    pub no_start: bool,
    /// Stop and delete a service of the same name first
    #[arg(long)]
    pub replace: bool,
    /// Test-sign the file first; needs openssl and osslsigncode on this computer
    #[arg(long)]
    pub sign: bool,
    /// Arguments of the service program, after --
    pub args: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
pub enum ServiceType {
    Kernel,
    Filesys,
    Own,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
pub enum StartType {
    Demand,
    Auto,
    System,
    Boot,
    Disabled,
}

#[derive(Subcommand)]
pub enum Reg {
    /// Show a key, or one value of it
    #[command(visible_alias = "query")]
    Get {
        key: String,
        /// Name of the value; @ is the default value
        value: Option<String>,
        /// Also show the keys below it
        #[arg(short, long, conflicts_with = "value")]
        recursive: bool,
    },
    /// Write a value; makes the key when it does not exist
    #[command(after_help = "\
Examples:
  zwin reg set HKLM/SOFTWARE/MyApp Name \"My app\"
  zwin reg set HKLM/SOFTWARE/MyApp Level 3 --type dword
  zwin reg set HKLM/SOFTWARE/MyApp Path '%SystemRoot%\\app' --type expand
  zwin reg set HKLM/SOFTWARE/MyApp List 'one\\0two' --type multi
  zwin reg set HKLM/SOFTWARE/MyApp Raw 00ff10 --type binary
  zwin reg set HKLM/SOFTWARE/MyApp @ text           the default value")]
    Set {
        key: String,
        /// Name of the value; @ is the default value
        value: String,
        #[arg(allow_hyphen_values = true)]
        data: String,
        #[arg(short, long = "type", value_enum, default_value = "sz")]
        kind: RegType,
    },
    /// Make an empty key
    Create { key: String },
    /// Delete a value, or a whole key with --recursive
    #[command(visible_alias = "rm")]
    Delete {
        key: String,
        /// Name of the value; @ is the default value
        #[arg(required_unless_present = "recursive", conflicts_with = "recursive")]
        value: Option<String>,
        /// Delete the key with everything below it
        #[arg(short, long)]
        recursive: bool,
    },
    /// Save a key as a .reg file on this computer
    Export { key: String, file: String },
    /// Load a .reg file of this computer
    Import { file: PathBuf },
    #[command(external_subcommand)]
    Other(Vec<String>),
}

#[derive(Clone, Copy, ValueEnum)]
pub enum RegType {
    Sz,
    Dword,
    Qword,
    Expand,
    Multi,
    Binary,
}

fn env_pair(s: &str) -> Result<String, String> {
    match s.split_once('=') {
        Some((name, _)) if !name.is_empty() => Ok(s.to_owned()),
        _ => Err("expected NAME=VALUE".to_owned()),
    }
}

fn duration(s: &str) -> Result<Duration, String> {
    let digits = s.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let factor = match &s[digits.len()..] {
        "ms" => 1,
        "" | "s" => 1000,
        "m" => 60_000,
        "h" => 3_600_000,
        _ => return Err("expected a time such as 500ms, 30s, 5m or 1h".to_owned()),
    };
    match digits.parse::<u64>().ok().and_then(|n| n.checked_mul(factor)) {
        Some(ms) if ms > 0 => Ok(Duration::from_millis(ms)),
        _ => Err("expected a time such as 500ms, 30s, 5m or 1h".to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn durations() {
        assert_eq!(duration("500ms"), Ok(Duration::from_millis(500)));
        assert_eq!(duration("30"), Ok(Duration::from_secs(30)));
        assert_eq!(duration("5m"), Ok(Duration::from_secs(300)));
        for bad in ["", "s", "0", "5x", "-1", "99999999999999999999h"] {
            assert!(duration(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn exec_passes_the_programs_own_flags_on() {
        let cli = Cli::try_parse_from(["zwin", "exec", "--persist", "a.exe", "--persist", "-d", "--", "x"]).unwrap();
        let Cmd::Exec(exec) = cli.command else { panic!() };
        assert!(exec.persist && !exec.options.detach);
        assert_eq!(exec.command, ["a.exe", "--persist", "-d", "--", "x"]);
    }

    #[test]
    fn sc_accepts_the_form_of_sc_exe_and_other_verbs() {
        let cli =
            Cli::try_parse_from(["zwin", "sc", "create", "a", "type=", "kernel", "binPath=", "C:/a.sys"]).unwrap();
        let Cmd::Sc { command: Sc::Create(create) } = cli.command else { panic!() };
        assert_eq!(create.args, ["type=", "kernel", "binPath=", "C:/a.sys"]);
        let cli = Cli::try_parse_from(["zwin", "sc", "qc", "a"]).unwrap();
        assert!(matches!(cli.command, Cmd::Sc { command: Sc::Other(args) } if args == ["qc", "a"]));
    }

    #[test]
    fn deleting_a_whole_key_needs_recursive() {
        assert!(Cli::try_parse_from(["zwin", "reg", "delete", "HKLM/a"]).is_err());
        assert!(Cli::try_parse_from(["zwin", "reg", "delete", "HKLM/a", "-r"]).is_ok());
    }
}
