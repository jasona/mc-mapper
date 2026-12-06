//! The game session: running clients found by their main class (Linux: `/proc`, Windows: `jcmd`),
//! the launcher's quick-play record of the world last joined, and attaching the agent with `jcmd`.

use mcmap_data::install::exe;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn jcmd_command(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Format a jar path for `jcmd JVMTI.agent_load`. On Windows, HotSpot's diagnostic-command parser
/// interprets backslashes as escape sequences (e.g. `\t` in `\target`) and `canonicalize()` adds
/// a `\\?\` prefix, so strip the prefix and use forward slashes.
pub fn jcmd_jar_arg(jar: &Path) -> String {
    let s = jar.to_string_lossy();
    #[cfg(windows)]
    {
        let cleaned = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
            format!("//{unc}")
        } else {
            s.strip_prefix(r"\\?\").unwrap_or(&s).to_owned()
        };
        cleaned.replace('\\', "/")
    }
    #[cfg(not(windows))]
    {
        s.into_owned()
    }
}

/// Locate `jcmd` from `$MCMAP_JAVA_HOME` (or `.env`), `$JAVA_HOME`, or `PATH`.
pub fn find_jcmd() -> Option<PathBuf> {
    let bin = exe("jcmd");
    for home in [mcmap_data::config::var_os("MCMAP_JAVA_HOME"), std::env::var_os("JAVA_HOME")].into_iter().flatten() {
        let p = Path::new(&home).join("bin").join(&bin);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let p = dir.join(&bin);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Parse `jcmd` (no-arg) stdout into running Minecraft clients.
pub fn parse_jcmd_list(output: &str, java: &Path) -> Vec<Game> {
    let mut out = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        let Some((pid_str, rest)) = line.split_once(char::is_whitespace) else { continue };
        let Ok(pid) = pid_str.parse::<u32>() else { continue };
        let rest = rest.trim_start();
        let (main_class, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
        if main_class != MAIN {
            continue;
        }
        let version = extract_flag_word(args, "--version");
        let game_dir = extract_flag_until_next(args, "--gameDir").map(PathBuf::from);
        out.push(Game { pid, version, java: java.to_path_buf(), game_dir });
    }
    out
}

fn extract_flag_word(args: &str, flag: &str) -> Option<String> {
    let rest = extract_flag_until_next(args, flag)?;
    rest.split_whitespace().next().map(str::to_owned)
}

fn extract_flag_until_next(args: &str, flag: &str) -> Option<String> {
    let needle = format!("{flag} ");
    let start = if let Some(rest) = args.strip_prefix(&needle) {
        rest
    } else {
        let spaced = format!(" {needle}");
        let idx = args.find(&spaced)?;
        &args[idx + spaced.len()..]
    };
    let val = match start.find(" --") {
        Some(end) => &start[..end],
        None => start,
    };
    let val = val.trim().trim_matches('"');
    (!val.is_empty()).then(|| val.to_owned())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Game {
    pub pid: u32,
    pub version: Option<String>,
    /// The `java` executable the game runs on; `jcmd` sits beside it.
    pub java: PathBuf,
    /// `--gameDir`, where `launcher_quick_play.json` lives.
    pub game_dir: Option<PathBuf>,
}

const MAIN: &str = "net.minecraft.client.main.Main";

pub fn running() -> Vec<Game> {
    let mut out = Vec::new();
    #[cfg(target_os = "linux")]
    for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
        let Ok(raw) = std::fs::read(e.path().join("cmdline")) else { continue };
        let args: Vec<String> = raw.split(|&b| b == 0).map(|a| String::from_utf8_lossy(a).into_owned()).collect();
        if !args.iter().any(|a| a == MAIN) {
            continue;
        }
        let arg = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
        let version = arg("--version");
        let game_dir = arg("--gameDir").map(PathBuf::from);
        let java = std::fs::read_link(e.path().join("exe")).unwrap_or_else(|_| PathBuf::from(&args[0]));
        out.push(Game { pid, version, java, game_dir });
    }
    #[cfg(windows)]
    if let Some(jcmd) = find_jcmd()
        && let Ok(o) = jcmd_command(&jcmd).output()
        && o.status.success()
    {
        let java = jcmd.with_file_name(exe("java"));
        out.extend(parse_jcmd_list(&String::from_utf8_lossy(&o.stdout), &java));
    }
    out
}

/// The world the launcher last started, from `launcher_quick_play.json` (version 2:
/// `quickPlayData.<account>[]` with `epochLastPlayedTimeMs`, `id`, `name` and
/// `javaInstance.game.type` of `realms`, `multiplayer` or `singleplayer`).
#[derive(Clone, Debug, PartialEq)]
pub struct QuickPlay {
    pub kind: String,
    pub id: String,
    pub name: Option<String>,
    pub played_ms: i64,
}

impl QuickPlay {
    /// A key for the seed store: `realms:<id>`, `multiplayer:<id>`.
    pub fn key(&self) -> String {
        format!("{}:{}", self.kind, self.id)
    }
}

pub fn quick_play(game_dir: &Path) -> Option<QuickPlay> {
    let text = std::fs::read_to_string(game_dir.join("launcher_quick_play.json")).ok()?;
    parse_quick_play(&text)
}

pub fn parse_quick_play(text: &str) -> Option<QuickPlay> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let mut best: Option<QuickPlay> = None;
    for list in v.get("quickPlayData")?.as_object()?.values() {
        for e in list.as_array().into_iter().flatten() {
            let Some(kind) = e.pointer("/javaInstance/game/type").and_then(|t| t.as_str()) else { continue };
            let Some(id) = e.get("id").and_then(|t| t.as_str()) else { continue };
            let played_ms = e.get("epochLastPlayedTimeMs").and_then(|t| t.as_i64()).unwrap_or(0);
            if best.as_ref().is_none_or(|b| played_ms > b.played_ms) {
                best = Some(QuickPlay { kind: kind.to_owned(), id: id.to_owned(), name: e.get("name").and_then(|t| t.as_str()).map(str::to_owned), played_ms });
            }
        }
    }
    best
}

/// Load the agent into a running game with `jcmd` (`JVMTI.agent_load`). Options
/// use `key:value` because `jcmd` swallows `key=value`. Returns jcmd's output.
pub fn attach(game: &Game, jar: &Path, port: u16, token: &str) -> Result<String, String> {
    let beside = game.java.parent().filter(|p| !p.as_os_str().is_empty()).map(|p| p.join(exe("jcmd")));
    let jcmd = match beside {
        Some(p) if p.is_file() => p,
        other => find_jcmd().or(other).ok_or("jcmd not found; set MCMAP_JAVA_HOME in .env to a JDK")?,
    };
    let out = jcmd_command(&jcmd)
        .arg(game.pid.to_string())
        .arg("JVMTI.agent_load")
        .arg(jcmd_jar_arg(jar))
        .arg(format!("port:{port},token:{token}"))
        .output()
        .map_err(|e| format!("{}: {e}", jcmd.display()))?;
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if !out.status.success() || !said.contains("return code: 0") {
        return Err(format!("jcmd did not load the agent: {}", said.trim()));
    }
    Ok(said.trim().to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn quick_play_picks_the_latest_world() {
        let t = r#"{"quickPlayData":{"123":[
            {"epochLastPlayedTimeMs":10,"id":"old","javaInstance":{"game":{"type":"multiplayer"}},"name":"Old"},
            {"epochLastPlayedTimeMs":20,"id":"r1","javaInstance":{"configId":"x","game":{"type":"realms","gamemode":"survival"}},"name":"My Realm"},
            {"epochLastPlayedTimeMs":30,"id":"nogame","javaInstance":{"configId":"x"}}]},"version":2}"#;
        let q = super::parse_quick_play(t).unwrap();
        assert_eq!((q.kind.as_str(), q.id.as_str(), q.name.as_deref()), ("realms", "r1", Some("My Realm")));
        assert_eq!(q.key(), "realms:r1");
    }

    #[test]
    fn scanning_does_not_fail_without_a_game() {
        // No client runs in CI; the scan must simply come back empty.
        let _ = super::running();
    }

    #[test]
    fn parses_windows_jcmd_output() {
        let out = "\
432 net.minecraft.client.main.Main --username nullable --version 26.3 --gameDir C:\\Users\\Some User\\AppData\\Roaming\\.minecraft --assetsDir C:\\assets\r\n
38780 jdk.jcmd/sun.tools.jcmd.JCmd\r\n";
        let games = super::parse_jcmd_list(out, super::Path::new(r"C:\jdk\bin\java.exe"));
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].pid, 432);
        assert_eq!(games[0].version.as_deref(), Some("26.3"));
        assert_eq!(games[0].game_dir.as_deref(), Some(super::Path::new(r"C:\Users\Some User\AppData\Roaming\.minecraft")));
    }
}
