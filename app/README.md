# sb4a Android app

A Material 3 control console for the `sb4a` root module. It does not reimplement
anything: it runs `/data/adb/modules/sb4a/bin/sb4a` through `su` and renders the
JSON it prints. The module and the CLI stay the source of truth.

## What it does

- **概览** tab: a status card with the phase chip, the profile (tap the name to
  jump to 配置), the core's live process and data memory and an 80 dp start/stop
  button; a network-traffic card with real upload/download rates, totals and
  honest chart baselines; a grouped list with the 出口 IP and 重启服务 rows.
- **配置** is a segmented manager with three direct segments. Nothing lives
  behind a `⋯` menu.
- **配置 / 配置**: the saved profiles as a grouped list, the active one marked
  当前. Tapping another profile runs `sb4a config use <revision>`, which switches
  the active generation and restarts a running core. 导入配置 and 导出配置 are
  visible above the list; the export warning says the file contains node
  passwords.
- **配置 / 订阅**: the subscription sources with node count and update age, a
  当前 pill on the running source, and an app-bar plus that opens 添加订阅. The
  add page has a name field, a URL field and 粘贴链接 (reads the Android
  clipboard); 保存并更新 sends `{"name","url"}` to `sb4a sub add` over stdin, so
  URLs and names never have to survive shell quoting. Tapping a source opens
  订阅详情 with its template and host (the path and token are not displayed),
  node count, traffic / expiry from `Subscription-Userinfo`, and buttons to
  update, switch to the generated profile, or delete (an error-container filled
  button; two taps, the first turns it solid error for the confirmation). Format
  detection, conversion and template rendering stay in the CLI.
- **配置 / 节点**: the 代理组 · N section header carries 显示全部 / 收起: three
  group rows by default, and the whole list expands in place under the same
  header without the control moving. Below them, the concrete outbounds show
  tag, type, server:port and delay at the right: green under 300 ms, amber under
  1000 ms, red above or on 超时. Entry does not test; 开始测速 or the app bar
  refresh runs `sb4a delay` across every node, probing up to 32 at a time in
  parallel. The section header says switching happens through proxy groups. The
  probe goes through the core's loopback Clash API, so it measures the real
  outbound path. A stopped core shows 核心未运行，无法测速; a config
  with no concrete outbounds shows an empty state. Tapping a group opens its
  member list. Group members that are themselves groups show 代理组 and no fake
  latency; a selector member shows 选择 and can be chosen. The group page keeps
  its header, search field (over eight members: tag, server or type), control
  row and 选择最快 button fixed while the member list scrolls. The control row
  shows 已测 M/N with 超时 count and freshness, a 测速全部 / 重测 chip, and — for
  groups over eight members — a 按延迟 chip that sorts measured members
  fastest-first (timeouts then unmeasured) and pins the current member on top;
  the chip stays disabled until a result exists. 选择最快 picks the fastest
  member among the current filter and says 筛选内 when a filter is active.
  Filtering, sorting or entering a group resets the list to the top; test and
  select taps dismiss the keyboard. The current row shows its delay above the
  当前 pill. Only visible rows are painted, so large subscriptions stay
  scrollable.
- **代理组** page: the group header plus a grouped list of members, with a 当前
  pill on the selected one. Tapping a member of a selector runs
  `sb4a node select` (JSON over stdin); the CLI switches the running core and
  stores the choice per config revision, so it survives restarts. Urltest groups
  are read-only. Group tags from subscriptions often carry emoji; the bundled
  fonts have no outline emoji, so emoji are stripped for display while the
  original tag is still sent to the CLI.
- **设置** has five sections. 连接 holds the autostart switch, the 热点共享
  switch and, when sharing is on and the core is connected, a 重新应用共享规则
  row. 分流 holds 应用分流: the same segmented control as the 配置 root with
  关闭 / 仅所选 / 排除所选 and a one-line hint. 关闭 shows only the control and
  hint (plus a full-width 保存 when the saved mode differs). 仅所选 / 排除所选
  show warnings, an 已选应用 · N row (用户 / 系统内置 / 未安装 counts) that opens
  the 选择应用 page, and a 保存 button — with a tonal 排除国内应用 · N beside it
  in 排除所选 mode. Saving is explicit; 保存 sends `{"mode","packages"}` to
  `sb4a apps set`, success is a toast, and going back with unsaved edits shows a
  toast while the draft stays in memory for the next visit. 选择应用 lists
  installed apps (labels via PackageManager) in two underline tabs,
  用户应用 · N / 系统内置 · N, with a search field, a fixed 已选 K header (匹配 M
  while filtering), and a 清空 text action in the app bar; the grouped list
  scrolls internally and resets to the top on tab or search changes. A compact
  排除国内应用 · N chip in the header (排除所选 mode) adds every app with a
  Chinese label or known Chinese package prefix to the selection without
  clearing existing picks (foreign vendor prefixes that localize labels are
  skipped; the list stays editable). The subtitle shows the saved mode and package count (plus
  当前配置不支持 when `apps status` reports `applicable: false`); saving
  restarts a running core so the TUN UID rules take effect, and the page says
  to save again after installing or removing an app. When the active config has
  no TUN with `auto_route: true`, the page shows a warning banner that the
  filter has no effect. HyperOS / MIUI may deny app-list access by default
  (`获取应用列表`); the page then shows only sb4a with a warning banner until
  the permission is granted and refreshed. The Tailscale section's
  状态与登录 row opens the Tailscale page. 维护 holds the 规则集 page and the
  日志 page. 关于 shows the app version and license. The logs open as a
  second-level page with a back button and the Android system back action; on a
  root page the system back action exits the app. A focused text field takes the
  first back to close the keyboard. The ruleset page lists what
  the current config references — tag, source and size, with 已缓存 / 远程 /
  未缓存 — from `sb4a ruleset status`, and its 更新全部规则集 button runs
  `sb4a ruleset update`; a running core keeps the old files until it restarts,
  and the success banner says so.
- **Tailscale** is a second-level page fed by the pushed status, not a polling
  command: rootbox subscribes to the running endpoint and writes
  `runtime/tailscale.json`, which rides the existing 1 s status stream. The page
  shows the backend state, tailnet name, MagicDNS name, this device's tailnet
  addresses, the device name, the current exit node, whether subnet routes are
  accepted, the visible peer count and the login method. A config without an
  endpoint shows 为当前配置启用 Tailscale, which runs `sb4a tailscale enable` to
  append one (named sb4a by default, routing untouched) and restarts a running
  core; a later `sub update` regenerates a subscription config and drops that
  endpoint. 设备名称 opens an editor for a 1–63 character DNS label (letters,
  digits, hyphens); saving runs `sb4a tailscale hostname <endpoint> <name>`,
  writes a new config revision and restarts a running core while keeping the
  Tailscale login. When the endpoint needs a login it offers 打开登录链接; the
  app hands the one-time URL to the browser and never displays or logs it (the
  core log redacts it to `[redacted]` on write, and the log page redacts again). 出口节点 opens a picker with 不使用出口节点
  plus every peer that offers exit-node service (offline peers are shown but
  disabled); choosing one runs `sb4a tailscale exit-node <endpoint>
  <stable-id>` and clearing runs it with `-`. 退出 Tailscale 登录 is a two-tap
  filled error-container action that turns solid error for the confirmation and
  runs `sb4a tailscale logout <endpoint>`. Exit-node
  and logout apply to the running core only, so a restart returns to the config's
  `exit_node`; the page says so.
- The import page reads the clipboard and shows only its size. 导入配置 pipes the
  text to `sb4a config import`; the module validates, applies, registers the
  config as a named profile and restarts a running core without dropping the
  previous profile. Below the clipboard card, 从文件导入 lists the `.json` files
  in `Download/sb4a` from `sb4a config exports`; a tap sends only the file name
  as JSON to `sb4a config import --file`, so shell quoting never touches it. A
  successful import returns to the 配置 segment with a 配置已导入 banner;
  failures stay on the page with a mapped Chinese message. The config is never
  previewed or uploaded; the pending text lives in memory only and is cleared
  when the page closes.
- 导出配置 runs `sb4a config export --save`. The CLI writes the active snapshot to
  `Download/sb4a/sb4a-<name>-<revision prefix>.json`; the app never touches the
  bytes. The button sits next to 导入配置, and the note says the file contains
  node passwords.
- The 热点共享 switch in 设置 toggles `sb4a share on|off`. Sharing is
  transparent: the CLI adds a TPROXY inbound and firewall / policy-routing rules,
  so devices on the phone's hotspot need no proxy settings and TCP / UDP and
  public DNS follow the active config. LAN DNS and private / LAN destinations
  stay direct; the phone's own uplink is excluded, direct connections to the
  proxy port are dropped, and IPv4 is required while IPv6 is best-effort. The
  switch reads `enabled` from `sb4a share status` when 设置 opens, on the app bar
  refresh and every 10 s while 设置 stays open, so a change made by the CLI shows
  up without another tap; the core's phase comes from the pushed status stream.
  Its subtitle reads 已开启，热点设备自动分流 when on, 已开启，核心未运行
  when the preference is on but the core is down, 热点设备连接后自动分流 when
  off, and 正在读取… while the status is loading. When sharing is on and the core
  is connected, a 重新应用共享规则 row runs `sb4a share refresh`; use it after
  switching Wi-Fi or mobile data so the uplink exclusion follows the new default
  route. Every device on the hotspot shares the exit, so it should not be enabled
  on a public hotspot. ICMP is not proxied. Toggling may restart or start the
  core, so the app shows the global busy bar.
- The ruleset page reads `sb4a ruleset status` on open and on the app bar
  refresh. 更新全部规则集 runs `sb4a ruleset update` and shows 正在更新… while it
  downloads. A running core keeps the old rules until it restarts; the success
  banner says so.
- The logs page shows the last 300 lines of `core.log` in a full-height card.
- The 出口 IP row shows what the internet sees as the current exit: the country
  code and address come from `sb4a ip`, which follows the device's route
  (Cloudflare trace), so with the core up it is the proxy exit and with it
  stopped it is the carrier's address. It refreshes on open, after
  start/stop/restart, after a switch or import, and every 60 s. The last IP stays
  visible while a re-check runs; a failure reads 识别失败 in the row instead of
  raising a banner.
- Talks to one long-lived `sb4a bridge` process, started through `su` at launch.
  The bridge pushes the full status once per second over NDJSON on
  stdin/stdout, so there is no status polling and no `su` per command. Commands
  are argv vectors against the same binary; no shell is involved. Reads
  (profiles, subscriptions, nodes, exports, rulesets, apps status, share
  status, logs) never lock the UI: a tap preempts the read and runs immediately;
  the read's late answer is discarded by a command generation. Only mutating
  commands dim the page. If the bridge exits, the app reconnects and the status
  stream resumes. The app bar action is contextual: refresh on 日志 / 规则集 /
  应用分流 / 选择应用, 清空 on 选择应用, a plus on 订阅, refresh on 节点, and no
  action on 概览, 设置, the 配置 segment, import, group, subscription detail or
  add.
- A latency batch can take a while. Navigation and the visible controls stay
  enabled during it; state-changing taps are queued and run when the batch
  returns, and a toast says 测速进行中，操作已排队 (已排队：<tag> for a node)
  so nothing is silently dropped. Selecting a node moves the 当前 pill
  immediately and rolls it back — with a toast — if the CLI rejects the switch.
- Touch feedback is a state layer (90 ms in, 200 ms out) on rows, buttons, app
  bar actions and the navigation / segment cells, with Android haptics:
  context click for navigation and reads, confirm for start / stop / restart,
  config switch, node select, subscription writes and saving 应用分流, reject
  when a mutating command fails. The navigation indicator slides over 250 ms and the segment
  fill over 220 ms; page changes fade through in 180 ms; the toast rises 8 dp
  as it fades in. Data figures still step with the 1 s pushed sample.
- Follows the system light/dark theme and the system status/navigation-bar
  insets. The type scale is the app's own; the Android font scale is not applied
  as a global zoom.
- PIDs, process IDs and the config revision stay in the CLI; the app
  deliberately does not surface diagnostic noise.

The traffic rates are derived from the CLI's cumulative `stats.tx` / `stats.rx`
in the pushed status sample (rootbox produces the counters once per second). The
chart has an 8 KB/s floor, keeps 24 samples and always draws its baseline. The
columns' 总计 values are the same cumulative proxy counters; the CLI's direct
counters are not shown. Before the second sample, or when the CLI returns no
stats, the rate reads `—` rather than a measured zero.

The status card shows two memory figures from the PID the CLI reports for the
core, read by the bridge from `/proc/<pid>/status`. 进程内存 is the
whole process's `VmRSS`, including the Go binary's mapped code pages; 数据内存 is
its `RssAnon`, the heap, stacks and buffers actually used by the core (the
current build is about 19 MB of the ~55 MB process figure). Both read `—` when
the core is stopped or the PID cannot be read. The app never reads `/proc`
itself; the root shell command does.

Config import reads `ClipboardManager` through JNI and caps the text at 8 MB
(the CLI's `MAX_CONFIG_BYTES`). The text is written to `su -c sb4a config import`'s
stdin in a worker thread; there is no temp file. The import page shows only the
byte size, never the config body.

The activity declares `uiMode|fontScale` in `configChanges`: a system theme or
font-scale change is absorbed in place, never recreated under the native window.
The font scale does not resize the UI.

The `su` prompt appears once. Allow the app in APatch and it will not ask again.

## Build

Requires Docker. The image is amd64 because Google only ships an x86_64 Linux
NDK; Docker emulates it on Apple Silicon.

```sh
./app/build.sh
```

The first run downloads the Android command-line tools and compiles
`cargo-apk2`; later runs reuse the image and the cargo registry volume.
The debug APK is signed with a keystore kept in the `sb4a-android-keystore`
Docker volume, so `adb install -r` upgrades in place.

A `--release` build needs its own `[package.metadata.android.signing.release]`
entry; the debug APK is enough for daily use.

## Install

```sh
./app/install.sh
```

The APK is at `app/target/debug/apk/sb4a.apk`; `install.sh` finds it and
starts the activity on the phone (override `ANDROID_SERIAL` if needed).

## Notes

- The app is intentionally thin. Config listing, switching, import and export,
  node latency, selector switching, subscription add/update/switch/delete and
  ruleset updates are wired to the CLI; config editing, subscription formats,
  filters, templates and group/outbound editing are still CLI work.
- Node latency and selection use the Clash API the module injects into the
  runtime config (`127.0.0.1:20190`, random secret in
  `/data/adb/sb4a/runtime/clash.json`). The app never reads the secret; it asks
  `sb4a delay` and `sb4a node select` for results. Subscriptions do not need the
  Clash API: they are fetched, converted and staged by the CLI.
- Chinese text uses `/system/fonts/NotoSansCJK-Regular.ttc`; ASCII figures and
  the profile use `/system/fonts/DroidSans-Bold.ttf`. There is no bold CJK face
  on the platform, so the Chinese headings get a 0.35 dp second pass. egui's
  bundled fonts still supply the Latin mono (Hack) for the log.
- Visual system: Material 3 green, a full-width navigation bar and grouped
  lists; no card shadows. The chosen composition is
  `.impeccable/mocks/decision/canon.html`; the craft reference is Android
  Settings / Material 3.
- Design system: `DESIGN.md`; sidecar `.impeccable/design.json`; device captures
  in `.impeccable/review/canon-*.png`.
