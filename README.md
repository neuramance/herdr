<p align="center">
  <img src="assets/banner.svg" alt="NEURAMANCE / NERDR — custom fork of herdrdev/herdr" width="100%" />
</p>

<p align="center">
  <a href="#whats-different-in-this-fork">changes</a> · <a href="#fork-configuration">configuration</a> · <a href="#install--build">install</a> · <a href="https://github.com/herdrdev/herdr">upstream</a> · <a href="https://herdr.dev/docs/">upstream docs</a>
</p>

<p align="center">
  English · <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-111111?labelColor=050506" alt="Apache 2.0 license" /></a>
  <a href="https://github.com/herdrdev/herdr"><img src="https://img.shields.io/badge/upstream-herdrdev%2Fherdr-111111?labelColor=050506" alt="Upstream herdrdev/herdr" /></a>
  <a href="https://github.com/herdrdev/herdr/compare/e8d7d970...neuramance:nerdr:master"><img src="https://img.shields.io/badge/diff-vs%20upstream-111111?labelColor=050506&logo=github" alt="Compare fork diff against upstream" /></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/rust-1.96.1-111111?labelColor=050506" alt="Rust 1.96.1" /></a>
</p>

---

**nerdr** — personal custom fork of **[herdr](https://github.com/herdrdev/herdr)** — the single-binary Rust terminal workspace manager for AI coding agents — built around a high-density, multi-machine tab workflow, faster SSH machine control, built-in low-latency UI audio and soundboard chimes, live sidebar hardware telemetry, hardened Antigravity (`agy`) and Claude Code detection, and reliable macOS image drops.

All customizations preserve upstream wire protocol and endpoint codec compatibility, ship turnkey defaults for built-in UI audio and local macOS telemetry while keeping optional feeds opt-in, and track `master` as the production branch.

<p align="center">
  <img src="assets/tab-bar-preview.svg" alt="Two-row multi-machine tab bar, status indicators, and sidebar SSH controls" width="100%" />
</p>

## What's different in this fork

### Two-row, cross-machine tab bar

- **Agent status on tabs** (`ui.show_agent_status_on_tabs`) — renders each tab's aggregate status glyph before its label, colored by agent state on unfocused tabs and following `ui.status_indicators`.
- **Configurable blocked icon** (`ui.blocked_status_icon`) — replaces the blocked status glyph (for example `"?"`) consistently across tabs, expanded/collapsed sidebar rows, and mobile views.
- **Live agent terminal titles on row 2** (`ui.show_terminal_title_on_tabs`) — expands the tab bar to two rows and renders the stripped OSC 0/2 terminal title of the highest-priority titled agent in each tab. Tabs widen dynamically to fit titles when all tabs fit (distributing leftover columns to clipped titles), revert to compact label widths when scrolling, reserve dedicated overflow `…` columns when `tab_padding = 0`, keep a minimum 8-column width, left-align text at `tab_padding`, accept clicks on both rows, and redraw live on active-workspace title updates.
- **Compact chrome controls** — tune horizontal padding with `ui.tab_padding` (e.g. `0`) and reclaim width by hiding the trailing `+` button with `ui.new_tab_button = false` (`new_tab` keybindings still work).
- **Cross-machine `[all tabs]` toggle** — click `[all tabs]` (or `[all]` on narrow sidebars) in the `SPACES` header to display tabs across local and all connected SSH machines in one tab bar (persisted in client chrome preferences). Clicking, scrolling, `switch_tab` (`prefix+1..9`), `previous_tab`, and `next_tab` jump directly across machines and activate the target endpoint automatically; offline/stale endpoints dim cleanly and tab drag-reordering remains safely scoped to the active workspace.
- **Unique sequential slot numbering** (`ui.show_tab_numbers_on_tabs`) — numbers tabs `1..N` by their actual tab bar slot (automatically enabled while `[all tabs]` is active), stripping redundant default/position prefixes while keeping custom labels intact so `switch_tab` shortcuts match the visible slot numbers 1-to-1.
- **Local vs. remote visual distinction & palette-native active tab** (`ui.show_endpoint_indicator_on_tabs`) — adheres strictly to the active `[theme]` palette: local tab headings, slot IDs, and focused status icons use `text`, remote SSH tabs (including sessions started inside `SSH_CONNECTION`) use `yellow`, active tabs use `panel_bg` with `overlay1` subtitles, and inactive tabs use `surface0` with `overlay0` subtitles.

### One-click SSH machine controls

- **Sidebar `[connect]` / `[disconnect]` toggle** — saved SSH machines display an interactive `[connect]` or `[disconnect]` (`[×]` on narrow sidebars) button directly in the sidebar header row with hover feedback.
- **Non-destructive per-session overrides** — toggling a machine connects or disconnects it for the current client session without mutating saved profiles on disk, reconciles cleanly when disk profiles reload, clears stale machine error notices, and auto-activates the newly connected machine once its snapshot is ready.

### Hardened agent detection & live-handoff titles

- **Antigravity (`agy`) OSC status & background-activity tracking** — uses OSC 0/2 title signals (`◐` blocked, braille spinner working, `✳`/`◎` idle) alongside updated permission, multi-choice/write-in question, trust, and running subagent-panel screen fallbacks; restricts OSC 9 progress capture to `OSC 9;4` so generic notifications cannot clobber blocked state; drops the false-positive `ReviewAvailable` (`OSC 9;4;4;100`) blocked rule so finished sessions do not stick in blocked state.
- **Distinct idle background-activity icon (`◎`)** — keeps finished `agy` sessions resolving cleanly to Done/Idle when background tasks or servers remain alive while tracking the bounded `◎` title marker (zero wire-protocol or frozen-codec changes) to draw a blue `◎` icon (and `"background"` sidebar state text) across tabs, Spaces, and Agents views.
- **Antigravity hook hardening** — skips subagent (`rootConversationId != conversationId`) and repeat (`invocationNum > 0`) invocations in `antigravity_cli` session hooks (`.sh` and `.ps1`).
- **Claude Code background subagents** — stays `working` while the Claude agents panel lists active background subagents (including subagents waiting on shells), so `agent wait` returns only after they finish; background shells alone do not keep it `working`.
- **Live-handoff terminal titles** — seeds and flushes pane terminal titles across live handoffs so tab and sidebar titles persist uninterrupted across binary reloads.

### 1-click code block copy pills

- **Transcript-backed `[copy]` overlay** — overlays clickable monochrome `[copy]` buttons (flashing `[✓ ok]` on copy) over visible fenced code blocks from live `agy`, `claude`, and `codex` session transcripts via an optional Generation-1-compatible `pane.code_blocks` RPC, copying the exact unwrapped source text in one click without forwarding mouse events to the underlying agent.

### Built-in UI sounds & 8-pad `▾ chimes` soundboard

- **Path of Exile 2 / Crystal Resonance UI sounds** (`ui.sound.ui_enabled = true`) — works out of the box with zero configuration across navigation, buttons, toggles, workspace switches, focus changes, and creation, with an optional custom MP3 override via `ui.sound.ui_path`.
- **8-pad `▾ chimes` sidebar soundboard** — collapsible sidebar section exposing all 8 embedded chimes (`Divine Orb`, `Crystal Tap`, `Trade Woop`, `Divine Tink`, `Currency Bell`, `Crisp Chime`, `Crystal Resonance`, `Crystal Chord`) for instant one-click playback.
- **Low-latency polyphonic audio engine** — uses a native CoreAudio `AudioUnit` `<1ms` polyphonic mixer on macOS and a non-blocking polyphonic audio worker on Linux and Windows.

### Sidebar telemetry & opt-in `▾ pulse` graph

- **Local macOS telemetry sidebar** (`[ui.local_metrics]`) — works out of the box on macOS with zero configuration via native `sysctl`, AppleSMC, and IOKit bindings, auto-detecting the Apple Silicon chip label (`m1`/`m2`/`m3`/`m4`/`mac`, overridable via `label`) and displaying live load/CPU temperature, memory, disk, and GPU stats; hide with `enabled = false`.
- **Opt-in remote SSE telemetry** (`[ui.remote_metrics]`) — hidden by default until `url` points at a loopback SSE stream (for example `http://127.0.0.1:3030/api/live?channels=system,gpu`), with an optional short header `label` (such as `"i9"`).
- **Opt-in `▾ pulse` sidebar graph** (`[ui.pulse]`) — hidden by default until `feed_url` is set to a loopback HTTP JSON feed (polled every `refresh_secs`, default `60`), rendering crisp Kitty graphics with an automatic text fallback.

### macOS ephemeral image drops

- **Local `TemporaryItems` image bridging** — bridges macOS `/var/folders/.../T/TemporaryItems/...` (and `$TMPDIR/TemporaryItems/...`) drag-and-drop image paths on local endpoints before macOS deletes the temporary file, trims trailing spaces on dropped paths, and avoids allocating when unescaping paths without backslashes.

## Fork configuration

All new options live under `[ui]` in `~/.config/herdr/config.toml` (also printed by `nerdr --default-config`):

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `ui.show_agent_status_on_tabs` | `bool` | `false` | Draw each tab's agent status glyph before its label (blue `◎` when idle with background tasks). |
| `ui.show_terminal_title_on_tabs` | `bool` | `false` | Two-row tab bar showing the top-priority agent's stripped OSC 0/2 title on row 2. |
| `ui.show_endpoint_indicator_on_tabs` | `bool` | `false` | Color local vs. remote tab headings (white vs. yellow) and use a `#000000` active tab with white text and slot IDs. |
| `ui.show_tab_numbers_on_tabs` | `bool` | `false` | Prefix each tab with its unique 1-based slot number aligned with `switch_tab` (auto-enabled in `[all tabs]`). |
| `ui.tab_padding` | `u16` | `2` | Blank columns on each side of a tab label (tabs stay at least 8 columns wide). |
| `ui.new_tab_button` | `bool` | `true` | Show the trailing `+` button on the tab row; set `false` to reclaim width. |
| `ui.blocked_status_icon` | `string` | unset | Override the blocked status glyph across tabs, sidebar, and mobile (1 column wide). |
| `ui.sound.enabled` | `bool` | `true` | Play notification sounds when background agents finish or need attention. |
| `ui.sound.ui_enabled` | `bool` | `true` | Play built-in Path of Exile 2 / Crystal Resonance UI sounds on interactive actions. |
| `ui.sound.path`, `done_path`, `request_path`, `ui_path` | `string` | unset | Optional custom MP3 overrides (relative to `config.toml`'s directory). |
| `ui.local_metrics.enabled` | `bool` | `true` | Show the local macOS hardware telemetry sidebar (`sysctl`/AppleSMC/IOKit). |
| `ui.local_metrics.label` | `string` | auto (`m1`–`m4`/`mac`) | Override the auto-detected Apple Silicon chip label in the local telemetry header. |
| `ui.remote_metrics.url` | `string` | unset | Opt-in loopback SSE endpoint for remote host system/GPU telemetry (hidden when unset). |
| `ui.remote_metrics.label` | `string` | `"remote"` | Optional short header label for the remote telemetry section (e.g. `"i9"`). |
| `ui.pulse.feed_url` | `string` | unset | Opt-in loopback HTTP JSON feed URL for the `▾ pulse` sidebar graph (hidden when unset). |
| `ui.pulse.refresh_secs` | `u64` | `60` | Polling interval in seconds for `[ui.pulse]` (`5`–`3600`). |

Example setup matching the preview above (monochrome dark palette, two-row multi-machine tab bar, and built-in UI audio):

```toml
[theme]
name = "catppuccin"
auto_switch = true

[theme.custom.dark]
panel_bg = "#111111"
sidebar_bg = "#111111"
active_row_bg = "#1f1f22"
selection_bg = "#2a2a2e"
surface0 = "#242428"
surface1 = "#2a2a2e"
surface_dim = "#262629"
accent = "#ffffff"
text = "#ffffff"
subtext0 = "#cccccc"
overlay1 = "#a0a0a8"
overlay0 = "#777777"
mauve = "#888888"
red = "#f87171"
yellow = "#facc15"
teal = "#4ade80"
green = "#4ade80"
blue = "#60a5fa"
peach = "#facc15"

[ui]
status_indicators = "symbols"
blocked_status_icon = "?"
show_agent_status_on_tabs = true
show_terminal_title_on_tabs = true
show_endpoint_indicator_on_tabs = true
show_tab_numbers_on_tabs = true
tab_padding = 1
new_tab_button = false
pane_outer_borders = false
pane_gaps = false

[ui.sidebar.spaces]
rows = [["state_icon", "workspace"]]

[ui.sound]
enabled = true
ui_enabled = true

# Optional: disable or relabel macOS local telemetry (enabled by default on macOS)
# [ui.local_metrics]
# enabled = true
# label = "m4"

# Optional: enable remote SSE host telemetry (hidden by default)
# [ui.remote_metrics]
# url = "http://127.0.0.1:3030/api/live?channels=system,gpu"
# label = "i9"

# Optional: enable the sidebar pulse graph (hidden by default)
# [ui.pulse]
# feed_url = "http://127.0.0.1:8787/pulse.json"
# refresh_secs = 60
```

## Install & build

### Turnkey build with Nix (recommended)

Builds directly from GitHub with pinned **Rust 1.96.1** and **Zig 0.16.0** — zero manual toolchain setup:

```bash
nix build github:neuramance/nerdr
install -m 755 result/bin/herdr ~/.local/bin/nerdr
```

### Build from source with Cargo

Requires **Rust 1.96.1** (auto-selected by `rustup` via [`rust-toolchain.toml`](./rust-toolchain.toml)) and **Zig 0.16.0** (`brew install zig` or [ziglang.org](https://ziglang.org/download/); set `ZIG=/path/to/zig` if not on `PATH`) to build the vendored `libghostty-vt`:

```bash
git clone https://github.com/neuramance/nerdr.git
cd nerdr
cargo build --release --locked
install -m 755 target/release/herdr ~/.local/bin/nerdr
```

If a nerdr/herdr server is already running with live handoff enabled, upgrade it in place without killing your panes:

```bash
nerdr server live-handoff --import-exe ~/.local/bin/nerdr
```

> **Note on updates:** Do not run `nerdr update` if you want to stay on this fork — it fetches official releases from upstream `herdrdev/herdr`. Pull `master` and rebuild instead.

## Upstream herdr

This fork is built on top of **[herdrdev/herdr](https://github.com/herdrdev/herdr)** — the persistent, mouse-and-keyboard Rust terminal workspace manager for AI coding agents (`claude`, `codex`, `agy`, `cursor`, `opencode`, `pi`, `grok`, and more) with background servers, multi-machine SSH federation, socket API automation, and plugins.

- Upstream repository: [github.com/herdrdev/herdr](https://github.com/herdrdev/herdr)
- Upstream documentation: [herdr.dev/docs](https://herdr.dev/docs/)
- Upstream sponsors & backers: [SPONSORS.md](./SPONSORS.md)

## Development

```bash
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo nextest run --locked
```

If you are an AI agent working in this repository, read [`AGENTS.md`](./AGENTS.md) first.

## License

Licensed under the [Apache License 2.0](LICENSE).
