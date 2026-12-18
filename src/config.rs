//! `projects.json` (the project list), `state.json` (use counts), and detecting how a project starts.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Projects started at least this often are sorted by use count, the rest A-Z.
pub const FREQUENT: u32 = 3;

#[derive(Deserialize)]
struct Config {
    root: Option<String>,
    #[serde(default)]
    projects: Vec<Project>,
}

#[derive(Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub name: String,
    pub repo: Option<String>,
    pub dir: Option<String>,
    #[serde(default)]
    pub install: Vec<String>,
    pub start: Option<String>,
    pub url: Option<String>,
    #[serde(default = "yes")]
    pub open_browser: bool,
    pub icon: Option<String>,
}

fn yes() -> bool {
    true
}

impl Project {
    pub fn path(&self, root: &Path) -> PathBuf {
        root.join(self.dir.as_deref().unwrap_or(&self.name))
    }
}

#[derive(Serialize, Deserialize, Default)]
pub struct State {
    #[serde(default)]
    uses: HashMap<String, u32>,
}

impl State {
    pub fn load(base: &Path) -> State {
        fs::read_to_string(base.join("state.json"))
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn uses(&self, name: &str) -> u32 {
        self.uses.get(name).copied().unwrap_or(0)
    }

    pub fn count_use(&mut self, name: &str, base: &Path) {
        *self.uses.entry(name.to_string()).or_default() += 1;
        if let Ok(text) = serde_json::to_string_pretty(self) {
            let _ = fs::write(base.join("state.json"), text);
        }
    }

    /// Frequent projects first (most used first), then everything else alphabetically.
    pub fn sort(&self, projects: &mut [Project]) {
        projects.sort_by_cached_key(|p| {
            let n = self.uses(&p.name);
            let rank = if n >= FREQUENT { n } else { 0 };
            (std::cmp::Reverse(rank), p.name.to_lowercase())
        });
    }
}

/// The folder with projects.json: next to the exe (or above it, for `target\release`) if there is
/// one, otherwise `%APPDATA%\Central`.
pub fn find_base() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_default();
    exe.ancestors()
        .skip(1)
        .take(3)
        .find(|d| exists(d))
        .map(Path::to_path_buf)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("Central")
        })
}

pub fn file(base: &Path) -> PathBuf {
    base.join("projects.json")
}

pub fn exists(base: &Path) -> bool {
    file(base).exists()
}

fn read<T: serde::de::DeserializeOwned>(base: &Path) -> Result<T, String> {
    let text = if exists(base) {
        fs::read_to_string(file(base)).map_err(|e| format!("Cannot read projects.json: {e}"))?
    } else {
        "{}".into()
    };
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("projects.json error: {e}"))
}

/// The projects root and the project list. No file yet means no projects yet.
pub fn load(base: &Path) -> Result<(PathBuf, Vec<Project>), String> {
    let config: Config = read(base)?;
    let root = config
        .root
        .map(PathBuf::from)
        .unwrap_or_else(|| base.parent().unwrap_or(base).to_path_buf());
    Ok((root, config.projects))
}

/// Change projects.json, keeping every field and the order of the rest. Creates it if missing.
pub fn edit(base: &Path, change: impl FnOnce(&mut Value, &mut Vec<Value>)) -> Result<(), String> {
    let mut config: Value = read(base)?;
    let mut projects = match config.get_mut("projects").map(Value::take) {
        Some(Value::Array(list)) => list,
        _ => Vec::new(),
    };
    change(&mut config, &mut projects);
    config["projects"] = Value::Array(projects);
    let text = serde_json::to_string_pretty(&config).map_err(|e| e.to_string())? + "\n";
    fs::create_dir_all(base)
        .and_then(|()| fs::write(file(base), text))
        .map_err(|e| format!("Cannot write projects.json: {e}"))
}

/// Add a projects.json entry made by `describe`.
pub fn add(base: &Path, mut entry: Value, dir: &Path) -> Result<(), String> {
    edit(base, |config, projects| {
        let parent = dir.parent().unwrap_or(dir).to_string_lossy();
        if projects.is_empty() && config.get("root").is_none() {
            config["root"] = json!(parent); // the first project decides where projects live
        }
        let in_root = config["root"]
            .as_str()
            .is_some_and(|r| r.trim_end_matches('\\').eq_ignore_ascii_case(&parent));
        if !in_root {
            entry["dir"] = json!(dir.to_string_lossy());
        }
        projects.push(entry);
    })
}

pub fn remove(base: &Path, name: &str) -> Result<(), String> {
    edit(base, |_, projects| projects.retain(|p| p["name"] != name))
}

// ---------- detecting how a project starts ----------

/// A projects.json entry for a folder on disk. Without a recognized start command, `start` is absent.
pub fn describe(name: &str, dir: &Path) -> Value {
    let (install, start) = detect(dir);
    let mut entry = json!({ "name": name });
    if let Some(repo) = git_remote(dir) {
        entry["repo"] = json!(repo);
    }
    if !install.is_empty() {
        entry["install"] = json!(install);
    }
    if let Some(start) = start {
        entry["start"] = json!(start);
    }
    entry
}

/// Setup steps and start command, from the files in the project folder.
fn detect(dir: &Path) -> (Vec<String>, Option<String>) {
    let has = |f: &str| dir.join(f).exists();
    let first = |files: &[&'static str]| files.iter().copied().find(|f| has(f));

    if let Some(script) = first(&["start.ps1", "start.bat", "start.cmd", "run.ps1", "run.bat"]) {
        return (vec![], Some(format!(".\\{script}")));
    }

    let package: Value = fs::read_to_string(dir.join("package.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    if let Some(script) = ["dev", "start"]
        .iter()
        .find(|s| package["scripts"][**s].is_string())
    {
        let manager = match first(&["pnpm-lock.yaml", "yarn.lock", "bun.lock", "bun.lockb"]) {
            Some("pnpm-lock.yaml") => "pnpm",
            Some("yarn.lock") => "yarn",
            Some(_) => "bun",
            None => "npm",
        };
        return (
            vec![format!("{manager} install")],
            Some(format!("{manager} run {script}")),
        );
    }

    if let Some(script) = first(&["main.py", "app.py"]) {
        if has("uv.lock") {
            return (vec![], Some(format!("uv run {script}")));
        }
        let venv = first(&[".venv", "venv"]);
        if venv.is_none() && !has("requirements.txt") {
            return (vec![], Some(format!("py {script}")));
        }
        let venv = venv.unwrap_or(".venv");
        let mut install = vec![format!("if (!(Test-Path {venv})) {{ py -m venv {venv} }}")];
        if has("requirements.txt") {
            install.push(format!(
                "{venv}\\Scripts\\python -m pip install -r requirements.txt"
            ));
        }
        return (install, Some(format!("{venv}\\Scripts\\python {script}")));
    }

    let start = if has("Cargo.toml") && has("src/main.rs") {
        Some("cargo run --release")
    } else if has("go.mod") && has("main.go") {
        Some("go run .")
    } else if first(&["compose.yaml", "compose.yml", "docker-compose.yml"]).is_some() {
        Some("docker compose up")
    } else {
        None
    };
    (vec![], start.map(String::from))
}

/// The url of the `origin` remote, without any credentials in it.
fn git_remote(dir: &Path) -> Option<String> {
    let text = fs::read_to_string(dir.join(".git").join("config")).ok()?;
    let url = text
        .lines()
        .map(str::trim)
        .skip_while(|l| *l != "[remote \"origin\"]")
        .skip(1)
        .take_while(|l| !l.starts_with('['))
        .find_map(|l| l.strip_prefix("url = "))?;
    Some(match url.split_once("://") {
        Some((scheme, rest)) if scheme.starts_with("http") => {
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            let host = host.rsplit('@').next().unwrap_or(host);
            format!("{scheme}://{host}/{path}")
        }
        _ => url.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    type Files<'a> = &'a [(&'a str, &'a str)];

    /// A fresh folder in the temp dir, deleted when dropped.
    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str, files: Files) -> Temp {
            let dir =
                std::env::temp_dir().join(format!("central-test-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            for (file, text) in files {
                let path = dir.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            fs::create_dir_all(&dir).unwrap();
            Temp(dir)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn start(name: &str, files: Files) -> Option<String> {
        detect(&Temp::new(name, files).0).1
    }

    #[test]
    fn detects_start_commands() {
        let dev = r#"{"scripts":{"dev":"vite","start":"node ."}}"#;
        let cases: [(&str, Files, Option<&str>); 9] = [
            ("npm", &[("package.json", dev)], Some("npm run dev")),
            (
                "pnpm",
                &[("package.json", dev), ("pnpm-lock.yaml", "")],
                Some("pnpm run dev"),
            ),
            (
                "script",
                &[("package.json", dev), ("start.bat", "")],
                Some(".\\start.bat"),
            ),
            (
                "uv",
                &[("main.py", ""), ("uv.lock", "")],
                Some("uv run main.py"),
            ),
            (
                "pip",
                &[("app.py", ""), ("requirements.txt", "")],
                Some(".venv\\Scripts\\python app.py"),
            ),
            (
                "rust",
                &[("Cargo.toml", ""), ("src/main.rs", "")],
                Some("cargo run --release"),
            ),
            ("library", &[("Cargo.toml", ""), ("src/lib.rs", "")], None),
            (
                "compose",
                &[("compose.yaml", "")],
                Some("docker compose up"),
            ),
            ("empty", &[], None),
        ];
        for (name, files, expected) in cases {
            assert_eq!(start(name, files).as_deref(), expected, "{name}");
        }
    }

    #[test]
    fn never_copies_credentials_from_the_git_remote() {
        let git = "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = https://me:secret@github.com/me/app.git\n";
        let dir = Temp::new("remote", &[(".git/config", git)]);
        assert_eq!(
            git_remote(&dir.0).as_deref(),
            Some("https://github.com/me/app.git")
        );
    }

    #[test]
    fn adds_and_removes_projects_without_touching_the_rest() {
        let base = Temp::new("edit", &[]);
        let code = Path::new(r"C:\code");
        for dir in [code.join("one"), PathBuf::from(r"D:\other\two")] {
            let name = dir.file_name().unwrap().to_str().unwrap().to_string();
            add(&base.0, describe(&name, &dir), &dir).unwrap();
        }
        edit(&base.0, |_, projects| projects[0]["note"] = json!("kept")).unwrap();

        let (root, projects) = load(&base.0).unwrap();
        assert_eq!(root, code);
        assert_eq!(projects[0].path(&root), code.join("one"));
        assert_eq!(projects[1].path(&root), Path::new(r"D:\other\two"));

        remove(&base.0, "two").unwrap();
        let config: Value = read(&base.0).unwrap();
        assert_eq!(
            config["projects"],
            json!([{ "name": "one", "note": "kept" }])
        );
    }

    #[test]
    fn a_broken_file_is_reported_and_never_overwritten() {
        let base = Temp::new("broken", &[("projects.json", "{ oops")]);
        assert!(load(&base.0).is_err());
        assert!(remove(&base.0, "x").is_err());
        assert_eq!(fs::read_to_string(file(&base.0)).unwrap(), "{ oops");
    }

    #[test]
    fn sorts_frequent_projects_first() {
        let state = State {
            uses: HashMap::from([("b".into(), 9), ("d".into(), 3), ("c".into(), 2)]),
        };
        let mut projects: Vec<Project> = ["d", "c", "A", "b"]
            .iter()
            .map(|n| serde_json::from_value(json!({ "name": n })).unwrap())
            .collect();
        state.sort(&mut projects);
        let names: Vec<_> = projects.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["b", "d", "A", "c"]);
    }
}
