//! Local `.env` config file support, so settings like `MCMAP_JAVA_HOME` or `MCMAP_MINECRAFT_DIR`
//! can live in a git-ignored `.env` file instead of being exported in every shell.
//!
//! Process environment variables always take precedence over `.env`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::OnceLock;

static FILE_VARS: OnceLock<BTreeMap<String, String>> = OnceLock::new();

fn find_dotenv() -> Option<PathBuf> {
    if let Ok(cwd) = std::env::current_dir() {
        for dir in cwd.ancestors() {
            let p = dir.join(".env");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for dir in exe.ancestors().skip(1) {
            let p = dir.join(".env");
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn load_file() -> BTreeMap<String, String> {
    let Some(path) = find_dotenv() else { return BTreeMap::new() };
    let Ok(text) = std::fs::read_to_string(&path) else { return BTreeMap::new() };
    parse(&text)
}

/// Parse `KEY=VALUE` lines (`#` comments, optional `export ` prefix, optional surrounding quotes).
pub fn parse(text: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw_line in text.trim_start_matches('\u{feff}').lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(str::trim_start).unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else { continue };
        let key = k.trim();
        if key.is_empty() {
            continue;
        }
        let mut val = v.trim();
        if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            val = &val[1..val.len() - 1];
        }
        if !val.is_empty() {
            map.insert(key.to_owned(), val.to_owned());
        }
    }
    map
}

fn file_vars() -> &'static BTreeMap<String, String> {
    FILE_VARS.get_or_init(load_file)
}

/// Look up `key` in the process environment first, then in `.env`.
pub fn var_os(key: &str) -> Option<OsString> {
    if let Some(v) = std::env::var_os(key) {
        return Some(v);
    }
    file_vars().get(key).map(OsString::from)
}

/// Look up `key` as UTF-8 in the process environment first, then in `.env`.
pub fn var(key: &str) -> Option<String> {
    if let Ok(v) = std::env::var(key) {
        return Some(v);
    }
    file_vars().get(key).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dotenv_lines() {
        let input = "\u{feff}\
# comment
MCMAP_JAVA_HOME=C:\\Program Files\\Eclipse Adoptium\\jdk-25.0.1.8-hotspot\r\n
export MCMAP_SEED=\"12345\"\n
MCMAP_DATA_DIR = 'C:\\Users\\jason\\AppData\\Local\\mcmap'\n
EMPTY=\n
";
        let m = parse(input);
        assert_eq!(
            m.get("MCMAP_JAVA_HOME").map(String::as_str),
            Some(r"C:\Program Files\Eclipse Adoptium\jdk-25.0.1.8-hotspot")
        );
        assert_eq!(m.get("MCMAP_SEED").map(String::as_str), Some("12345"));
        assert_eq!(m.get("MCMAP_DATA_DIR").map(String::as_str), Some(r"C:\Users\jason\AppData\Local\mcmap"));
        assert!(!m.contains_key("EMPTY"));
    }
}
