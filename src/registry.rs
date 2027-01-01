//! `zwin reg`: the registry, through reg.exe in Windows.

use std::io::{self, Error};
use std::path::Path;

use crate::cli::{Reg, RegType};
use crate::client::{temp_dir, Client};
use crate::paths::{registry_key, windows_path};
use crate::proto::PUSH;

pub fn run(client: &Client, command: Reg) -> io::Result<u8> {
    match command {
        Reg::Export { key, file } => return export(client, &key, &file),
        Reg::Import { file } => return import(client, &file),
        _ => {}
    }
    client.show(arguments(command))
}

/// The reg.exe command for everything that needs no file.
fn arguments(command: Reg) -> Vec<String> {
    let mut args = vec!["reg.exe".to_owned()];
    let mut add = |more: &[&str]| args.extend(more.iter().map(|a| (*a).to_owned()));
    match command {
        Reg::Get { key, value, recursive } => {
            add(&["query", &registry_key(&key)]);
            if let Some(value) = value {
                add(&name(&value));
            }
            if recursive {
                add(&["/s"]);
            }
        }
        Reg::Set { key, value, data, kind } => {
            let kind = match kind {
                RegType::Sz => "REG_SZ",
                RegType::Dword => "REG_DWORD",
                RegType::Qword => "REG_QWORD",
                RegType::Expand => "REG_EXPAND_SZ",
                RegType::Multi => "REG_MULTI_SZ",
                RegType::Binary => "REG_BINARY",
            };
            add(&["add", &registry_key(&key)]);
            add(&name(&value));
            add(&["/t", kind, "/d", &data, "/f"]);
        }
        Reg::Create { key } => add(&["add", &registry_key(&key), "/f"]),
        Reg::Delete { key, value, .. } => {
            add(&["delete", &registry_key(&key)]);
            if let Some(value) = value {
                add(&name(&value));
            }
            add(&["/f"]);
        }
        Reg::Other(given) => {
            for (i, arg) in given.iter().enumerate() {
                let is_hive = ["HKLM/", "HKCU/", "HKCR/", "HKU/", "HKCC/", "HKEY_"]
                    .iter()
                    .any(|h| arg.to_ascii_uppercase().starts_with(h));
                // Only the key comes right after the verb; later arguments may be data.
                add(&[&if i == 1 && is_hive { registry_key(arg) } else { windows_path(arg) }]);
            }
        }
        Reg::Export { .. } | Reg::Import { .. } => unreachable!("handled by run"),
    }
    args
}

fn name(value: &str) -> Vec<&str> {
    if value == "@" {
        vec!["/ve"]
    } else {
        vec!["/v", value]
    }
}

fn export(client: &Client, key: &str, file: &str) -> io::Result<u8> {
    let dir = temp_dir();
    let made = client.capture(&["cmd.exe", "/c", "mkdir", &dir])?;
    if made.code != 0 {
        return Err(Error::other(made.text));
    }
    let remote = format!("{dir}\\export.reg");
    let done = client.capture(&["reg.exe", "export", &registry_key(key), &remote, "/y"]).and_then(|out| {
        if out.code != 0 {
            return Err(Error::other(out.text));
        }
        client.pull(&remote, file)
    });
    client.remove(&[dir], true)?;
    done.map(|()| 0)
}

fn import(client: &Client, file: &Path) -> io::Result<u8> {
    let dir = temp_dir();
    let done = client
        .send_path(PUSH, file, &format!("{dir}\\"))
        .and_then(|remote| client.capture(&["reg.exe", "import", &remote]));
    client.remove(&[dir], true).ok();
    let out = done?;
    if out.code != 0 {
        return Err(Error::other(out.text));
    }
    println!("{}", out.text);
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_for_reg_exe() {
        let key = || "HKLM/SOFTWARE/App".to_owned();
        let cases = [
            (Reg::Get { key: key(), value: None, recursive: true }, r"reg.exe|query|HKLM\SOFTWARE\App|/s"),
            (
                Reg::Get { key: key(), value: Some("@".into()), recursive: false },
                r"reg.exe|query|HKLM\SOFTWARE\App|/ve",
            ),
            (
                Reg::Set { key: key(), value: "L".into(), data: "a/b c".into(), kind: RegType::Expand },
                r"reg.exe|add|HKLM\SOFTWARE\App|/v|L|/t|REG_EXPAND_SZ|/d|a/b c|/f",
            ),
            (
                Reg::Delete { key: key(), value: Some("L".into()), recursive: false },
                r"reg.exe|delete|HKLM\SOFTWARE\App|/v|L|/f",
            ),
            (Reg::Other(vec!["compare".into(), key(), "HKLM/x".into()]), r"reg.exe|compare|HKLM\SOFTWARE\App|HKLM/x"),
        ];
        for (command, expected) in cases {
            assert_eq!(arguments(command).join("|"), expected);
        }
    }
}
