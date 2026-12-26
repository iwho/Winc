use std::borrow::Cow;

use super::*;
use crate::app::animation::TREE_ANIMATION;
use crate::winc::{ProjectWindow, Request, WindowKey};

pub(crate) const PROJECT_HEADER: f32 = 24.0;
pub(crate) const PROJECT_ROW: f32 = 24.0;
pub(crate) const PROJECT_SHORTCUTS: usize = 9;

/// 第 `index` 个项目在列表中显示的名字。
///
/// 与另一个打开的项目同名时，后面接上文件夹名；文件夹名也相同时接完整路径，避免两行看起来
/// 一样却指向不同窗口。
pub(crate) fn project_label(projects: &[ProjectWindow], index: usize) -> Cow<'_, str> {
    let Some(project) = projects.get(index) else {
        return Cow::Borrowed("");
    };
    if !projects
        .iter()
        .any(|other| other.key != project.key && other.name == project.name)
    {
        return Cow::Borrowed(project.name.as_str());
    }
    let folder = winc_editor::display_name(&project.root);
    let suffix = if folder == project.name {
        Cow::Owned(winc_editor::display_path(&project.root, None))
    } else {
        folder
    };
    Cow::Owned(format!("{} · {suffix}", project.name))
}

impl App {
    pub(in crate::app) fn place_project_windows(&mut self) {
        let count = self.link.shared.projects.borrow().len();
        self.layout.project_windows = Rect::default();
        if count == 0 {
            self.panels.sidebar.project_scroll = 0.0;
            return;
        }
        let tree = &mut self.layout.tree;
        if tree.w <= 0.0 || tree.h <= PROJECT_HEADER {
            return;
        }
        let rows = (((tree.h - PROJECT_HEADER) / (2.0 * PROJECT_ROW))
            .floor()
            .max(0.0) as usize)
            .min(count)
            .min(PROJECT_SHORTCUTS);
        let target = if self.panels.sidebar.project_open {
            rows as f32 * PROJECT_ROW
        } else {
            0.0
        };
        let room = (tree.h - PROJECT_HEADER).max(0.0);
        let body = self
            .panels
            .sidebar
            .project_motion
            .map_or(target, |(from, clock)| clock.between(from, target))
            .clamp(0.0, room);
        let height = PROJECT_HEADER + body;
        tree.h -= height;
        self.layout.project_windows = Rect::new(tree.x, tree.bottom(), tree.w, height);
        let list = (height - PROJECT_HEADER).max(0.0);
        let max = (count as f32 * PROJECT_ROW - list).max(0.0);
        self.panels.sidebar.project_scroll = self.panels.sidebar.project_scroll.min(max);
    }

    /// 已打开项目列表的标题行。
    pub(crate) fn project_windows_header(&self) -> Rect {
        let area = self.layout.project_windows;
        Rect::new(area.x, area.y, area.w, PROJECT_HEADER.min(area.h))
    }

    /// 标题行上可以点击展开、收起的一条，绘制悬停底色时也用这个矩形。
    pub(crate) fn project_windows_header_band(&self) -> Rect {
        let header = self.project_windows_header();
        Rect::new(
            header.x + 4.0,
            header.y + 2.0,
            (header.w - 8.0).max(0.0),
            (header.h - 4.0).max(0.0),
        )
    }

    /// 展开或收起已打开项目列表，从现在的高度过渡过去，与大纲的标题行相同。
    pub(in crate::app) fn toggle_project_windows(&mut self) {
        let from = self.project_window_list().h;
        self.panels.sidebar.project_open = !self.panels.sidebar.project_open;
        self.panels.sidebar.project_motion = self.clock(TREE_ANIMATION).map(|clock| (from, clock));
        self.relayout();
        self.request_redraw();
    }

    pub(crate) fn project_window_list(&self) -> Rect {
        let area = self.layout.project_windows;
        Rect::new(
            area.x,
            area.y + PROJECT_HEADER,
            area.w,
            (area.h - PROJECT_HEADER).max(0.0),
        )
    }

    pub(in crate::app) fn project_window_at(&self, x: f32, y: f32) -> Option<WindowKey> {
        let list = self.project_window_list();
        if !list.contains(x, y) {
            return None;
        }
        let index = ((y - list.y + self.panels.sidebar.project_scroll) / PROJECT_ROW) as usize;
        self.link
            .shared
            .projects
            .borrow()
            .get(index)
            .map(|project| project.key)
    }

    pub(in crate::app) fn focus_project_window(&self, key: WindowKey) {
        self.link.shared.request(Request::Focus(key, None));
    }

    /// 从系统通知切回窗口时，让左侧已打开项目列表中的当前行可见。
    pub(in crate::app) fn reveal_current_project(&mut self) {
        let Some(index) = self
            .link
            .shared
            .projects
            .borrow()
            .iter()
            .position(|project| Some(project.key) == self.link.key)
        else {
            return;
        };
        let height = self.project_window_list().h;
        if height >= PROJECT_ROW {
            let top = index as f32 * PROJECT_ROW;
            let scroll = &mut self.panels.sidebar.project_scroll;
            *scroll = scroll.clamp((top + PROJECT_ROW - height).max(0.0), top);
        }
    }

    pub(in crate::app) fn scroll_project_windows(&mut self, delta: f32) {
        let list = self.project_window_list();
        if !self.panels.sidebar.project_open || list.h <= 0.0 {
            return;
        }
        let count = self.link.shared.projects.borrow().len();
        let max = (count as f32 * PROJECT_ROW - list.h).max(0.0);
        let scroll = &mut self.panels.sidebar.project_scroll;
        *scroll = (*scroll + delta).clamp(0.0, max);
    }

    fn project_window_shortcut(&self, index: usize) -> bool {
        let projects = self.link.shared.projects.borrow();
        if let Some(project) = projects.get(index) {
            self.focus_project_window(project.key);
            return true;
        }
        false
    }

    pub(in crate::app) fn project_window_key(&self, key: &str) -> bool {
        let modifiers = self.pointer.modifiers;
        if !cfg!(target_os = "macos")
            || !modifiers.super_key()
            || modifiers.alt_key()
            || modifiers.control_key()
            || self
                .input
                .pending_chord
                .is_some_and(|chord| chord.holds(self.focus))
        {
            return false;
        }
        match key.as_bytes() {
            b"`" | b"~" => self.cycle_project_windows(),
            [digit @ b'1'..=b'9'] if !modifiers.shift_key() => {
                self.project_window_shortcut(usize::from(*digit - b'1'))
            }
            _ => false,
        }
    }

    pub(in crate::app) fn cycle_project_windows(&self) -> bool {
        if !self
            .link
            .shared
            .projects
            .borrow()
            .iter()
            .any(|project| Some(project.key) != self.link.key)
        {
            return false;
        }
        self.link.shared.request(Request::CycleProjectWindows);
        true
    }
}
