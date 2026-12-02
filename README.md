<div align="center">

<img src="docs/og.png" alt="Redbull — keep your Mac awake" width="640">

# Redbull

**A tiny macOS menu-bar app that keeps your Mac awake.**

One slider — from 15 minutes to forever. No fuss.

[![Latest release](https://img.shields.io/github/v/release/tsgates/redbull?color=E24B4A)](https://github.com/tsgates/redbull/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/tsgates/redbull/total?color=E24B4A)](https://github.com/tsgates/redbull/releases)
![Platform](https://img.shields.io/badge/macOS-10.13%2B-555)
![Built with Rust](https://img.shields.io/badge/built%20with-Rust%20%F0%9F%A6%80-orange)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

[**Website**](https://tsgates.github.io/redbull/) · [**Download**](https://github.com/tsgates/redbull/releases/latest)

</div>

---

Redbull lives in your menu bar as a lightning bolt. Click it, drag the slider to a
duration, and your Mac stays awake until the timer runs out. It's a clean front-end
for the system `caffeinate` tool — **~300 KB**, native Rust + AppKit, **~0% idle CPU**,
no daemon, no login, no Electron.

## Install

### Homebrew

```sh
brew install --cask tsgates/tap/redbull
```

### Direct download

1. Grab the `.dmg` for your chip (**Apple Silicon** or **Intel**) from the
   [releases page](https://github.com/tsgates/redbull/releases/latest).
2. Open it and drag **Redbull** into Applications.
3. Launch it and click the ⚡ in your menu bar. Redbull is signed and notarized by
   Apple, so it opens without Gatekeeper warnings.

### Build from source

```sh
git clone https://github.com/tsgates/redbull
cd redbull
cargo run                # quick run (debug)
./package.sh             # build Redbull.app (native, stable Rust)
./release.sh             # size-optimized arm64 + x86_64 .dmg/.zip (nightly)
./publish.sh X.Y.Z       # maintainer: bump, build, notarize, release, update the tap
```

## Features

- **One slider** — drag from `Off` to `∞`. The whole control is a single tick slider.
- **Sensible presets** — 15 m, 1 / 2 / 3 / 6 / 12 h, or indefinitely.
- **Live countdown** — the menu-bar bolt shows time remaining, fixed-width so it never jitters.
- **Featherweight** — a ~300 KB native binary; ~0% CPU when idle.
- **Zero config** — no account, nothing to set up. Tick **Start at login** in the popover if you want it running after every login; it is off by default.
- **Picks up where it left off** — Auto mode, a running timer (with the time it has left) and your options come back after a relaunch or reboot. Quitting with × ends a timer.
- **Display on or off** — untick **Keep display on** to keep the Mac awake while the screen sleeps, for long unattended runs.
- **Battery guard** — tick **Pause under 20% battery** and Redbull lets the Mac sleep when it is unplugged and running low, then resumes once it is plugged in.
- **Awake until** — pick a time of day under **Settings** instead of a slider stop.
- **Global hotkey** — optional ⌃⌥⌘R switches Redbull off and back on from anywhere (no Accessibility permission needed).

The options live under **Settings** at the bottom of the popover.
- **Update notice** — once a day Redbull asks GitHub whether a newer release exists and shows a link in the popover if so. Nothing is downloaded or installed for you. Untick **Check for updates** under **Settings** to switch it off.
- **Open source** — built on `caffeinate`; read every line.

## Auto mode: stay awake while agents work

Click the pulse button and Redbull watches your coding agents instead of a timer:
the Mac stays awake while any agent session is working, and for 5 minutes after
the last one goes idle (1 minute to 1 hour, under **Settings**). Each session is
counted separately, and the menu bar shows how many are working.

Tick **Notify when agents finish** to get a notification when a session stops
after working for a minute or more. Notifications are posted through
`osascript`, so macOS lists them under Script Editor. With it on, Redbull also
tells you when the Mac slept because the lid was closed: no app can prevent
that unless the Mac is plugged in with an external display.

Recognized agents: **Claude Code**, **Codex**, **GitHub Copilot CLI**,
**Gemini CLI**, **opencode**, **Cursor CLI**, **Aider**, **Goose**, **Amp**,
**Qwen Code**, **Crush**, **Factory Droid**, **Auggie**, **Kiro / Amazon Q**,
**Cline**, **Kilo Code**, **OpenHands**, **Continue**, **DeepSeek Harness**,
**Pi**, **oh-my-pi**, **Open Interpreter**, **Codewhale**, **Reasonix**,
**Deep Agents Code**, **Grok Build / Grok CLI**, **Prime Agent**, **jcode**,
**MiMo Code**, **Kimi Code**, **ForgeCode**, **Mistral Vibe**, **Junie**,
**Hermes Agent**, **Roo Code CLI**, **Letta Code**, **Command Code**,
Trae Agent, SWE-agent, gptme, Plandex and Codebuff. Agents running in **VS Code** (Copilot chat, Cline, Roo Code),
**Cursor**, **Windsurf** and **Zed** are watched through their session storage.

A session counts as working when the agent reports it as busy (Claude Code),
when its transcript keeps growing, when its terminal shows output, when it
runs heavy builds or tests, or (for headless runs) while a tool call is in
progress. An agent waiting at its prompt doesn't count, and neither do idle
network chatter or background servers. To see what Redbull sees:

```sh
/Applications/Redbull.app/Contents/MacOS/redbull scan
```

## Agent activity: see what your agents are doing

Click the list button in the popover to open the **Agent activity** window: every
running agent session, whether it's working (and why), its project, the commands
it's running right now, and a live feed of what it has been up to.

- **Claude Code**, **Codex**, **Copilot CLI**, **Gemini CLI**, **Open Interpreter**, **Pi**,
  **oh-my-pi** and **Prime Agent** — prompts, tool calls and replies, read from
  the session's own transcript.
- **Every other agent** — when it starts and stops working, and the commands it
  launches (builds, tests, git…), seen in the process table.

The **Files** tab lists what those sessions read and modified, taken from
their file tools and patches (files touched only by shell commands aren't seen).

Pick a session for its own feed, or stay on *All activity* for everything at
once. Redbull only reads these files, locally, and only while the window is open;
nothing leaves your Mac. The same data as JSON:

```sh
/Applications/Redbull.app/Contents/MacOS/redbull activity
```

## License

[MIT](LICENSE)
