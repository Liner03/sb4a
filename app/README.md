# sb4a Android app

A FlClash-grammar dashboard for the `sb4a` root module. It does not reimplement
anything: it runs `/data/adb/modules/sb4a/bin/sb4a` through `su` and renders the
JSON it prints. The module and the CLI stay the source of truth.

## What it does

- **概览** tab: a status card with the phase chip, the profile, the core's live
  process and data memory and a large circular start/stop button; a
  network-traffic card with real upload/download rates, totals and a 24-sample
  line chart; an 出口 IP row; a restart row.
- **配置** tab: the saved profiles as cards, the active one marked 当前. Tapping
  another profile runs `sb4a config use <revision>`, which switches the active
  generation and restarts a running core. The app bar's ⋯ menu holds 导入配置,
  订阅, 节点延迟 and 导出配置; the page itself only lists profiles.
- **节点延迟** page: one card per selector / urltest group with its current
  selection, then one card per concrete outbound (tag, type, server:port) with
  the delay at the right: green under 300 ms, amber under 1000 ms, red above or
  on 超时. It tests on open and on the app bar refresh, up to 8 nodes at a time
  through `sb4a delay`. The probe goes through the core's loopback Clash API, so
  it measures the real outbound path. A stopped core shows 核心未运行，无法测速; a
  config with no concrete outbounds shows an empty state. Tapping a group opens
  its member list.
- **代理组** page: the group header plus one card per member with its delay and
  a 当前 pill on the selected one. Tapping a member of a selector runs
  `sb4a node select` (JSON over stdin); the CLI switches the running core and
  stores the choice per config revision, so it survives restarts. Urltest groups
  are read-only. Group tags from subscriptions often carry emoji; the bundled
  fonts have no outline emoji, so emoji are stripped for display while the
  original tag is still sent to the CLI.
- **订阅** in the 配置 app bar menu opens the subscription list: name, node count and update
  age, with a 当前 pill when that source is the running profile. The app bar's
  plus opens 添加订阅: a name field, a URL field and 粘贴链接 (reads the Android
  clipboard). 保存并更新 sends `{"name","url"}` to `sb4a sub add` over stdin, so
  URLs and names never have to survive shell quoting. Tapping a source opens
  订阅详情 with its template and host (the path and token are not displayed),
  node count, traffic / expiry from `Subscription-Userinfo`, and buttons to
  update, switch to the generated profile, or delete (two taps). Format
  detection, conversion and template rendering stay in the CLI.
- **设置** tab: the autostart switch, a 热点共享 switch, a 规则集 row that opens
  the ruleset page, a 日志 row that opens the logs as a second-level page (with
  a back button, the Android system back action and the same app bar; on a root
  page the system back action exits the app), and an about card. The ruleset
  page lists what the current config references — tag, source and size, with
  已缓存 / 远程 / 未缓存 — from `sb4a ruleset status`, and its 更新全部规则集
  button runs `sb4a ruleset update`; a running core keeps the old files until it
  restarts, and the success banner says so.
- The import page reads the clipboard and shows only its size. 导入配置 pipes
  the text to `sb4a config import`; the module validates, applies, registers the
  config as a named profile and restarts a running core without dropping the
  previous profile. Below the clipboard card, 从文件导入 lists the `.json` files
  in `Download/sb4a` from `sb4a config exports`; a tap sends only the file name
  as JSON to `sb4a config import --file`, so shell quoting never touches it. A
  successful import returns to 配置 with a 配置已导入 banner; failures stay on the
  page with a mapped Chinese message. The config is never previewed or uploaded;
  the pending text lives in memory only and is cleared when the page closes.
- 导出配置 in the 配置 app bar menu runs `sb4a config export --save`. The CLI writes the
  active snapshot to `Download/sb4a/sb4a-<name>-<revision prefix>.json`; the app
  never touches the bytes. The menu notes that the file contains node passwords,
  and the success banner shows its name.
- The 热点共享 switch in 设置 toggles `sb4a share on|off`. Sharing is
  transparent: the CLI adds a TPROXY inbound and firewall / policy-routing rules,
  so devices on the phone's hotspot need no proxy settings and TCP / UDP and
  public DNS follow the active config. LAN DNS and private / LAN destinations
  stay direct; the phone's own uplink is excluded, direct connections to the
  proxy port are dropped, and IPv4 is required while IPv6 is best-effort. The
  switch reads `enabled` from `sb4a share status` when 设置 opens, on the app bar
  refresh and every 10 s while 设置 stays open, so a change made by the CLI shows
  up without another tap; the core's phase comes from the separate 10 s status
  poll. Its subtitle reads 已开启，热点设备自动分流
  when on, 已开启，核心未运行 when the preference is on but the core is down, and
  热点设备连接后自动分流 when off. When sharing is on and the core is connected, a
  重新应用共享规则 button runs `sb4a share refresh`; use it after switching Wi-Fi or
  mobile data so the uplink exclusion follows the new default route. Every device on the hotspot shares the exit, so
  it should not be enabled on a public hotspot. ICMP is not proxied. Toggling
  may restart or start the core, so the app shows the global busy bar.
- The ruleset page reads `sb4a ruleset status` on open and on the app bar
  refresh. 更新全部规则集 runs `sb4a ruleset update` and shows 正在更新… while it
  downloads. A running core keeps the old rules until it restarts; the success
  banner says so. The button is disabled while any command runs.
- The logs page shows the last 300 lines of `core.log` in a full-height card.
- The 出口 IP row shows what the internet sees as the current exit: the country
  code and address come from `sb4a ip`, which follows the device's route
  (Cloudflare trace), so with the core up it is the proxy exit and with it
  stopped it is the carrier's address. It refreshes on open, after
  start/stop/restart, after a switch or import, on the app bar refresh and every
  60 s. The last IP stays visible while a re-check runs; a failure reads 识别失败
  in the row instead of raising a banner.
- Pulls status every 10 seconds; the 10 s poll is silent — no progress bar and
  controls stay enabled. A tap made while it is in flight is queued and runs as
  soon as the poll returns. The app bar action is contextual: refresh on
  概览/设置 and the node-latency, ruleset and logs pages, a plus that opens
  import on 配置, and no action on the group page.
- Follows the system light/dark theme and the system status/navigation-bar
  insets. The type scale is the app's own; the Android font scale is not applied
  as a global zoom.
- PIDs, process IDs and the config revision stay in the CLI; the app
  deliberately does not surface diagnostic noise.

The traffic rates are derived from the CLI's cumulative `stats.tx` / `stats.rx`
at each 10 s poll. The chart has an 8 KB/s floor, keeps 24 samples and always
draws its baseline. The tiles' 总计 values are the same cumulative proxy
counters; the CLI's direct counters are not shown. Before the second sample,
or when the CLI returns no stats, the rate/total read `—` rather than a
measured zero.

The status card shows two memory figures from the PID the CLI reports for the
core, read from `/proc/<pid>/status` in the same status command. 进程内存 is
the whole process's `VmRSS`, including the Go binary's mapped code pages;
数据内存 is its `RssAnon`, the heap, stacks and buffers actually used by the
core (the current build is about 19 MB of the ~55 MB process figure). Both read
`—` when the core is stopped or the PID cannot be read. The app never reads
`/proc` itself; the root shell command does.

Config import reads `ClipboardManager` through JNI and caps the text at 8 MB
(the CLI's `MAX_CONFIG_BYTES`). The text is written to `su -c sb4a config
import`'s stdin in a worker thread; there is no temp file. The import page shows
only the byte size, never the config body.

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
- The green is the sb4a brand; FlClash's orange is not imported.
- Design system: `DESIGN.md`; sidecar `.impeccable/design.json`; device captures
  in `.impeccable/review/`.
