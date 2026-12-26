//! 供独立 ADE 外壳复用的薄 UI 基础导出层。
//!
//! Phase 0 先保留最小骨架；Phase 2 迁出 `view/agent` 时按需在此 re-export
//! `field`、`icons`、`view::controls` 等无状态组件，避免在 `winc-ade-app` 中复制实现。
