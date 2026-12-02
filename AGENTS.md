# AGENTS.md - stow-cm

A gnu-stow-like config manager written in Rust. Single binary crate.

## Build & Test Commands

```bash
just              # Build release binary + shell completions/man pages
just test         # cargo test
just ci           # check + test + fmt-check + clippy (full CI pipeline)
just lint         # cargo clippy --all-features
just fmt          # cargo fmt --all
just run          # cargo run --
just dev          # RUST_LOG=debug cargo run --   # with debug logging
just clean        # cargo clean + rm shell_help/
```

**Important**: `just build` runs `cargo build --release` with `SHELL_HELP_DIR=shell_help` to generate shell completions and man pages into `shell_help/`. This directory is gitignored.

## Rust Toolchain

- **Edition**: 2024 (very recent; some Rust features may be unstable)
- **Channel**: stable
- **Cross-compilation**: Uses `cross` for musl target (`x86_64-unknown-linux-musl`)

## Clippy Strictness

`Cargo.toml` enables `pedantic` lint with many `deny` rules including:
- `unwrap_used = "deny"`
- `expect_used = "deny"`
- `todo = "deny"`
- `panic = "deny"`

Exceptions in `clippy.toml`: `allow-unwrap-in-tests` and `allow-expect-in-tests` are enabled.

## Architecture

- **Entry point**: `src/main.rs` - async main using tokio
- **CLI**: `src/cli.rs` - clap derive, commands: `install`, `remove`, `reload`, `clean`, `encrypt`, `decrypt`
- **Command dispatch**: `src/command/` - maps CLI commands to implementation
  - `mod.rs` — 模块入口，re-export 所有公开命令 + 公共 helper（`pack_envs`, `resolve_track_file`, `reload`）
  - `install.rs` — `install()` + `install_link()`
  - `remove.rs` — `remove()` + `remove_link()`
  - `clean.rs` — `clean()` + `clean_link()`
  - `crypto.rs` — `encrypt()` + `decrypt()` + `crypto_process()`
  - 新增命令（`status`, `adopt`, `list`, `init`, `doctor`, `export` 等）按此模式各放独立文件，在 `mod.rs` 中声明 `mod xyz;` 并 `pub use`
- **Execution**: `src/executor.rs` - parallel execution of pack operations
- **Key modules**: `config`, `crypto`, `symlink`, `track_file`, `util`
- **功能规划**: `.omo/stow-cm-feature-roadmap.md`

## Config File Locations

- **Global config**: `$XDG_CONFIG_HOME/stow-cm/config.toml`
- **Pack config**: `{pack_dir}/stow-cm.toml` (NOT `pack_dir/pack_sub_path/stow-cm.toml`)

## CI/Release

- **CI** (push to main, PRs): `cargo check` → `cargo test` → `cargo fmt --all -- --check` → `cargo clippy --all-features`
- **Release**: Tag `*.*.*` triggers `release.yml` - builds linux-musl + macOS binaries via `cross`
- **Nightly**: `workflow_dispatch` on `nightly.yml` - bumps version with date+commit and creates prerelease

## 发版规则

1. 确认 `just ci` 全绿（远端 CI 还会额外跑 `cargo audit`）
2. 同步改版本号，`Cargo.toml` 与 `aur/PKGBUILD` 必须一致：
   - `Cargo.toml` 的 `version`
   - `aur/PKGBUILD` 的 `pkgver`（不带 `v` 前缀，`pkgrel` 复位为 `1`）
3. 重新生成 AUR 元数据：`just aur-srcinfo`（即 `cd aur && makepkg --printsrcinfo > .SRCINFO`）
4. 提交：`chore: 发布 vX.Y.Z`
5. 打 tag 并推送，tag 必须带 `v` 前缀且与 `Cargo.toml` 一致：

   ```bash
   git tag vX.Y.Z && git push origin vX.Y.Z
   ```

## Build-Time Code Generation

`build.rs` generates shell completions (bash, zsh, fish) and man pages via clap_complete and clap_mangen. The `SHELL_HELP_DIR` env var controls output directory. This runs automatically during `cargo build`.

## Musl Allocator

For `target_env = "musl"` builds, `main.rs` configures `mimalloc` as the global allocator due to performance concerns with musl's default allocator.
