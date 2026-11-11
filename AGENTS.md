
## 项目记忆（2026-11-11 整理）

- 仓库：上游 gmg137/netease-cloud-music-gtk v2.5.4（Rust + GTK4/libadwaita，meson 驱动 cargo）；API 库是独立仓库 `~/netease-cloud-music-api`（app 侧别名 `ncm-api`，tag 2.2.2）。
- 构建：`meson setup build-local --prefix=$HOME/.local && ninja -C build-local && ninja -C build-local install`；运行 `~/.local/bin/netease-cloud-music-gtk4`。
- `config.rs` 由 meson 从 `config.rs.in` 生成 → 直接 `cargo build` 报 "file not found for module config"。
- gresource 从 PKGDATADIR 读 → 改 `.ui` 必须 install 到前缀才生效。
- Ubuntu 26.04 dev 包：libgtk-4-dev libadwaita-1-dev libgstreamer*（含 plugins-bad，会拖进 opencv/vtk ~930MB）libwebkitgtk-6.0-dev。
- 短信登录：`/weapi/w/login/cellphone` 恒返 `-462 verifyType:40`（网易易盾人机验证，第三方无法完成）；`/weapi/sms/captcha/sent` 本身正常（格式错 400、频率 405，被 app 误显示成「获取验证码失败」）。
- 穿戴端网关 `interface3.music.163.com` 的 `/eapi/sms/captcha/sent`（secrete=music_middleuser_andrwarelogin）与 `/eapi/login/cellphone` 不做易盾拦截，错码返 `503 验证码错误` → 短信登录走穿戴端 eapi。
- eapi 实现：`/api/xxx` → `/eapi/xxx`；AES-128-ECB key `e82ckenh8dichen8`，md5 用原始 `/api/` 路径；payload 含 header（os=andrwear、appver 2.9.105、versioncode 29105、mobilename Z9、brand XTC、channel xtc-store、deviceId、requestId、MUSIC_U）+ `e_r:"true"`。
- eapi 请求头：watch UA、`cmpageid: WatchMergePlayerActivity`、`mconfig-info`、Cookie（同 header 设备项）；响应是原始二进制密文，用 `Crypto::eapi_res_decrypt_body` 解；deviceId 会话内固定。
- 出口限流判据：网易按出口 IP 限流，用无效号码 `1234` 探针 —— 400「手机号码不符合规范」=出口正常，406「操作频繁」=该出口被限流；限流有窗口，数小时后自动恢复（不是永久拉黑）。
- 校园网有线口（eno1）发码/登录正常；华为 USB 共享口曾被限流 → 网易云流量必须走校园出口。
- 网易云走校园口配置：Bettbox/mihomo 加 `{name:"cernet-eno1", type:direct, "interface-name":"eno1"}` + 规则 `DOMAIN-SUFFIX,music.163.com` / `163.com` / `music.126.net` → cernet-eno1；app GSettings `proxy-address` 必须设 `http://127.0.0.1:7890`（空=直连走默认路由=可能被限流的出口）。
- 配置落点与验证：固化源 `~/.local/share/com.appshub.bettbox/scripts/*.js`，副本 `~/bettbox-scripts/bettbox-cernet-direct.js`；mihomo `/connections` 应见 `interface3.music.163.com chain=['cernet-eno1']`。
- 内嵌网页登录（分支 fix/sms-captcha-login）：官方登录页 `https://music.163.com/login?targetUrl=%2F`；登录框 `.lg{width:536px}` 固定宽 → 窗口 ≥600（现默认 700x820 + 0.5~2.0 缩放）。
- `adw::Window` 不支持 `set_titlebar` → 标题栏用 `adw::ToolbarView::add_top_bar`。
- WebKitGTK 6（crate `webkit6` ~0.6，feature `v2_42`，须与 glib/gtk 对齐）：cookie 在 NetworkSession（`WebViewExt::network_session(&view)` → `.cookie_manager()`，读取用 `all_cookies_future()`）；`soup3::Cookie::name()/value()` 返 `Option<GString>`。
- meson 侧新增 `webview` 选项（feature/auto）+ `build-aux/cargo.sh` 第 6 参数传 `--features webview`；无 webview 时退化为「浏览器打开 + 粘贴 cookie」。
- cookie 落点 `~/.local/share/netease-cloud-music-gtk4/cookies.json`：cookie_store 序列化的 **list**，每项 `{"raw_cookie":"NAME=VALUE","path","domain","expires"}`；写入后重启 app 自动登录。
- 本地开发资产在 `.dev/`（已写入 `.git/info/exclude`）：`probe/`（Rust 探测工具）、`probe/scripts/`（含 watch_eapi_probe.py）、`pr/`（PR 正文源）、`README.md`。
- PR 状态：上游 api #21 已合并（merge bcf36ff，未出 tag）；app #423 依赖已指向 `ncm-api = { git = "...", rev = "bcf36ff3..." }`，MERGEABLE；待办 = 上游出 tag 后换回 `tag = "..."` 并删 chore 提交、等 #423 合并。
- 下结论前先按全局规则确认代理状态与 `ip route show default`，勿在未确认前判「某站不通 / 某出口异常」。
