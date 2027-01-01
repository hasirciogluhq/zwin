# zwin

Run Windows programs, load drivers and edit the registry from the macOS terminal. zwin installs and controls a small
Windows VM and does everything through one command.

```sh
zwin exec ./app.exe             # copy it to Windows, run it, show its output, clean up
zwin sc create ./hello.sys      # copy the driver, create its service, start it
zwin reg get HKLM/SOFTWARE/MyApp
```

## Install

Needs macOS. Works in sh, bash and zsh:

```sh
curl -fsSL https://raw.githubusercontent.com/hasirciogluhq/zwin/main/install.sh | sh
zwin setup
```

`zwin setup` installs QEMU with [Homebrew](https://brew.sh), downloads Windows Validation OS (about 2.5 GB) from
Microsoft and prepares it. It needs about 11 GB of free space while it works and 6 GB afterwards. Windows is emulated on
Apple silicon, so this takes a while. The use of Windows is subject to Microsoft's license terms.

Options of the install script stand after `-s --`:

```sh
curl -fsSL https://raw.githubusercontent.com/hasirciogluhq/zwin/main/install.sh | sh -s -- --version 1.0.0
```

| Option | Meaning |
| --- | --- |
| `--version VERSION` | this version instead of the latest one |
| `--dir DIR` | install to `DIR` instead of `~/.local/bin` |
| `--arch ARCH` | `arm64` or `x86_64` instead of the one of this Mac |
| `--setup` | run `zwin setup` afterwards |
| `--uninstall` | remove zwin; the VM stays |

The script checks the SHA-256 of what it downloads.

## Use

Every command has examples: `zwin <command> --help`. Write Windows paths with slashes (`C:/dir/file`); zwin turns them
around. The VM starts by itself when a command needs it.

### Programs

```sh
zwin exec ./app.exe --flag value              # temporary folder, removed when it ends
zwin exec --with ./helper.dll ./app.exe       # with files next to it
zwin exec --dir C:/work --persist ./app.exe   # in this folder, and it stays there
zwin exec --timeout 30s ./test.exe            # exit code 124 when the time is over
zwin exec --fetch report.json ./test.exe      # bring a result file back
zwin exec --detach ./window.exe               # do not wait

zwin run C:/tools/app.exe --flag              # something that is in Windows already
zwin run "dir C:/ | find \"sys\""             # one quoted argument is a whole command line
echo hello | zwin run sort                    # input goes to the program
zwin shell                                    # a command prompt, line by line
zwin ps
zwin kill app.exe
```

Output and exit code are those of the program. An exit code above 255, which a Mac program cannot have, becomes 1 and
is printed. Ctrl-C ends the program in Windows with everything it started.

`exec` with `--dir` but without `--persist` removes only what it copied, and refuses to replace a file that was there.

In a shell loop that reads its own input, use `zwin run -n`, as with `ssh -n`.

### Drivers and services

```sh
zwin sc create ./hello.sys                    # a driver: copy, create, start
zwin sc create ./hello.sys --sign --replace   # test-sign it, replace the one that is there
zwin sc create ./agent.exe --start auto       # a service program
zwin sc status hello
zwin sc restart hello
zwin sc list --drivers
zwin sc delete hello                          # stop, delete, remove the file
```

`--sign` makes a test certificate in `~/.window-vm/cert` the first time. `zwin setup` turns test signing on in Windows.

### Registry

```sh
zwin reg get HKLM/SOFTWARE/MyApp Level
zwin reg set HKLM/SOFTWARE/MyApp Level 3 --type dword
zwin reg delete HKLM/SOFTWARE/MyApp Level
zwin reg export HKLM/SOFTWARE/MyApp ./myapp.reg
zwin reg import ./myapp.reg
```

Other verbs of `sc` and `reg` go to `sc.exe` and `reg.exe` as they are.

### Files

```sh
zwin push ./folder C:/work/
zwin pull C:/Windows/Minidump ./dumps
zwin rm -r C:/work
zwin download https://example.com/tool.exe C:/tools/
```

The VM has no access to the network: `download` runs on the Mac and copies the file over.

### The VM

```sh
zwin start --headless --memory 6G --cpus 4
zwin status
zwin shot screen.png
zwin disk resize 64       # GB
zwin restart
zwin stop                 # --force when Windows hangs
zwin reset                # back to the state after setup; everything inside is lost
zwin doctor               # what is missing on this Mac
zwin update-guest         # after an update of zwin, when the VM runs
```

| Variable | Meaning |
| --- | --- |
| `ZWIN_HOME` | folder of the VM, `~/.window-vm` by default |
| `ZWIN_MEMORY`, `ZWIN_CPUS` | memory (`3G`) and cores (`2`) of the VM |
| `ZWIN_PORT` | port on this Mac that leads to the VM, `47777` by default; with `ZWIN_HOME` it makes a second VM possible |
| `ZWIN_HOST` | as `--host`: use another Windows, see below |
| `ZWIN_TOKEN`, `ZWIN_TOKEN_FILE` | its token |

Files in `~/.window-vm/shared` appear on a second drive in Windows at the next start. What a program writes to the `out`
folder there comes back to `shared/out` with `zwin stop`. An `autorun.cmd` there runs at every start.

### Another Windows

`zwin.exe` from the [releases](https://github.com/hasirciogluhq/zwin/releases) is the server:

```bat
zwin.exe serve --token-file C:\token.txt
```

```sh
ZWIN_TOKEN=secret zwin --host 192.168.1.20:7777 exec ./app.exe
```

Whoever has the token can run anything there, and the connection is not encrypted. Use it only in a network you trust
or through an SSH tunnel.

## Build

```sh
cargo install cargo-xwin
scripts/build.sh --install
cargo test                # without Windows
scripts/test-vm.sh        # against the running VM
```

Commits follow [Conventional Commits](https://www.conventionalcommits.org). release-please collects them in a release
pull request; merging it builds and tests all files and then publishes the release.

## License

[Apache-2.0](LICENSE)
