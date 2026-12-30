<p align="center">
  <img src="assets/banner.svg" alt="NEURAMANCE / HERDR — custom fork of herdrdev/herdr" width="100%" />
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
  <a href="https://github.com/herdrdev/herdr/compare/e8d7d970...neuramance:herdr:master"><img src="https://img.shields.io/badge/diff-vs%20upstream-111111?labelColor=050506&logo=github" alt="Compare fork diff against upstream" /></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/rust-1.96.1-111111?labelColor=050506" alt="Rust 1.96.1" /></a>
</p>

---

Personal custom fork of **[herdr](https://github.com/herdrdev/herdr)** — the single-binary Rust terminal workspace manager for AI coding agents — built around a high-density, multi-machine tab workflow, faster SSH machine control, hardened Antigravity (`agy`) and Claude Code detection, and reliable macOS image drops.

All customizations preserve upstream wire protocol and endpoint codec compatibility, default cleanly to upstream behavior until enabled, and track `master` as the production branch.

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
- **Local vs. remote visual distinction & high-contrast active tab** (`ui.show_endpoint_indicator_on_tabs`) — renders local tab headings in crisp white, remote SSH tabs (including sessions started inside `SSH_CONNECTION`) in soft yellow (`#fef08a` on dark backgrounds, `#854d0e` on light backgrounds), keeps slot IDs and focused status icons white, and highlights the active tab with a pure `#000000` background and white text.

### One-click SSH machine controls

- **Sidebar `[connect]` / `[disconnect]` toggle** — saved SSH machines display an interactive `[connect]` or `[disconnect]` (`[×]` on narrow sidebars) button directly in the sidebar header row with hover feedback.
- **Non-destructive per-session overrides** — toggling a machine connects or disconnects it for the current client session without mutating saved profiles on disk, reconciles cleanly when disk profiles reload, clears stale machine error notices, and auto-activates the newly connected machine once its snapshot is ready.

### Hardened agent detection & live-handoff titles

- **Antigravity (`agy`) OSC status & background-activity tracking** — uses OSC 0/2 title signals (`◐` blocked, braille spinner working, `✳`/`◎` idle) alongside updated permission, multi-choice/write-in question, trust, and running subagent-panel screen fallbacks; restricts OSC 9 progress capture to `OSC 9;4` so generic notifications cannot clobber blocked state; drops the false-positive `ReviewAvailable` (`OSC 9;4;4;100`) blocked rule so finished sessions do not stick in blocked state.
- **Distinct idle background-activity icon (`◎`)** — keeps finished `agy` sessions resolving cleanly to Done/Idle when background tasks or servers remain alive while tracking the bounded `◎` title marker (zero wire-protocol or frozen-codec changes) to draw a blue `◎` icon (and `"background"` sidebar state text) across tabs, Spaces, and Agents views.
- **Antigravity hook hardening** — skips subagent (`rootConversationId != conversationId`) and repeat (`invocationNum > 0`) invocations in `antigravity_cli` session hooks (`.sh` and `.ps1`).
- **Claude Code background subagents** — stays `working` while the Claude agents panel lists active background subagents (including subagents waiting on shells), so `agent wait` returns only after they finish; background shells alone do not keep it `working`.
- **Live-handoff terminal titles** — seeds and flushes pane terminal titles across live handoffs so tab and sidebar titles persist uninterrupted across binary reloads.

### Smart triple-click & wrapped command copy

- **Logical-line triple-click & triple-click-drag** — triple-clicking any line selects the complete logical command across native terminal soft-wraps, TUI-indented wrapped lines (`agy`, `claude`, `codex`), Unicode box borders, and shell `\` line continuations, strips TUI margins/gutters and safe `$ ` prompts, and copies without a trailing newline.
- **Smart drag unwrapping** — dragging across TUI-wrapped commands unwraps hard line breaks and mid-token splits (`/`, `-`, `.`, `=`, long unbroken tokens) into a single runnable command while preserving intentional newlines and indentation in multi-line code, configs, heredocs, tables, and column-0 terminal output.
- **Agent-pane triple-click ownership** — intercepts plain triple-click on mouse-reporting coding-agent panes (`claude`, `codex`) so wrapped commands copy whole instead of truncating to one visual row or appending a trailing newline, while keeping single clicks, scroll wheel, and non-agent mouse apps (`nvim`, `tmux`) 100% transparent.

### macOS ephemeral image drops

- **Local `TemporaryItems` image bridging** — bridges macOS `/var/folders/.../T/TemporaryItems/...` (and `$TMPDIR/TemporaryItems/...`) drag-and-drop image paths on local endpoints before macOS deletes the temporary file, trims trailing spaces on dropped paths, and avoids allocating when unescaping paths without backslashes.

## Fork configuration

All new options live under `[ui]` in `~/.config/herdr/config.toml` (also printed by `herdr --default-config`):

| Key | Type | Default | Description |
| --- | --- | --- | --- |
| `ui.show_agent_status_on_tabs` | `bool` | `false` | Draw each tab's agent status glyph before its label (blue `◎` when idle with background tasks). |
| `ui.show_terminal_title_on_tabs` | `bool` | `false` | Two-row tab bar showing the top-priority agent's stripped OSC 0/2 title on row 2. |
| `ui.show_endpoint_indicator_on_tabs` | `bool` | `false` | Color local vs. remote tab headings (white vs. yellow) and use a `#000000` active tab with white text and slot IDs. |
| `ui.show_tab_numbers_on_tabs` | `bool` | `false` | Prefix each tab with its unique 1-based slot number aligned with `switch_tab` (auto-enabled in `[all tabs]`). |
| `ui.tab_padding` | `u16` | `2` | Blank columns on each side of a tab label (tabs stay at least 8 columns wide). |
| `ui.new_tab_button` | `bool` | `true` | Show the trailing `+` button on the tab row; set `false` to reclaim width. |
| `ui.blocked_status_icon` | `string` | unset | Override the blocked status glyph across tabs, sidebar, and mobile (1 column wide). |

Example setup matching the preview above (monochrome dark palette + two-row multi-machine tab bar):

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
red = "#ff6a3d"
yellow = "#ff8e00"
teal = "#a6e3a1"
green = "#a6e3a1"
blue = "#89b4fa"
peach = "#ff8e00"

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
```

## Install & build

Building the vendored `libghostty-vt` requires **Rust 1.96.1** (see [`rust-toolchain.toml`](./rust-toolchain.toml)) and **Zig 0.16.0** (`ZIG=/path/to/zig`).

```bash
git clone https://github.com/neuramance/herdr.git
cd herdr
cargo build --release --locked
install -m 755 target/release/herdr ~/.local/bin/herdr
```

If a Herdr server is already running with live handoff enabled, upgrade it in place without killing your panes:

```bash
herdr server live-handoff --import-exe ~/.local/bin/herdr
```

Or build with Nix:

```bash
nix build github:neuramance/herdr
```

> **Note on updates:** Do not run `herdr update` if you want to stay on this fork — it fetches official releases from upstream `herdrdev/herdr`. Pull `master` and rebuild instead.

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
