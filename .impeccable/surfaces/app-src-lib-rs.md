---
version: 1
slug: "app-src-lib-rs"
primary_target: "app/src/lib.rs"
related_targets: []
---

# sb4a Android management app

Scope: redesign the existing Android screen(s) in `app/src/lib.rs` — the dashboard, the segmented 配置 / 订阅 / 节点 root, the config-import sub-page, the proxy-group page, the subscription list / detail / add pages, the ruleset page, the hotspot switch, settings and the logs sub-page. Mode: Operate.
Audience: the phone's owner/operator, one-handed, checking whether the proxy is up.
Job: confirm running at a glance, start / stop / restart in one tap, switch between saved configs, import a new config from the clipboard or a file, export the active config, check node latency and switch a selector's node, add and update subscription sources, inspect and refresh the rulesets, share the connection with hotspot clients, check the traffic, read the log when something is wrong.
Constraints: Chinese copy; name `sb4a`; keep the green play icon; thin shell over the existing CLI; saved-config listing/switching, clipboard or Download/sb4a file import, export, LAN proxy sharing, node selection, subscription add/update/switch/delete and ruleset refresh; no config editing, subscription filters or templates in the app, outbound/group editing or proxy/profile/tools tabs.
Chosen direction: the category-standard VPN console, executed in the Material 3 Android idiom. The owner chose the canon sketch deliberately and named Android Settings / Material 3 as the craft bar. The earlier FlClash-derived card dashboard is superseded.
Memorable moment: the 80 dp primary circle morphs from play to pause while the chip flips and the profile comes back to full ink; the navigation indicator and segmented control make the current place obvious without a hidden menu.

## Direction contract

THESIS: A canonical VPN console that feels native on Android. The first screen answers "is it running?" and offers the control; 配置 is a first-class segmented manager (配置 / 订阅 / 节点) with import and export visible; 设置 groups connection, Tailscale, maintenance and about. It uses a Material 3 navigation bar, grouped list rows, tonal surfaces and a green seed palette. It refuses both the old FlClash card stack and a metaphor-led redesign.

OWN-WORLD: Material 3 green. Page #F7FBF4 / #0F1511; card #FFFFFF / #1A211B; tone #EDF4EA / #242C25; tone2 #E1E9DE / #2F382F; on-surface #191D18 / #E1E6DD; on-surface-variant #414941 / #BFC9BE; primary #006D3B / #7FDB9C; on-primary #FFFFFF / #00391D; primary-container #A6F2BC / #00522C with #00210E / #A6F2BC; error #BA1A1A / #FFB4AB; error-container #FFDAD6 / #93000A. Cards are 20 dp, groups 16 dp, buttons 24 dp; no shadows. System CJK for prose; DroidSans-Bold for ASCII figures; a 0.35 dp draw on Chinese headings. Drawn glyphs only.

STORY: The operator opens the app and sees a 运行中 chip, the profile with a chevron to 配置, and an 80 dp pause circle; the card also shows live process/data memory. Below, the traffic card shows upload/download rates, totals and honest chart baselines; a grouped list holds the exit IP and restart. The bottom navigation has 概览 / 配置 / 设置. 配置 opens on a segmented control: the 配置 segment shows visible 导入配置 / 导出 buttons and the saved profile list; 订阅 shows sources with node counts, traffic and update age, with add in the app bar; 节点 shows a 48 dp expandable 代理组 · N header (显示全部 / 收起) with three groups by default, then the concrete node latency list, with 开始测速 above the groups and refresh in the app bar; expansion happens in place and the header control never moves; entry does not test. A group opens its member list; a selector member can be chosen. 设置 groups 连接 (autostart, hotspot sharing, and 重新应用共享规则 when relevant), Tailscale (live state, login link, device name, exit-node picker and logout), 维护 (rulesets, logs) and 关于. Import opens as a sub-page under 配置, showing only the clipboard size and the files in Download/sb4a. Subscription add/detail are sub-pages under 订阅; group is a sub-page under 节点; rulesets, logs and Tailscale are sub-pages under 设置; the exit-node picker is a second-level page under Tailscale. A denied root or a stopped core is explained in place; error banners never replace the last known state.

FIRST VIEWPORT: Fixed 64 dp app bar: 概览 at 22 px. The dashboard in a 16 dp page margin: a 184 dp status card (28 dp running chip, 28 px profile with a small chevron, 已连接 · 自动刷新, 进程内存 / 数据内存 with 16 px figures, an 80 dp primary pause circle at the right); a 164 dp traffic card (网络流量, two divided columns with 24 px speeds, totals and 32 dp charts); a grouped two-row list (64 dp 出口 IP with a globe disc and the IP right-aligned; 64 dp 重启服务 with a refresh disc, no chevron); 24 dp bottom space. An 80 dp Material 3 navigation bar with 概览 / 配置 / 设置 and a 64 × 32 primary-container active indicator.

BEHAVIOR: Reads (status, profiles, subscriptions, nodes, exports, rulesets, share status, logs) never dim the page or wait behind a tap; an in-flight read is abandoned when a tap needs the CLI and its late result is dropped by a command generation. Only mutating commands show the progress line. During a latency batch, state-changing taps are queued with a 测速进行中，操作已排队 toast (已排队：<tag> for a node); selecting a node moves the 当前 pill immediately and rolls back — with a toast — on failure. The group page keeps its header, search, 已测/测速/按延迟 controls and fastest pick fixed above an internally scrolling member list; testing, filtering and sorting never leave the page.

FORM: canon.html supplies the composition (status card, traffic card, exit row, restart row, three destinations). Material 3 supplies the execution: full-width navigation bar, grouped lists, tonal surfaces, 48 dp controls, type scale, live light/dark. The chosen sketch is `.impeccable/mocks/decision/canon.html`; the reference product is Android Settings / Material 3.

FINISH: unreviewed and undocumented is unfinished; this build ends with the finish review, the verdict, DESIGN.md, `.impeccable/design.json`, and device captures for dark and light across overview, 配置 / 订阅 / 节点, import, subscription add/detail, proxy group, rulesets, settings and logs.
