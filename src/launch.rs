//! Starting, installing and stopping projects. Each one runs in its own PowerShell window.

use crate::config::Project;
use crate::{message, with, MAIN, WM_OPEN_URL};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Threading::{CREATE_NEW_CONSOLE, CREATE_NO_WINDOW};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, MB_ICONERROR};

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Start,
    /// Clone, set up, then offer to start.
    Install,
    /// Pull, then set up.
    Update,
    Setup,
}

/// Runs before every script: a fresh PATH (to find tools installed after Central started), and a
/// `Step` function that echoes a command and stops at the first failure.
const PRELUDE: &str = r#"$ErrorActionPreference = 'Stop'
$env:Path = [Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User')
function Step($label, [scriptblock]$cmd) {
  Write-Host "`n> $label" -ForegroundColor Cyan
  $global:LASTEXITCODE = 0
  & $cmd
  if ($LASTEXITCODE) { throw "Step failed (exit code $LASTEXITCODE): $label" }
}
"#;

/// A PowerShell string literal.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// The PowerShell script that runs in the project's window.
fn script(p: &Project, root: &Path, mode: Mode) -> String {
    let dir = quote(&p.path(root).to_string_lossy());
    let title = quote(&p.name);
    let mut s = format!("$Host.UI.RawUI.WindowTitle = {title}\n{PRELUDE}try {{\n");
    if mode == Mode::Install {
        let repo = p.repo.as_deref().unwrap_or_default();
        let label = quote(&format!("git clone {repo}"));
        s += &format!("Step {label} {{ git clone {} {dir} }}\n", quote(repo));
    }
    s += &format!("Set-Location -LiteralPath {dir}\n");
    if mode == Mode::Update {
        s += "Step 'git pull' { git pull }\n";
    }
    if mode != Mode::Start {
        for step in &p.install {
            s += &format!("Step {} {{ {step} }}\n", quote(step));
        }
        let ready = quote(&format!("{} is ready.", p.name));
        s += &format!("Write-Host; Write-Host {ready} -ForegroundColor Green\n");
    }
    if let (Some(start), Mode::Start | Mode::Install) = (&p.start, mode) {
        if mode == Mode::Install {
            let prompt = quote(&format!(
                "Press Enter to start {}, or close this window",
                p.name
            ));
            s += &format!("Write-Host; Read-Host {prompt} | Out-Null\n");
        }
        let echo = quote(&format!("> {start}"));
        s += &format!("Write-Host {echo} -ForegroundColor Cyan\n{start}\n");
    }
    s += "} catch { Write-Host; Write-Host $_.Exception.Message -ForegroundColor Red }\n";
    s
}

pub fn launch(p: &Project, root: &Path, mode: Mode) {
    let cwd = if mode == Mode::Install {
        let _ = std::fs::create_dir_all(root);
        root.to_path_buf()
    } else {
        p.path(root)
    };
    let child = Command::new("powershell.exe")
        .args(["-NoExit", "-NoProfile", "-ExecutionPolicy", "Bypass"])
        .args(["-Command", &script(p, root, mode)])
        .current_dir(&cwd)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn();
    let child = match child {
        Ok(child) => child,
        Err(e) => {
            let text = format!("Could not open a terminal for {}:\n{e}", p.name);
            message(&text, MB_ICONERROR);
            return;
        }
    };
    if matches!(mode, Mode::Start | Mode::Install) {
        with(|a| {
            a.running.insert(p.name.clone(), child);
            a.state.count_use(&p.name, &a.base);
        });
    }
    if let (Mode::Start, true, Some(url)) = (mode, p.open_browser, &p.url) {
        open_when_ready(url.clone());
    }
}

/// Close the project's window and everything started from it.
pub fn stop(name: &str) {
    if let Some(Some(mut child)) = with(|a| a.running.remove(name)) {
        if !matches!(child.try_wait(), Ok(None)) {
            return; // already closed, so its process id may belong to something else now
        }
        let _ = Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    }
}

/// `host:port` of a url.
fn address(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("http", url));
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    match (host.contains(':'), scheme) {
        (true, _) => host.to_string(),
        (_, "https") => format!("{host}:443"),
        _ => format!("{host}:80"),
    }
}

/// Open the url as soon as its port accepts connections (up to 2 minutes).
fn open_when_ready(url: String) {
    let hwnd = MAIN.get() as isize;
    std::thread::spawn(move || {
        let address = address(&url);
        let deadline = Instant::now() + Duration::from_secs(120);
        while Instant::now() < deadline {
            for a in address.to_socket_addrs().into_iter().flatten() {
                if TcpStream::connect_timeout(&a, Duration::from_millis(300)).is_ok() {
                    let url = Box::into_raw(Box::new(url));
                    unsafe { PostMessageW(hwnd as HWND, WM_OPEN_URL, url as usize, 0) };
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(700));
        }
    });
}

/// The web page of a clone url (https or `git@host:owner/repo`).
pub fn repo_page(repo: &str) -> String {
    let repo = repo.trim_end_matches('/').trim_end_matches(".git");
    match repo.strip_prefix("git@").and_then(|r| r.split_once(':')) {
        Some((host, path)) => format!("https://{host}/{path}"),
        None => repo.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn urls() {
        assert_eq!(address("http://localhost:5173/app"), "localhost:5173");
        assert_eq!(address("https://app.test/?a=b:1"), "app.test:443");
        assert_eq!(address("localhost"), "localhost:80");
        for repo in ["https://github.com/a/b.git", "git@github.com:a/b.git"] {
            assert_eq!(repo_page(repo), "https://github.com/a/b");
        }
    }

    /// Run a generated script the same way `launch` does, without the window staying open.
    fn output(p: serde_json::Value, mode: Mode) -> String {
        let p: Project = serde_json::from_value(p).unwrap();
        let out = Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass"])
            .args(["-Command", &script(&p, &std::env::temp_dir(), mode)])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).replace('\r', "")
    }

    #[test]
    fn start_survives_quotes_and_dollar_signs() {
        let name = r#"it's "$quoted" `n"#;
        let start = r#"$x = "a b\"; Write-Output "got '$x'""#;
        let out = output(
            json!({ "name": name, "dir": ".", "start": start }),
            Mode::Start,
        );
        assert_eq!(out, format!("> {start}\ngot 'a b\\'\n"));
    }

    #[test]
    fn setup_stops_at_the_first_failing_step() {
        let steps = ["Write-Output one", "cmd /c exit 3", "Write-Output never"];
        let out = output(
            json!({ "name": "x", "dir": ".", "install": steps }),
            Mode::Setup,
        );
        assert!(out.contains("\none\n"), "{out}");
        assert!(
            out.contains("Step failed (exit code 3): cmd /c exit 3"),
            "{out}"
        );
        assert!(
            !out.contains("\nnever\n") && !out.contains("ready"),
            "{out}"
        );
    }

    #[test]
    fn install_clones_and_sets_up_and_update_pulls() {
        let temp = std::env::temp_dir().join(format!("central test {}", std::process::id()));
        let source = temp.join("source");
        std::fs::create_dir_all(&source).unwrap();
        let git = |args: &[&str]| {
            let identity = ["-c", "user.name=test", "-c", "user.email=test@example.com"];
            let mut git = Command::new("git");
            git.current_dir(&source).args(identity).args(args);
            assert!(git.output().unwrap().status.success(), "git {args:?}");
        };
        git(&["init"]);
        git(&["commit", "--allow-empty", "-m", "first"]);

        let project = json!({
            "name": "x",
            "repo": source,
            "dir": temp.join("my clone"),
            "install": ["git log -1 --format=at:%s"],
        });
        let installed = output(project.clone(), Mode::Install);
        git(&["commit", "--allow-empty", "-m", "second"]);
        let updated = output(project, Mode::Update);
        let _ = std::fs::remove_dir_all(&temp);

        assert!(
            installed.contains("\nat:first\n\nx is ready.\n"),
            "{installed}"
        );
        assert!(
            updated.contains("\nat:second\n\nx is ready.\n"),
            "{updated}"
        );
    }
}
