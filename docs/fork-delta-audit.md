# chenzai666 差异盘点与取舍（`feature-zn0wii-v1048`）

核对基准：原版 `upstream/main@5d0ddd0`（v1.0.48）对比 `chenzai/main@04a755c`。
取舍原则（2026-12 定版）：界面一律用原版版面与样式；不影响原版现有版面的修复与优化全部保留；
需要入口的功能按原版样式做入口；改版面的部分不做。标注「后台」的项在汇报中单独说明触发条件与关闭方式。

状态：`[ ]` 待做、`[x]` 已做、`[-]` 不做（改版面）、`[原]` 原版已含（二开只是同步了上游，无需移植）。

## 一、纯修复 / 优化（不影响版面）

复核 32 项。后端相对 `src-tauri/src/`。部分和待验证项不计为全量交付。

| 项 | 来源提交 | 内容 | 状态 |
|---|---|---|---|
| SS2022 密钥规范化 | `4eb0551` `cbf7c7c` | Clash 订阅里百分号编码的 SS2022 密钥解码、链式密钥校验、原文修复 | [x] `subscription/clash.rs::normalize_ss_password`，`clash_ss2022_*` 三测 |
| 刷新引用协调 | `d7fc060` `aa6dbcb` | 订阅参数轮换后保留收藏、选中、覆盖、链池引用 | [x] `storage/refresh.rs::reconcile`、`storage/store.rs::remap_all_refs`，`refresh_rotation_*` |
| HTTP/HTTPS 默认端口 | `8ed63b6` | `https://host:443` 不再报「缺少端口」 | [x] `subscription/uri.rs::parse_http_uri`、`parse_http_proxy` |
| 分享链接空格与加号 | `8d5ea0b` | 名称与凭据里的空格、`+` 正确编码 | [x] `subscription/uri.rs::share_components_preserve_spaces_and_literal_plus` |
| 端口避让 | 分支实现 | 启动前探测、冲突换端口、只回收自家残留内核 | [x] `core/ports.rs::plan_ports`、`own_leftover_requires_pid_binary_and_start_time_to_match` |
| 测速经节点服务器解析器 | `19e3525` | sing-box 探测配置带上 `server_dns` | [原] `config/builder.rs::add_server_dns` 与 `probe_lane_gives_every_node_an_account_that_leaves_through_it`，生成配置使用同一出站。`services/latency.rs::probe_tcp` 读取 DNS 提示 |
| Xray 真实延迟 | `50d3e2f` 系列 | Xray 模式下经节点做 HTTP 延迟测试（原版为 TCP ping） | [x] `commands/latency.rs::test_nodes_latency`、`services/xray_latency.rs::probe_xray_nodes`，缺失二进制的 mock 验证不会回退 TCP。未执行真实 HTTP 测速 |
| QUIC 探测状态与真实延迟保留 | `f913e3a` `3e3be8b` | QUIC-only 节点探测失败分类；重测不丢真实延迟 | [x] `storage/store.rs::record_latency`、`validate_node_deletion`、`src/latencyStream.ts::applyProbe`，`explicit_timeout_is_cleared_on_recovery_and_protected_from_ping`。未知旧记录排除 |
| UDP/TLS 兼容 | `d204fa4` | hy2/tuic 自签证书兼容、TUIC ALPN 规范化 | [x] `config/builder.rs::apply_udp_node_compatibility`、`udp_tls_compat_is_opt_in_and_leaves_stored_nodes_alone` |
| 直连 IP 策略 | `c64b443` `7aad64f` | 直连出口 IPv4 优先/仅 IPv4 | [x] `config/{builder,xray,mihomo}.rs` 的 `direct_ip_strategy`，`direct_ip_strategy_sets_or_omits_the_direct_resolver`。Mihomo 仅支持 IPv4 only |
| 规则批量输入与校验 | `6aa32d4` | 规则负载批量粘贴、按类型校验、IPv6 字面量校验 | [原] `src/pages/RulesPage.tsx::validatePayloadEntries`，IPv6 使用 URL 解析，编辑仍限一项 |
| 远程规则 IP 分类持久化 | `d52ed49` `3fd941b` `f8ab2da` | 下载时判定并保存是否含 IP 规则 | [原] `remote_rule_auto.rs::validate_source`、`heal_contains_ip_backfills_stale_remote_sets` |
| Clash 规则列表转换 | 分支实现 | 远程集接受 Clash classical 列表 | [x] `remote_rule_auto.rs::convert_clash_list_to_source`、`converts_clash_list_and_payload_yaml_to_singbox_source` |
| 规则侧栏独立滚动 | `692f0af` 系列 | 规则页侧栏与页面滚动隔离 | [x] `src/App.css` 的 `.ruleset-list.rules-route-list` 限高、纵向滚动、禁止滚动穿透。缩放和菜单需实机复核 |
| 下载代理检测不闪命令窗 | `b35ae6f` | Windows 检测下载代理时不弹控制台 | [原] `core/system_proxy.rs::read_system_proxy` Windows 注册表 API |
| 系统代理与剪贴板原生 API | `9123971` | 消除控制台闪现、剪贴板所有者与分配失败保护 | [x] `proxy/windows.rs`、`tray.rs::set_clipboard_text` 和 `place_text_while_open`。覆盖剪贴板的实机测试未执行 |
| 内核下载：镜像优先、跨页进度、安装时间 | `c566d4b` | 下载来源与进度反馈 | [部分] `core/download.rs::fetch_asset_with_mirror_fallback` 镜像优先，`src/coreDownload.ts` 跨页进度，`commands/core.rs::get_core_info` 提供文件修改时间，版本悬停显示。未记录独立安装时间 |
| 内核更新防文件占用 | `aec0bb1` | Windows 更新内核时处理文件共享冲突 | [x] `core/update.rs`、`core/update_tests.rs` 共享冲突、回滚及恢复测试，`core/paths.rs` 串行解析 |
| 原位升级保留 setuid | `bfa84e9` | macOS 同内核原位升级保留授权 | [x] `core/macos_auth.rs::replace_setuid_core`、`restore_previous_setuid_core`。仅核对源码，Windows 未验证 macOS |
| CDN 订阅拉取容错 | `019b0be` | 订阅拉取对 CDN 的兼容 | [部分] `services/import.rs::import_from_url_with_id` 直连连接失败或超时换新客户端重试。自动转代理会改变 via_proxy 关闭语义，未接入 |
| 订阅自定义 User-Agent | `14073d0` | URL 订阅自定义 UA | [原] `services/import.rs::import_from_url_with_id` 保留 custom_ua |
| 内核就绪与恢复加固 | `7667e11` `c17b175` `44e6598` | 就绪判定、UI 错误后重新同步内核状态 | [原] `runtime.rs::wait_clash_api_ready`、`state.rs::spawn_core_watchdog`、`src/App.tsx` 的 core-status-changed |
| 系统代理延后到内核就绪 | `64210a8` | 内核就绪后再设系统代理 | [原] `runtime.rs` 的各核心启动路径在等待成功后调用 `set_system_proxy` |
| 切换节点迁移连接 | `be1f2f7` | 切节点后连接处理（`close_connections_on_switch`） | [原] `state.rs::select_current_node_serialized` 在热切成功后按 close_connections_on_switch 处理 |
| Mihomo 切换响应 | `a9059a7` `ef8d751` | Mihomo 模式下切规则/节点后策略组及时刷新 | [原] `config/mihomo.rs::select_group` 选中项优先，`state.rs::select_current_node_serialized` 热切，规则重建走 `rule_apply.rs`。未验证真实内核时延 |
| 隐藏规则模式下 Mihomo GLOBAL 组 | `718c304` | 节点列表不显示内置 GLOBAL 组 | [原] `commands/config.rs::list_all_nodes` 仅列存储节点，`config/mihomo_groups.rs::RESERVED_NAMES` 禁止 GLOBAL |
| 智能优选不误清连接 | `7a61770` | 手动切换与智能切换的连接清理区分 | [原] `smart_switch.rs::apply_switch` 仅 hard_fail 允许按设置清理 |
| 确认弹窗权限与绕过修复 | `c44dc1e` | 确认框可访问性与异步绕过 | [x] `src/confirmAction.ts` 与 `scripts/test-confirm-action.mjs` 两项通过，显式 await，报错取消 |
| 节点文字裁剪、列宽 | `1e14371` `d9304a1` `8921b57` | 节点列表文字截断修正 | [原] `src/App.css` 的 `.node-list-row > span`、`.node-list-sub` 和节点悬停全文，保留原列宽 |
| 首页菜单边界 | `14adc8d` `e44db6d` `1502bdf` | ⋯ 菜单不被缩放后的滚动条裁切 | [原] `src/App.css` 的 `.dash-more-menu` 与 `.dash-more-submenu`，子菜单向左展开，限高滚动。mock 实测 960×720、1200×900、1440×1080 主菜单及两个子菜单矩形均在视口内；未验证系统 DPI |
| Sudoku 协议 | `b21db18` 系列 | Sudoku 协议导入、编辑、Mihomo 委托 | [x] `domain/sudoku.rs`、`subscription/sudoku.rs`、`config/mihomo.rs`、`src/components/NodeDraftFields.tsx`、`src/pages/SettingsPage.tsx`，五项离线 Sudoku 测试 |
| 预发布版本选择 | 分支实现 | 内核「最新版/预览版」选择 | [原] `src/pages/SettingsPage.tsx` 的 core-prerelease-toggle、`commands/core.rs` 的 include_prerelease、`core/download.rs::fetch_latest_core_release_including_prerelease` |

## 二、需要入口（入口按原版样式）

| 项 | 功能 | 原版样式入口 | 状态 |
|---|---|---|---|
| C1 | 节点右键/菜单操作 | 节点卡片 ⋮ 菜单增加菜单项，不做右键菜单与拖拽手柄 | [ ] |
| C2 | 节点分享二维码 | ⋮ 菜单「分享」→ 原版弹窗样式显示二维码与链接 | [x] `f1ff4b7`；订阅卡的「分享链接 / 二维码」见 `b9dd522`（`ShareQrModal`，节点与订阅共用） |
| C3 | 屏幕扫码 | 配置页「添加配置」弹窗增加「扫码」入口 | [x] `b9dd522`（订阅链接下方「扫描屏幕二维码」；仅 Windows，截取时隐藏窗口，识别后只预填不导入） |
| C4 | 图片扫码 | 同上 | [x] `b9dd522`（「识别二维码图片」：PNG/JPEG/WebP/BMP/GIF，本地解码；二维码内容为节点链接时切到粘贴页） |
| UUID 生成 | 手动节点表单的 UUID 字段旁「生成」按钮 | [x] 本轮（`randomUuid`，VLESS/VMess/TUIC 表单） |
| 节点删除 | ⋮ 菜单「删除」；**方案 B 永久删除 + 恢复入口** | [x] `f1ff4b7`（`deleted_nodes` 按订阅 + 节点记录，刷新不带回；恢复入口在工具栏 ⋮ 菜单） |
| 批量删除 | 节点页工具栏（已有批量操作区）增加「删除所选」 | [x] `7759bc1`（原版没有多选，不做复选框列；改为工具栏 ⋮ 菜单的「删除超时节点」「删除搜索结果中的节点」，均带数量确认，同走永久删除） |
| 剪贴板追加 | 配置卡 ⋮ 菜单「粘贴节点到此处」；工具栏「粘贴」 | [x] `4ad4de8` + 本轮（配置卡 ⋮「粘贴节点到此处」按订阅追加；节点页的「粘贴节点」在工具栏 ⋮ 菜单） |
| 拖拽排序 | 节点列表行拖动排序（原版列表行，不加手柄列） | [x] `4ad4de8` + `7759bc1`（默认排序、不分组、无搜索时整行可拖；↑/↓ 键为键盘替代；顺序存 `node_order`） |
| 键盘快捷键 | Ctrl+C / Ctrl+V 复制粘贴分享链接 | [ ] |
| C5 节点独立选核 | 节点 ⋮ 菜单「使用内核」子项 | [x] 本轮（方案二：并入多核委托，节点卡片 ⋮「使用内核」四项：跟随设置 / sing-box 原生 / Xray / mihomo，`set_node_core_override`；仅 sing-box 主内核 + 多核模式开启时生效，否则菜单显示「多核模式未开启」并在标题上给出说明；原版列表行没有 ⋮，入口在网格视图卡片上） |
| C6 协议默认内核 | 设置页「内核设置」tab 的多核表增加「默认内核」选择 | [x] 本轮（方案二：多核表即协议默认内核；存量 `protocol_core_defaults` 行（xray/mihomo）与多核表同等作为协议默认，解析顺序 节点选择 → 协议默认 → 多核表 → 原生；`core_type` 含义不变、不换内核重启；表下提示说明节点选择优先与生效条件；masque 等 sing-box 不支持的协议仍需手动指定） |
| C7 Mihomo 策略组 | 设置页增加 tab 入口（原版 tab 栏样式），页面用原版列表样式 | [x] 本轮（方案二：只追加自定义策略组，不碰 rules / rule-providers，不取代应用规则；入口 = 内核设置 tab 底部「自定义策略组」卡，不新增 tab） |
| C10 直连 IP 策略 / UDP-TLS 兼容 | 设置页「内核设置」tab 增加开关 | [x] 本轮（「兼容与直连」卡：UDP/TLS 兼容开关 + 直连 IP 策略三档；缺省值即原版行为；mihomo 的「仅 IPv4」以停止解析 IPv6 实现，Xray/sing-box 写各自原生字段；仅单测与 mock，未接真内核） |
| C11 关闭全部连接 | 流量页「实时连接」tab 工具栏按钮 | [x] 本轮（`close_all_connections`，仅 sing-box/mihomo，Xray 无此接口时按钮不显示为可用） |
| C12 分组测速 | [原] 原版已含组头测速按钮 | [原] |
| C13 分类流量统计 | 流量页增加统计入口 | [x] 本轮（后端 `traffic_stats.rs` 会话流量分类：代理 / 直连 / 未分类，按逐连接快照增量计入，快照前已关闭的短连接保持未分类；入口为连接页标题右侧 ⋮ →「流量统计」弹窗，表头高度不变；Xray 与自定义配置只有总量，全部计入未分类） |
| C14 IP 质量详情 | 首页右下角出口信息卡、出口 IP 数值详情 | [x] 本轮（**首页打开或手动刷新时查询**：点击首页的出口 IP 数值打开详情弹窗，后端 `services/ip_metadata.rs` 向固定公共 HTTPS 来源查询组织 / ASN / 网络类型 / 风险标记，按地址缓存；首页打开或手动刷新时查询，弹窗复用当次结果；卡片本身的点击仍是重新探测） |
| C15 服务检测 | 设置页增加「服务检测」tab 入口 | [x] 本轮（**仅用户打开时检测**：设置 → 内核设置 底部「服务状态」卡 → 弹窗，一次检测 8 个常用服务，经运行中的内核检测、否则直连；没有后台周期检测，无需关闭） |
| C16 动效强度 | 设置页「外观」增加动效强度选择 | [x] 本轮（设置 → 应用 → 外观栏末尾追加一行「界面动效」：标准 / 跟随系统 / 减少；`AppSettings.motion_level` 缺省 standard 即原版行为；减少 = 全局关闭 CSS 动画与过渡，跟随系统 = 仅在系统要求减少动效时关闭；不引入二开的动效样式表） |
| 配置卡直接激活 | 配置卡 ⋮ 菜单「启用」 | [ ] 核对原版是否已有 |

## 三、改版面（不做）

| 项 | 内容 | 处理 |
|---|---|---|
| FlClash 侧栏 | `SideNav.tsx` 及样式，替换原版顶部导航 | [-] |
| 首页重排 | 状态卡、流量卡、速率卡、分类统计卡重排首页 | [-] 首页保持原版布局 |
| 首页/代理链专属样式表 | `DashboardPage.css` `ChainPage.css` `ProAppearance.css` `ProMotion.css` | [-] |
| 全局动效与导航动画 | `uiMotion.ts`、导航选中动画 | [-] |
| 节点右键菜单与拖拽手柄 | `NodeContextMenu.tsx`、行内拖拽手柄与列宽调整 | [-] 改为 ⋮ 菜单项 |
| 节点延迟显示组件 | `NodeLatencyDisplay.tsx` 替换原版延迟标签 | [-] |
| 规则页菜单/批量按钮排版 | `RulesetMenu.tsx` 及侧栏高度联动 | [-] 功能部分归入第一类 |
| 二开发布配置 | 独立 CI 工作流、图标生成脚本、README 排版 | [-] |
| 二开 geodata 快照 | 删除仓库内 mihomo geodata 快照改为运行时下载 | [-] 保持原版固定快照机制 |

## 四、个人层（AiLee77）

| 项 | 状态 |
|---|---|
| 代理链虚拟节点直接选中（`chain:` 前缀） | [x] 本轮：sing-box 主核 + 生成配置下可选中（节点列表顶部虚拟行、代理链页 ⋮「使用此链」、首页标题区显示链名与「代理链」）；选中后手动模式、热切换到链出口 tag；订阅刷新经引用重映射保持选中，链解析失效时回落到首个可用节点；正在使用的链拒绝删除。Xray/mihomo 主核或自定义配置下不可选，切到其他内核会回落为节点选择 |
| 前置/落地节点池（订阅池） | [x] `5bf8935` |
| 自动命名、停用链、复制链、复制跳点、导出固定节点链 Mihomo YAML、跳数 | [x] `ChainPage.tsx`、`commands/chain.rs`，停用恢复前一可用节点。全局失效通知、整份订阅分享、置顶未移植 |
| 链页面直接使用、虚拟链排除普通测速与智能池 | [x] 本轮：链 ⋮「使用此链」；链出口不进内核 url-test 组、不进任何节点池，批量测速/拖拽排序/收藏/节点 ⋮ 菜单都不含虚拟行 |
| 顶部导航「代理链」入口、移除设置页代理链 tab | [x] 本轮（用户批准的版面例外）：导航项用原版样式与间距，960×720 下 7 项单行、无溢出；设置页不再有代理链 tab，代理链页（原版 v1.0.48 紧凑列表 + 画布编辑器）经顶部导航进入，二开链页面与样式表不引入 |
| 成员展开追加、专属使用中徽标 | [-] 已取消 |
