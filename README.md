# LinuxDo Desktop (macOS)

A minimal Tauri 2 + Rust desktop wrapper for five community sites in native
WebViews: [LinuxDo](https://linux.do/), 稀土掘金 (juejin.cn), V2EX,
NodeSeek and SegmentFault 思否. The floating toolbar is anchored to the
**bottom edge** with **返回**, **前进**, **刷新**, and a **选择站点** dropdown
for switching between sites, so the sites' own top navigation bars stay
visible and clickable. Open a site from the dropdown to add it to the tab strip
at the bottom left. Click an open tab to return to its page. Tabs show the sites
visited in the current session. The current URL
appears at the bottom center in a read-only address field; focus it (or
press `Cmd+L`) to select and copy the full URL. It updates on page
navigation and SPA history changes without a polling timer. Navigation
controls sit at the bottom right. Menu items **站点** also switch sites with
`Cmd+1`..`Cmd+5`.

By default, startup loads only the last active site. Each additional site gets its own
WebView on first visit and stays alive for the whole session. Switching sites reveals the other window and hides the
current one — new windows are born with the visible window's position and
size, so nothing jumps — and each site keeps its scroll position,
back/forward history and login state; cookies are shared through the
persistent data store either way. The last active site, toolbar visibility,
the last URL per site and independent vertical positions for recently visited pages are remembered across launches
(`~/Library/Application Support/<identifier>/settings.json`), so the app
and every site reopen where reading stopped.

Links that would open a new window (`target=_blank`, `window.open`) never
spawn an app window: URLs on the five supported sites stay in the app (a
juejin.cn post opens in the app window; a link to another supported site
switches windows and loads there), while any other site goes to the system
browser. Top-level navigations to other sites (articles, OAuth login
redirects) still load in the app. The toolbar browser button and
**在浏览器中打开当前页面** (`Cmd+Shift+E`) open the current page in the system browser.
Cross-site links open their exact destination, including home pages.

Standard macOS menu shortcuts are wired up: `Cmd+R` 刷新, `Cmd+[` / `Cmd+]`
返回/前进, `Cmd+L` 聚焦地址栏, `Cmd+Shift+B` 切换浮动工具栏,
`Cmd+Shift+E` 在浏览器中打开, plus the usual Edit menu (`Cmd+C/X/V/A/Z`)
and App menu items. `Cmd +/-/0` (and Ctrl+mouse wheel) zoom the page.

底部站点选择器旁和菜单栏的 **显示 → 主题** 都可以切换**跟随系统**、
**浅色模式**和**深色模式**。应用会记住选择。跟随系统时，如果当前站点
启用了自己的深色配色，窗口边框、滚动条和工具栏也会变暗。

底部地址栏和导航工具栏使用半透明磨砂背景，随浅色和深色模式调整。窗口背景保持不透明，帖子正文使用站点配色。
在 **显示 → 紧凑工具栏** 中可以收起地址栏，按 `⌘L` 临时展开并选中网址，按 Esc 或点击页面后收起。

用 **稍后读 → 保存当前页面**（`⌘⇧D`）保存跨站帖子，页面会短暂显示保存提示。用 `⌘⇧L` 打开稍后读，可搜索标题、筛选阅读状态、手动标记或移除条目。列表保存在应用数据目录的 `reading-list.json`。

在 **站点 → 站点设置**（macOS 上按 `⌘,`）可添加、编辑和移除自定义站点。填写名称与完整的 HTTPS 首页地址后保存，菜单和底部选择器会立即更新。出于安全考虑，自定义站点只接受 HTTPS 地址：HTTP 页面可被中间人篡改，而工具栏会向该来源开放导航、切站和主题等应用命令。自定义站点按协议、主机和端口匹配，建议填写网站跳转完成后的首页地址。

在同一个设置窗口启用 **预加载** 并勾选常用站点。下次启动时，应用会先显示上次访问的站点，再逐个打开勾选站点的后台 WebView。首次切换可以复用已经打开的页面。预加载默认关闭，启用后会增加启动后的内存和网络用量。

设置中的 **后台保活窗口** 可限制隐藏 WebView 数量（不含当前站点），默认 0 表示不限制。切站时优先休眠最久未用的隐藏窗口，标签仍保留；重新打开会恢复页面和阅读位置，但不会保留已休眠窗口的前进/后退历史。设置页也可用 **恢复上一版并重启** 回滚到最近一次保存前的配置，恢复过程会先校验备份并阻止旧写入覆盖它。

内置站点也可以点「移除」再保存。移除当前站点后，应用会切换到列表中的第一个剩余站点。被移除的内置站点会保留在列表中并标记为「已移除」，点「恢复」后再保存即可找回。请至少保留一个站点。

页面加载超时时可通过 **显示 → 刷新页面** 或 **打开当前站点首页** 恢复，也可以从 **站点** 菜单换到其他站点。阅读位置保存异常时，页面会显示提示，可通过 **显示 → 打开数据目录** 找到设置文件。

## macOS 导航回归检查

1. 在 LinuxDo 列表滚动几屏，再点进帖子。用底部返回键回到原列表，确认列表位置，随后用前进键重新打开同一篇帖子。用 `⌘[` 和 `⌘]` 重复。
2. 在掘金列表点开通常另开窗口的帖子，确认帖子在当前站点窗口打开。依次后退、前进，确认返回原列表并重新进入同一篇帖子。
3. 在长帖中滚动后立即按 `⌘Q`，然后重开。确认恢复到同一网址和最新滚动位置。切换到已访问的其他站点再切回，确认当前会话的页面和历史仍可使用。
4. 打开稍后读，保存一篇帖子两次，确认只有一条记录。标记已读后退出并重开，确认状态仍然正确。
5. 在站点内打开帖子，点击底部「在浏览器中打开」。确认系统浏览器打开该帖，应用仍停在原帖，后退一次仍返回原列表。
6. 让目标站点停在一篇帖子，再从另一站点打开指向目标站首页的链接。确认落在目标站首页。另选一个停在帖子上的站点，用底部标签切换，确认回到原帖。
7. 构造「旧帖 → 列表 → 新帖」的 SPA 历史，在新帖加载完成后立即后退。每次只退一个相邻历史项，不能越过列表；随后前进也只能前进一项。
8. 在站点设置中一次移除全部旧站点并新增一个自定义站点。确认新站点窗口正常显示且应用不退出；再模拟窗口创建失败，确认旧配置和旧窗口仍保留。
9. 从 A 切到 B 后，让隐藏的 A 定时跳转到受支持站点 C，确认前台仍停在 B。在 A 中嵌入 C 的 iframe，确认不会触发切站。预加载站点发生跨站重定向时，原标签也不能显示成另一站点。
10. 打开第三方链接或 OAuth 页面，确认页面全局对象中不存在站点清单和阅读恢复 URL。返回受支持站点后，站点选择器和标签数据应恢复。
11. 从稍后读显式打开一个曾保存滚动位置的页面，不滚动直接退出。再次启动时应从本次实际顶部位置恢复，不能复活更早的 offset。

Windows 和 Linux 构建也可用相同的站点、导航和稍后读流程做桌面检查。使用应用菜单中的快捷键和退出命令。PR 会在 macOS、Windows 和 Linux 运行自动检查。

macOS 还可运行真实 WKWebView 集成测试（本地站点、无公网依赖）：

```bash
cargo run --manifest-path integration-tests/Cargo.toml --locked
```

测试覆盖 SPA 相邻历史项、iframe、前后台导航、第三方页面、预加载和新窗口路由，详见 `integration-tests/README.md`。

macOS 使用一份带主框架导航过滤的 Wry 本地补丁，防止 iframe 触发顶层切站；补丁范围和移除条件见 `src-tauri/vendor/wry-0.57.3/MYLINDO-PATCH.md`。

### 启动与后台内存测量

1. 关闭预加载后用 `MYLINDO_STARTUP_TIMING=1 npm run dev` 启动。记录首窗显示、首个站点工具栏就绪、首个页面加载完成的耗时，以及应用 PID。此时冷启动的站点 WebView 数应为 1。开启预加载后可重复测量，再比较首次切换的耗时。
2. 固定五个站点各自打开的网址和登录状态。分别在只打开首站、依次打开全部五站、全部打开后切到其他应用并等待 10 分钟时采集一次。前两次等页面加载完成再测，第三次在切回 LinuxDo 之前取样。
3. 在活动监视器的「内存」页记录应用及能归属到该应用的 WebKit 进程。可对已确认的 PID 用 `footprint --noCategories -p <应用 PID> -p <WebKit PID>` 采样，多个 WebKit 进程分别加一个 `-p`。比较前后版本时保持页面、网络和后台等待时间一致。归属不明确的 WebKit 进程单独记录。
4. 切回应用后测试后退和前进，再正常退出重开确认阅读位置。记录切换前后的 WebView 数、内存和导航结果。

阅读位置和偏好会在后台把约一秒内的更新合并写入设置文件。写入暂时失败时，应用会自动重试。从应用菜单退出或按 `⌘Q` 时，应用还会向已打开的站点采集当前阅读位置，再写入最新状态。若 `settings.json` 无法读取或解析，应用会在本次会话使用默认设置并保留原文件，修复文件后可重启恢复保存。

同一应用数据目录只允许一个 LinuxDo 实例运行。开发版与已安装版本共用该目录时，请先退出正在运行的版本。

## Prerequisites

- macOS 11+
- Xcode Command Line Tools (`xcode-select --install`)
- Rust 1.92+ (`rustup` recommended)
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
