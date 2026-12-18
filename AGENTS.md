# Central: instructions for agents

Central is a Windows tray menu that starts the user's local projects. **To add a project, edit only `projects.json`.**
Central re-reads it every time the menu opens, so there is nothing to build or restart.

`projects.json` is next to `Central.exe` if there is one there, otherwise in `%APPDATA%\Central`.
It is the user's own list and is not in git. If it doesn't exist yet, create it as in the example below.

## "Add <project> to Central"

1. **Find the project.** Look in the projects root (`root` in `projects.json`). If it isn't there, find the repo with
   `gh repo list --limit 100` and read its README with `gh repo view <owner>/<repo>`.
2. **Read how it is set up and started:** README (Quick start / Setup / Usage), `package.json` scripts,
   `pyproject.toml` (`[project.scripts]`, uv), `requirements.txt`, `Cargo.toml`, `*.sln`, `docker-compose.yml`,
   `start.bat` and so on. Prefer what the README says over guessing.
3. **Add one entry** to `projects` (or update the existing entry with the same `name`). Keep the JSON valid,
   keep the 2-space formatting, and don't touch other entries.
4. **Don't install or start anything yourself.** If the folder is missing, Central's *Install* item clones it and
   runs the `install` steps in a terminal window.
5. Check that the file still parses: `Get-Content <path to projects.json> -Raw | ConvertFrom-Json | Out-Null`.

## Fields

`root` is the folder that holds the projects. Each entry in `projects` has:

| Field         | Required | Meaning |
| ------------- | -------- | ------- |
| `name`        | yes      | Menu label. Also the key for the use counter in `state.json`, so don't rename casually. |
| `repo`        | no       | Clone URL (`https://github.com/<owner>/<repo>.git`). Enables Install, Update and Open on GitHub. |
| `dir`         | no       | Folder name under `root` (defaults to `name`). An absolute path also works. |
| `install`     | no       | First-time setup: a list of PowerShell commands, run in order inside the project folder. A failing step stops the rest. Also used by *Update* (after `git pull`) and *Run setup*. |
| `start`       | no       | One PowerShell command line that runs the app in the foreground (`npm start`, `uv run app`, `.venv\Scripts\python main.py`, `cargo run --release`). |
| `url`         | no       | Local address of the app. Adds *Open in browser*. Central opens it automatically once the port answers. |
| `openBrowser` | no       | Set to `false` when the app opens the browser itself (or has no UI) and `url` is set. Default `true`. |
| `icon`        | no       | Path to an `.ico` file, relative to the project folder. Without it Central draws a coloured letter badge. |

## Writing good `install` / `start` commands

- They run in **Windows PowerShell 5.1** with a fresh PATH from the registry. Use `;` to chain commands, not `&&`.
- Make `install` steps **safe to re-run**, because Update and Run setup repeat them. Example:
  `if (!(Test-Path .env)) { Copy-Item .env.example .env }`
- Python with a venv: `install`: `py -m venv .venv`, `.venv\Scripts\python -m pip install -r requirements.txt`;
  `start`: `.venv\Scripts\python <entry>.py`. For uv projects, `uv run <script>` usually needs no install step.
- Node: `install`: `npm install` (plus the project's own setup scripts); `start`: `npm start` / `npm run dev`.
- Secrets: never put keys in `projects.json`. Copy `.env.example` to `.env` and print a reminder with `Write-Host`.
- If a project has no single start command (a library, a one-off script, a data project), leave `start` out.
  Clicking it then opens its folder.

## Example

```json
{
  "root": "C:\\code",
  "projects": [
    {
      "name": "My App",
      "repo": "https://github.com/you/my-app.git",
      "dir": "my-app",
      "install": ["npm install", "if (!(Test-Path .env)) { Copy-Item .env.example .env }"],
      "start": "npm run dev",
      "url": "http://localhost:5173"
    }
  ]
}
```

## Changing Central itself

Rust and raw Win32, with no UI framework and no standard library (`std` alone would triple the exe). `src/main.rs` is the
window and tray icon, `menu.rs` the menus, `config.rs` the project list and start command detection, `launch.rs` the
terminal windows, `icons.rs` the drawing, `json.rs` the JSON parser, and `sys.rs` everything else that Windows provides.
Tests do use `std`.

Before you finish: `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
Keep it small: nothing may run while the menu is closed (no polling, no file watchers), and don't add dependencies.
Use `cat!` instead of `format!`, which pulls in a lot of code. Compare the size of `target\release\Central.exe` before and
after your change.
