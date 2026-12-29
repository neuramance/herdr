<p align="center">
  <img src="assets/banner.svg" alt="NEURAMANCE / HERDR — herdrdev/herdr 自定义分支" width="100%" />
</p>

<p align="center">
  <a href="#本分支的改进">本分支改进</a> · <a href="#配置项">配置项</a> · <a href="#构建与安装">构建与安装</a> · <a href="https://github.com/herdrdev/herdr">上游仓库</a> · <a href="https://herdr.dev/zh-cn/docs/">上游文档</a>
</p>

<p align="center">
  <a href="README.md">English</a> · 简体中文
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-111111?labelColor=050506" alt="Apache 2.0 license" /></a>
  <a href="https://github.com/herdrdev/herdr"><img src="https://img.shields.io/badge/upstream-herdrdev%2Fherdr-111111?labelColor=050506" alt="Upstream herdrdev/herdr" /></a>
  <a href="https://github.com/herdrdev/herdr/compare/e8d7d970...neuramance:herdr:master"><img src="https://img.shields.io/badge/diff-vs%20upstream-111111?labelColor=050506&logo=github" alt="Compare fork diff against upstream" /></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/rust-1.96.1-111111?labelColor=050506" alt="Rust 1.96.1" /></a>
</p>

---

这是 **[herdr](https://github.com/herdrdev/herdr)** 的个人定制分支（`neuramance/herdr`），在保持上游协议与编解码兼容的前提下，强化了多机双行标签栏、侧边栏 SSH 一键连接/断开、Antigravity (`agy`) 与 Claude Code 状态检测、热切换标题保留以及 macOS 本地临时图片拖放桥接。

<p align="center">
  <img src="assets/tab-bar-preview.svg" alt="双行跨机器标签栏、状态图标与侧边栏 SSH 控制预览" width="100%" />
</p>

## 本分支的改进

### 双行跨机器标签栏

- **标签页智能体状态图标**（`ui.show_agent_status_on_tabs`）与**自定义阻塞图标**（`ui.blocked_status_icon`，例如 `"?"`，同步作用于标签栏、侧边栏与移动端）。
- **第二行实时智能体终端标题**（`ui.show_terminal_title_on_tabs`）—— 显示每个标签页最高优先级带标题智能体的 OSC 0/2 标题，支持自动分配剩余宽度、滚动紧凑宽度、独立溢出 `…` 列、最小 8 列宽度、左对齐标签与实时重绘。
- **紧凑布局控制** —— 可配置水平留白 `ui.tab_padding` 与隐藏新建标签按钮 `ui.new_tab_button = false`。
- **跨机器 `[all tabs]` 开关** —— 在侧边栏 `SPACES` 标题行一键切换显示本地及所有在线 SSH 机器的标签页（偏好持久化），点击、滚动及 `switch_tab` / `previous_tab` / `next_tab` 均可跨机无缝跳转。
- **唯一槽位编号**（`ui.show_tab_numbers_on_tabs`，开启 `[all tabs]` 时自动启用）—— 按标签栏实际槽位从 `1..N` 编号，与 `prefix+1..9` 严格一一对应。
- **本地/远程视觉区分与高对比度当前标签**（`ui.show_endpoint_indicator_on_tabs`）—— 本地标签白色标题、远程 SSH 标签柔和黄色标题（深色 `#fef08a` / 浅色 `#854d0e`），当前激活标签使用纯黑 `#000000` 背景配白色文字与槽位编号。

### 侧边栏 SSH 一键连接/断开

- 在已保存的 SSH 机器行直接提供 `[connect]` / `[disconnect]`（窄栏 `[×]`）按钮，按会话覆盖连接状态而不改写磁盘配置，并在连接就绪后自动激活目标机器。

### 增强的智能体检测与热切换标题保留

- **Antigravity (`agy`)**：支持 OSC 0/2 标题与更新后的屏幕回退规则；严格限制 OSC 9 进度仅匹配 `OSC 9;4`；移除 `ReviewAvailable` 误报阻塞；在不改动线协议与冻结编解码的情况下，为空闲但有后台任务的 `agy` 会话显示蓝色 `◎` 图标；在 `antigravity_cli` 钩子中忽略子智能体与重复调用。
- **Claude Code**：后台子智能体运行期间保持 `working` 状态，使 `agent wait` 等到子智能体全部完成后再返回。
- **Live Handoff**：热切换服务端时保留并刷新各窗格终端标题。

### macOS 临时图片拖放桥接

- 本地端点自动桥接 macOS `/var/folders/.../T/TemporaryItems/...`（及 `$TMPDIR/TemporaryItems/...`）图片拖放路径，避免临时文件失效。

## 配置项

全部新增项位于 `~/.config/herdr/config.toml` 的 `[ui]` 下（可通过 `herdr --default-config` 查看）：

| 配置键 | 类型 | 默认值 | 说明 |
| --- | --- | --- | --- |
| `ui.show_agent_status_on_tabs` | `bool` | `false` | 在标签名前显示智能体状态图标（空闲且有后台任务时显示蓝色 `◎`）。 |
| `ui.show_terminal_title_on_tabs` | `bool` | `false` | 双行标签栏，在第二行显示最高优先级智能体的 OSC 0/2 标题。 |
| `ui.show_endpoint_indicator_on_tabs` | `bool` | `false` | 以标题颜色区分本地/远程标签，当前标签使用纯黑背景配白字与白色编号。 |
| `ui.show_tab_numbers_on_tabs` | `bool` | `false` | 按标签栏槽位添加 `1..N` 编号并与 `switch_tab` 对齐（`[all tabs]` 下自动开启）。 |
| `ui.tab_padding` | `u16` | `2` | 标签两侧空白列数（最小总宽 8 列）。 |
| `ui.new_tab_button` | `bool` | `true` | 是否在标签栏末尾显示 `+` 按钮。 |
| `ui.blocked_status_icon` | `string` | 未设置 | 覆盖阻塞状态图标（宽 1 列），作用于标签、侧边栏和移动端。 |

## 构建与安装

编译内置 `libghostty-vt` 需要 **Rust 1.96.1** 与 **Zig 0.16.0**：

```bash
git clone https://github.com/neuramance/herdr.git
cd herdr
cargo build --release --locked
install -m 755 target/release/herdr ~/.local/bin/herdr
```

若已有支持热切换的 Herdr 服务端在运行：

```bash
herdr server live-handoff --import-exe ~/.local/bin/herdr
```

> **更新提示：** 请勿运行上游 `herdr update`（会覆盖为上游 `herdrdev/herdr` 二进制）；请拉取本仓库 `master` 重新编译。

## 上游项目与许可证

基于 **[herdrdev/herdr](https://github.com/herdrdev/herdr)**（[文档](https://herdr.dev/zh-cn/docs/) · [赞助者](SPONSORS.md)），采用 [Apache License 2.0](LICENSE) 开源许可。
