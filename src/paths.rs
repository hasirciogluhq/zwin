//! Windows paths and command lines, as text. Used on both sides.

/// C:/dir/a.exe -> C:\dir\a.exe, also after `=` as in --out=C:/a. Other arguments, such as /s, stay as they are.
pub fn windows_path(arg: &str) -> String {
    let start = if is_drive_path(arg) { 0 } else { arg.find('=').map_or(0, |i| i + 1) };
    let (head, path) = arg.split_at(start);
    if is_drive_path(path) {
        format!("{head}{}", path.replace('/', "\\"))
    } else {
        arg.to_owned()
    }
}

/// Whether `s` starts with a drive and a separator: C:/ or C:\.
pub fn is_drive_path(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\')
}

/// Turns the slashes of every drive path in a command line: `type C:/a.txt > "C:/my dir/b"`.
pub fn windows_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let (mut quoted, mut in_path, mut prev) = (false, false, ' ');
    for (i, c) in line.char_indices() {
        if c == '"' {
            quoted = !quoted;
            in_path = false;
        } else if (c.is_whitespace() && !quoted) || "|&<>".contains(c) {
            in_path = false;
        } else if !in_path && (prev.is_whitespace() || "\"=|&<>(,".contains(prev)) && is_drive_path(&line[i..]) {
            in_path = true;
        }
        out.push(if in_path && c == '/' { '\\' } else { c });
        prev = c;
    }
    out
}

/// A registry key may be written with slashes. A key that has a backslash already is left alone, as names may have a /.
pub fn registry_key(key: &str) -> String {
    let key = if key.contains('\\') { key.to_owned() } else { key.replace('/', "\\") };
    key.trim_end_matches('\\').to_owned()
}

/// Quotes one argument for a cmd.exe line. Operators that stand alone or begin a word (|, >, 2>&1) keep their meaning.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn cmd_quote(arg: &str) -> String {
    let rest = arg.strip_prefix(|c: char| c.is_ascii_digit()).unwrap_or(arg);
    if arg.starts_with(['|', '&', '<', '>']) || rest.starts_with(['<', '>']) {
        return arg.to_owned();
    }
    if arg.is_empty() || (arg.contains([' ', '\t', '&', '|', '<', '>', '^']) && !arg.contains('"')) {
        return format!("\"{arg}\"");
    }
    arg.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        for (given, expected) in [
            ("C:/dir/a.exe", r"C:\dir\a.exe"),
            ("C:/", r"C:\"),
            ("--out=C:/a/b", r"--out=C:\a\b"),
            ("/s", "/s"),
            ("C:", "C:"),
            ("http://a/b", "http://a/b"),
            ("url=http://a/b", "url=http://a/b"),
            ("a/b", "a/b"),
        ] {
            assert_eq!(windows_path(given), expected);
        }
    }

    #[test]
    fn lines() {
        for (given, expected) in [
            ("dir C:/a /s", r"dir C:\a /s"),
            ("type \"C:/my dir/a.txt\" | find /i \"x/y\"", "type \"C:\\my dir\\a.txt\" | find /i \"x/y\""),
            ("echo a>C:/b/c&dir /b", r"echo a>C:\b\c&dir /b"),
            ("curl http://x/y", "curl http://x/y"),
            ("echo ğüş C:/ş/x", r"echo ğüş C:\ş\x"),
        ] {
            assert_eq!(windows_line(given), expected);
        }
    }

    #[test]
    fn keys() {
        assert_eq!(registry_key("HKLM/SOFTWARE/App/"), r"HKLM\SOFTWARE\App");
        assert_eq!(registry_key(r"HKLM\SOFTWARE\a/b"), r"HKLM\SOFTWARE\a/b");
    }

    #[test]
    fn quoting() {
        for (given, expected) in [
            ("plain", "plain"),
            ("", "\"\""),
            ("two words", "\"two words\""),
            ("a&b", "\"a&b\""),
            ("|", "|"),
            (">C:\\x", ">C:\\x"),
            ("2>&1", "2>&1"),
            ("&&", "&&"),
            ("say \"hi\"", "say \"hi\""),
        ] {
            assert_eq!(cmd_quote(given), expected);
        }
    }
}
