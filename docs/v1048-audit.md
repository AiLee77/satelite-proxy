# v1.0.48 Windows 离线复核

起点 `1113ca9`。未启动桌面应用或代理内核。使用回环假服务和浏览器 mock，未验证外网、系统代理、真实进程恢复或 WebView2 渲染。下列 Rust 路径相对 `src-tauri/src/`，删除项采用起点行号。

## 结果和失败记录

- `cargo test --release --offline --no-fail-fast` 初跑 lib 749 通过、2 失败、23 忽略，集成 5 通过、1 忽略。修夹具后 lib 751 通过，新增冷却测试后连续两次 lib 752 通过、23 忽略，集成 5 通过、1 忽略。最终合计 757 通过、0 失败、24 忽略。未执行 ignored。
- `pnpm build` 含 tsc、Vite 通过，Rust 普通编译和打包无警告。全目标 Clippy 退出成功，去重 134 条，详见 [文件、行号及原文](v1048-clippy.txt)。80 条库诊断与初跑逐条相同。54 条测试专属诊断位于未改代码，全目标初跑未在起点留样。新增 `health.rs:81:1: warning: items after a test module` 已通过移动测试模块消除。
- 基线 `chain_selection::tests::active_selector_accepts_leaf_and_repairs_cached_node` 原 `chain_selection.rs:696:49`。`called Result::unwrap() on an Err value: "无法切到此链，请重启内核后重试：core error: clash_api: http://127.0.0.1:55368/proxies/proxy: Network Error: Network Error: Error encountered in the status line: 远程主机强迫关闭了一个现有的连接。 (os error 10054)"`。`chain_selection.rs:674,716,741` 让假服务读完 headers 和 PUT 正文后响应。
- 基线 `core::paths::tests::reset_removes_downloaded_core_and_version_file` 原 `core/paths.rs:589:14`。`reset bundled core: Core("sing-box 正在安装或恢复，请稍后重试")`。`core/paths.rs:507,512,565` 串行化共用安装锁的夹具。生产锁不变。
- `scripts/run-chain-mock.ps1` 浏览器 1/1、Rust 8/8（全量子集）。本轮 `test-chain-browser.mjs:60` 初报 `AssertionError [ERR_ASSERTION]: Expected values to be strictly equal: 3 !== 4`。浅色通用按钮优先级压过链按钮，已修 `src/App.css:9600–9620`，复测颜色、透明度、标题、成员、引用和 960×720 长池名通过。

## 原十项浏览器回归

起点缺脚本。从 `main` 的 `fae8030` 取旧版后十项都超时。旧夹具依赖已移除的 ProAppearance.css、SideNav.css、TrafficStatsCard、useRulesSidebarHeight 和旧页面结构。保留外部 `D:\Playwright-Portable\run-ui-tests.ps1` 和原清单顺序，重写十项脚本，以 `scripts/ui-smoke/session.mjs:5–51` 在 Vite 当前应用注入模拟桥，Playwright 1.55.0、CI=true。下表脚本名相对 `scripts/`。A 为 `locator.waitFor: Timeout 30000ms exceeded.`，B 为 `page.waitForFunction: Timeout 30000ms exceeded.`，C 为 `locator.click: Timeout 30000ms exceeded.`。

|脚本|旧失败点|当前断言，最终各通过一次以上|
|---|---|---|
|test-rules-sidebar.mjs|A data-ruleset-scroll|24 集、三档缩放、首尾切换与菜单|
|test-node-delete-browser.mjs|A data-node-id=a|超时/失败取消、搜索批删及引用去重|
|test-mihomo-groups-browser.mjs|A data-group-name=proxy|INI 折叠、开关保存、选择节点|
|test-xray-latency-browser.mjs|A data-node-id=b|单测、批测与网格延迟展示|
|test-qr-import-browser.mjs|A 扫描二维码|图片与屏幕模拟 QR 解码，预填无提交|
|test-traffic-stats-browser.mjs|B 统计卡|弹窗三类流量、刷新、宽度与关闭|
|test-core-selection-browser.mjs|C 内核设置|设置协议行、网格四选项和清除覆盖|
|test-config-activation-browser.mjs|B 配置激活|排他切换、菜单不误激活|
|test-dashboard-browser.mjs|A dashboard-details-grid|双主题、两宽度、节点来源、出口、菜单及内核查询|
|test-traffic-table-browser.mjs|A 连接中|三页切换、目标与表格边界|

适配中 8/10，选核 `0 !== 4` 来自错误地查找列表右键入口，改用网格菜单。连接表 `Cannot read properties of undefined (reading 'length')` 和 `locator.waitFor: Timeout 5000ms exceeded.` 来自历史夹具漏给 `entries`。修后原 runner 两轮 10/10。旧版独有侧栏高度 hook、旧组面板、旧统计卡和首页网格没有逐断言复现。模拟命令只验证前端行为，不能证明真实后端返回形状或代理可用性。

## 已清理与保留项

- 旧首页统计、路径卡、内联开关、旧设置标签和链诊断样式见原 `src/App.css:937–964,974–1010,1128–1137,1471–1479,6023,6100,6135–6151,10144`。设置仍用 `.stat-label`。原 `src/i18n/messages.ts:171–176,1391–1392` 及中文对应删除 6 个旧键，`src/i18n/messages.ts:1909` 修正刷新覆盖提示。保留 `src/pages/ChainPage.tsx:1672` 动态原因键。
- 全项目引用检索删除原 `src/api.ts:650,714,824,829,858,884,1005,1151` 八个未调用封装和 `src/coreBusy.ts:61`。保留 Rust 已注册命令。严格 TS 检查无未用局部变量。未发现无导入的独立组件、重复旧首页或旧链页。`src/App.tsx:94`、`src/components/TopNav.tsx:19` 为独立链入口，`src/pages/SettingsPage.tsx:220–255` 七个标签无链页。未发现旧设置入口或自动导入入口复活。`src/components/ChainRefBadge.tsx:10` 由 `NodesPage.tsx:1555,1630`、`ChainPage.tsx:494,685,717,1206` 共用。
- `src` 和 `src-tauri/src` 未发现待移除的 console.log、debugger、dbg!、TODO/FIXME。`src/confirmAction.ts` 和 `src/hooks/useVisibleInterval.ts` 保留异常日志。`domain/settings.rs:487`、`chain_selection/health.rs:80–85,116` 的 gstatic 和 Cloudflare 属于实际探测，`services/service_status.rs:32–67` 为服务检查，`services/exit_ip.rs:36–51` 为出口源，含一条明文 HTTP。`config/builder.rs:19,26` 为回环端口。未发现生产路径误用 mock 地址。
- `package.json:6–32` 的 9 个运行依赖和 8 个开发依赖均有源码、类型或构建用途。`src-tauri/Cargo.toml:12–末尾` 对照源码、平台分支及 `build.rs:1`，未发现确定未引用依赖。静态检索无法证明所有动态路径均可达。
- `chain_selection/health.rs:36–78,187` 缺失、坏 JSON、旧扁平对象及数组均回到空冷却，合法记录过滤过期并重写。测试用临时目录复读文件通过。不兼容时整份忽略，未做旧格式迁移。

## 自动行为与关闭方式

|位置|触发、周期与停止方式|
|---|---|
|lib.rs:200–218,233–298,353–401|启动时同步登录启动偏好、规则缓存和客户端预热。延迟 400ms 清理自有残留代理，按设置自动开代理。可关闭登录启动和自动启动代理。|
|subscription_auto.rs:10,36–61|启动 15s 后开始，60s 检查到期项，默认 1440 分钟。按订阅关闭自动更新。|
|remote_rule_auto.rs:92–146,209–228|启动 2s 后清孤立缓存，60s 查缺失或到期规则。更新间隔设为禁用可停，判断未依赖规则启用状态。|
|rule_apply.rs:18,218–222|配置变化后 500ms 防抖，按需重启运行中的内核，无独立定时轮询。|
|state.rs:12,56,2067,2186|内核自动选点状态按请求限频 2s。看门狗 2s，意外退出最多 10 分钟 3 次，主动停止不拉起。|
|conn_journal.rs:17–37,61–77,149–173|运行中连接 WS 可见且有需求 100ms，重负载 250/1000ms，后台 1s，HTTP 回退 350ms，Xray 指标 1s。停核停止采集。|
|log_listener.rs:28–29,53–82|mihomo 日志订阅，空闲 1s、断线 2s 重连。换核或停核停止订阅。|
|smart_switch.rs:35–45,393–434,698–719,1491,1729–1735|启动 10s，空闲 5s，运行 20s，漂移及池复查通常 600s。关闭智能选择停主出口检测，规则池另行维护，移除池路由或停核。|
|chain_selection.rs:20,97–101,288–364,425；runtime.rs:856–857|5s 检查条件或唤醒，自动池常规 300s。关闭 monitor 只停定时检测，连续失败和手动选优可绕过间隔。改手动池或退出链。|
|src/hooks/useVisibleInterval.ts:55；以下前端行号相对 src/|隐藏暂停，卸载页面停止，单个 hook 防重入。TopNav.tsx:85 每 3s，DashboardPage.tsx:453–511 每 1s，NodesPage.tsx:358 每 3s，LogsPage.tsx:165–180 每 1.2s，SettingsPage.tsx:370–395 内核相关页每 2s，进入内核页触发更新检查。ChainPage.tsx:1655–1658 每 3s 单独读链状态。|
|pages/ConnectionsPage.tsx:71、RequestsPage.tsx:98、FailuresPage.tsx:129、components/TrafficStatsModal.tsx:54|实时 1.5s，历史和失败 2.5s，统计弹窗 1s，切页或关闭停止。|
|ui/simple/SimpleConnectPage.tsx:167、SimpleTrafficPage.tsx:44、SimpleTrafficSpark.tsx:210|简洁模式连接 1s，流量 1.5s，曲线链接 2s。离开对应视图停止。|

## 疑似待实机

- TopNav 与首页、节点、日志、部分设置页都读 `getProxyStatus`，`src/api.ts:787` 每次 invoke。存在重复请求。需按页面测 IPC 次数和锁等待，再决定是否合并，避免切换时读旧状态。`DashboardPage.tsx:491–511` 仅首次进入触发出口查询，状态轮询不持续查 IP。
- `runtime.rs:856–857` 用零下载和连接时长推断失败。需对照实际失败日志、链切换时间与正常短连接。`chain_selection/health.rs:80–85` 双目标通过仍不保证 linux.do，需用户用相同落地对比前置、站点响应及回滚。跨进程冷却仅验证文件复读。
- `src/App.css:3130,3844,5017` 等静态搜索未直接匹配的旧流量、规则、DNS 样式仍保留，需配合动态类和弹窗 CSS 覆盖确认。`src/pages/ChainPage.tsx:1841–1859` 以常见协议名后缀识别成员名，特殊命名和多跳超长文本需对照真实界面。浏览器只覆盖模拟数据。
