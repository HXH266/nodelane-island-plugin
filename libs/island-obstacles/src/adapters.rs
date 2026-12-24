use super::intersection;
use windows::Win32::{Foundation::*, UI::Accessibility::*};

pub(super) fn container(kind: UIA_CONTROLTYPE_ID) -> bool {
    [
        UIA_PaneControlTypeId,
        UIA_GroupControlTypeId,
        UIA_CustomControlTypeId,
        UIA_TitleBarControlTypeId,
        UIA_ToolBarControlTypeId,
        UIA_WindowControlTypeId,
        UIA_TabControlTypeId,
    ]
    .contains(&kind)
}

pub(super) fn tab_button(tab: Option<RECT>, button: RECT, label: &str) -> bool {
    if tab.is_some_and(|t| intersection(t, button) != Some(button) || t == button) {
        return false;
    }
    let width = button.right.saturating_sub(button.left);
    let height = button.bottom.saturating_sub(button.top);
    if width > height.saturating_mul(2) || height > width.saturating_mul(2) {
        return false;
    }
    let label = label.trim();
    let names: &[&str] = if tab.is_some() {
        &[
            "Close",
            "Close tab",
            "CloseTab",
            "TabCloseButton",
            "关闭",
            "关闭标签页",
            "关闭选项卡",
            "關閉",
            "關閉分頁",
            "關閉索引標籤",
        ]
    } else {
        &[
            "New tab",
            "NewTab",
            "NewTabButton",
            "new-tab-button",
            "tabs-newtab-button",
            "新标签页",
            "新建标签页",
            "新建选项卡",
            "新分頁",
            "新增分頁",
            "新增索引標籤",
        ]
    };
    names.iter().any(|name| label.eq_ignore_ascii_case(name))
}

/// 有些文档栏只把当前文档的关闭按钮暴露在普通分组中。
/// 按右侧内距为同排相邻的等宽分组留位，避免读取文档名或依赖悬停。
#[derive(Default)]
pub(super) struct DocumentRow {
    groups: Vec<RECT>,
    sample: Option<(RECT, RECT)>,
}

impl DocumentRow {
    pub(super) fn group(&mut self, band: RECT, r: RECT, button: Option<RECT>) {
        let h = r.bottom.saturating_sub(r.top);
        let w = r.right.saturating_sub(r.left);
        if !(18..=128).contains(&h)
            || !(2 * h..=12 * h).contains(&w)
            || !(0..=h / 2).contains(&r.top.saturating_sub(band.top))
            || intersection(band, r) != Some(r)
        {
            return;
        }
        self.groups.push(r);
        let Some(b) = button.filter(|&b| intersection(r, b) == Some(b)) else {
            return;
        };
        let size = b.right - b.left;
        if (h / 4..=h / 2).contains(&size)
            && (b.bottom - b.top - size).abs() <= 2
            && r.right - b.right <= h / 2
            && ((b.top - r.top) - (r.bottom - b.bottom)).abs() <= h / 5
        {
            self.sample = Some((r, b));
        }
    }
    pub(super) fn collect(&mut self, out: &mut Vec<RECT>) -> bool {
        let Some((tab, b)) = self.sample else {
            return false;
        };
        self.groups.retain(|t| {
            t.top == tab.top
                && t.bottom == tab.bottom
                && ((t.right - t.left) - (tab.right - tab.left)).abs() <= 2
        });
        self.groups.sort_unstable_by_key(|r| r.left);
        let Some(i) = self.groups.iter().position(|&t| t == tab) else {
            return false;
        };
        let mut start = i;
        let mut end = i + 1;
        while start > 0
            && self.groups[start]
                .left
                .abs_diff(self.groups[start - 1].right)
                <= 2
        {
            start -= 1;
        }
        while end < self.groups.len()
            && self.groups[end].left.abs_diff(self.groups[end - 1].right) <= 2
        {
            end += 1;
        }
        for t in &self.groups[start..end] {
            let right = t.right - (tab.right - b.right);
            out.push(RECT {
                left: right - (b.right - b.left),
                right,
                ..b
            });
        }
        true
    }
}
