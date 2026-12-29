# Product

<!-- impeccable:product-schema 1 -->

## Platform

android

## Users

The primary user is the phone's owner/operator: one rooted Android device, used on the go, often one-handed. They already know what sing-box and the sb4a module are; they do not need onboarding into the concept. The app may later be distributed to other sb4a users, so copy and layout should not encode assumptions only this owner understands.

## Product Purpose

A small, native front-end for the sb4a root module. On opening it should answer "is sing-box running?" at a glance and make start / stop / restart one tap away. A new sing-box config can be brought in from the clipboard without a terminal; logs are available when something is wrong. Success is a lower-friction alternative to typing `su -c sb4a ...` on the phone.

## Positioning

The module stays CLI-first and owns all behavior. This app is a thin, root-aware shell over the same `/data/adb/modules/sb4a/bin/sb4a` commands: it displays state and sends actions, it does not reimplement the supervisor, config, or rulesets. A neighboring "VPN app" could not truthfully copy this because the module, not the app, is the product.

## Operating Context

- Rooted Android phone (currently Mi 10 Pro, LineageOS 24 / Android 17), APatch root.
- The user checks whether the proxy is up, starts/stops/restarts it, switches between saved configs, occasionally imports a new config by copying it, refreshes the rulesets, and reads the core log when something is wrong.
- Commands run as root through `/system/bin/su`; the first request is granted in APatch, after which it is silent.
- The app is used briefly, then put away. The dashboard is glanceable, not a monitoring wall; the traffic tiles and the logs are secondary to the state and the one-thumb control.
- The phone's system theme is switched independently; the app follows it live, without recreating the activity. The app uses its own designed type scale and does not apply the Android font scale as a global zoom.

## Capabilities and Constraints

- Existing stack: Rust + eframe/egui, Android arm64, built in Docker with cargo-apk2 against NDK r27c; package `cc.lin.sb4a`.
- Current scope: status (phase chip, profile, process / data memory, start/stop toggle), traffic rates and totals with a short 10 s chart, an exit-IP readout (country code and address from `sb4a ip`; refreshed on open, after lifecycle/config actions, on refresh and every 60 s), start / stop / restart, an autostart toggle, a 配置 tab with three direct segments — 配置 / 订阅 / 节点 — instead of a hidden overflow menu: the 配置 segment lists the saved profiles with one-tap switching and visible 导入配置 / 导出配置 buttons (clipboard text piped to `sb4a config import`, or a `.json` file picked from `Download/sb4a`; the module validates, applies and restarts, and keeps the previous config as its own profile; export writes the active snapshot and warns that it contains node passwords); the 订阅 segment lists subscription sources with node counts, traffic and update time, adds one from a typed or pasted URL, updates / switches / deletes it (the generated config is a normal named profile); the 节点 segment lists the active config's selector / urltest groups and concrete outbounds, tests each node through the core's loopback Clash API, and opens a group to switch a selector's current node, persisted per config revision; a 热点共享 switch under 设置 that toggles transparent TPROXY sharing for devices on the phone's hotspot (no client proxy settings; TCP, UDP and public DNS follow the active config, while LAN DNS and private / LAN destinations stay direct; the phone's own uplink is excluded; IPv4 is required and IPv6 is best-effort; the switch syncs with `sb4a share status` every 10 s while 设置 is open, reports when sharing is enabled but the core is not running, and offers 重新应用共享规则 (`sb4a share refresh`) after an uplink change; every device on the hotspot shares the exit, so public networks are warned against), a 规则集 entry under 设置 that opens a page listing every ruleset the current config references with its source, size and cached state (from `sb4a ruleset status`) and a 更新全部规则集 action (a running core needs a restart to apply the new files), a Tailscale entry under 设置 that opens a page showing the running endpoint's backend state, tailnet identity, login link (handed to the browser, never displayed or logged), exit-node picker and logout, fed by rootbox state and applied through `sb4a tailscale ...`, a 应用分流 entry under 设置 that opens a plain page with the three-mode segmented control (关闭 / 仅所选 / 排除所选) and, when filtering is on, a summary row opening a 选择应用 page (installed apps via PackageManager, searchable, split into 用户应用 and 系统内置 tabs with counts, clearable from the app bar) and a 排除国内应用 preset that adds domestic apps to the selection without clearing existing picks; the mode and packages are stored through `sb4a apps set`, with warnings when the active config has no auto_route TUN or selected packages do not resolve, a 日志 entry under 设置, an about row, and a 1 s status stream pushed by a long-lived `sb4a bridge` process (one `su` at app launch, NDJSON over stdin/stdout, no per-command shell). The last 300 lines of `core.log` open as a second-level page under 设置 (with a back button), not as a primary tab. PIDs and the config revision are deliberately not surfaced in the app; they are diagnostic noise for the CLI, not the dashboard.
- The traffic card derives upload/download rates from the CLI's cumulative `stats.tx`/`stats.rx` in the 1 s pushed status. The CLI stays the only source of truth; no speed testing or synthetic lines.
- No config editing, subscription-source filtering, template editing, or ruleset editing in this version. The 配置 segment lists and switches the profiles the module already stores; config import is the only config mutation: clipboard text or an exported `.json` is handed to the CLI, which owns parsing, validation, deduplication, the profile registry and the restart. Export writes a self-contained snapshot through the CLI and is deliberately explicit, because the file carries credentials. Node handling is deliberately narrow: the app lists the proxy groups and concrete outbounds the CLI reports, tests latency on demand through the core's loopback Clash API, and lets a tap switch the current member of a selector group; the CLI applies it to the running core and stores the pick per revision. The app cannot edit outbounds, create groups or reorder them, and urltest groups stay read-only. Subscriptions are managed as whole sources: the app sends the name and URL to `sb4a sub add`, lists what the CLI reports (node count, traffic, expiry, last error) and can update, switch to or delete a source; format detection, conversion and template rendering stay in the CLI, and custom templates are CLI-only. Hotspot sharing is transparent forwarding: it adds a TPROXY inbound and firewall / policy-routing rules for client interfaces, so devices on the phone's hotspot need no proxy settings and TCP / UDP and public DNS follow the same routing as the phone; LAN DNS and private / LAN destinations stay direct; the phone's own uplink is excluded, direct connections to the proxy port are dropped, and ICMP is not proxied. IPv4 is required and IPv6 is best-effort, so a device without IPv6 TPROXY still shares over IPv4. The switch shows 已开启，核心未运行 when the preference is on but the core is down. It is not an authenticated proxy; every device on the hotspot shares the exit. Rulesets can be inspected and refreshed from the 规则集 page, but their sources stay in the config. The app shows only the clipboard size, never the config content; a subscription URL is entered by the owner and only its host is displayed after saving. The app is not a second FlClash: there are no Proxies / Tools tabs and no profile editor; 配置 is a segmented manager whose 配置 segment holds import, export and switching, while 订阅 and 节点 are sibling segments.
- Loads the system CJK face and DroidSans-Bold at runtime; egui's bundled fallback fonts still ship for Latin/mono. The activity absorbs `uiMode`/`fontScale` changes so the native surface is never recreated; the font scale does not resize the UI.
- The app must keep working when the core is stopped or root permission is missing, and must explain that state in place.
- The module and CLI are the source of truth; the app must not duplicate their logic.

## Brand Commitments

- Name: `sb4a`.
- Existing green play icon; it may be lightly refined but remains the app's recognizable mark.
- Interface copy is Chinese.
- Dark theme is **not** a binding constraint; the app follows the system light/dark scheme.
- Visual direction chosen 2026-12-07: the category-standard VPN console, executed in the Material 3 Android idiom. The owner chose the canon sketch deliberately after rejecting the metaphor-led redesign directions, then named Android Settings / Material 3 as the craft bar. The canon supplies the information structure (status hero, traffic, exit, restart, three destinations); Material 3 supplies the navigation bar, grouped lists, tonal surfaces, type scale, spacing and interaction conventions. The earlier FlClash-derived card dashboard is superseded, not the anti-reference.
- Brand colour: the sb4a green is kept and expressed through Material 3 roles — `#006D3B` light / `#7FDB9C` dark primary, with `#A6F2BC` / `#00522C` primary containers.
- Scope kept: no Proxies / Requests / Tools tabs, no outbound or group editing, no subscription filters or template editor. The navigation bar has three destinations: 概览 (dashboard), 配置 (a segmented manager with 配置 / 订阅 / 节点) and 设置 (connection, maintenance, about). Import and export are visible on the 配置 segment; the logs and ruleset page are second-level pages under 设置; a group opens a member page from 节点, and a subscription opens add and detail pages from 订阅.

## Evidence on Hand

- Incumbent implementation: `app/src/lib.rs` (thin `su` shell, egui UI). The canon console is the current world; the FlClash-derived card dashboard and the earlier flat Material 3 stack are history.
- `DESIGN.md` and `.impeccable/design.json` describe the current system; `.impeccable/mocks/decision/canon.html` is the chosen composition.
- Working device and APK: `app/target/debug/apk/sb4a.apk`; device screenshots in `.impeccable/review/canon-{dark,light}-*.png` (概览, 配置, 订阅, 节点, 设置, 导入, 添加订阅, 订阅详情, 代理组, 规则集, 日志).

## Product Principles

1. Status first: the first screen answers "is it running?" via the chip, the hero profile and the circular toggle, before anything else.
2. One-thumb control: the start/stop toggle is the biggest target on the screen; restart is one row below; no second screen is needed for the daily loop.
3. Thin shell: the module/CLI owns behavior; the app never invents core logic or state. The speed chart is derived only from CLI totals.
4. Canon grammar, Material 3 craft: the information structure is the familiar VPN console, and the finish is native Android. No metaphor, no hidden overflow menu, no second accent.
5. Root-aware honesty: permission and failure states are explained where they happen, not hidden.
6. Import is a pipe, not an editor: the app reads the clipboard, shows only its size, and feeds the CLI; it never parses, previews or stores the config content beyond the pending import. Importing adds a profile and switches to it; the module keeps the previous config in the list, so switching back is one tap and nothing is lost.

## Accessibility & Inclusion

- Android touch targets at least 48×48 dp, with readable spacing.
- The app's designed type scale is the shipped scale; labels do not clip at that scale. The activity survives a system font-scale change without resizing or recreating the surface.
- Content respects status-bar and navigation-bar insets (edge-to-edge).
- Chinese labels render through the system CJK font.
