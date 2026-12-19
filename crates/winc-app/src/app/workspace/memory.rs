//! 限制常驻文档正文：按标签最近使用顺序卸载超出上限的旧文件。
//!
//! 卸载只把普通文本文档换回尚未读取的标签，不关闭标签，也不动未保存修改。重新切回
//! 时沿用 `loading` 模块的后台读取流程，因此文件很大时界面仍然响应。

use super::*;

impl App {
    /// 把普通文本文档的常驻正文限制在 `editor.maxLoadedTabs` 以内。
    ///
    /// 当前标签以及每个分栏各自的活动标签受保护；只保存、无修改、无预览且能从磁盘
    /// 重新读取的正文才会成为候选。没有候选可卸载时允许暂时超过上限。
    pub(in crate::app) fn limit_loaded_tabs(&mut self) {
        let limit = self
            .config
            .max_loaded_tabs
            .unwrap_or(Config::MAX_LOADED_TABS)
            .max(1);
        let mut loaded = self.cacheable_documents();
        if loaded.len() <= limit {
            return;
        }

        let protected: HashSet<DocumentId> = (self.editor.active().map(|doc| doc.id))
            .into_iter()
            .chain(
                self.editor
                    .panes
                    .others
                    .iter()
                    .filter_map(|pane| pane.active),
            )
            .collect();
        let all: Vec<DocumentId> = (self.editor.documents.iter()).map(|doc| doc.id).collect();
        let recent = self.tab_access_order();
        let mut oldest: Vec<DocumentId> = (recent.into_iter().rev()).collect();
        let recorded: HashSet<DocumentId> = oldest.iter().copied().collect();
        oldest.extend(all.into_iter().filter(|id| !recorded.contains(id)));

        for id in oldest {
            if loaded.len() <= limit {
                break;
            }
            let Some(index) = self.editor.index_of(id) else {
                continue;
            };
            if protected.contains(&id) || !self.editor.can_unload_for_cache(index) {
                continue;
            }
            if self.unload_document_for_cache(index) {
                loaded.retain(|&loaded_id| loaded_id != id);
            }
        }
    }

    /// 当前可安全卸载的普通文本文档。
    fn cacheable_documents(&self) -> Vec<DocumentId> {
        (0..self.editor.documents.len())
            .filter(|&index| self.editor.can_unload_for_cache(index))
            .map(|index| self.editor.documents[index].id)
            .collect()
    }

    /// 卸载一个普通文档的正文，并清理只属于该标签的界面派生缓存。
    fn unload_document_for_cache(&mut self, index: usize) -> bool {
        let Some(doc) = self.editor.documents.get(index) else {
            return false;
        };
        let (id, path) = (doc.id, doc.path.clone());
        self.remember_text_places(&[id]);
        if self.vim.is_some() {
            self.vim_store_marks(id);
        }
        if !self.editor.unload_for_cache(index) {
            return false;
        }
        self.preview.markdown.forget(id);
        self.preview.latex.forget(id);
        self.forget_git_document(id, path.as_deref());
        self.caches.sticky_cache.clear();
        self.caches.brace_cache.clear();
        self.caches.max_scroll_x = None;
        true
    }
}
