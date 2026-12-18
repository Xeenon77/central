//! Starting, installing and stopping projects. Each one runs in its own PowerShell window.

use crate::config::Project;
use crate::sys::{self, spawn};
use crate::{cat, message, with, MAIN, WM_OPEN_URL};
use alloc::boxed::Box;
use alloc::string::String;
use core::ffi::c_void;
use core::ptr::{null, null_mut};

use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::{
    CreateThread, Sleep, CREATE_NEW_CONSOLE, CREATE_NO_WINDOW,
};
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
    cat!("'", s.replace('\'', "''"), "'")
}

/// The PowerShell script that runs in the project's window.
fn script(p: &Project, root: &str, mode: Mode) -> String {
    let dir = quote(&p.path(root));
    let title = quote(&p.name);
    let mut s = cat!(
        "$Host.UI.RawUI.WindowTitle = ",
        title,
        "\n",
        PRELUDE,
        "try {\n"
    );
    if mode == Mode::Install {
        let repo = p.repo.as_deref().unwrap_or_default();
        let label = quote(&cat!("git clone ", repo));
        s += &cat!(
            "Step ",
            label,
            " { git clone ",
            quote(repo),
            " ",
            dir,
            " }\n"
        );
    }
    s += &cat!("Set-Location -LiteralPath ", dir, "\n");
    if mode == Mode::Update {
        s += "Step 'git pull' { git pull }\n";
    }
    if mode != Mode::Start {
        for step in &p.install {
            s += &cat!("Step ", quote(step), " { ", step, " }\n");
        }
        let ready = quote(&cat!(p.name, " is ready."));
        s += &cat!(
            "Write-Host; Write-Host ",
            ready,
            " -ForegroundColor Green\n"
        );
    }
    if let (Some(start), Mode::Start | Mode::Install) = (&p.start, mode) {
        if mode == Mode::Install {
            let prompt = cat!("Press Enter to start ", p.name, ", or close this window");
            s += &cat!("Write-Host; Read-Host ", quote(&prompt), " | Out-Null\n");
        }
        let echo = quote(&cat!("> ", start));
        s += &cat!("Write-Host ", echo, " -ForegroundColor Cyan\n", start, "\n");
    }
    s += "} catch { Write-Host; Write-Host $_.Exception.Message -ForegroundColor Red }\n";
    s
}

pub fn launch(p: &Project, root: &str, mode: Mode) {
    let dir = if mode == Mode::Install {
        sys::create_dir(root);
        root.into()
    } else {
        p.path(root)
    };
    let script = script(p, root, mode);
    let args = [
        "-NoExit",
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-Command",
        &script,
    ];
    let powershell = "WindowsPowerShell\\v1.0\\powershell.exe";
    let Some(process) = spawn(powershell, &args, Some(&dir), CREATE_NEW_CONSOLE) else {
        let text = cat!("Could not open a terminal for ", p.name, " in\n", dir);
        message(&text, MB_ICONERROR);
        return;
    };
    if matches!(mode, Mode::Start | Mode::Install) {
        with(|a| {
            a.running.retain(|r| r.0 != p.name);
            a.running.push((p.name.clone(), process));
            a.state.count_use(&p.name, &a.base);
        });
    }
    if let (Mode::Start, true, Some(url)) = (mode, p.open_browser, &p.url) {
        let url = Box::into_raw(Box::new(url.clone()));
        unsafe { CreateThread(null(), 0, Some(open_when_ready), url.cast(), 0, null_mut()) };
    }
}

/// Close the project's window and everything started from it.
pub fn stop(name: &str) {
    let process = with(|a| {
        let index = a.running.iter().position(|r| r.0 == name)?;
        Some(a.running.remove(index).1)
    });
    if let Some(Some(process)) = process {
        if !process.is_running() {
            return; // already closed, so its process id may belong to something else now
        }
        let id = sys::number(process.id);
        let args = ["/PID", &id, "/T", "/F"];
        if let Some(taskkill) = spawn("taskkill.exe", &args, None, CREATE_NO_WINDOW) {
            taskkill.wait();
        }
    }
}

/// Host and port of a url.
fn address(url: &str) -> (&str, &str) {
    let (scheme, rest) = url.split_once("://").unwrap_or(("http", url));
    let address = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (host, port) = match address.rsplit_once(':') {
        Some((host, port)) if !port.contains(']') => (host, port),
        _ => (address, if scheme == "https" { "443" } else { "80" }),
    };
    (host.trim_matches(['[', ']']), port)
}

/// Thread: open the url as soon as its port accepts connections (up to 2 minutes).
unsafe extern "system" fn open_when_ready(url: *mut c_void) -> u32 {
    let url = Box::from_raw(url.cast::<String>());
    let (host, port) = address(&url);
    let start = GetTickCount64();
    while GetTickCount64() - start < 120_000 {
        if sys::port_open(host, port) {
            PostMessageW(MAIN.get(), WM_OPEN_URL, Box::into_raw(url) as usize, 0);
            break;
        }
        Sleep(700);
    }
    0
}

/// The web page of a clone url (https or `git@host:owner/repo`).
pub fn repo_page(repo: &str) -> String {
    let repo = repo.trim_end_matches('/').trim_end_matches(".git");
    match repo.strip_prefix("git@").and_then(|r| r.split_once(':')) {
        Some((host, path)) => cat!("https://", host, "/", path),
        None => repo.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::process::Command;

    #[test]
    fn urls() {
        assert_eq!(address("http://localhost:5173/app"), ("localhost", "5173"));
        assert_eq!(address("https://app.test/?a=b:1"), ("app.test", "443"));
        assert_eq!(address("localhost"), ("localhost", "80"));
        assert_eq!(address("http://[::1]:8080/"), ("::1", "8080"));
        assert_eq!(address("http://[::1]/"), ("::1", "80"));
        for repo in ["https://github.com/a/b.git", "git@github.com:a/b.git"] {
            assert_eq!(repo_page(repo), "https://github.com/a/b");
        }
    }

    /// Run a generated script the same way `launch` does, without the window staying open.
    fn output(p: &Project, mode: Mode) -> String {
        let script = script(p, std::env::temp_dir().to_str().unwrap(), mode);
        let args = [
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &script,
        ];
        let out = Command::new("powershell.exe")
            .raw_arg(sys::command_line(&args))
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).replace('\r', "")
    }

    #[test]
    fn start_survives_quotes_and_dollar_signs() {
        let start = r#"$x = "a b\"; Write-Output "got '$x'""#;
        let p = Project {
            name: r#"it's "$quoted" `n"#.into(),
            dir: Some(".".into()),
            start: Some(start.into()),
            ..Project::default()
        };
        let expected = format!("> {start}\ngot 'a b\\'\n");
        assert_eq!(output(&p, Mode::Start), expected);
    }

    #[test]
    fn setup_stops_at_the_first_failing_step() {
        let steps = ["Write-Output one", "cmd /c exit 3", "Write-Output never"];
        let p = Project {
            name: "x".into(),
            dir: Some(".".into()),
            install: steps.map(String::from).into(),
            ..Project::default()
        };
        let out = output(&p, Mode::Setup);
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

        let path = |p: &std::path::Path| Some(p.to_str().unwrap().into());
        let p = Project {
            name: "x".into(),
            repo: path(&source),
            dir: path(&temp.join("my clone")),
            install: ["git log -1 --format=at:%s".into()].into(),
            ..Project::default()
        };
        let installed = output(&p, Mode::Install);
        git(&["commit", "--allow-empty", "-m", "second"]);
        let updated = output(&p, Mode::Update);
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
