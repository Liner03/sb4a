---
name: sb4a
description: A FlClash-grammar pocket dashboard for the sb4a root module.
colors:
  primary: "#1D7C46"
  on-primary: "#FFFFFF"
  primary-dark: "#5BE38D"
  on-primary-dark: "#06210F"
  page: "#F2F5F1"
  card: "#FFFFFF"
  tone: "#EDF1EC"
  tone2: "#E2E7E2"
  page-dark: "#0E100F"
  card-dark: "#1B1E1C"
  tone-dark: "#252A26"
  tone2-dark: "#2F3530"
  on-surface: "#171B17"
  on-surface-variant: "#59615A"
  on-surface-dark: "#F2F4F0"
  on-surface-variant-dark: "#AEB7AE"
  outline: "#767D76"
  outline-dark: "#4A514A"
  ok-container-dark: "#153B25"
  on-ok-container-dark: "#B9F5CE"
  warn: "#7A5900"
  warn-dark: "#FFD37A"
  warn-container: "#FFE2A8"
  warn-container-dark: "#4A3A00"
  error: "#B3261E"
  error-dark: "#FFB4AB"
  error-container: "#F9DEDC"
  error-container-dark: "#690005"
typography:
  app-title:
    fontFamily: "system CJK + bold Latin for ASCII"
    fontSize: "27px"
    fontWeight: 500
    lineHeight: 1.2
  card-title:
    fontFamily: "system CJK + bold Latin for ASCII"
    fontSize: "15px"
    fontWeight: 500
    lineHeight: 1.25
  hero:
    fontFamily: "DroidSans-Bold / system CJK"
    fontSize: "33px"
    fontWeight: 700
    lineHeight: 1.15
  figure:
    fontFamily: "DroidSans-Bold"
    fontSize: "26px"
    fontWeight: 700
    lineHeight: 1.15
  body:
    fontFamily: "system CJK"
    fontSize: "13px"
    fontWeight: 400
    lineHeight: 1.4
  label:
    fontFamily: "system CJK"
    fontSize: "11px"
    fontWeight: 400
    lineHeight: 1.2
  mono:
    fontFamily: "Hack (egui bundled), Noto Sans CJK fallback"
    fontSize: "11px"
    fontWeight: 400
    lineHeight: 1.45
rounded:
  card: "30px"
  block: "30px"
  dock: "30px"
  chip: "999px"
  toggle: "50%"
spacing:
  xs: "4px"
  sm: "8px"
  md: "14px"
  lg: "16px"
  xl: "18px"
components:
  card:
    backgroundColor: "{colors.card}"
    rounded: "{rounded.card}"
    padding: "18px"
    shadow: "0 5px 20px rgba(0,0,0,.35) dark / .08 light"
  card-dark:
    backgroundColor: "{colors.card-dark}"
    rounded: "{rounded.card}"
  chip:
    height: "24px"
    padding: "0 10px"
    rounded: "{rounded.chip}"
  toggle:
    width: "88px"
    height: "88px"
    rounded: "{rounded.toggle}"
  dock:
    height: "64px"
    backgroundColor: "{colors.card}"
    rounded: "{rounded.dock}"
    padding: "0 10px"
  log:
    backgroundColor: "{colors.card}"
    rounded: "{rounded.card}"
    padding: "16px 18px"
---

# Design System: sb4a

## Overview

**Creative North Star: "The Green Dashboard"**

sb4a's app is now a small FlClash dashboard with the owner's green: a near-black canvas, large soft-shadowed cards, one vivid accent, and a floating three-tab dock (概览 / 配置 / 设置). Config switching and import live on 配置; the logs stay a second-level page under 设置. It borrows FlClash's Android dashboard grammar directly — the status chip on a card, the hero figure, the circular start/stop button with its cookie-shaped halo, paired upload/download tiles with line charts, the switch row, the chevron row, the large corner radii — and keeps only the surface the sb4a CLI can fill.

The first attempt at this app was a quiet, flat Material 3 utility in the Android Settings / Tailscale idiom. The owner rejected it as ugly and inconsistent with FlClash. This system replaces it; the flat stack is the anti-reference. The product truth is unchanged: the CLI is the source, the app is a thin shell, PIDs and the config revision stay out, and the log is secondary. The visual authority is FlClash's dashboard; the accent is sb4a's green, not FlClash's orange.

**Key Characteristics:**
- Dark-first dashboard canvas (`#0E100F`) with light mode resolved at the same craft; the system theme is followed live.
- Dashboard: status, network traffic, exit IP, restart. 配置: the saved profile list, with an app bar actions menu for node-latency checks, subscription management, clipboard or file import and export. Settings: autostart, a 热点共享 switch, 规则集, 日志 entry, about. Import opens as a second-level page under 配置; the logs and the ruleset page under 设置; the node page opens from the menu, and a selector group opens from the node page. The subscription list opens from the menu, with add and detail pages below it.
- One vivid green (`#5BE38D` dark / `#1D7C46` light) for live state, the start/stop button, the selected dock tab and the switch.
- One 30 dp radius on every rectangular surface — cards, inner blocks, buttons, banners and the floating dock — with layered soft shadows, tonal blocks and no outlines on cards.
- FlClash's anatomy: 24 dp status chip, hero profile, 88 dp circular toggle with a cookie-shaped decoration, 158 × 118 dp speed tiles, 48 dp shape badges, 92 dp switch/chevron rows.
- System CJK for prose, DroidSans-Bold for ASCII figures and names, a 0.35 dp double-draw for Chinese headings (the system ships no bold CJK).

## Colors

### Primary
- **sb4a Green** (`#1D7C46` light / `#5BE38D` dark): the start/stop button, the live dot, the selected dock tab, the restart glyph, the switch. On the light pause button the ink is white; on the dark pause button the ink is `#06210F`.
- **Green containers**: `#D2F5E0` / `#153B25` for the running chip and the start button's halo; the text is `#06391B` / `#B9F5CE`.

### Neutral
- **Night Canvas** (`#0E100F` dark / `#F2F5F1` light): the page behind the cards.
- **Card** (`#1B1E1C` dark / `#FFFFFF` light): the dashboard cards, the settings rows and the floating dock.
- **Block** (`#252A26` dark / `#EDF1EC` light): the speed tiles, the badge discs and the progress track.
- **Inset** (`#2F3530` dark / `#E2E7E2` light): the idle chip, the off switch track, the disabled button fill.
- **Ink** (`#F2F4F0` dark / `#171B17` light): headings, figures and the hero profile.
- **Soft Ink** (`#AEB7AE` dark / `#59615A` light): labels, subtitles, units, totals and log body.
- **Outline** (`#4A514A` dark / `#767D76` light): the off switch's 2 dp rim; cards do not use outlines.

### State
- **Running**: green container chip with a dot; the hero profile returns to Ink.
- **Starting / stopping**: amber chip (`#FFD37A` on `#4A3A00` dark; `#7A5900` on `#FFE2A8` light).
- **Stopped / unknown**: idle chip (Inset + Soft Ink); the hero and the sub dim to Soft Ink; the button remains the green start.
- **Error**: error chip (`#FFB4AB` on `#690005` dark; `#B3261E` on `#F9DEDC` light) and the in-place error banner.

### Named Rules
**The One Green Rule.** Green is state and action. It appears on the live chip, the start/stop button and its halo, the selected dock tab, the switch and the restart glyph. Never as a heading colour or a decorative fill beyond the status card's cookie.

**The FlClash Rule.** The visual grammar is FlClash's: card-first, big radii, soft shadows, tonal blocks, a chip on the card header and a hero figure. Do not reintroduce the flat 16 dp Material 3 stack, the lower-third action row or the single-screen log card.

**The Honest Chart Rule.** The two tiles show only CLI-derived rates and totals. When there is no traffic the line sits at the baseline; never interpolate, invent peaks or add a synthetic curve.

## Typography

**Display / Figures:** DroidSans-Bold for ASCII names, speeds and totals; the system CJK regular for Chinese headings and labels. Chinese headings are drawn twice with a 0.35 dp horizontal offset to approximate the semibold FlClash uses (the platform ships only `NotoSansCJK-Regular.ttc`). The log's Latin mono is egui's bundled Hack, with the system CJK as the Chinese fallback.

**Character:** The phone's own voice, not a brand face. The heavy Latin figures carry the FlClash dashboard; the Chinese titles are slightly thickened rather than smeared.

### Hierarchy
- **App title** (27 px, semibold): 概览 / 配置 / 设置 in the top bar; 日志 or 导入配置 when a sub-page is open, with a back button.
- **Hero** (33 px, bold; fitted down to 21 px then ellipsized at 220 dp): the profile name in the status card.
- **Figure** (26 px, bold): the upload/download speeds.
- **Metric** (18 px, bold): the 进程内存 / 数据内存 figures in the status card.
- **Clipboard figure** (28 px, bold): the import page's clipboard size.
- **Card title** (15–16 px, semibold): 状态, 网络流量, 开机自启, 重启服务; 最近 300 行 is 14 px.
- **Body** (13 px): the status sub, the row subtitle, the error.
- **Label** (10–11 px): the chip, the cells, the totals, the nav labels.
- **Mono** (11 px): the log lines; Chinese falls back to the CJK face.

### Named Rules
**The Tabular Figure Rule.** Speeds and totals use the bold Latin face; they are never set in mono. The log is the only mono surface.

**The Designed Scale Rule.** The app uses its own type scale; it does not apply the Android font scale as a global zoom. Every size, control and card is designed at 1.0× and the dashboard scrolls on shorter screens.

**The Live Configuration Rule.** Dark/light (`uiMode`) is declared in the activity's `configChanges`; the app reads the night mode from the status command and repaints. `fontScale` is declared too, only so a system font-scale change cannot recreate the activity under the native window; it does not resize the UI. The activity must not be recreated under the native window.

## Layout

A phone-first, edge-to-edge layout: a 48 dp top app bar, a 14 dp card rhythm, and a floating 64 dp dock 10 dp in from the sides, 10 dp above the system navigation inset. The page is 16 dp from the sides; the dashboard scrolls under the fixed app bar and above the dock.

The dashboard is four cards, 14 dp apart: the 204 dp status card, the 190 dp traffic card, the 92 dp exit-IP row and the 92 dp restart row, with 24 dp below. The 配置 page is a stack of 92 dp profile cards, 14 dp apart, the active one carrying a 当前 pill; its app bar carries a ⋯ disc that opens a 220 dp actions menu with 导入配置, 订阅, 节点延迟 and 导出配置. The 设置 page is five rows: the 92 dp autostart switch, the 92 dp 热点共享 switch, the 92 dp 规则集 entry, the 92 dp 日志 entry and the 92 dp about card; when sharing is on and the core is connected, a 48 dp tonal 重新应用共享规则 button follows the share row. The import sub-page is a 340 dp clipboard card (392 dp when an error is shown) followed by a 从文件导入 section listing the `.json` files in `Download/sb4a`; it is opened from the 配置 actions menu and keeps 配置 selected in the dock. The node-latency sub-page lists one 92 dp card per selector / urltest group, then one 84 dp card per concrete outbound with its delay; it opens from 配置 and keeps 配置 selected, with a back button and a refresh that re-tests. A selector group opens a 84 dp header plus one 84 dp card per member; row taps switch the group's current node. The 配置 actions menu's 订阅 row opens a list of 92 dp source cards (with a 48 dp 更新全部订阅 button above them when there are several), the app bar plus opens a 300 dp add card with two tonal text fields and a 36/64 % 粘贴链接 / 保存并更新 pair, and a source card opens a 104 dp header, a 148 dp metadata card and 48 dp update / switch / delete buttons. The logs sub-page is a single card that fills the available height and scrolls internally; it is reached from 设置 and keeps 设置 selected in the dock, with a back button in the app bar.

The status card is the focal surface: a 24 dp chip at the top left next to the 状态 glyph; the profile at 33 px; the sub line; a 进程内存 / 数据内存 pair at the bottom left, each with a 10 px label and an 18 px live figure (`—` when the core is not running); the 88 dp toggle at the right, sitting on a 124 dp twelve-sided green cookie at 26/18 alpha. The traffic card has the 网络流量 header and two 158 × 118 dp tone tiles, each with an arrow, a label, a 26 px figure + 10.5 px unit, a total, and a 34 dp baseline chart in the lower band. The restart row is a circular-arrow badge + 重启服务 / 重新启动 sing-box 核心 + a chevron. The 配置 page holds one card per saved profile (list badge + name + 正在使用 / 点击切换 + a 当前 pill or a 切换 label); the app bar ⋯ opens an actions menu card (导入配置, 订阅, 节点延迟, 导出配置; the last inert without a saved profile) and the page itself stays profile-only. The settings page holds the autostart switch, the 热点共享 switch (share glyph + 已开启，热点设备自动分流 / 已开启，核心未运行 / 热点设备连接后自动分流 + a switch; it runs `sb4a share` and clients need no proxy settings; a 48 dp 重新应用共享规则 button follows it while sharing is on and the core is connected), the 规则集 entry (download-tray badge + 查看并更新配置引用的规则集 + chevron; the page lists each referenced file with its source, size and cached state above a 更新全部 button), the 日志 entry (terminal badge + 最近 300 行核心输出 + chevron) and the about card (sb4a play badge, Android 管理端 version and GPL-3.0). The dock holds 概览 (four squares), 配置 (three list lines with leading dots) and 设置 (gear), selected in green.

The logs sub-page reuses the card grammar: a 最近 300 行 header with a drawn terminal glyph and a full-height mono list, ERROR in Error, WARN in Warning. It opens from the 日志 row in 设置; a back button returns to 设置; the app bar's refresh reloads it.

The import sub-page is a content-sized clipboard card followed by a 从文件导入 section: a document-down header, a tonal clipboard block with a 28 px size figure and a green 已读取 state, a two-line explanation, and a bottom 重新读取 / 导入配置 button pair; below it, one 92 dp card per exported `.json` in `Download/sb4a` (import glyph, the middle-clipped filename at 16 px, `size · 点击导入`, chevron), or a 92 dp empty card that points at the folder. It opens from the 配置 actions menu; the clipboard is read when the page opens and on 重新读取, and the file list when the page opens. The app bar has a back button and no refresh; the dock keeps 配置 selected.

## Elevation & Depth

Depth is the FlClash e1 shadow: a layered black shadow with a 5 dp downward offset and a soft spread (12 layers, strongest near the card edge), on all cards and the dock. The dark shadow is ~2.6× the light alpha so the cards read on the near-black canvas without an outline. Tonal blocks (speed tiles, badges, chip insets) carry the internal hierarchy. The start/stop button has a six-circle green halo, offset downward, plus the status card's twelve-sided cookie. There are no outlines on cards and no glass.

### Named Rules
**The Soft Card Rule.** Cards float on a soft shadow at 30 dp; blocks sit one tone off the card. Never replace the shadow with a hairline border or flatten the card to the page.

**The Offset Halo Rule.** The start/stop halo is offset downward and clipped by its circles; it is a shadow, not a zero-offset neon ring. The cookie sits inside the card's geometry.

## Shapes

- One 30 dp radius on every rectangular surface: cards, top-level banners, inner blocks, action buttons and the floating dock. Full pills for the chip and switch; circles and dodecagons for badges, app-bar discs and the toggle.
- The 88 dp circular start/stop button; the 124 dp twelve-sided cookie behind it; the 48 dp power/restart badges; the 24 dp chip.
- The 52 × 32 switch with a 20 dp thumb; the 48 dp touch target.
- Drawn vector glyphs only: status ring, speed line, upload/download arrows, play/pause morph, power, circular-arrow restart, terminal, list, document-down, download tray, globe, signal bars, proxy-group (three-node triangle), link (two chain rings), dashboard squares, chevron, plus, refresh.

## Components

**Shipping raster:** the only raster the APK ships is the launcher icon at `app/res/mipmap-xxxhdpi/ic_launcher.png` (the sb4a green play mark). Every other mark is drawn at runtime; the review captures in `.impeccable/review/` are device evidence, not shipping assets.

### Status Card
- 204 dp card, 18 dp padding. Header: a 状态 ring glyph + the 状态 title + a 24 dp chip (running / starting / stopping / stopped / error / unknown). A denied status read shows the 错误 chip and 无法读取状态.
- Hero: the profile at 33 px bold, fitted to 220 dp then ellipsized; the sub line: 已连接 · 10 秒刷新 / 未运行 · 点按右侧启动 / 请查看日志，或点按重启.
- Bottom-left pair: 进程内存 and 数据内存, each with an 18 px bold live figure (`—` when stopped or unreadable). 进程内存 is the process RSS; 数据内存 is its anonymous heap/buffer slice. Right: the 88 dp toggle; running shows pause bars, stopped shows a play triangle, crossfading over 220 ms; the disabled state uses the inset fill. The green halo and the twelve-sided cookie sit behind it.
- Behaviour: the whole circular button starts or stops. It is disabled during a command and while the core is starting/stopping, so a second stop cannot race the transition; the app bar refreshes; the restart row is separate.

### Traffic Card
- 190 dp card, 18 dp padding. Header: a speed glyph + 网络流量.
- Two 158 × 118 dp tone tiles, 10 dp apart. Each: an up or down arrow + 上传 / 下载, a 26 px bold figure with a 10.5 px unit, a 总计 line, and a 34 dp line chart in the lower band (8 KB/s floor, 24 × 10 s samples), always drawn with a 1.2 dp baseline. Upload is the muted green series, download the primary.
- Rates are computed from the CLI's cumulative counters at each 10 s poll; the first sample and a missing-stats state show `—`, not a measured zero. The 总计 values are the CLI's cumulative proxy tx/rx; its direct counters are not shown.

### Autostart Row
- 92 dp card, 16 dp padding. A 48 dp badge (green cookie/hexagon when on; inset circle with a 1 dp outline when off) with a drawn power glyph; 开机自启 + 随系统启动 / 仅手动启动; a 52 × 32 switch. The whole row toggles, as well as the switch.

### Profile Row
- 92 dp card, 16 dp padding. A 48 dp tone disc with the list glyph; the profile name at 15–16 px (fitted then ellipsized); a 12 px subtitle, 正在使用 on the active profile or 点击切换 on the others; at the right a 52 × 24 green-container 当前 pill on the active row, or a 12 px 切换 label. Tapping a non-active row runs `sb4a config use <revision>`: the CLI stops a running core, switches the active generation and restarts it in one transaction. The active row and every row during a command are inert. The revision is used only as the row identity and command argument; it is never shown.

### Config Page
- The 配置 tab: one profile card per saved config, 14 dp apart. A success banner (配置已导入 / 已切换配置) or a mapped error banner sits above the list; an empty or unloaded list shows a 116 dp card reading 正在读取配置… / 还没有配置. The app bar carries a ⋯ disc that opens the actions menu; the list refreshes when the tab is entered and after every switch or import.

### Config Actions Menu
- The 配置 app bar's ⋯ disc (40 dp tone disc, 48 dp target) opens a 220 dp menu card with 22 dp corners and a 6 dp inner margin. Four 48 dp rows, 导入配置 / 订阅 / 节点延迟 / 导出配置, each with a 20 dp line glyph and a 15 px semibold label; the row under the pointer fills with tone2 at 16 dp corners. 导出配置 is inert without a saved profile, and an 11 px 导出文件含节点密码 note sits under it when export is available. A tap runs the action and closes the menu; a tap outside closes it too, and Android back closes it before leaving the page.

### Node Latency Page
- The 配置 tab's second-level page, titled 节点延迟 with a back disc and a refresh disc that re-runs the test. First one 92 dp card per selector / urltest group in config order: a 48 dp tone disc with the proxy-group glyph, the group tag at 16 px, a subtitle 当前：<selection> for selectors or 自动选择：<selection> for urltest, and a 10 dp chevron when the group opens. Then one 84 dp card per concrete outbound (anything with a server address; direct, block, dns, selectors and urltest are excluded): the tag at 15 px (fitted then ellipsized), a 11.5 px `type · server:port` line, and the delay at the right. The delay is 15 px bold green under 300 ms, amber under 1000 ms, red at 1000 ms or more; a failed probe reads 超时 in red; while the batch runs, rows read 测速中… and the global busy bar is visible. Tests run on page open and on refresh, up to 8 nodes at a time through the core's loopback Clash API, so they measure the real outbound path. An empty config shows 当前配置没有可测速的节点; a stopped core shows a 核心未运行，无法测速 banner. The revision and node internals stay out. Group tags in imported configs are usually prefixed with emoji; the bundled fonts have no outline emoji, so emoji (and their selectors / ZWJ) are stripped for display only and the original tag is still used for commands.

### Hotspot Switch
- Settings holds a 92 dp 热点共享 switch row, matching the autostart row: a 48 dp share-nodes badge (green twelve-sided cookie with a dark glyph when on, tonal circle with a soft outline when off), 热点共享 + a 12 px state line, and a 52 × 32 dp switch at the right. The state line reads 热点设备连接后自动分流 when off, 已开启，热点设备自动分流 when on and the core is connected, 已开启，核心未运行 when the preference is on but the core is down, 正在读取… while an explicit `sb4a share status` refresh runs and 状态读取失败 when it fails. The whole row is tappable. The switch reads `sb4a share status` when 设置 opens, on the app bar refresh and every 10 s while 设置 stays open; toggling runs `sb4a share on|off`, which installs or removes the TPROXY rules and may restart or start the core, and the success banner says 热点共享已开启 / 已关闭. While sharing is on and the core is connected, a 48 dp tonal 重新应用共享规则 button runs `sb4a share refresh` to reinstall the rules for the current uplink after a Wi-Fi / mobile-data switch.

### Subscription List
- The 订阅 sub-page under 配置, titled 订阅 with a back disc and a plus that opens 添加订阅. One 92 dp card per source: link badge, the cleaned name at 16 px, a 12 px subtitle (`N 个节点 · X 前更新`, 尚未更新，点按查看, or 上次更新失败，点按查看 in Error), a 当前 pill on the running source and a chevron. When there is more than one source, a 48 dp 更新全部订阅 button sits above the cards. An empty list shows 还没有订阅 / 点右上角 + 添加订阅地址; while loading it reads 正在读取订阅…. A success banner (订阅已添加 / 订阅已更新 / 订阅已删除) or a mapped error banner sits above the cards. Cards are whole-card targets that open the detail page.

### Subscription Detail
- Titled 订阅详情 with a back disc and no app-bar action. A 104 dp header card: the cleaned name at 20 px, `template 模板 · scheme://host` at 12 px (path and token are hidden), and a 当前 pill when it is the running profile. A 148 dp info card with four 28 dp rows: 节点, 更新 (relative age), 流量 (used / total from `Subscription-Userinfo`), 到期 (N 天后到期 / 已到期 / 不限). Below: a 48 dp primary 更新订阅 (正在更新… while busy), a 48 dp 切换到此配置 when it is not active and has a revision, and a 48 dp 删除订阅 that turns into 再次点按确认删除 on the first tap; the second tap sends the delete. The CLI refuses to delete the running subscription, so the detail keeps that action available but maps `subscription_active` to a plain explanation.

### Add Subscription
- A 300 dp card under 订阅, with 订阅名称 and 订阅链接 labels and two 48 dp tone fields (egui TextEdit, 14 px ink, 12 dp inset). The URL hint is `https://example.com/sub?token=…`; the note says the link usually carries a token and stays on the device. A 36/64 % button pair at the bottom: 粘贴链接 (reads the Android clipboard through JNI) and 保存并更新 (green; disabled until both fields are non-empty). The app sends name and URL as JSON on stdin, so shell quoting never touches either. A mapped error banner appears above the card and the page stays open.

### Proxy Group Page
- A third-level page, titled 代理组 with a back disc and no action. A 84 dp header card carries the cleaned group tag at 18 px and 手动选择 for a selector or 自动选择，只读 for a urltest. Below, one 84 dp card per member: the cleaned tag at 15 px, a 11.5 px `type · server:port` line when the member is a concrete node (otherwise 代理组), and at the right either a 52 × 24 green-container 当前 pill or the member's delay with a 11 px 选择 label under it. Delay colours match the node page. Tapping a non-current member of a selector runs `sb4a node select` through stdin JSON: the CLI switches the running core and stores the choice per revision, the pill moves immediately and the exit IP refreshes. The current row, urltest members and every row during a command are inert. A group with no members shows 这个组没有成员 / 检查配置里的 selector 或 urltest.

### Ruleset Entry and Page
- Settings holds a 92 dp 规则集 row: a 48 dp tone disc with the download-tray glyph; 规则集 + 查看并更新配置引用的规则集; a 10 dp chevron. It opens a second-level page and keeps 设置 selected in the dock.
- The page starts with a full-width 48 dp green 更新全部规则集 button (30 dp radius), then one card per `route.rule_set` entry of the current config: a 48 dp tone disc, the tag at 15 px, a 11 px `source · size` line (alias `geosite:cn`, local path or remote URL host, then 466 B / 14.3 KB / 429.7 KB), and at the right 已缓存 in green, 远程 for a URL without a cache, or 未缓存 in soft ink. An empty config reads 当前配置没有引用规则集. Data comes from `sb4a ruleset status`; the app bar refresh re-reads it, and 更新全部 runs `sb4a ruleset update` with a 正在更新… label and the global busy bar. Success banners 规则集已更新 or 规则集已更新，重启核心后生效; a running core needs a restart to apply the new files.

### Import Sub-page
- 340 dp card (392 dp when an error is shown), 18 dp padding. Header: a document-down glyph + 从剪贴板导入 at 15 px. A 108 dp tone block: 剪贴板配置 at 10 px, the size at 28 px bold (`—` when empty), and 已读取，可以导入 (green) / 没有可用文本 / 正在导入… at 12 px. A two-line 13 px explanation (导入会新增一份配置并切换过去，原有配置会保留…); the config is never previewed. Bottom pair: 重新读取 (tonal, 36%) and 导入配置 (green); both disabled while busy, import disabled without text. A failed import adds a 30 dp error-container block at 12 px; the action pair uses the same 30 dp radius. Below the card, a 从文件导入 heading (15 px) and one 92 dp card per `.json` in `Download/sb4a`: import glyph, the filename at 16 px clipped in the middle when long (never under the chevron), `size · 点击导入`, chevron; an empty folder shows 没有可导入的文件 / 把配置 .json 放到手机 Download/sb4a, and while the list loads 正在读取文件…. A file tap sends its name as JSON to `sb4a config import --file`, so shell quoting never touches it. The app bar has a back disc and no refresh; the clipboard is read on open and on 重新读取, the file list on open. A successful import returns to 配置 with a 配置已导入 banner and the new profile active.

### Exit IP Row
- 92 dp card, 18 dp padding. Top line: a 14 dp globe glyph + 出口 IP at 12 px; at the right a 12 px meta line: the Cloudflare country code · 代理出口 when connected, 直连出口 when stopped, 切换中 during start/stop, 正在识别… while a lookup runs, 识别失败 when it fails. Below: the IP at 20 px bold, full card width, fitted down for IPv6 (`—` when unavailable); the last known IP stays visible while a re-check runs. The data comes from `sb4a ip` (Cloudflare trace through the device's current route); it refreshes on app open, after start/stop/restart, after a config switch or import, on the app bar refresh and every 60 s while the app is open. A failure is shown in the row, not as an error banner.

### Restart Row
- 92 dp card, 16 dp padding. A 48 dp inset disc with a green circular-arrow glyph; 重启服务 + 重新启动 sing-box 核心; a 10 dp chevron at the right. The whole row sends `sb4a restart`; disabled while a command is in flight.

### Start/Stop Toggle
- 88 dp circle; primary fill; on-primary glyph; a downward green halo; a 0.96 press scale; a 220 ms play/pause crossfade. The connected state stops; the stopped/error state starts; disabled while a command runs or the core is starting/stopping.

### Navigation Dock
- 64 dp floating card, 30 dp radius, 10 dp from the page sides and 10 dp above the system navigation inset, with the soft shadow.
- Three equal cells: 概览 (four filled squares), 配置 (three list lines with leading dots) and 设置 (gear); 11 px labels. The selected icon and label are green; the unselected are Soft Ink. The dock does not scroll; the page above does.

### App Bar
- 48 dp row: 概览 / 配置 / 设置 at 27 px semibold, with a 40 dp inset action disc (48 dp target) at the right. 概览 shows a refresh disc that refreshes status and the exit IP; 设置 shows the refresh disc; 配置 shows a ⋯ disc that opens the actions menu. On the logs sub-page the title is 日志 with a 40 dp back disc at the left; the refresh reloads logs. On the import sub-page the title is 导入配置 with the same back disc and no action disc. On the node-latency sub-page the title is 节点延迟 with the same back disc and a refresh that re-tests. On the proxy-group sub-page the title is 代理组 with the same back disc and no action. On the subscription list the title is 订阅 with the same back disc and a plus that opens 添加订阅; the detail and add pages have the back disc and no action. Android's system back gesture or button runs the same Back action on any sub-page; on a root page it finishes the app.

### Logs Sub-page
- One card filling the available height: a 最近 300 行 header with a drawn terminal glyph at 18 dp sides / 16 dp top-bottom; a mono 11 px list with ERROR in Error, WARN in Warning, everything else Soft Ink; wraps; sticks to the bottom; no scroll fade and no text selection. The app bar's refresh reloads it; an empty failed fetch says 日志读取失败.

### Error Banner
- Error-container card at 30 dp, 14 dp padding, 13 px on-error text. It appears above the cards in place and does not replace the last known state.

### Success Banner
- Ok-container card at 30 dp, 14 dp padding, 13 px on-ok text; 配置已导入 after a successful import, 已导出 · <file> after an export, 已切换配置 after a profile switch, 热点共享已开启 / 热点共享已关闭 after a share toggle, or 规则集已更新 / 规则集已更新，重启核心后生效 after a ruleset update. Shown until the next navigation or action.

### Switch
- 52 × 32 track, 20 dp thumb, 48 dp target; on = Green track + on-primary thumb; off = Inset track + 2 dp Outline; disabled = 12% ink. 150 ms thumb travel.

## Do's and Don'ts

### Do:
- **Do** lead with the status chip, the hero profile and the circular start/stop; the first screen must answer "is it running?" and offer the toggle in one thumb.
- **Do** keep the FlClash card rhythm: 30 dp cards, 14 dp gaps, soft e1 shadows, tonal tiles, one vivid green.
- **Do** use the three-tab dock (概览 / 配置 / 设置), keep import a second-level page under 配置 and the logs one under 设置; the dashboard stays four cards.
- **Do** derive every number from the CLI; the chart may sit at baseline when there is no traffic, but never invent a line.
- **Do** follow system light/dark live and keep the status-bar and navigation-bar insets respected; the type scale is designed, not a global zoom.
- **Do** use the bold Latin face for ASCII figures and the 0.35 dp semibold draw for Chinese headings; the system CJK has no bold face.
- **Do** keep the autostart, hotspot, profile, node-latency, group-member, ruleset-entry, export and restart rows as whole-card targets with at least 48 dp controls.
- **Do** store a selector switch per config revision and re-apply it as the selector `default` on the next start; a choice that no longer exists is ignored.

### Don't:
- **Don't** go back to the flat 16 dp Material 3 stack, hairline cards, the lower-third action row or the all-in-one log card; the owner rejected that world.
- **Don't** add Proxies / Requests / Tools tabs, config editing, subscription filters or a template editor; 配置 is a list of saved profiles with clipboard or file import, export, switching, node selection and a subscription source list, while the module still owns parsing, validation, conversion, templates, deduplication, export writing and the restart. Node selection is limited to the selector groups the config already defines.
- **Don't** use red for stop; stop is the green circular toggle. Red is for errors only.
- **Don't** show PIDs, process IDs or the config revision; those stay in the CLI.
- **Don't** use emoji, icon fonts or unicode symbols as icons; every mark is a drawn vector.
- **Don't** fake bold by smearing the CJK; use size, colour and the 0.35 dp heading draw only.
- **Don't** add glass, gradients, a second accent or a zero-offset neon halo.
- **Don't** let the activity be recreated under the native window when `uiMode` or `fontScale` changes; the manifest declares both, and the font scale is absorbed without resizing the UI.
