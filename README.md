# sb4a

独立的 sing-box Root 模块。直接读取**标准 `config.json`**，不需要配套 App。

Android 12+ / arm64-v8a。作者：Lin。GPL-3.0-or-later。

---

## 这是什么

一个 Magisk / KernelSU / APatch 模块。装好之后，你把 sing-box 配置交给它，
它就负责把核心跑起来、接管流量、并在开机时自动恢复。

和"App + 模块"那类双端方案的区别：**没有 App**。APK 的价值在于 GUI 和
订阅管理，但那套东西让配置格式、安装流程、更新逻辑全部耦合在一起，改一处
要动两处。这里只做一件事——把一份标准配置稳定地跑起来。

---

## 安装

在 Magisk / KernelSU / APatch 里刷 `sb4a-module-arm64.zip`。

现成的包在 [Releases](https://github.com/Liner03/sb4a/releases)：打 `v*` tag 会自动
编译并附上 zip，也可以手动触发 workflow 只取 Artifacts。

首次安装**不接管网络**，模块启动后保持空闲，直到你提交配置。这是故意的：
装完就断网是最糟糕的体验。

卸载时核心会在 `remove` 标记出现后立即停止，`uninstall.sh` 在下次开机执行，
用户数据 `/data/adb/sb4a` 保留。

---

## 快速开始

```sh
su

# 1. 从桌面端配置转换（可选，见下一节）
sb4a config convert < config.json > portable.json

# 2. 导入
sb4a config import < portable.json

# 3. 启动
sb4a start

# 4. 开机自启（可选）
sb4a autostart on
```

`config import` 接受**裸的** sing-box 配置，自动补模块需要的信封字段。
也接受完整信封（带 `schemaVersion`/`profileId` 的快照），两种都认。

---

## 配置从哪来

这是最实际的问题。按省事程度排序：

### 1. 从 GUI.for.SingBox 借运行时配置（推荐）

GUI for SingBox 在运行时会生成一份展开后的完整配置：

```
~/Library/Application Support/GUI.for.SingBox/sing-box/config.json
```

这是真正在用的那份，不是带订阅占位符的模板。但它有 6 类桌面专有字段，
直接拷到手机会失败，用 `config convert` 转一次：

```sh
sb4a config convert < config.json > portable.json
```

转换器做的事（每一项都会在 stderr 报告）：

| 动作 | 原因 |
|---|---|
| 删除 `$schema`、`http_clients` | sing-box 不认这些字段 |
| 删除 `experimental`（`clash_api` / `cache_file`） | 桌面绑 127.0.0.1:20123；`cache.db` 路径在只读的模块目录里 |
| TUN 改为 `172.19.0.1/30`、`mtu:9000`、`strict_route:true`，删除 `gso`、`endpoint_independent_nat`、`interface_name` | 原配置的 IPv6 段在部分运营商下会直接断网；IPv4-only 时由 `strict_route` 拒绝 IPv6，避免绕过代理直连；未指定 `stack` 时用核心默认栈 `mixed` |
| 旧版 `outbound: "any"` DNS 规则迁移为 `route.default_domain_resolver` | 旧写法已废弃；只在单一规则且选项可等价表示时迁移，其余保留原样 |
| 删除 `route.find_process` | 需要平台级连接归属查询，裸模块没有。留着会让进程类规则静默失效 |
| `geosite_cn.srs` / `.../geo/geosite/cn.json` → `geosite:cn` | 桌面规则集文件不在手机上 |
| 剔除无法映射的本地规则集，并清掉引用它的规则 | 比如 GUI 的 `direct.json`，里面有 `process_path: /opt/homebrew/bin/cloudflared`，无法移植 |

**手机自己的 DNS 会自动进 TUN。** Android 的解析器走 netd，netd 发出的
:53 包带有网络标记。TUN 配置带 `hijack-dns` 时，模块只给这些已标记的 :53
流量补一个 fwmark 并路由进 TUN，配置里的 DNS 分流（remote / local）因此对系统
DNS 同样生效。订阅配置里的 `route_exclude_address`（私网）或
`route_exclude_address_set`（如 `geoip-cn`）不会再让局域网 / 国内 DNS 绕过
sing-box，避免 `www.google.com` 被运营商 DNS 投毒成假地址。未标记的 :53
（sing-box 自己的上游解析、root shell）不劫持，不会形成回环。没有 TUN 或没有
`hijack-dns` 的配置不接管，系统 DNS 保持原样；这里只管 IPv4，内核没有 iptables
时也退化为原来的直连 DNS。局域网主机名（如 `.lan`）现在也走配置的 DNS；需要
本地解析时，在 `dns.rules` 里加一条 local 服务器的规则。

无法映射的 **remote** 规则集会保留——核心自己会下载。

实测：一份 123KB / 263 个 outbound / 21 个 rule_set 的真实配置，
转换后 19 个规则集改成别名、2 个丢弃、TUN 建立、Google / YouTube
均返回 200。

**被丢弃的通常是 GUI 里手写的本地规则集**（如 `direct.json` / `proxy.json`）。
里面的域名会失去直连效果，转而去走 `route.final`。要保留就把这些域名
写成 inline 规则：

```json
{ "domain_suffix": [".example.com"], "outbound": "direct" }
```

### 2. 自己写

最小可用配置大概 30 行：

```json
{
  "log": { "level": "warn" },
  "inbounds": [{
    "type": "tun", "tag": "tun-in",
    "address": ["172.19.0.1/30"], "mtu": 9000,
    "auto_route": true, "strict_route": true
  }],
  "outbounds": [
    { "type": "hysteria2", "tag": "proxy",
      "server": "example.com", "server_port": 443,
      "password": "...",
      "tls": { "enabled": true, "server_name": "www.cloudflare.com" } },
    { "type": "direct", "tag": "direct" }
  ],
  "route": { "final": "proxy", "auto_detect_interface": true }
}
```

### 3. Clash 订阅转换

**不推荐**。Clash 订阅里常见的 `ssr`、`mieru` 协议 sing-box 本身不实现，
转换器也无法弥补。先确认你的节点协议是否被支持。

---

## 命令

| 命令 | 作用 |
|---|---|
| `status` | JSON 状态：phase、profile、流量计数 |
| `start` / `stop` / `restart` | 核心生命周期 |
| `config convert < c.json` | 桌面配置转可移植形态，输出到 stdout |
| `config import < c.json` | 导入裸配置或快照，并登记为具名配置 |
| `config list` | 列出已保存的配置（JSON，无状态信封） |
| `config export [revision]` | 输出一份自包含快照（默认当前配置，原样 JSON） |
| `config export --save` | 把当前配置写到 `Download/sb4a/sb4a-<名称>-<revision 前 12 位>.json` |
| `config exports` | 列出 `Download/sb4a/` 里的导出文件 |
| `config import --file` | 从 stdin 读 `{"name":"…"}`，导入 `Download/sb4a/` 里的文件 |
| `config use <revision>` | 切换到某份已保存的配置（运行中会重启核心） |
| `ip` | 当前出口 IP 与国家代码（Cloudflare trace，走设备当前路由） |
| `nodes` | 列出代理组、各组的当前选择和可测速节点 |
| `delay [tag]` | 通过 Clash API 测一个节点或全部节点的延迟 |
| `node select <group> <tag>` | 切换 selector 组当前节点（持久化，重启后仍生效） |
| `tailscale status` | Tailscale 端点状态；需要登录时包含一次性登录 URL |
| `tailscale enable` | 向当前配置追加一个带 tag 的 Tailscale endpoint（设备名默认 `sb4a`），不改路由 |
| `tailscale hostname <endpoint> <name>` | 修改设备在 Tailscale 中的名称（会重启运行中的核心，保留登录） |
| `tailscale exit-node <endpoint> <stable-id\|->` | 本次运行使用 / 清除出口节点 |
| `tailscale logout <endpoint>` | 退出 Tailscale 登录并生成新的授权链接 |
| `sub list` | 列出订阅、节点数、流量、更新时间和错误 |
| `sub add <name> <url> [template]` | 拉取订阅并登记为同名配置；无参数时从 stdin 读 JSON |
| `sub update [name]` | 更新一个或全部订阅；只有当前配置会重启核心 |
| `sub remove <name>` | 删除订阅及其生成的配置（当前使用时拒绝） |
| `template list` / `template show <name>` | 列出 / 导出配置模板 |
| `template import <name>` | 从 stdin 导入自定义模板 |
| `template remove <name>` | 删除自定义模板 |
| `config validate < c.json` | 校验（含 sing-box schema，无副作用） |
| `config apply < c.json` | 提交配置（与 import 的区别：不包装，要求已是快照或裸配置） |
| `config rollback` | 回滚到上一份配置 |
| `autostart on` / `off` | 开机是否自动启动 |
| `ruleset status` | 列出当前配置引用的规则集：来源、缓存状态、文件大小 |
| `ruleset list` | 列出已缓存的规则集 |
| `ruleset download <family> <code> [url]` | 下载单个规则集 |
| `ruleset update` | 重新下载当前配置引用的全部规则集 |
| `share status` | 热点共享状态（enabled / running）和端口 |
| `share on` / `off` | 开启 / 关闭热点透明转发（必要时启动或重启核心） |
| `share refresh` | 按当前上行接口重装共享规则，不重启核心 |
| `apps status` | 输出当前应用分流设置：`mode` 与 `packages` |
| `apps set` | 从 stdin 读 `{"mode":"off\|allow\|exclude","packages":[…]}`，保存并重启运行中的核心 |
| `logs` | 最近状态事件 |
| `module` | 模块信息 |

所有命令输出 JSON 信封（`config convert` 输出配置本身、`config list` 输出配置列表、
`config export` / `config exports` 输出快照或文件列表、`ip` 输出出口信息、
`nodes` / `delay` / `node select` / `tailscale` 输出节点或 Tailscale 数据、`sub` / `template`
输出订阅或模板数据、`ruleset status` 输出规则集状态、`share status` 输出热点共享
状态、`apps status` / `apps set` 输出应用分流设置，以上除外）。

`sb4a help` 或 `sb4a --help` 列出全部命令，`sb4a help <group>` 查看一组命令；
`sb4a --version` 打印版本。帮助不需要 root。

### 常用组合

```sh
# 看当前状态
sb4a status | jq .state.phase

# 看当前出口 IP
sb4a ip

# 测全部节点延迟
sb4a delay

# 切换某组当前节点
sb4a node select '🚀 节点选择' 'HY2-443-OBFS'

# 订阅：添加、更新、切到它生成的配置
sb4a sub add '我的机场' 'https://example.com/sub?token=...'
sb4a sub list
sb4a config use <revision>
sb4a sub update '我的机场'

# 改配置后重启
sb4a config import < new.json && sb4a restart

# 多配置：看列表、切回上一份
sb4a config list
sb4a config use <revision>

# 配置出错就回滚
sb4a config rollback

# 规则集过期了手动刷
sb4a ruleset update

# 备份当前配置，或从 Download/sb4a 恢复一份
sb4a config export --save
sb4a config exports
printf '{"name":"<file>"}' | sb4a config import --file

# 让同一热点下的设备透明分流
sb4a share on
sb4a share status
# 切换 Wi-Fi / 移动数据后重装规则
sb4a share refresh
sb4a share off
```

---

## 管理 App（可选）

`app/` 下是一个 Rust + egui 的 Android 控制台，界面按 Material 3 / Android 设置
的常见结构重做：底部是 概览 / 配置 / 设置 三个目的地，页面使用分组列表、色调表面
和 48 dp 触控目标，不再用悬浮卡片和右上角「⋯」菜单。概览页有状态 chip、当前配置名
（点按可跳到配置）、进程 / 数据内存、圆形启停、上传/下载流量、出口 IP 和重启。
配置页是三个直接段：配置、订阅、节点。配置段列出已保存的配置，点按即切换（运行中
会重启核心），上方直接提供「导入配置」和「导出配置」；订阅段管理订阅地址（名称 + 链接，
支持从剪贴板粘贴链接），查看节点数、流量、到期时间和上次更新，更新、切换或删除订阅；
节点段先列出代理组（默认显示 3 个，可展开全部），再列出具体出站的延迟；进入时不自动
测速，点「开始测速」或右上角刷新才运行，测速最多 32 个并发，走核心的本地 Clash API；
切换节点在代理组内点按（按配置 revision 持久化）。代理组页把组头、搜索框、控制行和
「选择最快」固定在顶部，只滚动成员列表：成员超过 8 个的组提供搜索（节点名、服务器或
类型）；控制行显示已测 / 超时数量和测速时间，提供「测速全部 / 重测」和「按延迟」排序
（已测的从快到慢，超时和未测在后，当前节点置顶）；「选择最快」在当前筛选结果里直接
选中延迟最低的成员，有筛选时标注「筛选内」。搜索、排序或进入另一个组会把列表滚回
顶部；点按测速或切换会收起键盘。当前行同时显示延迟和「当前」；长列表只绘制可见行，
组内成员本身是代理组时不再显示假的「测速中」。导入页除了剪贴板还可以直接
点选 `Download/sb4a/` 里的 `.json` 恢复；导出把当前配置快照存到同一目录。设置分为
连接、Tailscale、分流、维护、关于：连接里是开机自启、热点共享和（共享开启且核心运行时）
重新应用共享规则；Tailscale 里是状态与登录；分流里是应用分流（关闭 / 仅所选 / 排除所选分段，选择应用页按用户/系统 tab 列出应用，保存，
对应 `sb4a apps`）；维护里是规则集和日志；关于是版本与许可证。设置里的「热点共享」开关用
`sb4a share` 开启透明转发：连接手机热点的设备不需要设置代理，TCP / UDP 和 DNS
按当前配置的规则解析与分流；私网目标直连（配置没有可供共享入站使用的 DNS 劫持规则时，
局域网 DNS 也留给本地）。开关在设置页停留时每 10 秒同步
一次 `share status`，外部用 CLI 改了状态也会自动更新；共享开启且核心在运行时会出现
「重新应用共享规则」，对应 `sb4a share refresh`。热点内设备共享出口，公共热点不要
开启。规则集页按当前配置引用列出每个规则集的来源、缓存状态和文件大小，可以一键重新
下载全部。导入配置、节点、代理组、订阅、添加订阅、订阅详情、规则集和日志都是二级或
三级页面，顶部有返回按钮，系统返回手势/返回键也会退回上一级；在根页面按返回键退出
App。它不复制核心逻辑：启动时通过一次 `su` 拉起常驻的 `sb4a bridge`，之后用
NDJSON 在 stdin/stdout 上每秒接收状态、按 argv 执行同一二进制（不经过 shell），
App 关闭即退出。界面只负责状态、启动/停止/重启、配置切换、
节点选择与订阅管理、从剪贴板或文件导入、导出配置、出口 IP、节点延迟、开机自启开关、
规则集状态与更新、按 App 分流、流量、核心内存和日志。PID 和配置 revision 不展示。绿色是
sb4a 的品牌色，按 Material 3 的 primary / primary-container 角色使用。

```sh
./app/build.sh    # Docker 构建，产物 app/target/debug/apk/sb4a.apk
./app/install.sh  # 安装到 adb 里的第一台设备（ANDROID_SERIAL 可指定）
```

首次打开时在 APatch 里给 `sb4a` 开 root；之后不会再问。

## 导入与导出

`config export` 输出的是模块自带的**快照**（`config` + 规则集文件 + 插件），
重新导入后行为与备份时一致。`--save` 写到 `Download/sb4a/`，文件名来自配置名和
revision 前 12 位，同一份配置重复导出会覆盖同一个文件；`config exports` 最多列
50 个 `.json`。`config import --file` 只接受这个目录里的文件名，带 `/`、`..`
或控制字符的一律拒绝。

导出文件含节点密码、UUID 和订阅生成的令牌——这是备份能恢复的原因，也是它不能
随便分享的原因。模块不主动上传任何东西，文件只是落在本机存储里。导入会新增一份
配置并切换过去，原有配置保留；内容完全相同的快照会复用已有配置而不是重复一份。
单个文件上限 8 MiB（与剪贴板导入一致）。App 的导入页直接列出这个目录，点一下
文件即可导入。

## 按 App 分流

`apps set` 接受 `off` / `allow` / `exclude` 三种模式：`allow` 只让选中的应用经过
核心，`exclude` 让选中的应用绕过核心直连。设置保存在 `/data/adb/sb4a/apps.json`，
不改写快照，对当前和之后切换的所有配置都生效。

实现走内核的 UID 策略路由，不做逐包过滤：核心启动时，supervisor 从
`/data/system/packages.list` 把包名解析成各 Android 用户下的 UID，写进 TUN 入站的
`include_uid` / `exclude_uid`；sing-box（sing-tun）据此生成按 UID 的 `ip rule`，
被排除的 App 的连接不进入 TUN。`allow` 的 `include_uid` 还会带上 UID 0（核心自身）：
sing-tun 的 system / mixed 栈用核心的本地 TCP listener 终结连接，UID 0 被排除时
SYN-ACK 会绕过 TUN，连接无法建立。匹配由内核完成，不增加常驻耗电；被排除的 App
少了 TUN 往返，反而更省。前提是配置里有 `type: "tun"` 且 `auto_route: true`。

几点限制：

- 保存会重启正在运行的核心；安装或卸载 App 后 UID 可能变化，重新保存或重启核心
  才会刷新规则。
- 系统 DNS 仍由模块全局接管（Android 的 DNS 查询由 netd 代发，不带 App UID），
  所以被排除的 App 的域名查询仍进入 TUN、按配置的 DNS 规则解析，只是连接绕过核心。
  如果它的 CDN 域名不在 `geosite:cn` 里，仍会被 remote DNS 解析成代理出口附近的
  IP，然后由 App 直连——媒体加载问题可能依旧存在。
- `allow` 模式至少需要一个包名；解析不到任何 UID 时按 fail-closed 处理（没有 App
  经过核心）。`exclude` 模式解析不到时保持全量经过核心。两种情况都会记录
  `apps_unresolved` 事件；当前配置没有 `auto_route: true` 的 TUN 入站时不会注入 UID
  规则，并记录 `apps_no_tun`。
- `apps.json` 上限 64 KiB；包名在 `packages.list` 里找不到时跳过。
- HyperOS / MIUI 默认可能拒绝 App 读取应用列表（「获取应用列表」权限），此时应用
  列表里只有 sb4a 自己，页面会提示；在系统设置里允许后刷新即可。

App 设置页的「应用分流」页第一层很简洁：与配置页同款的「关闭 / 仅所选 / 排除所选」
分段控件和一行说明；选「关闭」时只显示这些（保存过其它模式时多一个全宽「保存」）。
选「仅所选」或「排除所选」后，显示警告、「已选应用 · N」行（用户 / 系统内置 / 未安装
数量，点按进入「选择应用」二级页）以及「保存」按钮；排除模式下「排除国内应用 · N」
和「保存」并排。保存成功用 toast 提示，不占页面空间；有未保存的更改时点返回会提示，
草稿保留到下次进入。「选择应用」页顶部固定：与配置页同款下划线 tab「用户应用 · N /
系统内置 · N」、搜索框，以及一行「已选 K」和（排除模式下）紧凑的「排除国内应用 · N」
chip；右上角「清空」清空草稿选择。列表内部滚动，切换 tab、搜索或重新进入都回到顶部。
「排除国内应用」把带中文名称或已知国内包名的应用（启发式，可再手动调整）加入已选而
不覆盖原有选择，对应 `sb4a apps set`。`apps status`
额外返回 `applicable`（当前配置
是否有开启 `auto_route` 的 TUN 入站）和 `resolved`（所选包名在 `packages.list`
里匹配到的个数）。`applicable=false` 时设置页摘要与应用分流页提示「当前配置不支持」；
`resolved` 少于所选数时页面警告有应用未匹配到 UID；`仅所选` 没有已安装应用时
禁用保存。保存失败会保留错误提示并显示在设置页；恢复旧设置也失败时 CLI 返回
`apps_restore_failed`。

## 热点共享（透明转发）

`sb4a share on` 在**运行配置**里追加一个监听 `::`、端口 2080 的 `tproxy` 入站，
并在 mangle 表建立 `SB4A_SHARE` 链：从热点、USB / Wi-Fi / 以太网等客户端接口进入的
TCP、UDP 被 TPROXY 交给 sing-box。手机自己的上行接口（默认路由，含 per-network
table）会在链首 RETURN，不会被劫持；私网、链路本地、组播和广播目标直接放行。
配置里有适用于共享入站的 `hijack-dns` 规则（或配置了 DNS 服务器、由 sb4a 为共享
入站补一条）时，客户端 53 端口（含热点网关 DNS）在私网 RETURN 之前进入 sing-box，
按配置自身的 `dns.rules` / `dns.final` 解析，与本机一致；否则网关等私网 DNS 留给
本地 dnsmasq，公网 DNS 仍由链尾的兜底 TPROXY 进入共享入站。
IPv4 规则必须安装成功，IPv6 为
best-effort：设备缺 ip6tables 或 IPv6 TPROXY 时只共享 IPv4，核心仍然启动。同时
安装 fwmark `0x53530000/0xffff0000`、pref 8500、table 21331 的 policy rule，并在
INPUT 丢弃对 2080 的直接连接。Android 打开 `tcp_fwmark_accept`，TPROXY 透明套接字
生成的 SYN-ACK / 回包会继承 TPROXY mark；pref 8490 的 `iif lo` 例外规则按
`local_network` 把它们送回热点客户端，避免被 8500 规则送进 lo。UDP 回包不继承
TPROXY mark，会命中本地策略路由而不能回到热点客户端，因此按各客户端接口的地址
前缀（如热点网段）安装 pref 8491 的 `iif lo to <网段> lookup <表>` 规则；pref
8492 的 `iif lo fwmark ... lookup main` 作为通用兜底。共享入站在 `route.rules`
最前面单独注入一条 `sniff` 规则，让热点流量也按 SNI / 域名和协议分流；配置没有
适用于共享入站的 DNS 劫持规则时还会补一条入站限定的 `hijack-dns`。
关闭共享、核心退出或下一次启动时清理
规则；快照和
配置列表不变，开着核心时会重启，核心停着时会启动。`sb4a share status` 返回
`enabled`（偏好）、`running`（核心是否 connected）、端口和 `refresh` 能力标记。

规则在核心启动时按当时的默认路由识别上行接口、按当时的接口地址生成回包网段规则，
所以建议先打开热点再开启共享；之后切换 Wi-Fi / 移动数据等上行、或核心启动后才打开
/ 重建热点（网段变化）后，用 `sb4a share refresh` 按当前接口重装规则，不必重启核心。App 设置页在共享开启且核心运行时也会显示「重新应用共享规则」
（老模块不带 `refresh` 标记时不显示）。`share refresh` 在共享未开启时返回
`share_disabled`，核心未运行时返回 `share_not_running`；如果新规则安装失败，
会停止核心，避免共享看起来还开着、热点客户端却直连。

客户端连上手机热点即可，**不需要设置任何代理**；客户端 DNS 和 QUIC、普通 TCP
都与手机本机走同一套 DNS 规则和分流（DNS 被劫持时，dnsmasq 才能回答的 DHCP
局域网主机名不再解析）。热点内的设备共享手机的分流和出口，安全性由热点自身的 WPA2
承担，不要在公共热点上开启。透明转发只覆盖 TCP / UDP，ICMP（ping）仍按系统转发。

## 规则集（geosite / geoip / asn）

模块**不内置**规则集。配置里写 `path: "geosite:cn"`，首次启动时自动下载
对应的 `.srs` 并改写为绝对路径。`sb4a ruleset status` 按当前配置的
`route.rule_set` 列出每一项：别名、来源（本地文件或远程 URL）、是否已缓存和
文件大小；App 的「规则集」页读的是同一份状态。

支持的写法：

| 写法 | 下载地址 |
|---|---|
| `geosite:cn` | `.../geo/geosite/cn.srs` |
| `geoip:cn` | `.../geo/geoip/cn.srs` |
| `asn:AS13335` | `.../asn/AS13335.srs` |
| `geosite-cn` / `asn-AS13335` | 同上，文件名的形式 |

默认镜像 `https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@sing`。
可选数量：geosite 500 个、geoip 260 个、asn 按编号。

### 自定义来源

单条下载：

```sh
sb4a ruleset download geosite cn
sb4a ruleset download geosite cn https://cdn.jsdelivr.net/gh/.../cn.srs
sb4a ruleset download asn AS13335 https://my-mirror/asn/AS13335.srs
```

写进配置（`type: "local"` 的 rule_set 支持 `url` 字段）：

```json
{ "type": "local", "tag": "cn", "path": "geosite:cn",
  "url": "https://my-mirror/srs/cn.srs" }
```

模块用它下载后会**移除 `url` 字段**再交给 sing-box（sing-box 不认这个字段）。
无论是否命中缓存都会移除。

### 安全约束

只接受 `https://`。`http://`、`file://`、带 `@` 的 URL 一律拒绝，返回
`ruleset_url_invalid`。单文件上限 8 MiB。理由是规则集 URL 可能来自别处
拷来的配置，`file://` 能读本地文件，`http://` 可被中间人替换。

下载依赖系统自带的 `/system/bin/curl`（Android 12+ 均有）。

---

## 日志

| 文件 | 内容 | 上限 |
|---|---|---|
| `/data/adb/sb4a/runtime/core.log` | 核心完整输出（stderr） | 4 MiB，保留 2 份（`.1` `.2`） |
| `/data/adb/sb4a/runtime/check.log` | 上次 `--check` 失败原因 | 每次覆盖 |
| `/data/adb/sb4a/events.json` | 状态事件 | 最近 40 条 |

`core.log` 在每次启动核心前按大小轮转：超 4 MiB 就改名 `.1`，旧的 `.1`
变 `.2`，`.2` 丢弃。磁盘占用最多约 12 MiB，不会无限增长。

不直接 truncate 是为了让上一次崩溃的日志活到下次启动之后。

日常建议 `"log": {"level": "warn"}`。`info` 或 `debug` 增长很快——
实测 `info` 下几分钟就几十 KB，一天能到几十 MB。

---

## 路径

| 路径 | 用途 |
|---|---|
| `/data/adb/modules/sb4a` | 代码（`bin/sb4a`、`bin/rootbox`、三个脚本） |
| `/data/adb/sb4a` | 数据，0700，文件 0600 |
| `/data/adb/sb4a/generations/<rev>/run/config.json` | 当前生效配置 |
| `/data/adb/sb4a/generations/<rev>/assets/srs/` | 规则集缓存 |
| `/data/adb/sb4a/state.json` | 状态（可安全删除，会重建） |

---

## 架构

```
sb4a (Rust CLI)
  ├── config transaction  stage → check → 原子切换 → prune
  ├── supervisor          派生独立进程，轮询 ready，解析 stats
  └── ruleset             别名解析 / 下载 / 改写
        │
        └── exec rootbox (Go, sing-box 集成层)
              ├── box.New + Start
              ├── 平台接口（TUN 栈、接口监控）
              └── stdout: WANBOX_STATS:{...}
```

**零 FFI**。Rust 和 Go 之间只有进程边界：`exec rootbox` + 文件信号
（`runtime/stop`、`runtime/ready`）+ stdout 统计协议。这样任何一侧崩溃
都不会把另一侧带下去，也不需要维护 cgo 绑定。

Go 侧只保留 sing-box 集成层（约 260 行），其余全部在 Rust。

### 为什么这样分

- sing-box 是 Go 写的，TUN 栈和平台接口绕不开 Go
- supervisor、配置事务、状态机用 Rust 写，崩溃面小、内存可控
- 两边通过文件 + 标准输出通信，协议简单到可以手写测试替身

---

## 生成

```sh
# Rust CLI（交叉编译到 Android arm64）
bash scripts/build-android.sh

# Go 核心
bash scripts/build-rootbox.sh

# 打包
bash scripts/pack-module.sh
```

产物：`target/sb4a-module-arm64.zip`（约 15 MB）

### 关于交叉编译

`rootbox` 用 `GOOS=android GOARCH=arm64 CGO_ENABLED=0`，产物是链接 bionic
的 PIE（`PT_INTERP = /system/bin/linker64`），但**没有任何 bionic 库依赖**
——纯 Go 静态实现。

`sb4a` 用 Rust 的 `aarch64-linux-android` 目标，链接器是 Rust 自带的
`rust-lld` + 官方 NDK 的 sysroot。NDK 里只有 `linux-x86_64` 的 clang，
但我们**从不执行**它，只读 `sysroot/` 里的库文件——所以 arm64 主机也能
完成构建，不需要 x86_64 机器。

### 编译开关

`build-rootbox.sh` 的 `TAGS` 决定编进哪些协议：

```
with_quic,with_utls,with_wireguard,with_gvisor,
with_tailscale,with_dhcp,with_grpc,with_clash_api,
ts_omit_logtail,ts_omit_ssh,ts_omit_drive,ts_omit_taildrop,
ts_omit_webclient,ts_omit_doctor,ts_omit_capture,ts_omit_kube,
ts_omit_aws,ts_omit_synology,ts_omit_bird
```

- `with_quic` → hysteria / hysteria2 / tuic
- `with_utls` → REALITY
- `with_wireguard` → wireguard endpoint
- `with_gvisor` → 默认 TUN 栈为 `mixed`，也支持 `stack: gvisor`
- `with_tailscale` → tailscale endpoint、tailcat、DERP
- `with_dhcp` → DNS 传输支持 `type: "dhcp"`
- `with_grpc` → v2ray gRPC 传输的完整实现（默认只有 lite 版）
- `with_clash_api` → Clash REST 控制面（`experimental.clash_api`）
- `ts_omit_*` → 裁掉 tailscale 里模块用不到的部分

`with_ech` 和 `with_reality_server` 已废弃，加上会**编译失败**：
源码里是 `var _ int = "..."` 这样的故意报错占位符。

### Tailscale

`type: "tailscale"` 的 endpoint 可以直接当出站用，`route.final` 指向它就是
全局走 tailnet；`accept_routes` 则用来访问对端内网。

```json
{
  "endpoints": [
    { "type": "tailscale", "tag": "ts", "auth_key": "tskey-auth-..." }
  ],
  "route": { "final": "ts" }
}
```

没写 `auth_key` 时核心会打印登录 URL，浏览器授权一次即可。

**必须有 `dns.servers`。** Tailscale 通过 sing-box 的 DNS 路由解析
`controlplane.tailscale.com`。Android 没有 `/etc/resolv.conf`，缺 `dns` 段时
sing-box 会回退到 `127.0.0.1:53` 和 `[::1]:53`——那里没有任何进程监听，结果是
每 2 秒一次 `connection refused`，永远登不上。所以模块在导入阶段就直接拒绝：

```
{"ok":false,"error":"dns_required"}
```

加一个最小 DNS 段即可：

```json
"dns": {
  "servers": [ { "tag": "local", "type": "udp", "server": "223.5.5.5" } ],
  "final": "local"
}
```

DoH 如果写域名（`"server": "dns.google"`）会报
`missing domain resolver for domain server address`——它自己也需要一个解析器。
要么在 DoH 里填 IP，要么单独配 `domain_resolver`。

**state 目录由模块接管**：sing-box 的 `state_directory` 默认是相对路径，而核心
的工作目录是 `generations/<rev>/run`，每次 `config apply` 都会重建。模块会把它
改写到 `/data/adb/sb4a/endpoints/<tag>`（0700），所以换配置不会丢节点身份、不用
重新登录。自己写了绝对路径的话不会被覆盖。

App 的 设置 → Tailscale 直接管理运行中的 endpoint：后端状态、tailnet 名称与本机
地址、设备名称、浏览器登录链接、出口节点切换和退出登录。当前配置没有 endpoint
时，页面提供“为当前配置启用 Tailscale”，由 `sb4a tailscale enable` 追加一个带
tag 的 endpoint（设备名默认 `sb4a`，不改 `route`），然后就能登录。设备名称可以
在页面里改，对应 `sb4a tailscale hostname <endpoint> <name>`：名称是 1–63 个
英文、数字或连字符，写入当前配置并重启运行中的核心，登录状态保留。App 只把登录
链接交给浏览器，不显示也不写日志；核心 stderr 在写入 `core.log` 前就会把登录链接
（`Waiting for authentication:` / `AuthURL is` 后的 URL）替换成 `[redacted]`，
日志页和 `sb4a logs` 读取时再兜底脱敏。命令行同样可用：

```sh
sb4a tailscale status
sb4a tailscale hostname ts sb4a           # 设备名称
sb4a tailscale exit-node ts <stable-id>   # 出口节点
sb4a tailscale exit-node ts -             # 清除出口节点
sb4a tailscale logout ts                  # 退出后重新生成登录链接
```

`tailscale status` 在需要登录时会带上一次性登录 URL；URL 等同于凭据，不要转发
或贴到日志里。出口节点和退出登录只影响当前运行的实例，重启核心后回到配置里的
默认值——rootbox 会在启动时清掉 tailscale 持久化的出口节点选择。rootbox 把状态
写在 `/data/adb/sb4a/runtime/tailscale.json`（0600）。由订阅生成的配置请注意：
`sub update` 会按模板重新生成，手动启用的 endpoint 会被覆盖；需要长期保留就写进
订阅模板。

### Clash API、节点延迟与选择

模块启动核心时会写入一个只绑 `127.0.0.1` 的 Clash API（默认端口 20190，被占用时
顺延到 20205），secret 每次启动随机生成，凭据在
`/data/adb/sb4a/runtime/clash.json`（0600）。`sb4a nodes`、`sb4a delay` 和
`sb4a node select` 用它做节点测速与切换——延迟是 core 真的通过该出站请求
`https://www.gstatic.com/generate_204` 测出来的，不是 TCP 握手。

导入配置里的 `experimental.clash_api` 会被这个受控控制器覆盖，所以不会把控制面
暴露到局域网。`config convert` 仍然删除桌面配置里的 clash_api（那是给桌面 GUI 的）；
要自己调 API，读 `runtime/clash.json` 里的端口和 secret 即可。

选择结果按配置 revision 记在 `/data/adb/sb4a/selection.json`：切换只影响当前运行
的实例，下次启动核心时模块会把 selector 的 `default` 改写为记住的节点，所以重启、
换配置再换回来都不会丢。如果记住的节点已经不在组里，就忽略这条记录。

```sh
sb4a nodes           # {"nodes":[...],"groups":[{"tag":"🚀 节点选择","now":"...","all":[...]}]}
sb4a delay           # 全部节点，最多 32 个并发
sb4a delay '节点名'   # 单个节点
sb4a node select '🚀 节点选择' 'HY2-443-OBFS'
echo '{"group":"🚀 节点选择","tag":"HY2-443-OBFS"}' | sb4a node select
```

### 订阅与配置模板

订阅登记在 `/data/adb/sb4a/subscriptions.json`（0600）。订阅地址通常自带令牌，
按凭据对待：错误只输出稳定错误码，不把 URL 或响应正文写进日志。每次更新最多拉
8 MB、60 秒超时，UA 为 `clash.meta/mihomo`。

支持的来源：

| 来源 | 处理 |
|---|---|
| Clash YAML（`proxies:`） | 转成 sing-box 出站 |
| Clash JSON（`proxies`） | 转成 sing-box 出站 |
| Base64 包裹的上述格式 | 先解码再识别 |
| sing-box JSON（带 `inbounds` / `route` / `dns`） | 原样作为完整配置 |
| sing-box JSON（只有 `outbounds`） | 取出带 `server` 的出站，套模板 |

转换覆盖 `ss`（含 obfs / v2ray-plugin）、`vmess`、`vless`（含 REALITY）、`trojan`、
`hysteria2`、`tuic`、`anytls`、`socks5`、`http`，以及 ws / grpc / h2 传输和
TLS / uTLS 字段。不支持的协议会跳过，`sub update` 的输出里给出 `skipped` 计数；
一个节点都转不出来时返回 `subscription_convert_failed`。

节点会套进配置模板。内置模板 `default` 是一个 TUN 配置：`节点选择` selector +
`自动选择` urltest、DNS、CN 直连规则，模板里用元素 `"__NODES__"` 标记节点列表的
位置，更新时替换成所有节点 tag。自定义模板是完整的 sing-box JSON，可用
`template show default` 导出后修改：

```sh
sb4a template show default > my-template.json
# 编辑 outbounds 里的 "__NODES__" / selector / urltest / 路由
sb4a template import mine < my-template.json
sb4a sub add '我的机场' 'https://example.com/sub?token=...' mine
```

模板必须在某个出站的 `outbounds` 数组里保留 `"__NODES__"`，否则更新会以
`template_invalid` 失败。订阅生成的配置以订阅名登记为普通 profile：手动
`config use` 可以切过去；`sub update` 命中当前 profile 时会重启核心，未命中的
订阅只暂存新 revision，不打断正在运行的核心。`sub remove` 删除订阅和它生成的
profile，当前正在使用时拒绝（`subscription_active`）。

流量和到期信息来自响应头 `Subscription-Userinfo`，出现在 `sub list` 的
`userinfo` 里；没有该响应头时为 `null`。

```sh
sb4a sub list
sb4a sub add '机场 A' 'https://example.com/sub?token=...'
echo '{"name":"机场 A","url":"https://example.com/sub?token=...","template":"default"}' | sb4a sub add
sb4a sub update            # 全部；失败项在输出里逐条列出
sb4a sub update '机场 A'
sb4a sub remove '机场 A'
```

### 测试

```sh
bash scripts/test-docker.sh        # fmt + clippy + 单测 + Android 目标检查
bash scripts/test-integration.sh   # 端到端（假 core）
```

两者都在隔离容器里跑（`--network none --cap-drop ALL`），不碰宿主机网络。

---

## 状态与错误码

`phase` 取值：`stopped` / `starting` / `connected` / `failed` / `cleanup_required` / `disabled`。

核心会重试 3 次（1/2/4 秒退避）。**正常退出（exit 0）不重试**——
只有非零退出码才算崩溃。

`status` 会校验记录里的 PID 是否真的还活着。被 `SIGKILL` 的 supervisor
会留下陈旧的 `connected`，`status` 读到这样的记录会当场修正并写回磁盘。

错误码共 68 个，都是稳定的短字符串（如 `config_invalid`、
`ruleset_fetch_failed`、`share_routing_failed`、`apps_restore_failed`、`dns_routing_failed`、`revision_conflict`）。错误码绝不携带原始文本或
凭据——核心的真实报错在 `runtime/check.log` 和 `runtime/core.log` 里。

---

## 能力与限制

### 支持

- TUN 栈：`system`、`gvisor`、`mixed`（三者均已真机验证）
- 协议：direct、block、selector、urltest、socks、http、shadowsocks、
  trojan、vless、vmess、anytls、wireguard、hysteria/hysteria2/tuic、
  REALITY
- 规则集：geosite / geoip / asn，按需下载，支持自定义 URL
- 多配置：导入即登记为具名配置，可随时切换，切换时自动重启核心
- 节点与代理组：列出 selector / urltest 组和当前选择，经 Clash API 走真实出站测延迟；
  selector 组可切换节点，选择按配置 revision 持久化
- 订阅：Clash YAML / Clash JSON / base64 / sing-box JSON，转成 sing-box 出站并套
  配置模板；订阅即具名配置，可更新、切换、删除，带流量与到期信息
- 配置模板：内置 TUN 模板，可用 `template import` 换成自己的 sing-box 配置
- 配置备份：`config export --save` 写到 `Download/sb4a`，`config import --file` 恢复
- 热点共享：在当前运行配置上追加 TPROXY 入站和防火墙 / policy routing，热点设备
  无需设置代理，TCP / UDP 和 DNS 按配置规则透明分流；IPv4 必须，
  IPv6 为 best-effort
- 按 App 分流：关闭 / 仅所选 / 排除所选，设置存 `apps.json`；核心启动时解析为 UID
  并注入 TUN，由 sing-tun 生成内核 UID 路由规则
- 配置回滚
- 开机自启（真实重启验证过）

### 不支持

| 项 | 原因 |
|---|---|
| `ssr` / `mieru` | sing-box 本身不实现，需要插件机制 |
| `config convert` 反向（模块 → 桌面） | 没做，也没必要 |
| Clash 全量配置直转（`proxy-groups` / `rules`） | 只转换 `proxies` 节点，分组和路由由本地模板决定 |
| 订阅里的 wireguard / ssh / tor 等出站 | 转换器未覆盖，会跳过并计入 `skipped` |
| 热点共享的 ICMP | TPROXY 只处理 TCP / UDP，ping 等 ICMP 仍按系统转发 |

### 已验证

真机（小米 13 / Android 17 / arm64、Mi 10 Pro / LineageOS / APatch）：

- 装包（APatch `apd module install`）
- 配置事务 validate / apply / rollback
- 核心托管 start / stop / restart
- 三种 TUN 栈均连通，`curl` 204
- 规则集按需下载与别名改写
- 真实 hysteria2 节点代理，出口 IP 正确
- 节点延迟与 selector 切换（Clash API），选择按 revision 保留、重启后恢复
- 订阅端到端：Clash YAML、base64、完整 sing-box JSON、自定义模板、当前/非当前
  配置更新、生成的配置真实启动核心并通过 Clash API 列出节点
- 统计上报（5 秒周期）
- 卸载停核心（`remove` 标记）
- supervisor 被 `SIGKILL` 后 core 跟着退出（`parent_death_signal`）
- 真实重启后自动恢复（`service.sh` → `connected`）
- 真实 GUI 配置（263 outbound）导入后 Google / YouTube 可访问
- 规则集状态页 / 更新全部；导出配置 → Download/sb4a → 文件导入恢复
- 热点共享：TPROXY 链、fwmark policy rule（核心启动后仍在）、INPUT 2080 拦截和
  tproxy 入站就位，netns 客户端经真实核心访问 Cloudflare trace 得到代理出口；
  `share off` 后规则和路由全部清除
- Tailscale endpoint：节点进入 `Running` 并拿到 tailnet 地址，换配置后
  `tailscaled.state` 不变；TUN 下 netcheck 仍成功，无路由回环

### 未验证

- 长时间运行稳定性（> 数小时）
- 在 Magisk / KernelSU 上的安装（只在 APatch 上实测过，三者规范兼容）
- Tailscale 跨设备通信、`accept_routes`、`exit_node`（需要第二台 tailnet 节点）
- Tailscale 在非 TUN 入口（socks / mixed）下的数据面

---

## 配置示例

完整可用的例子在 `examples/` 下（如果有）。核心思路：

1. `inbounds` 只要一个 tun
2. `outbounds` 至少一个 direct + 一个代理
3. `route.final` 指向代理
4. 国内直连用 `rule_set: "geosite:cn"` + `outbound: "direct"`

---

## 许可

GPL-3.0-or-later。见 `LICENSE`。

`bin/rootbox` 由 sing-box 构建，因此包含 sing-box 及其依赖，
许可证全文见 `THIRD-PARTY-NOTICES.md`。
