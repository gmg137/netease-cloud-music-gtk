# netease-cloud-music-gtk（GTK4 网易云客户端，本机工作区）

- 构建/运行：`meson setup build-local --prefix=$HOME/.local && ninja -C build-local && ninja -C build-local install`，跑 `~/.local/bin/netease-cloud-music-gtk4`。
- 非交互 shell 里 `cargo` 不在 `PATH`（只在 `~/.cargo/bin`）→ `ninja` 在生成步报 `build-aux/cargo.sh: cargo: not found`；用 `PATH=$HOME/.cargo/bin:$PATH ninja -C build-local`。本机实测 2026-11-15 全量增量构建 8.99s 通过。
- 构建三坑（`config.rs` 由 meson 生成、改 `.ui` 必须 install 才生效、`adw::Window` 不支持 `set_titlebar`）与 eapi/易盾/出口限流/网页登录/PR 状态**全部见 `.pi/memory/MEMORY.md`**，本文件不复述。
- 网络/代理判据走全局 `~/.pi/agent/AGENTS.md` 硬性规则 1。
