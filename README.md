# LinuxDo Desktop (macOS)

A minimal Tauri 2 + Rust desktop wrapper for five community sites in native
WebViews: [LinuxDo](https://linux.do/), 稀土掘金 (juejin.cn), V2EX,
NodeSeek and SegmentFault 思否. The floating toolbar is anchored to the
**bottom edge** with **返回**, **前进**, **刷新**, and a **选择站点** dropdown
for switching between sites, so the sites' own top navigation bars stay
visible and clickable. The dropdown shows the current site. The current URL
appears at the bottom center in a read-only address field; focus it (or
press `Cmd+L`) to select and copy the full URL. It updates on page
navigation and SPA history changes without a polling timer. Navigation
controls sit at the bottom right. Menu items **站点** also switch sites with
`Cmd+1`..`Cmd+5`.

Startup loads only the last active site. Each additional site gets its own
WebView on first visit and stays alive for the whole session. Switching sites reveals the other window and hides the
current one — new windows are born with the visible window's position and
size, so nothing jumps — and each site keeps its scroll position,
back/forward history and login state; cookies are shared through the
persistent data store either way. The last active site, toolbar visibility
and the last URL and vertical scroll position per site are remembered across launches
(`~/Library/Application Support/<identifier>/settings.json`), so the app
and every site reopen where reading stopped.

Links that would open a new window (`target=_blank`, `window.open`) never
spawn an app window: URLs on the five supported sites stay in the app (a
juejin.cn post opens in the app window; a link to another supported site
switches windows and loads there), while any other site goes to the system
browser. Top-level navigations to other sites (articles, OAuth login
redirects) still load in the app, and **在浏览器中打开当前页面**
(`Cmd+Shift+E`) always hands the current page to the system browser.

Standard macOS menu shortcuts are wired up: `Cmd+R` 刷新, `Cmd+[` / `Cmd+]`
返回/前进, `Cmd+L` 聚焦地址栏, `Cmd+Shift+B` 切换浮动工具栏,
`Cmd+Shift+E` 在浏览器中打开, plus the usual Edit menu (`Cmd+C/X/V/A/Z`)
and App menu items. `Cmd +/-/0` (and Ctrl+mouse wheel) zoom the page.

底部站点选择器旁和菜单栏的 **显示 → 主题** 都可以切换**跟随系统**、
**浅色模式**和**深色模式**。应用会记住选择。跟随系统时，如果当前站点
启用了自己的深色配色，窗口边框、滚动条和工具栏也会变暗。

底部地址栏和导航工具栏使用半透明磨砂背景，随浅色和深色模式调整。窗口背景保持不透明，帖子正文使用站点配色。
在 **显示 → 紧凑工具栏** 中可以收起地址栏，按 `⌘L` 临时展开并选中网址，按 Esc 或点击页面后收起。

用 **稍后读 → 保存当前页面**（`⌘⇧D`）保存跨站帖子，用 `⌘⇧L` 打开稍后读。可搜索标题，筛选已读或未读，也可以手动标记或移除条目。列表保存在应用数据目录的 `reading-list.json`。

## macOS 导航回归检查

1. 在 LinuxDo 列表滚动几屏，再点进帖子。用底部返回键回到原列表，确认列表位置，随后用前进键重新打开同一篇帖子。用 `⌘[` 和 `⌘]` 重复。
2. 在掘金列表点开通常另开窗口的帖子，确认帖子在当前站点窗口打开。依次后退、前进，确认返回原列表并重新进入同一篇帖子。
3. 在长帖中滚动后立即按 `⌘Q`，然后重开。确认恢复到同一网址和最新滚动位置。切换到已访问的其他站点再切回，确认当前会话的页面和历史仍可使用。

### 启动与后台内存测量

1. 用 `MYLINDO_STARTUP_TIMING=1 npm run dev` 启动。记录首窗显示、首个站点工具栏就绪、首个页面加载完成的耗时，以及应用 PID。冷启动的站点 WebView 数应为 1。
2. 固定五个站点各自打开的网址和登录状态。分别在只打开首站、依次打开全部五站、全部打开后切到其他应用并等待 10 分钟时采集一次。前两次等页面加载完成再测，第三次在切回 LinuxDo 之前取样。
3. 在活动监视器的「内存」页记录应用及能归属到该应用的 WebKit 进程。可对已确认的 PID 用 `footprint --noCategories -p <应用 PID> -p <WebKit PID>` 采样，多个 WebKit 进程分别加一个 `-p`。比较前后版本时保持页面、网络和后台等待时间一致。归属不明确的 WebKit 进程单独记录。
4. 切回应用后测试后退和前进，再正常退出重开确认阅读位置。记录切换前后的 WebView 数、内存和导航结果。

阅读位置和偏好会在后台把约一秒内的更新合并写入设置文件。从应用菜单退出或按 `⌘Q` 时，应用还会向已打开的站点采集当前阅读位置，再写入最新状态。若 `settings.json` 无法读取或解析，应用会在本次会话使用默认设置并保留原文件，修复文件后可重启恢复保存。

同一应用数据目录只允许一个 LinuxDo 实例运行。开发版与已安装版本共用该目录时，请先退出正在运行的版本。

## Prerequisites

- macOS 11+
- Xcode Command Line Tools (`xcode-select --install`)
- Rust 1.90+ (`rustup` recommended)
- Node.js 18+

## Run in development

```bash
npm install
npm run dev
```

## Build an unsigned app or DMG

```bash
npm run build:app
npm run build:dmg
```

Artifacts are under `src-tauri/target/release/bundle/`.

Site windows are created in `src-tauri/src/lib.rs` and load the injected
toolbar from `src-tauri/src/site_toolbar.js`. Run `npm test` to check toolbar
navigation and reading-position reporting with simulated page events.

## Release signing and notarization

For distribution outside the App Store, use an Apple Developer `Developer ID Application` certificate and set:

```bash
export APPLE_SIGNING_IDENTITY="Developer ID Application: Your Name (TEAMID)"
export APPLE_ID="you@example.com"
export APPLE_PASSWORD="app-specific-password"
export APPLE_TEAM_ID="TEAMID"
npm run build:dmg
```

Alternatively use App Store Connect API credentials (`APPLE_API_KEY`, `APPLE_API_ISSUER`, `APPLE_API_KEY_PATH`).

Before publishing, change `identifier` in `src-tauri/tauri.conf.json` to a reverse-DNS identifier you control, such as `com.yourcompany.linuxdo`.
