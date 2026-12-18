# Central

**Start any of your local projects from the Windows tray.** No more hunting for the folder, opening a terminal and
remembering whether it was `npm run dev` or `uv run main.py`.

<img src="assets/menu.png" width="560" alt="Central's tray menu with a list of projects, next to the right-click menu with Stop, Restart, Update and more">

## Get started

1. Download [**Central.exe**](https://github.com/Xeenon77/central/releases/latest/download/Central.exe) and run it. There is no installer.
2. Click its tray icon (it may be under the **^** arrow) and choose **Add project...**
3. Pick a project folder. Central works out how to start it.

Now click a project to start it in its own terminal window. Right-click it to stop, restart, update and more.

> Windows may warn about an unknown publisher, because the exe isn't code-signed. Choose *More info → Run anyway*, or
> [build it yourself](#build).

## Good to know

- **Recognizes** Node (npm, pnpm, yarn, bun), Python (uv, venv), Rust, Go, Docker Compose and `start` / `run` scripts.
  For anything else, you type the start command once.
- **Your most used projects** move to the top.
- **Quiet:** no telemetry and no update popups.
- **Remove it** by turning off *Start with Windows*, then deleting the exe and `%APPDATA%\Central`.

## Performance

- **62 KB** exe, with nothing else to install
- **About 2 MB** of memory
- **0% CPU** while idle: no timers, no polling, no file watchers
- **No frameworks:** plain Win32, without even Rust's standard library

## Customize

Choose **Edit projects.json** in the menu. Only `name` is required:

```json
{
  "root": "C:\\code",
  "projects": [
    {
      "name": "My App",
      "dir": "my-app",
      "repo": "https://github.com/you/my-app.git",
      "install": ["npm install"],
      "start": "npm run dev",
      "url": "http://localhost:5173"
    }
  ]
}
```

With a `url`, the browser opens once the app is ready. With a `repo`, Central can clone and set up the project on a new
PC. All fields are described in [AGENTS.md](AGENTS.md#fields).

**Using a coding agent?** Tell it: *"Read https://github.com/Xeenon77/central/blob/main/AGENTS.md and add &lt;project&gt; to Central."*

## Build

Needs [Rust](https://rustup.rs) with the MSVC toolchain.

```powershell
cargo build --release
```

The app is then at `target\release\Central.exe`.

## License

[MIT](LICENSE)
