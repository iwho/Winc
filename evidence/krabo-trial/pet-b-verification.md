# Krabo Pet（B 款）实现与 P1/P2 验收记录

- 基线 SHA：`e193b548584f9d20990131913904269799e612b2`
- 分支：`krabo-pet`（隔离工作树，未合入、未推送、未修改主树）
- 变更范围：仅 `crates/winc-app/src/view/agent/assets/crab-cartoon.png`、`crates/winc-app/src/view/agent/pet.rs` 及本证据目录 `evidence/krabo-trial/`
- 保留不变：`crates/winc-app/src/app/agent/pet.rs`（含 165 行 `pet_activity` 与 262 行状态机测试 `pet_keeps_waiting_indicator_steady_until_activity_changes`、`pet_holds_sleep_pose_and_plays_wake_once`）

## 1. 图集生成依据

- 来源：`target/design/pet-motion-v2.html` 的 `draw(i, f)`（`node` `vm` 上下文原样执行，`fade = { value: 'full' }`，导出 `style=""` 的原色透明 SVG，无 `opacity`、无 `filter`，避免与运行时重复降色）。
- 导出规格：8×8 网格、每格 88×88 px、总尺寸 704×704 px RGBA 透明 PNG，替换 `crates/winc-app/src/view/agent/assets/crab-cartoon.png`（由 233 KB 降至 72 KB，对应 `view/agent/pet.rs:28` 的 `include_bytes!`）。
- 渲染器校验：同时使用本地 `rsvg-convert -w 704 -h 704` 与 Google Chrome Headless（`--default-background-color=00000000 --force-device-scale-factor=1 --window-size=704,704`）光栅化对比：
  - 像素通道平均绝对差（raw MAD）：`0.786 / 255`；预乘最大通道差均值：`0.810 / 255`；48 帧 alpha 总面积最大差异：`0.239%`。
  - 选用 `rsvg-convert` 产物：`#ff5742` 保持精确 `(255, 87, 66, 255)`，无 Chrome/Skia 叠色舍入产生的 `#ff5641`（1355 px）及 `alpha=1` 边缘杂点（`(255,0,0,1)`），且体积更小、可确定性复现。
- `SOURCE_FRAMES` 逆映射表（`view/agent/pet.rs:8`，`*` 表示未索引空列，按行内前一个已映射帧填充以填满 8×8 图块）：

| 姿态 | `SOURCE_FRAMES[i]` | 列 `0..7` → 源帧 `f` |
| --- | --- | --- |
| 0 空闲 | `[0, 1, 2, 3, 4, 7]` | `0→0, 1→1, 2→2, 3→3, 4→4, 5→4*, 6→4*, 7→5` |
| 1 思考 | `[0, 1, 3, 6, 5, 7]` | `0→0, 1→1, 2→1*, 3→2, 4→2*, 5→4, 6→3, 7→5` |
| 2 工作 | `[0, 1, 3, 4, 5, 7]` | `0→0, 1→1, 2→1*, 3→2, 4→3, 5→4, 6→4*, 7→5` |
| 3 等待 | `[0, 1, 2, 3, 5, 6]` | `0→0, 1→1, 2→2, 3→3, 4→3*, 5→4, 6→5, 7→5*` |
| 4 成功 | `[0, 1, 2, 3, 5, 7]` | `0→0, 1→1, 2→2, 3→3, 4→3*, 5→4, 6→4*, 7→5` |
| 5 失败 | `[0, 1, 3, 4, 5, 7]` | `0→0, 1→1, 2→1*, 3→2, 4→3, 5→4, 6→4*, 7→5` |
| 6 睡眠 | `[0, 1, 3, 5, 6, 7]` | `0→0, 1→1, 2→1*, 3→2, 4→2*, 5→3, 6→4, 7→5` |
| 7 唤醒 | `[0, 1, 2, 3, 4, 7]` | `0→0, 1→1, 2→2, 3→3, 4→4, 5→4*, 6→4*, 7→5` |

- 源图集原色确认：`crates/winc-app/src/view/agent/assets/crab-cartoon.png` 含原始 `#ff5742`（`(255, 87, 66, 255)`）且 `alpha_extrema = (0, 255)`，未预降色、未预降透明度。

## 2. 颜色公式与不透明度

`crates/winc-app/src/view/agent/pet.rs`：

- `const PET_OPACITY: f32 = 0.7;`（由 `0.55` 调整）
- `const PET_SATURATION: f32 = 0.85;`
- `tone_pixel` 按 Rec.709 亮度计算 `gray = 0.2126 * r + 0.7152 * g + 0.0722 * b`，`c' = round(gray + 0.85 * (c - gray)).clamp(0, 255)`，移除旧版 `* 85 / 500` 亮度压暗及 `grayscale(0.8)`；alpha 通道保持原值。

| 源色 | 源 RGB | `tone_pixel` 输出 | W3C `saturate(0.85)` | 亮度变化（Rec.709） |
| --- | --- | --- | --- | --- |
| `#ff5742` | `(255, 87, 66)` | `(235, 92, 74)` | `(235, 92, 74)` | `121.20 → 121.10` |
| `#ed4839` | `(237, 72, 57)` | `(217, 77, 64)` | `(217, 77, 64)` | `106.00 → 105.83` |
| `#cb352c` | `(203, 53, 44)` | `(185, 58, 50)` | `(185, 58, 50)` | `84.24 → 84.42` |
| `#081431` | `(8, 20, 49)` | `(10, 20, 45)` | `(10, 20, 45)` | `19.54 → 19.68` |
| `#ffae22` | `(255, 174, 34)` | `(244, 175, 56)` | `(244, 175, 56)` | `181.11 → 181.08` |
| `#44bde8` | `(68, 189, 232)` | `(83, 186, 222)` | `(83, 186, 222)` | `166.38 → 166.70` |
| `#475576` | `(71, 85, 118)` | `(73, 85, 113)` | `(73, 85, 113)` | `84.41 → 84.47` |
| `#ffffff` | `(255, 255, 255)` | `(255, 255, 255)` | `(255, 255, 255)` | `255.00 → 255.00` |

## 3. ADE 真实渲染入口追踪（P1）

结论：**`pet::draw` 已进入 ADE 主路径**，无缺失，无需扩大修改范围。

1. `crates/winc-ade-app/src/draw.rs:385-391`：在 `MainView::Session` 且 `state.mount_real_agent && state.selected_worktree.is_some()` 时写入 `out.agent_rect = Some(agent_body_rect(layout.main))`（`bot_modal` / `bot_sync_modal` 打开时在 533/539 行主动清空 `out.agent_rect = None`）。
2. `crates/winc-ade-app/src/lib.rs:4861,5161`：通过 `last_agent_rect` / `frame_meta` 透传给宿主。
3. `crates/winc-app/src/view.rs:238-286`：`app.shell.is_some()` 分支下调用 `app.shell_draw` → `app.refresh_shell_meta` → `app.apply_shell_layout`；在 `274-281` 行，若 `app.shell_meta.agent_rect` 为 `Some(agent_rect)`，设置 `panel.rects.body = agent_rect`、`panel.shown = true` 并调用 `agent::draw(app, frame)`。
4. `crates/winc-app/src/view/agent.rs:320-355`：`draw()` 调用 `draw_panel(..., Some(whole))`。
5. `crates/winc-app/src/view/agent.rs:392-397,477-483`：当 `area.h >= 110.0` 且 `whole.is_some()` 时，若 `app.agent_pet_enabled()` 为真则调用 `pet::draw(app, frame, panel, pane, layout.send)`，否则调用 `app.agent_pet.hide()`。
6. `crates/winc-app/src/view/agent/pet.rs`：`body.w >= SIZE && body.h >= SIZE`（`44.0`）时，以 `PET_OPACITY = 0.7` 缩放绘制 `88×88` 精灵帧。
7. 计时器：`crates/winc-app/src/app/agent.rs:2048` 的 `agent_timer_tick` 调用 `self.agent_pet_timer(now)`。

备注：非会话视图（`Delivery`/`Inbox`）、未挂载真实 Agent（`mount_real_agent == false` 或无 `selected_worktree`）及弹窗打开时 `agent_rect` 为 `None`，属设计行为而非缺失。

## 4. 透明边缘与视觉核对（P1）

- 证据图：`evidence/krabo-trial/pet-b-8x6-preview.png`（736×562 px，包含浅色 `#fffdf9/#f6f3ed` 与深色 `#253149/#0b1328` 两种背景、8 组×6 帧 44 px 运行时渲染、88 px 原色/新版/旧版/Waiting 第 3 帧对照）。
- 边缘实测：
  - 其余 7 组（Idle/Thinking/Working/Success/Error/Sleeping/Waking，共 42 帧）四边均保留 ≥2 px 透明边距（`border_alpha == 0`，已由单测锁定）。
  - **事实发现**：`Waiting`（pose 3）在原设计 `target/design/pet-motion-v2.html` 的 `draw(3, f)` `viewBox="0 0 88 88"` 内因 `x = ±2, angle = ±8°` 导致蟹钳触及/贴边裁剪（Chrome 与 `rsvg-convert` 一致）：
    - `f=0`（col 0）：左边缘 `x=0` 有 8 px 非透明（`y=35..42`）
    - `f=1`（col 1）：左边缘 `x=0` 有 1 px（`y=36`, `alpha=2`）
    - `f=2`（col 2）：四边全透明
    - `f=3`（col 3，审批等待静态保持帧）：右边缘 `x=87` 有 8 px 非透明（`y=35..42`）
    - `f=4`（col 5）：右边缘 `x=87` 有 1 px（`y=36`, `alpha=2`）
    - `f=5`（col 6）：四边全透明
  - 按“忠实依据 `draw(i,f)` 导出”要求，未擅自缩放/改写设计坐标；如需完全留边，建议由设计侧微调 `viewBox` 或摆幅。

## 5. 测试实测（P2）

命令：

```text
cargo test -p winc-app pet -- --nocapture
```

结果：`test result: ok. 18 passed; 0 failed; 0 ignored; 0 measured; 807 filtered out; finished in 5.43s`（首次编译 2m 38s）。

关键通过项：

- `app::agent::pet::tests::pet_keeps_waiting_indicator_steady_until_activity_changes ... ok`
- `app::agent::pet::tests::pet_holds_sleep_pose_and_plays_wake_once ... ok`
- `app::agent::panel::tests::pet_anchors_to_composer_and_keeps_its_drag_position_when_reopened ... ok`（覆盖开关 `agent_show_pet`、输入框宽度变化、拖动、重开与贴边停靠）
- `app::agent::panel::tests::double_clicking_the_pet_opens_and_closes_the_plan_side_chat ... ok`
- `view::agent::pet::tests::pet_tone_matches_85_percent_saturation_at_original_brightness ... ok`
- `view::agent::pet::tests::pet_atlas_is_transparent_full_color_and_covers_all_source_frames ... ok`

边界检查与最终提交 SHA 见 `krabo-pet` 分支提交记录与本轮交付说明。
