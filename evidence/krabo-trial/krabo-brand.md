# Krabo macOS 试用构建证据（`krabo-brand`）

- 分支：`krabo-brand`
- 基线 SHA：`e193b548584f9d20990131913904269799e612b2`
- 范围：仅 `xtask/`、`xtask/assets/krabo/icon.svg`、`crates/winc-ade-app/src/lib.rs` 及本证据目录；未改 Pet、未改共享默认应用行为、未改正式 `winc.app` 打包逻辑。

## 打包与生成命令

```text
# 独立生成 Krabo 全尺寸 ICNS（无需 release 编译）
cargo xtask krabo-icon evidence/krabo-trial/krabo.icns

# 联合构建树上打包独立 Krabo.app（复用 release 编译的 winc-ade 与 winc-pty）
cargo xtask krabo-app
# 或复用已有 release 产物：
cargo xtask krabo-app --no-build

# 打包独立 DMG（默认输出 target/release/krabo-<version>-<arch>.dmg）
cargo xtask krabo-dmg
# 或复用已签名 Krabo.app：
cargo xtask krabo-dmg --app target/release/bundle-krabo/Krabo.app --output target/release/krabo-trial.dmg
```

正式构建 `cargo xtask app` / `cargo xtask dmg` 保持输出 `target/release/bundle/winc.app`、`com.deeix.winc`、`Winc`、`winc-ade`、`winc.icns`，行为不变。

## 产物设计

- 应用包路径：`target/release/bundle-krabo/Krabo.app`（与正式 `bundle/` 隔离，不互相删除）
- 主程序：`Krabo.app/Contents/MacOS/krabo`（复用 `winc-ade` 编译产物）
- 辅助进程：`Krabo.app/Contents/MacOS/winc-pty`（同目录保留）
- 显示名：`CFBundleDisplayName = Krabo`、`CFBundleName = Krabo`；运行 `krabo` 时 ADE 窗口标题为 `Krabo`、单实例锁/管道前缀为 `krabo`（避免与运行中 `winc-ade` 冲突），原配置路径与后台模块保留
- Bundle ID：`com.deeix.krabo.trial`
- 图标源：`xtask/assets/krabo/icon.svg`（依据 `target/design/reference-01.png` 下方左侧珊瑚红底 `#FD5541`、深蓝圆角尖括号与双胶囊眼 `#060D30` 重绘的对称矢量，920×920 底板居中于 1024×1024，`rx=221`）
- 图标产物：`evidence/krabo-trial/krabo.icns`（117,269 bytes，不含 `Assets.car`/`CFBundleIconName`，避免 macOS 26+ 回退到 Winc 图标）
- 隔离项：跳过 `Sparkle.framework` 与 `SUFeedURL`/`SUPublicEDKey`；不声明 `winc://` URL Scheme；不导出 `com.deeix.winc.project`；文档类型全部降级为 `Alternate`；访达服务名改为 `Open in Krabo` / `在 Krabo 中打开` / `在 Krabo 中開啟`（保留 `NSMessage = openInWinc` 对应宿主 Objective-C 方法）

## 已完成验证

1. `cargo test -p winc-ade-app shell_options`：通过（2 passed, 0 failed）
   - `tests::shell_options_isolate_from_classic_winc`
   - `tests::shell_options_use_krabo_identity_only_for_krabo_executable`
2. `cargo test -p xtask`：通过（14 passed, 0 failed, 1 ignored: `vim::tests::recordings_are_up_to_date`）
   - `dmg::tests::winc_profile_preserves_official_info_plist`
   - `dmg::tests::krabo_trial_profile_isolates_bundle_identity_and_associations`
   - `dmg::tests::krabo_svg_renders_with_macos_template_margins`
   - `dmg::tests::krabo_info_plist_passes_plutil_lint`
3. `cargo xtask krabo-icon evidence/krabo-trial/krabo.icns` + `iconutil --convert iconset` 校验全 10 尺寸（16@1x/2x、32@1x/2x、128@1x/2x、256@1x/2x、512@1x/2x）尺寸精确、四角透明（alpha=0）、1024px 底板包围盒 `x=[99..923] y=[99..923]`（825×825，对齐 macOS 824×824 模板）。
4. 与 `target/design/reference-01.png` 下方左侧比对：底板轮廓 IoU `0.9923`；居中对齐后深蓝图形 IoU `0.9471`。
5. `cargo xtask docs --check`：通过（4 篇架构文档与 `AGENTS.md` 均有效）。
6. `cargo xtask boundary --scope ade --strict --allow-cross-crate`：`PASS with review`（代码与打包资源为 `owned 1, adapter 0, shared 3`；仅 `evidence/krabo-trial/*` 因不在白名单计为 `cross`）。

## 待架构师联合构建验收项（磁盘仅剩 12Gi，未执行完整 release 编译）

- B1（待验）：在 `krabo-trial` 集成树执行 `cargo xtask krabo-app`，核对 `target/release/bundle-krabo/Krabo.app/Contents/MacOS/krabo`、`winc-pty`、Finder 显示名 `Krabo`、包内 `Contents/Resources/krabo.icns` 与正式 `winc.app` 并存不被覆盖。
- B2（待验）：对真实构建出的 `Krabo.app` 执行 `codesign --verify --deep --strict`、`plutil -lint`、`plutil -p` 与隔离启动检查（确认原实例与用户数据不受影响）。
