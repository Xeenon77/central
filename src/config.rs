//! `projects.json` (the project list), `state.json` (use counts), and detecting how a project starts.

use crate::cat;
use crate::json::Json;
use crate::sys::{self, join, parent, w};
use alloc::string::String;
use alloc::vec::Vec;
use windows_sys::Win32::Globalization::lstrcmpiW;

/// Projects started at least this often are sorted by use count, the rest A-Z.
pub const FREQUENT: u32 = 3;

#[derive(Clone, Default)]
pub struct Project {
    pub name: String,
    pub repo: Option<String>,
    pub dir: Option<String>,
    pub install: Vec<String>,
    pub start: Option<String>,
    pub url: Option<String>,
    pub open_browser: bool,
    pub icon: Option<String>,
}

impl Project {
    /// None if it has no name.
    fn from_json(json: &Json) -> Option<Project> {
        let text = |key| json.get(key).and_then(Json::as_text).map(String::from);
        let install = match json.get("install") {
            Some(Json::List(steps)) => steps.iter().filter_map(Json::as_text).collect(),
            Some(Json::Text(step)) => Vec::from([step.as_str()]),
            _ => Vec::new(),
        };
        Some(Project {
            name: text("name")?,
            repo: text("repo"),
            dir: text("dir"),
            install: install.into_iter().map(String::from).collect(),
            start: text("start"),
            url: text("url"),
            open_browser: !matches!(json.get("openBrowser"), Some(Json::Raw(v)) if v == "false"),
            icon: text("icon"),
        })
    }

    pub fn path(&self, root: &str) -> String {
        join(root, self.dir.as_deref().unwrap_or(&self.name))
    }
}

#[derive(Default)]
pub struct State {
    uses: Vec<(String, u32)>,
}

impl State {
    pub fn load(base: &str) -> State {
        let json = sys::read(&join(base, "state.json")).and_then(|t| Json::parse(&t).ok());
        let mut uses = Vec::new();
        if let Some(Json::Object(fields)) = json.as_ref().and_then(|j| j.get("uses")) {
            for (name, count) in fields {
                if let Json::Raw(count) = count {
                    uses.push((name.clone(), count.parse().unwrap_or(0)));
                }
            }
        }
        State { uses }
    }

    pub fn uses(&self, name: &str) -> u32 {
        self.uses.iter().find(|u| u.0 == name).map_or(0, |u| u.1)
    }

    pub fn count_use(&mut self, name: &str, base: &str) {
        match self.uses.iter_mut().find(|u| u.0 == name) {
            Some((_, count)) => *count += 1,
            None => self.uses.push((name.into(), 1)),
        }
        let uses = self.uses.iter();
        let uses = uses.map(|(name, n)| (name.clone(), Json::Raw(sys::number(*n))));
        let json = Json::Object(Vec::from([("uses".into(), Json::Object(uses.collect()))]));
        sys::write(&join(base, "state.json"), &json.print());
    }

    /// Frequent projects first (most used first), then everything else alphabetically.
    pub fn sort(&self, projects: Vec<Project>) -> Vec<Project> {
        let rank = |p: &Project| match self.uses(&p.name) {
            n if n >= FREQUENT => n,
            _ => 0,
        };
        let before = |a: &Project, b: &Project| {
            let (rank_a, rank_b) = (rank(a), rank(b));
            let name_order = || unsafe { lstrcmpiW(w(&a.name).as_ptr(), w(&b.name).as_ptr()) };
            rank_a > rank_b || (rank_a == rank_b && name_order() < 0)
        };
        let mut sorted: Vec<Project> = Vec::new();
        for p in projects {
            let at = sorted.iter().position(|other| before(&p, other));
            sorted.insert(at.unwrap_or(sorted.len()), p);
        }
        sorted
    }
}

/// The folder with projects.json: next to the exe (or above it, for `target\release`) if there is
/// one, otherwise `%APPDATA%\Central`.
pub fn find_base() -> String {
    let exe = sys::exe_path();
    let mut dir = exe.as_str();
    for _ in 0..3 {
        dir = parent(dir);
        if exists(dir) {
            return dir.into();
        }
    }
    join(&sys::env("APPDATA"), "Central")
}

pub fn file(base: &str) -> String {
    join(base, "projects.json")
}

pub fn exists(base: &str) -> bool {
    sys::exists(&file(base))
}

fn read(base: &str) -> Result<Json, String> {
    if !exists(base) {
        return Ok(Json::Object(Vec::new())); // no file yet means no projects yet
    }
    let text = sys::read(&file(base)).ok_or("Cannot read projects.json")?;
    match Json::parse(&text) {
        Ok(json @ Json::Object(_)) => Ok(json),
        Ok(_) => Err("projects.json must start with {".into()),
        Err(e) => Err(cat!("projects.json is ", e)),
    }
}

/// The projects root and the project list.
pub fn load(base: &str) -> Result<(String, Vec<Project>), String> {
    let config = read(base)?;
    let root = config.get("root").and_then(Json::as_text);
    let root = root.unwrap_or(parent(base)).into();
    let projects = match config.get("projects") {
        None => Some(Vec::new()),
        Some(Json::List(list)) => list.iter().map(Project::from_json).collect(),
        Some(_) => None,
    };
    let projects = projects.ok_or("projects.json: each project needs a \"name\"")?;
    Ok((root, projects))
}

/// Change projects.json, keeping every field and the order of the rest. Creates it if missing.
pub fn edit(base: &str, change: impl FnOnce(&mut Json, &mut Vec<Json>)) -> Result<(), String> {
    let mut config = read(base)?;
    let mut projects = Vec::new();
    if let Json::Object(fields) = &mut config {
        if let Some((_, value)) = fields.iter_mut().find(|(key, _)| key == "projects") {
            let Json::List(list) = value else {
                return Err("projects.json: \"projects\" must be a list".into());
            };
            projects = core::mem::take(list);
        }
    }
    change(&mut config, &mut projects);
    config.set("projects", Json::List(projects));
    if sys::write(&file(base), &config.print()) {
        Ok(())
    } else {
        Err("Cannot write projects.json".into())
    }
}

/// Add a projects.json entry made by `describe`.
pub fn add(base: &str, mut entry: Json, dir: &str) -> Result<(), String> {
    edit(base, |config, projects| {
        let parent = parent(dir);
        if projects.is_empty() && config.get("root").is_none() {
            config.set("root", Json::text(parent)); // the first project decides where projects live
        }
        let root = config.get("root").and_then(Json::as_text);
        let trim = |path: &str| join(path, "");
        if !root.is_some_and(|root| trim(root).eq_ignore_ascii_case(&trim(parent))) {
            entry.set("dir", Json::text(dir));
        }
        projects.push(entry);
    })
}

pub fn remove(base: &str, name: &str) -> Result<(), String> {
    edit(base, |_, projects| {
        projects.retain(|p| p.get("name").and_then(Json::as_text) != Some(name));
    })
}

// ---------- detecting how a project starts ----------

/// A projects.json entry for a folder on disk. Without a recognized start command, `start` is absent.
pub fn describe(name: &str, dir: &str) -> Json {
    let (install, start) = detect(dir);
    let mut entry = Json::Object(Vec::from([("name".into(), Json::text(name))]));
    if let Some(repo) = git_remote(dir) {
        entry.set("repo", Json::Text(repo));
    }
    if !install.is_empty() {
        entry.set(
            "install",
            Json::List(install.into_iter().map(Json::Text).collect()),
        );
    }
    if let Some(start) = start {
        entry.set("start", Json::Text(start));
    }
    entry
}

/// Setup steps and start command, from the files in the project folder.
fn detect(dir: &str) -> (Vec<String>, Option<String>) {
    let has = |f: &str| sys::exists(&join(dir, f));
    let first = |files: &[&'static str]| files.iter().copied().find(|f| has(f));
    let none = Vec::new;

    if let Some(script) = first(&["start.ps1", "start.bat", "start.cmd", "run.ps1", "run.bat"]) {
        return (none(), Some(cat!(".\\", script)));
    }

    let package = sys::read(&join(dir, "package.json")).and_then(|t| Json::parse(&t).ok());
    let scripts = package.as_ref().and_then(|p| p.get("scripts"));
    let has_script = |s: &&str| scripts.is_some_and(|all| all.get(s).is_some());
    if let Some(script) = ["dev", "start"].into_iter().find(has_script) {
        let manager = match first(&["pnpm-lock.yaml", "yarn.lock", "bun.lock", "bun.lockb"]) {
            Some("pnpm-lock.yaml") => "pnpm",
            Some("yarn.lock") => "yarn",
            Some(_) => "bun",
            None => "npm",
        };
        let install = Vec::from([cat!(manager, " install")]);
        return (install, Some(cat!(manager, " run ", script)));
    }

    if let Some(script) = first(&["main.py", "app.py"]) {
        if has("uv.lock") {
            return (none(), Some(cat!("uv run ", script)));
        }
        let venv = first(&[".venv", "venv"]);
        let requirements = has("requirements.txt");
        if venv.is_none() && !requirements {
            return (none(), Some(cat!("py ", script)));
        }
        let venv = venv.unwrap_or(".venv");
        let python = cat!(venv, "\\Scripts\\python ");
        let create = cat!("if (!(Test-Path ", venv, ")) { py -m venv ", venv, " }");
        let mut install = Vec::from([create]);
        if requirements {
            install.push(cat!(python, "-m pip install -r requirements.txt"));
        }
        return (install, Some(cat!(python, script)));
    }

    let start = if has("Cargo.toml") && has("src/main.rs") {
        "cargo run --release"
    } else if has("go.mod") && has("main.go") {
        "go run ."
    } else if first(&["compose.yaml", "compose.yml", "docker-compose.yml"]).is_some() {
        "docker compose up"
    } else {
        return (none(), None);
    };
    (none(), Some(start.into()))
}

/// The url of the `origin` remote, without any credentials in it.
fn git_remote(dir: &str) -> Option<String> {
    let text = sys::read(&join(dir, ".git\\config"))?;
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
            cat!(scheme, "://", host, "/", path)
        }
        _ => url.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    type Files<'a> = &'a [(&'a str, &'a str)];

    /// A fresh folder in the temp dir, deleted when dropped.
    struct Temp(String);

    impl Temp {
        fn new(name: &str, files: Files) -> Temp {
            let dir =
                std::env::temp_dir().join(format!("central-test-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            for (file, text) in files {
                let path = dir.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            Temp(dir.to_str().unwrap().into())
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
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
            let start = detect(&Temp::new(name, files).0).1;
            assert_eq!(start.as_deref(), expected, "{name}");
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
        let temp = Temp::new("edit", &[]);
        let base = join(&temp.0, "new folder");
        for (name, dir) in [("one", r"C:\code\one"), ("two", r"D:\other\two")] {
            add(&base, describe(name, dir), dir).unwrap();
        }
        edit(&base, |_, p| p[0].set("note", Json::text("kept"))).unwrap();

        let (root, projects) = load(&base).unwrap();
        assert_eq!(root, r"C:\code");
        assert_eq!(projects[0].path(&root), r"C:\code\one");
        assert_eq!(projects[1].path(&root), r"D:\other\two");

        remove(&base, "two").unwrap();
        let expected = r#"{
  "root": "C:\\code",
  "projects": [
    {
      "name": "one",
      "note": "kept"
    }
  ]
}
"#;
        assert_eq!(fs::read_to_string(file(&base)).unwrap(), expected);
    }

    #[test]
    fn a_broken_file_is_reported_and_never_overwritten() {
        for (name, text) in [
            ("broken", "{ oops"),
            ("list", "[]"),
            ("projects", r#"{"projects": "x"}"#),
        ] {
            let base = Temp::new(name, &[("projects.json", text)]);
            assert!(load(&base.0).is_err(), "{name}");
            assert!(remove(&base.0, "x").is_err(), "{name}");
            let after = fs::read_to_string(Path::new(&base.0).join("projects.json"));
            assert_eq!(after.unwrap(), text);
        }
    }

    #[test]
    fn counts_uses_and_sorts_frequent_projects_first() {
        let old = r#"{"uses": {"b": 9, "d": 2, "c": 2}, "autostart_initialized": true}"#;
        let base = Temp::new("state", &[("state.json", old)]);
        State::load(&base.0).count_use("d", &base.0);
        State::load(&base.0).count_use("new", &base.0);
        let state = State::load(&base.0);
        assert_eq!(["b", "c", "d", "new"].map(|n| state.uses(n)), [9, 2, 3, 1]);

        let projects = ["d", "c", "A", "b"].map(|name| Project {
            name: name.into(),
            ..Project::default()
        });
        let sorted = state.sort(projects.into());
        let names: Vec<_> = sorted.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["b", "d", "A", "c"]);
    }
}
