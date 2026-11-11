
## 项目记忆（2026-11-11 整理）

- 构建：`meson setup build-local --prefix=$HOME/.local && ninja -C build-local && ninja -C build-local install`；运行 `~/.local/bin/netease-cloud-music-gtk4`。
- `config.rs` 由 meson 从 `config.rs.in` 生成 → 直接 `cargo build` 报 "file not found for module config"。
- gresource 从 PKGDATADIR 读 → 改 `.ui` 必须 install 到前缀才生效。
- `adw::Window` 不支持 `set_titlebar` → 标题栏用 `adw::ToolbarView::add_top_bar`。
- 下结论前先按全局规则确认代理状态与 `ip route show default`，勿在未确认前判「某站不通 / 某出口异常」。
- 细节**不放这里**：eapi/易盾/限流/PR 状态见 `.pi/memory/notes-eapi.md`。

