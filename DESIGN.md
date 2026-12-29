---
name: sb4a
description: A canonical VPN console in the Material 3 Android idiom.
colors:
  primary: "#006D3B"
  on-primary: "#FFFFFF"
  primary-container: "#A6F2BC"
  on-primary-container: "#00210E"
  primary-dark: "#7FDB9C"
  on-primary-dark: "#00391D"
  primary-container-dark: "#00522C"
  on-primary-container-dark: "#A6F2BC"
  surface: "#F7FBF4"
  surface-dark: "#0F1511"
  card: "#FFFFFF"
  card-dark: "#1A211B"
  tone: "#EDF4EA"
  tone-dark: "#242C25"
  tone2: "#E1E9DE"
  tone2-dark: "#2F382F"
  on-surface: "#191D18"
  on-surface-dark: "#E1E6DD"
  on-surface-variant: "#414941"
  on-surface-variant-dark: "#BFC9BE"
  outline: "#717970"
  outline-dark: "#8B938A"
  outline-variant: "#C1C9BF"
  outline-variant-dark: "#414941"
  error: "#BA1A1A"
  error-dark: "#FFB4AB"
  error-container: "#FFDAD6"
  error-container-dark: "#93000A"
  on-error-container: "#410002"
  on-error-container-dark: "#FFDAD6"
  warn: "#6A4E00"
  warn-dark: "#F5C84C"
  warn-container: "#FFDF9A"
  warn-container-dark: "#584200"
  on-warn-container: "#2A1C00"
  on-warn-container-dark: "#FFDF9A"
typography:
  app-title:
    fontFamily: "system CJK + DroidSans-Bold ASCII"
    fontSize: "22px"
    fontWeight: 500
    lineHeight: 1.2
  headline:
    fontFamily: "DroidSans-Bold / system CJK"
    fontSize: "28px"
    fontWeight: 700
    lineHeight: 1.15
  figure:
    fontFamily: "DroidSans-Bold"
    fontSize: "24px"
    fontWeight: 700
    lineHeight: 1.15
  section:
    fontFamily: "system CJK"
    fontSize: "14px"
    fontWeight: 500
    lineHeight: 1.2
  row-title:
    fontFamily: "system CJK + DroidSans-Bold ASCII"
    fontSize: "15px"
    fontWeight: 500
    lineHeight: 1.25
  body:
    fontFamily: "system CJK"
    fontSize: "13px"
    fontWeight: 400
    lineHeight: 1.45
  supporting:
    fontFamily: "system CJK"
    fontSize: "12px"
    fontWeight: 400
    lineHeight: 1.35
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
  card: "20px"
  group: "16px"
  button: "24px"
  pill: "999px"
spacing:
  xs: "4px"
  sm: "8px"
  md: "12px"
  lg: "16px"
  xl: "24px"
components:
  status-card:
    backgroundColor: "{colors.card}"
    rounded: "20px"
    padding: "20px"
    height: "184px"
  traffic-card:
    backgroundColor: "{colors.card}"
    rounded: "20px"
    padding: "18px"
    height: "164px"
  list-group:
    backgroundColor: "{colors.card}"
    rounded: "{colors.group}"
  nav-bar:
    height: "80px"
    backgroundColor: "{colors.card}"
  toggle:
    width: "80px"
    height: "80px"
    rounded: "{rounded.pill}"
---

# Design System: sb4a

## Overview

**Creative North Star: "The Canon Console"**

The sb4a app is the category-standard VPN console, executed natively. It uses the familiar first screen — connection state, one large control, live traffic, exit IP, restart — and the familiar three destinations: 概览, 配置, 设置. Nothing is hidden behind an overflow menu. The craft bar is Android Settings and Material 3: tonal surfaces, grouped list rows, a real navigation bar, predictable back behavior, 48 dp touch targets, and a designed type scale.

The previous FlClash-derived card dashboard and the earlier flat Material 3 stack are both history. The canon sketch `.impeccable/mocks/decision/canon.html` supplies the information structure; Material 3 supplies the behavior, density, and finish. The app does not add a fourth destination or a new metaphor. It makes the familiar structure faster to scan and easier to operate one-handed.

**Key Characteristics:**
- A full-width 80 dp Material 3 navigation bar with three destinations: 概览 / 配置 / 设置.
- 配置 has three direct segments — 配置 / 订阅 / 节点 — instead of a hidden `⋯` menu. Import and export are visible buttons on the 配置 segment.
- The dashboard is four surfaces: the 184 dp status card, the 164 dp traffic card, and one grouped two-row list for exit IP and restart.
- Grouped lists replace stacks of same-size cards. Rows are 64–72 dp; dividers are a 1 dp `outline-variant` inset 16 dp.
- One green seed colour, expressed as Material 3 primary / primary-container roles, not as a decorative brand wash.
- No card shadows. Depth comes from tonal surfaces and spacing. No outlines on cards.
- System light and dark themes are followed live; the designed type scale is not a global zoom.
- Drawn vector glyphs only; no emoji or icon fonts.

## Colors

### Primary
- **sb4a Green** (`#006D3B` light / `#7FDB9C` dark): the primary action, the start/stop control, the switch, the selected navigation icon, and the node latency's good state.
- **Green container** (`#A6F2BC` light / `#00522C` dark; on-container `#00210E` / `#A6F2BC`): the running chip, the selected segment, the active nav indicator, the 当前 pill, and the success banner.

### Neutral
- **Surface** (`#F7FBF4` light / `#0F1511` dark): the page behind the groups.
- **Surface container** (`#FFFFFF` light / `#1A211B` dark): the status card, traffic card, grouped lists, navigation bar, and the status card's surface.
- **Surface container high** (`#EDF4EA` light / `#242C25` dark): leading-icon discs and tonal buttons.
- **Surface container highest** (`#E1E9DE` light / `#2F382F` dark): text fields, the off switch track, disabled fills, the segmented control's track.
- **On surface** (`#191D18` light / `#E1E6DD` dark): titles, figures, IP addresses.
- **On surface variant** (`#414941` light / `#BFC9BE` dark): supporting text, labels, units, unselected navigation.
- **Outline / outline variant** (`#717970` / `#C1C9BF` light; `#8B938A` / `#414941` dark): the off switch rim and the 1 dp dividers.

### State
- **Running**: green container chip with a dot; the profile in on-surface; the primary toggle.
- **Starting / stopping**: amber chip and a disabled toggle.
- **Stopped / unknown**: surface-container-highest chip; the profile dims; the toggle becomes the start action.
- **Error**: error-container chip and an in-place error banner; red is never used for stop.
- **Destructive**: the delete-subscription button uses error-container, not a tonal button with an error label hidden in the copy.

### Named Rules
**The One Green Rule.** Green is state and action. It appears on the running chip, the toggle, the selected navigation/segment state, the switch, and the active 当前 pill. It is not a heading colour, a page wash, or a second accent.

**The No Shadow Rule.** Cards and groups are flat tonal surfaces. Depth is carried by the surface hierarchy, spacing, and at most a 1 dp outline-variant divider. No soft card shadows, no halos, no glass.

**The Honest Chart Rule.** Speeds and totals come only from CLI counters. The chart draws a baseline when there is no traffic; it never invents a line or a peak. A missing sample reads `—`, not a measured zero.

## Typography

**Family:** the phone's system CJK face for prose; DroidSans-Bold for ASCII figures, names, and numerals. Chinese headings are drawn twice with a 0.35 dp horizontal offset because the platform ships only the regular CJK face. The log is the only monospace surface (Hack, with the system CJK fallback).

**Character:** native and quiet. The Latin figures carry the dashboard; Chinese titles are slightly thickened rather than smeared. No display face, no all-caps kicker, no letter-spaced eyebrow.

### Hierarchy
- **App title** (22 px, semibold): 概览 / 配置 / 设置, and the sub-page titles 导入配置 / 订阅详情 / 添加订阅 / 代理组 / 规则集 / 应用分流 / 选择应用 / 日志 / Tailscale / 出口节点 / 设备名称.
- **Headline** (28 px, bold): the current profile name in the status card.
- **Figure** (24 px, bold): upload/download rates in the traffic card.
- **Section** (14 px, semibold): 连接 / Tailscale / 分流 / 维护 / 关于 / 本机配置 / 订阅源 / 代理组 / 节点 / 规则集 / 成员 / 登录.
- **Row title** (15 px, semibold): the first line of every list row.
- **Body** (13 px): explanations, form notes, log empty states.
- **Supporting** (12 px): row subtitles, units, totals, segment labels, status bar labels.
- **Label** (11 px): the smallest metadata, current-state pills, and the export warning.
- **Mono** (11 px): core log lines; ERROR in error, WARN in warning.

### Named Rules
**The Designed Scale Rule.** The app uses its own type scale. A system font-scale change is absorbed by the activity's `configChanges` and does not resize or recreate the UI. The activity must not be recreated under the native window.

**The Tabular Figure Rule.** Speeds, totals, memory figures, and IP addresses use the bold Latin face. They are never set in monospace. The log is the only mono surface.

**The Live Configuration Rule.** Dark/light (`uiMode`) is declared in the activity's `configChanges`; the app reads the night mode from the status command and repaints. System bars are themed to match.

## Layout

A phone-first, edge-to-edge layout. The top app bar is 64 dp inside a 16 dp page margin; the page content is 16 dp from the sides. The navigation bar is 80 dp tall and sits below the content, respecting the navigation-bar inset. Sub-pages keep the current bottom destination selected and replace the app bar with a back arrow.

The dashboard scrolls under a fixed app bar:
- 184 dp status card, 20 dp padding.
- 12 dp gap.
- 164 dp traffic card, 18 dp padding.
- 16 dp gap.
- One grouped list of two 64 dp rows: 出口 IP and 重启服务.
- 24 dp bottom breathing room.

The 配置 destination is a segmented root. A 48 dp segmented control sits under the app bar, 16 dp from the sides, with three equal segments. The selected segment fills with primary-container. The content below is a list page:
- 配置: a 48 dp import/export pair, an 11 px export warning, a section header, then one grouped list of 72 dp profile rows. Import is primary; export is tonal and inert without a saved profile.
- 订阅: an optional 48 dp 更新全部订阅 button, a section header, then one grouped list of 72 dp subscription rows. The app bar plus opens 添加订阅.
- 节点: a 48 dp 开始测速 button when no delays are loaded, a 48 dp expandable 代理组 · N header carrying 显示全部 / 收起, three 72 dp group rows by default, then the concrete node list at 64 dp per row. Expansion happens in place and the header control never moves. The app bar refresh re-tests latency; entry does not.

Settings is five grouped sections:
- 连接: a 72 dp 开机自启 switch row, a 72 dp 热点共享 switch row, and, when sharing is on and the core is connected, a 72 dp 重新应用共享规则 action row.
- Tailscale: a 64 dp Tailscale row with a live state summary and a chevron; opens the Tailscale page.
- 分流: a 64 dp 应用分流 row with the saved mode/package summary; opens the per-app routing page.
- 维护: 64 dp 规则集 and 日志 rows.
- 关于: a 72 dp sb4a version row.

Sub-pages:
- 导入配置: a 340 dp (392 dp with error) clipboard card, then a 从文件导入 section with a 116 dp empty state or 64 dp file rows.
- 订阅详情: a 104 dp header, a four-row 52 dp info group, then 更新订阅 / 切换到此配置 / 删除订阅 buttons.
- 添加订阅: a 316 dp form card with two 52 dp fields and a 粘贴链接 / 保存并更新 pair.
- 代理组: an 84 dp header, a fixed search/controls block, a 成员 section, then an internally scrolling grouped list of 64 dp member rows.
- 规则集: a 48 dp 更新全部规则集 button, a section header, and one grouped list of 64 dp ruleset rows.
- 应用分流: the same 48 dp segmented control as the 配置 root with 关闭 / 仅所选 / 排除所选 and a one-line hint. 关闭 shows only the control and hint (plus a full-width 保存 when the saved mode differs). 仅所选 / 排除所选 show warning banners for an unsupported config, unresolved packages or a restricted app list, a 64 dp 已选应用 · N row with 用户 / 系统 / 未安装 counts that opens 选择应用, then a 48 dp primary 保存 — in 排除所选 mode a tonal 排除国内应用 · N sits beside it at 58% width — and one 11 px note (validation error, unsaved changes, or save restarts the core). Saving is explicit; saving success is a toast, not a banner.
- 选择应用: fixed top block — 用户应用 · N / 系统内置 · N underline tabs, a 48 dp search field, and a 48 dp header with 已选 K (匹配 M while filtering) and, in 排除所选 mode, a 32 dp tonal 排除国内应用 · N chip — over an internally scrolling grouped list of 64 dp app rows (label + package + checkbox). The app bar 清空 clears the draft selection. 排除国内应用 adds domestic apps to the selection instead of replacing it; clearing is in the app bar. Tabs, search and returning to the root keep the draft; the root owns the unsaved-changes note and 保存.
- 日志: a full-height surface with a 最近 300 行 header and an internally scrolling mono list.
- Tailscale: a 128 dp endpoint card, login note and primary button when authentication is needed, a grouped 56 dp info list with the 设备名称 and 出口节点 links, and a 退出 Tailscale 登录 danger action.
- 出口节点: a 端点 · tag note and one grouped list of 64 dp rows: 不使用出口节点 plus every exit-node-capable peer, with a 当前 pill or radio outline.
- 设备名称: a 端点 · tag note and a form card with a 52 dp name field, the 1–63 character rule, a restart note and a 48 dp 保存并重启核心 button.

## Elevation & Depth

There is no card shadow. The hierarchy is tonal:
- Page surface is the lowest layer.
- Cards and list groups sit one step up (`surface-container`).
- Leading-icon discs and tonal buttons sit one step further (`surface-container-high`).
- Text fields, the segmented control track, and the off switch track use `surface-container-highest`.
- Dividers use `outline-variant` at 1 dp, inset 16 dp, and never wrap a card.

The status toggle is a solid primary circle; the only "depth" it needs is its size and the 0.97 press scale. There is no halo, cookie, or decorative polygon.

## Shapes

- 20 dp radius for large cards (status, traffic, import, add-subscription).
- 16 dp radius for grouped list surfaces and banners.
- 24 dp radius for buttons (48 dp tall).
- Full pills for the segmented control, the current pill, the group 测速 / 排序 chips, and the switch.
- 18 dp leading-icon discs inside rows; 80 dp primary start/stop circle.
- Drawn vector glyphs only: dashboard squares, profile list, gear, globe, refresh, power, share, ruleset tray, log terminal, link, group triangle, mesh nodes, play/pause, chevron, plus, back arrow.

## Components

### App Bar
- 64 dp row inside the page margin. Title at 22 px semibold.
- A 48 dp back target on sub-pages; no filled disc at rest. A 48 dp action target (refresh or plus) on the right; no filled disc at rest, 20 dp state-layer circle on press/hover. 选择应用 adds a 48 dp text action 清空 (14 px semibold, on-surface-variant, 40 dp pill state layer, 56 dp minimum width) to the left of refresh.
- Root titles: 概览 / 配置 / 设置. Sub-page titles: 导入配置 / 订阅详情 / 添加订阅 / 代理组 / 规则集 / 应用分流 / 选择应用 / 日志 / Tailscale / 出口节点 / 设备名称.
- Actions: 配置/订阅 add; 配置/节点 refresh; 日志 refresh; 规则集 refresh; 应用分流 refresh; 选择应用 清空 + refresh. 概览 and 设置 have no action (status is pushed every second), and neither do import, group, subscription detail and add, Tailscale, 出口节点 and 设备名称.
- Back is always enabled, including while a command runs. It pops the page; the command keeps running and its result lands on the page the operator returns to (a subscription action error or success is shown on the 订阅 root too). When a text field has focus, the first back only closes the keyboard.

### Status Card
- 184 dp, 20 dp padding, surface-container, 20 dp radius.
- A 28 dp status chip at the top left. The profile name at 28 px bold (fitted then ellipsized), with a small chevron; tapping the name opens 配置/配置.
- The sub-line reads 已连接 · 自动刷新 / 正在启动核心… / 正在停止核心… / 未运行 · 点按右侧启动 / 请查看日志，或点按重启. A running start / stop / restart command overrides the chip and sub-line immediately (启动中 / 停止中), and the next pushed status settles the real phase.
- 进程内存 and 数据内存 at the bottom left: 12 px labels and 16 px bold figures (`—` when unavailable).
- An 80 dp primary circle at the right center: pause when running, play when stopped. Disabled during a command or a start/stop transition. 220 ms play/pause crossfade; animated 0.97 press scale (80 ms down, 160 ms back).

### Traffic Card
- 164 dp, 18 dp padding. Header 网络流量 at 16 px with a speed glyph.
- Two equal columns separated by a 1 dp outline-variant divider. Each column: 上传/下载 label, a 24 px bold figure + 11 px unit, a 12 px total, and a 32 dp chart at the bottom.
- The chart is derived from the CLI's cumulative counters in the pushed status sample (1 s). Upload is muted green, download primary. Before the first sample or without stats, the rate reads `—`.

### Dashboard List
- One grouped surface, two 64 dp rows, 16 dp dividers.
- 出口 IP: globe disc, title, country/state meta, and the IP right-aligned (fitted for IPv6). Last known IP remains while re-checking.
- 重启服务: refresh disc, title, subtitle. No chevron: the row acts in place. Whole row sends `sb4a restart`; disabled while a mutating command runs.

### Navigation Bar
- 80 dp full-width surface-container, plus the system navigation inset.
- Three equal destinations. The selected destination has a 64 × 32 primary-container indicator behind a 24 dp icon; the label is on-surface. Unselected icons and labels are on-surface-variant.
- 概览 uses four squares; 配置 uses the three-line list glyph; 设置 uses the gear.

### Manage Segments
- 48 dp track, 24 dp radius, surface-container-highest; 4 dp inset around three 40 dp segments.
- Selected segment: primary-container fill, on-primary-container 14 px semibold. Unselected: transparent, on-surface-variant.
- The 配置 root uses it for 配置 / 订阅 / 节点; 应用分流 reuses the same control for 关闭 / 仅所选 / 排除所选.
- Segment taps switch the root content and refresh that section; they stay enabled during a background latency test and preempt an in-flight read, so the selected segment loads immediately.

### App Tabs
- 48 dp row of equal cells over a 1 dp outline-variant rule; the selected cell reads primary at 14 px semibold with a centered 3 dp primary underline (64% of the cell width) that slides over 220 ms, unselected cells read on-surface-variant.
- 选择应用 uses it for 用户应用 · N / 系统内置 · N; switching tabs or changing the search resets the list scroll to the top.

### Command Model
- Transport: one long-lived `sb4a bridge` process started by the app through `su` at launch. NDJSON over stdin/stdout; the bridge pushes the full status once per second and runs each command as an argv vector against the same binary (no shell). The bridge exits when the app closes stdin; the app restarts it if it dies.
- Reads (status, profiles, subscriptions, nodes, exports, rulesets, share status, logs) are silent: no progress bar, no dimming, app-bar actions stay enabled. Tailscale state is part of the pushed status, so its page has no read command at all.
- A tap during a read runs immediately: the read is abandoned and its late result is dropped by the command generation. UI-only actions (back, group expand, opening a detail page, clipboard read, opening the login link) run alongside the read.
- Only mutating commands (start / stop / restart, config switch, import / export, subscription writes, share writes, node select, ruleset update, latency test, Tailscale exit-node / logout) dim the page and show the 2 px progress line.
- During a latency batch the visible controls stay enabled; a state-changing tap is queued and a snackbar-style toast says 测速进行中，操作已排队 (已排队：<tag> when the tap picks a node). The toast is inverse-surface (on-surface fill, page-colour text), 12 dp radius, 13 px, 2.2 s; it fades in over 150 ms with an 8 dp rise and fades out over 180 ms.
- Selecting a node moves the 当前 pill immediately and rolls the pill back if the CLI rejects the switch.

### Motion & Feedback
- Every interactive surface confirms the press: a state layer fades in over 90 ms and out over 200 ms (about 10% of on-surface), painted under the row content. No circular ripple: egui clips rectangles, so a ripple on a rounded row would spill at the corners; the state layer is the honest substitute.
- Haptics ride the action dispatch: CONTEXT_CLICK for navigation and reads, CONFIRM for start / stop / restart, config switch, node select, subscription writes, share changes and Tailscale exit-node / logout, REJECT when a mutating command fails. API 29 falls back to CONTEXT_CLICK / LONG_PRESS.
- The navigation indicator slides between destinations over 250 ms; the segmented indicator and the 选择应用 tab underline slide over 220 ms. Labels and icon colours switch at the tap, like Material 3.
- Page changes are a fade-through: the new body fades in over 180 ms and rises 8 dp; the app bar, progress line and navigation bar stay fixed. The old page is not retained.
- The toast fades in over 150 ms with an 8 dp rise, holds, and fades out over 180 ms. Banners are not animated.
- Data figures and charts are never interpolated; they step with the 1 s pushed sample.

### Profile List
- 配置 root: a 48 dp button pair. 导入配置 is primary and opens 导入配置; 导出配置 is tonal, disabled without a profile, and writes the active snapshot. The 11 px note 导出文件含节点密码 sits under the pair when a profile exists.
- 本机配置 · N section header. One grouped list of 72 dp rows.
- Row: 36 dp tone disc with the list glyph, the name at 15 px, 正在使用 / 点按切换 at 12 px, and a 当前 pill or 切换 label at the right. Tapping a non-active row runs `sb4a config use <revision>`; the CLI owns the transaction.

### Subscription List
- 订阅 root: a section header 订阅源 · N; 更新全部订阅 appears when there is more than one source.
- One grouped list of 72 dp rows: link disc, cleaned name, `N 个节点 · X 前更新` / 尚未更新 / 上次更新失败, a 当前 pill, chevron.
- The app bar plus opens 添加订阅. Empty state: 还没有订阅 / 点右上角 + 添加订阅地址.

### Subscription Detail
- 104 dp header: name at 24 px, `template 模板 · scheme://host` at 13 px (path and token hidden), a 当前 pill when active.
- Four-row info group, 52 dp each: 节点 / 更新 / 流量 / 到期; labels left, values right.
- Buttons: 更新订阅 primary; 切换到此配置 tonal when inactive and a revision exists; 删除订阅 is a filled error-container action that turns solid error for the confirmation tap.

### Add Subscription
- 316 dp form card, 20 dp padding. 订阅名称 and 订阅链接 labels at 13 px; two 52 dp surface-container-highest fields at 12 dp radius.
- A 12 px note: the link usually carries a token and stays on the device.
- 粘贴链接 tonal, 保存并更新 primary. Save sends name and URL as JSON on stdin; validation stays in the app for empty/URL shape, the module owns the rest.

### Proxy Groups and Node Latency
- 节点 root: 代理组 · N is a 48 dp expandable header. The first three groups are shown by default; the trailing 显示全部 / 收起 control expands the full list in place under the same header. The control and the header never move, so the row the operator tapped cannot teleport; only the trailing label and its vertical chevron (down collapsed, up expanded) change. Group rows keep the right chevron because they open a page. Each group row is 72 dp: triangle disc, tag, 当前：<selection> or 自动选择：<selection>, chevron.
- The concrete node list follows at 64 dp per row: tag, `type · server:port`, delay at the right (green <300 ms, amber <1000 ms, red ≥1000 ms or 超时; 测速中… while the batch runs). The header carries a 12 px right-aligned hint: 切换节点请点按代理组. Entry does not test; 开始测速 (48 dp tonal, above the groups, shown while no delays are loaded) or the app bar refresh runs the batch through the core's loopback Clash API.
- Group page: a fixed top block that never scrolls away — an 84 dp header with the cleaned group tag at 22 px and 手动选择 · 当前：<member> · <delay> (自动选择，只读 for urltest groups), a 48 dp search field for groups over eight members (node name, server or type, with a 48 dp clear target), a 48 dp control row (已测 M/N · 超时 T · freshness; a 测速全部 / 重测 chip, 测速中… while the batch runs; groups over eight members also get a 按延迟 chip with a drawn down arrow, disabled until a result exists), and a tonal 筛选内/选择最快 button over the filtered set — then 成员 · X/N and an internally scrolling grouped list of 64 dp member rows. Filtering, sorting, testing and the fastest pick never leave the group page. Typing, clearing, sorting or entering a group resets the list to the top; every committed action dismisses the keyboard. 按延迟 sorts measured fastest-first (timeouts, then unmeasured) and pins the current member at the top. Only rows intersecting the viewport are painted. A concrete member shows its delay; a group member shows 代理组 and no fake latency. The current row shows its delay above the 当前 pill. A selector member has 选择 under its delay; tapping a non-current selector member moves the 当前 pill immediately and runs `sb4a node select`, rolling back and toasting if the CLI rejects it; a select tapped during a latency batch moves the pill, toasts 已排队：<tag>, and runs when the batch ends.

### Settings
- 连接: 开机自启 switch row and 热点共享 switch row, both 72 dp whole-row targets with a 52 × 32 switch. Share subtitle: 已开启，热点设备自动分流 / 已开启，核心未运行 / 热点设备连接后自动分流 / 正在读取… / 状态读取失败.
- When sharing is on with the core connected, a 重新应用共享规则 row runs `sb4a share refresh` after an uplink change.
- Tailscale: a separate 64 dp link row. Its subtitle is 核心未运行, 正在读取状态, 当前配置没有 Tailscale 端点, 需要登录, or 已连接 · <tailnet>; it opens the Tailscale page.
- 维护: 规则集 (查看并更新配置引用的规则集) and 日志 (最近 300 行核心输出), 64 dp rows with chevrons.
- 关于: sb4a, Android 管理端 v… · GPL-3.0, trailing sing-box.

### Tailscale
- State rides the existing 1 s pushed status: rootbox writes `runtime/tailscale.json` (0600) on endpoint changes and the bridge appends it to the status stream. The page never polls; opening it costs no command.
- One 128 dp card per endpoint (104 dp before a tailnet address exists): state pill (已连接 / 需要登录 / 等待设备批准 / 正在启动 / 已停止 / 状态不可用), tag at 20 px, `tailnet · MagicDNS` at 12 px, and this device's tailnet addresses. Multiple endpoints stack with 20 dp between cards.
- NeedsLogin: a 12 px note plus a 48 dp primary 打开登录链接 button. The URL is a credential; it goes straight to the browser and is never shown or logged. NeedsMachineAuth shows a note instead.
- Info list at 56 dp per row: 网络 / 本机地址 / MagicDNS / 设备名称 / 出口节点 / 子网路由 / 可见设备 / 登录方式. Values right-align and fit with ellipsis; 设备名称 and 出口节点 are interactive and carry a chevron. 设备名称 shows the config's `hostname`, falling back to the name the control plane reports, then 未设置.
- 设备名称 page: a 端点 · tag note, a 252 dp form card with the prefilled name, the 1–63 character rule (ASCII letters, digits, hyphens), a note that saving restarts the core, and a 48 dp 保存并重启核心 button that stays disabled until the name is valid. Saving runs `sb4a tailscale hostname <endpoint> <name>`; while the command restarts the core the page shows 正在重启核心…, then returns to the Tailscale page with 设备名称已保存. The login is kept.
- 出口节点 page: a 端点 · tag note, then 不使用出口节点 and every peer with exit-node service at 64 dp. Online peers show a radio outline and switch on tap; the current one shows a 当前 pill. Offline peers are listed but not tappable. The bottom note says the choice lasts for this run only.
- 登录 section at the bottom: a 48 dp filled error-container 退出 Tailscale 登录 action that turns solid error (再次点按确认退出) on the first tap, plus a note that re-authorisation happens in the browser.

### Rulesets
- A 48 dp 更新全部规则集 primary button, then 规则集 · N section and one grouped list of 64 dp rows.
- Row: tray disc, tag, `source · kind · size`, and 已缓存 / 远程 / 未缓存 at the right. A running core needs a restart to apply new files; the success banner says so.

### Logs
- A full-height surface-container card with an 18 dp inset, a 最近 300 行 header (15 px), and an internally scrolling 11 px mono list. ERROR in error, WARN in warning, everything else on-surface-variant. Wraps; sticks to bottom; refresh in the app bar.

### Import
- A 340 dp (392 dp with error) surface-container card: 从剪贴板导入 header, a 108 dp surface-container-highest block with 剪贴板配置, the size at 28 px bold, and 已读取，可以导入 / 没有可用文本 / 正在导入…; a two-line explanation; 重新读取 tonal and 导入配置 primary.
- Below: 从文件导入 section and a 116 dp empty state or one grouped list of 64 dp file rows. Tapping a file sends its name as JSON to `sb4a config import --file`. The clipboard is never previewed.

### Banners
- Error banner: error-container, 16 dp radius, 14 dp padding, 13 px on-error text. It appears in place above the affected content and never replaces the last known state.
- Success banner: primary-container, same geometry, 13 px on-primary-container. Shown until the next navigation or action.

### Switch
- 52 × 32 track with a 20 dp thumb, 48 dp target; on = primary track + on-primary thumb; off = surface-container-highest track + 2 dp outline; disabled = 12% ink. 150 ms thumb travel.

## Do's and Don'ts

### Do
- **Do** answer "is it running?" on the first screen with the chip, profile, and the 80 dp control.
- **Do** keep 配置 a first-class segmented root: 配置 / 订阅 / 节点, with import and export visible.
- **Do** use grouped list surfaces and 64–72 dp rows; keep 48 dp touch targets.
- **Do** use the Material 3 navigation bar and respect system insets.
- **Do** derive every number from the CLI; keep the baseline honest.
- **Do** use primary-container for selected/navigation state and error-container only for errors and destructive actions.
- **Do** keep the back gesture and the bottom destination consistent on every sub-page.
- **Do** keep the activity alive across `uiMode` and `fontScale` changes.

### Don't
- **Don't** hide import, export, subscriptions, or nodes behind a `⋯` menu.
- **Don't** add Proxies / Requests / Tools tabs, config editing, subscription filters, or templates.
- **Don't** use red for stop; stop is the primary toggle. Red is errors and destructive actions only.
- **Don't** show PIDs, process IDs, or the config revision.
- **Don't** use emoji, icon fonts, or unicode symbols as icons; every mark is drawn.
- **Don't** fake bold by smearing CJK; use size, colour, and the 0.35 dp heading draw.
- **Don't** add shadows, glass, gradients, decorative halos, or a second accent.
- **Don't** let the activity be recreated under the native window on `uiMode` or `fontScale` changes.
