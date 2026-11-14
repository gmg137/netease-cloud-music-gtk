
## 项目记忆（2026-11-11 整理）

- 构建：`meson setup build-local --prefix=$HOME/.local && ninja -C build-local && ninja -C build-local install`；运行 `~/.local/bin/netease-cloud-music-gtk4`。
- 非交互 shell 里 `cargo` 不在 `PATH`（只在 `~/.cargo/bin`）→ `ninja` 会在生成步报 `build-aux/cargo.sh: cargo: not found`；用 `PATH=$HOME/.cargo/bin:$PATH ninja -C build-local`。本机实测 2026-11-15 全量增量构建 8.99s 通过。
- `config.rs` 由 meson 从 `config.rs.in` 生成 → 直接 `cargo build` 报 "file not found for module config"。
- gresource 从 PKGDATADIR 读 → 改 `.ui` 必须 install 到前缀才生效。
- `adw::Window` 不支持 `set_titlebar` → 标题栏用 `adw::ToolbarView::add_top_bar`。
- 网络/代理判据走全局 `AGENTS.md` 硬性规则 1，本仓不复述。
- 细节**不放这里**：eapi/易盾/出口限流/网页登录/PR 状态全部见 `.pi/memory/MEMORY.md`（2026-11-13 已把重复的 notes-eapi.md 并入该文件）。

