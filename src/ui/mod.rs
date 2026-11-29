/// Fixed cell width for the clickable notification glyph and new-mail badge.
/// Leave room for a three-digit capped count (99+) in either icon style.
pub(crate) const NOTIFICATION_INDICATOR_WIDTH: u16 = 8;

/// Monochrome warning indicator shared by the mail header and Notices title.
/// A single terminal cell keeps alignment predictable without emoji fonts.
pub(crate) const NOTICE_HAZARD_ICON: &str = "!";

mod render;

/// Only visible mouse hit rectangles are retained, never message bodies.
#[derive(Debug, Default)]
pub(crate) struct ReaderMouseLinks {
    pub(crate) active: bool,
    pub(crate) layout_fingerprint: u64,
    pub context: Option<(
        usize,
        crate::model::MessageId,
        bool,
        u16,
        ratatui::layout::Rect,
    )>,
    pub hits: Vec<(ratatui::layout::Rect, usize, usize)>,
    pub text_hits: Vec<(ratatui::layout::Rect, crate::app::ReaderPosition)>,
}

pub use render::draw;
pub(crate) use render::send_review_mouse_position;
pub(crate) use render::{
    compose_mouse_field, confirmation_mouse_key, contact_suggestion_mouse, help_mouse_entry,
    message_mouse_delta, thread_arrow_at,
};

/// Mailbox width in terminal cells. Keep at least 32 cells for the message
/// list, even on small terminals. Used by rendering and mouse hit testing.
pub(crate) fn mailbox_column_width(total: u16, percent: u16) -> u16 {
    if percent == 0 {
        return 0;
    }
    if total <= 34 {
        return total.saturating_sub(1);
    }
    ((u32::from(total) * u32::from(percent.clamp(12, 50)) / 100) as u16)
        .max(12)
        .min(total.saturating_sub(32))
}

/// Width in cells for the reader on the right; always leave usable space
/// for the message list. Applies with and without the mailbox sidebar.
pub(crate) fn preview_column_width(total: u16, percent: u16) -> u16 {
    if total <= 34 {
        return total / 2;
    }
    ((u32::from(total) * u32::from(percent.clamp(25, 75)) / 100) as u16)
        .clamp(16, total.saturating_sub(16))
}

/// The attachment popup, left file list, right preview and action footer.
/// A shared layout prevents mouse coordinates from drifting out of sync.
pub(crate) fn attachment_regions(
    viewport: ratatui::layout::Rect,
) -> (
    ratatui::layout::Rect,
    ratatui::layout::Rect,
    ratatui::layout::Rect,
    ratatui::layout::Rect,
) {
    use ratatui::layout::Rect;
    let width = viewport.width.saturating_sub(2).clamp(1, 116);
    let height = (u32::from(viewport.height) * 86 / 100) as u16;
    let height = height.max(5).min(viewport.height.max(1));
    let popup = Rect::new(
        viewport.x + viewport.width.saturating_sub(width) / 2,
        viewport.y + viewport.height.saturating_sub(height) / 2,
        width,
        height,
    );
    let inner = Rect::new(
        popup.x.saturating_add(1),
        popup.y.saturating_add(1),
        popup.width.saturating_sub(2),
        popup.height.saturating_sub(2),
    );
    // The received-attachment viewer exposes commands through `?`, not a
    // permanent two-line legend. Give the preview all available height.
    let content_height = inner.height;
    let left_width = ((u32::from(inner.width) * 42 / 100) as u16)
        .max(16)
        .min(inner.width.saturating_sub(1));
    let list = Rect::new(inner.x, inner.y, left_width, content_height);
    let preview = Rect::new(
        inner.x.saturating_add(left_width),
        inner.y,
        inner.width.saturating_sub(left_width),
        content_height,
    );
    let footer = Rect::new(
        inner.x,
        inner.y.saturating_add(content_height),
        inner.width,
        inner.height.saturating_sub(content_height),
    );
    (popup, list, preview, footer)
}

/// The received-attachment Save dialog deliberately shares the Yazi-style
/// three-pane geometry and row renderer used when attaching local files.
/// Keep these coordinates in one place so mouse clicks agree with drawing.
pub(crate) fn attachment_destination_regions(
    viewport: ratatui::layout::Rect,
) -> (
    ratatui::layout::Rect,
    ratatui::layout::Rect,
    ratatui::layout::Rect,
    ratatui::layout::Rect,
    ratatui::layout::Rect,
) {
    use ratatui::layout::Rect;
    let width = viewport.width.saturating_sub(4).clamp(1, 110);
    let height = (u32::from(viewport.height) * 82 / 100) as u16;
    let height = height.max(7).min(viewport.height.max(1));
    let popup = Rect::new(
        viewport.x + viewport.width.saturating_sub(width) / 2,
        viewport.y + viewport.height.saturating_sub(height) / 2,
        width,
        height,
    );
    let inner = Rect::new(
        popup.x.saturating_add(1),
        popup.y.saturating_add(1),
        popup.width.saturating_sub(2),
        popup.height.saturating_sub(2),
    );
    let top = inner.y.saturating_add(1);
    let content_height = inner.height.saturating_sub(3);
    let parent_width = (u32::from(inner.width) * 24 / 100) as u16;
    let parent_width = parent_width.max(1).min(inner.width);
    let files_width = (u32::from(inner.width) * 34 / 100) as u16;
    let files_width = files_width
        .max(1)
        .min(inner.width.saturating_sub(parent_width));
    let parent = Rect::new(inner.x, top, parent_width, content_height);
    let files = Rect::new(parent.right(), top, files_width, content_height);
    let preview = Rect::new(
        files.right(),
        top,
        inner.right().saturating_sub(files.right()),
        content_height,
    );
    let footer = Rect::new(
        inner.x,
        top.saturating_add(content_height),
        inner.width,
        inner
            .bottom()
            .saturating_sub(top.saturating_add(content_height)),
    );
    (popup, parent, files, preview, footer)
}

/// Centered color picker; mouse and renderer use the exact same scroll window.
pub(crate) fn flag_picker_region(
    viewport: ratatui::layout::Rect,
    selected: usize,
) -> (ratatui::layout::Rect, usize) {
    let width = viewport.width.min(34);
    let height = viewport.height.min(10);
    let rows = usize::from(height.saturating_sub(2));
    let first = selected
        .saturating_sub(rows.saturating_sub(1))
        .min(8usize.saturating_sub(rows));
    (
        ratatui::layout::Rect::new(
            viewport.x + (viewport.width - width) / 2,
            viewport.y + (viewport.height - height) / 2,
            width,
            height,
        ),
        first,
    )
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    #[test]
    fn sidebar_is_narrower_by_default_and_bounded() {
        assert_eq!(mailbox_column_width(120, 0), 0);
        assert_eq!(mailbox_column_width(24, 0), 0);
        assert_eq!(mailbox_column_width(120, 22), 26);
        assert_eq!(mailbox_column_width(120, 1), 14);
        assert_eq!(mailbox_column_width(120, 90), 60);
        assert!(mailbox_column_width(40, 50) <= 8);
    }
    #[test]
    fn preview_width_has_bounded_space_for_both_panels() {
        assert_eq!(preview_column_width(100, 57), 57);
        assert_eq!(preview_column_width(100, 1), 25);
        assert_eq!(preview_column_width(100, 99), 75);
        assert_eq!(preview_column_width(24, 57), 12);
    }
    #[test]
    fn destination_panels_are_contiguous_and_inside_popup() {
        let (popup, parent, files, preview, footer) =
            attachment_destination_regions(ratatui::layout::Rect::new(0, 0, 140, 44));
        assert_eq!(parent.right(), files.x);
        assert_eq!(files.right(), preview.x);
        assert_eq!(parent.bottom(), footer.y);
        assert!(footer.bottom() <= popup.bottom());
    }

    #[test]
    fn attachment_panels_are_inside_popup() {
        let (_, list, preview, footer) =
            attachment_regions(ratatui::layout::Rect::new(0, 0, 120, 40));
        assert_eq!(list.x + list.width, preview.x);
        assert_eq!(preview.y + preview.height, footer.y);
        assert_eq!(footer.height, 0);
    }
}
