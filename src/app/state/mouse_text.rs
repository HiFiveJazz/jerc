//! Mouse text selection shares the existing Vim cursor, selection and yank.
use super::*;
use ratatui::layout::Rect;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    Reader(usize, MessageId, bool),
    Compose(ComposeField),
    Review(SendPreviewMode),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Position {
    Reader(ReaderPosition),
    Compose(usize),
    Review(ReaderPosition),
}

#[derive(Debug)]
pub(super) struct TextMouseDrag {
    target: Target,
    anchor: Position,
    origin: (u16, u16),
    dragged: bool,
}

#[derive(Debug)]
pub(super) struct TextMouseMenu {
    target: Target,
    origin: (u16, u16),
    hover: Option<(u16, u16)>,
}

fn contains(rect: Rect, x: u16, y: u16) -> bool {
    x >= rect.x && x < rect.right() && y >= rect.y && y < rect.bottom()
}

/// Map an interior menu cell to an enabled action; borders are inert.
fn text_mouse_menu_row(rect: Rect, can_copy: bool, x: u16, y: u16) -> Option<u16> {
    if x <= rect.x || x >= rect.right().saturating_sub(1) {
        return None;
    }
    if y == rect.y + 1 && can_copy {
        Some(0)
    } else if y == rect.y + 2 {
        Some(1)
    } else {
        None
    }
}

fn document_ends(text: &str) -> Option<(ReaderPosition, ReaderPosition)> {
    let (line, last) = text.lines().enumerate().last()?;
    Some((
        ReaderPosition { line: 0, column: 0 },
        ReaderPosition {
            line,
            column: last.chars().count().saturating_sub(1),
        },
    ))
}

impl App {
    fn active_text_mouse_target(&self) -> Option<Target> {
        if self.setup.is_some()
            || self.contacts_modal.is_some()
            || self.confirmation.is_some()
            || self.detach_confirmation.is_some()
            || self.draft_resume_prompt_open()
            || self.patch_dialog.is_some()
            || self.attachment_picker_visible
            || self.help_visible
            || self.theme_picker_visible
            || self.show_startup_warnings
            || self.manual_review_visible
            || self.remove_account_confirmation.is_some()
        {
            return None;
        }
        if let Some(c) = &self.composer {
            if c.sending
                || c.exit_prompt
                || c.help_visible
                || c.attachment_manager_open
                || c.file_picker.is_some()
                || c.advanced_headers_open
            {
                return None;
            }
            return Some(if c.confirm_send {
                Target::Review(c.send_preview.mode)
            } else {
                Target::Compose(c.field)
            });
        }
        if !self.message_open || self.focus != Focus::Preview {
            return None;
        }
        let account = self.account()?;
        let message = account.selected_message()?;
        let body = account.selected_body()?;
        Some(Target::Reader(
            self.account_index,
            message.id.clone(),
            body.has_html_alternative() && account.prefer_html,
        ))
    }

    fn text_mouse_position(&self, viewport: Rect, x: u16, y: u16) -> Option<(Target, Position)> {
        let target = self.active_text_mouse_target()?;
        match target {
            Target::Reader(..) => {
                let (index, id, html, scroll, area) = self.reader_mouse_links.context.as_ref()?;
                if target != Target::Reader(*index, id.clone(), *html)
                    || area.width != viewport.width
                    || area.height != viewport.height.saturating_sub(2)
                    || self.account()?.preview_scroll != *scroll
                {
                    return None;
                }
                let (_, position) = self
                    .reader_mouse_links
                    .text_hits
                    .iter()
                    .find(|(rect, _)| contains(*rect, x, y))?;
                Some((target, Position::Reader(*position)))
            }
            Target::Compose(_) => {
                if crate::ui::contact_suggestion_mouse(self, viewport, x, y).is_some() {
                    return None;
                }
                let (field, cursor) = crate::ui::compose_mouse_field(self, viewport, x, y)?;
                Some((Target::Compose(field), Position::Compose(cursor)))
            }
            Target::Review(_) => crate::ui::send_review_mouse_position(self, viewport, x, y)
                .map(|position| (target, Position::Review(position))),
        }
    }

    fn set_text_mouse_position(
        &mut self,
        target: &Target,
        position: Position,
        anchor: Option<Position>,
    ) {
        self.count_prefix = None;
        match (target, position) {
            (Target::Reader(..), Position::Reader(position)) => {
                self.reader_pending_inner_object = false;
                self.reader_scroll_follow_pending = false;
                set_reader_mouse_position(&mut self.reader_navigation, position, anchor);
            }
            (Target::Review(_), Position::Review(position)) => {
                if let Some(c) = self.composer.as_mut() {
                    c.send_preview.clear_pending_motion();
                    set_reader_mouse_position(&mut c.send_preview.navigation, position, anchor);
                }
            }
            (Target::Compose(field), Position::Compose(cursor)) => {
                if let Some(c) = self.composer.as_mut() {
                    if c.field != *field {
                        c.switch_field(*field);
                    }
                    c.cursor = cursor.min(c.char_count());
                    c.visual_anchor = match anchor {
                        Some(Position::Compose(anchor)) => Some(anchor.min(c.char_count())),
                        _ => None,
                    };
                    c.visual_linewise = false;
                    if c.visual_anchor.is_some() {
                        c.mode = ComposeMode::Visual;
                    } else if c.mode == ComposeMode::Visual {
                        c.mode = ComposeMode::Normal;
                    }
                    c.body_preferred_column = None;
                    c.body_smooth_target = None;
                    c.dismissed_contact_query = None;
                    c.contact_suggestion = 0;
                    c.clear_pending();
                }
            }
            _ => {}
        }
    }

    fn has_text_mouse_selection(&self, target: &Target) -> bool {
        match target {
            Target::Reader(..) => self.reader_visual_range().is_some(),
            Target::Compose(_) => self
                .composer
                .as_ref()
                .is_some_and(|c| c.visual_anchor.is_some()),
            Target::Review(_) => self
                .composer
                .as_ref()
                .is_some_and(|c| c.preview_visual_range().is_some()),
        }
    }

    fn copy_mouse_text(&mut self, target: &Target) {
        // Do not synthesize a keystroke in the send review: y without a
        // selection can be a send action. Invoke only the yank operation.
        let register = match target {
            Target::Reader(..) => {
                self.yank_reader_selection();
                return;
            }
            Target::Compose(_) => self.composer.as_mut().and_then(|c| {
                let register = c.yank_visual()?;
                c.visual_anchor = None;
                c.visual_linewise = false;
                c.mode = ComposeMode::Normal;
                c.clear_pending();
                Some(register)
            }),
            Target::Review(_) => self.composer.as_mut().and_then(|c| {
                let selection = c.preview_visual_range()?;
                let register = YankRegister {
                    text: reader_selection_text(&c.send_preview.layout.text, selection),
                    linewise: c.send_preview.navigation.visual_linewise,
                };
                c.clear_preview_visual();
                c.send_preview.clear_pending_motion();
                Some(register)
            }),
        };
        if let Some(register) = register
            && let Some(status) = record_yank(&mut self.yank_register, register)
        {
            self.status = status;
        }
    }

    fn select_all_mouse_text(&mut self, target: &Target) {
        let ends = match target {
            Target::Reader(..) => self
                .reader_display_text()
                .and_then(document_ends)
                .map(|(a, b)| (Position::Reader(a), Position::Reader(b))),
            Target::Review(_) => self
                .composer
                .as_ref()
                .and_then(|c| document_ends(&c.send_preview.layout.text))
                .map(|(a, b)| (Position::Review(a), Position::Review(b))),
            Target::Compose(_) => self
                .composer
                .as_ref()
                .filter(|c| c.char_count() > 0)
                .map(|c| (Position::Compose(0), Position::Compose(c.char_count() - 1))),
        };
        if let Some((anchor, end)) = ends {
            self.set_text_mouse_position(target, end, Some(anchor));
            if matches!(target, Target::Reader(..)) {
                self.reader_scroll_follow_pending = true;
            }
        }
    }

    pub(crate) fn text_mouse_menu_view(&self, viewport: Rect) -> Option<(Rect, bool)> {
        let menu = self.text_mouse_menu.as_ref()?;
        if self.active_text_mouse_target().as_ref() != Some(&menu.target)
            || viewport.width < 14
            || viewport.height < 4
        {
            return None;
        }
        let width = 14;
        let height = 4;
        let x = menu
            .origin
            .0
            .clamp(viewport.x, viewport.right().saturating_sub(width));
        let y = menu
            .origin
            .1
            .clamp(viewport.y, viewport.bottom().saturating_sub(height));
        Some((
            Rect::new(x, y, width, height),
            self.has_text_mouse_selection(&menu.target),
        ))
    }

    /// The enabled row under the pointer, using the same bounds as clicks.
    pub(crate) fn text_mouse_menu_hover(&self, viewport: Rect) -> Option<u16> {
        let (rect, can_copy) = self.text_mouse_menu_view(viewport)?;
        let (x, y) = self.text_mouse_menu.as_ref()?.hover?;
        text_mouse_menu_row(rect, can_copy, x, y)
    }

    /// Consume the context menu before any underlying buttons or hyperlinks.
    pub(super) fn handle_text_mouse_menu(&mut self, mouse: MouseEvent, viewport: Rect) -> bool {
        if self.text_mouse_menu.is_none() {
            return false;
        }
        let view = self.text_mouse_menu_view(viewport);
        let Some((rect, can_copy)) = view else {
            self.text_mouse_menu = None;
            return false;
        };
        if matches!(mouse.kind, MouseEventKind::Moved) {
            if let Some(menu) = self.text_mouse_menu.as_mut() {
                menu.hover = Some((mouse.column, mouse.row));
            }
        } else if matches!(
            mouse.kind,
            MouseEventKind::Down(MouseButton::Left | MouseButton::Right)
        ) {
            let menu = self.text_mouse_menu.take().expect("menu checked above");
            if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Left))
                && mouse.modifiers.is_empty()
            {
                match text_mouse_menu_row(rect, can_copy, mouse.column, mouse.row) {
                    Some(0) => self.copy_mouse_text(&menu.target),
                    Some(1) => self.select_all_mouse_text(&menu.target),
                    _ => {}
                }
            }
        }
        true
    }

    /// Click positions are resolved before starting a drag. A plain reader
    /// link is opened on release only, never while selecting across it.
    pub(super) fn handle_text_mouse(&mut self, mouse: MouseEvent, viewport: Rect) {
        if !mouse.modifiers.is_empty() {
            self.text_mouse_drag = None;
            return;
        }
        let (x, y) = (mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.text_mouse_drag = None;
                if let Some((target, position)) = self.text_mouse_position(viewport, x, y) {
                    self.set_text_mouse_position(&target, position, None);
                    self.text_mouse_drag = Some(TextMouseDrag {
                        target,
                        anchor: position,
                        origin: (x, y),
                        dragged: false,
                    });
                }
            }
            MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left) => {
                let Some(mut drag) = self.text_mouse_drag.take() else {
                    return;
                };
                if self.active_text_mouse_target().as_ref() != Some(&drag.target) {
                    return;
                }
                let released = matches!(mouse.kind, MouseEventKind::Up(MouseButton::Left));
                if drag.origin != (x, y)
                    || matches!(mouse.kind, MouseEventKind::Drag(MouseButton::Left))
                {
                    drag.dragged = true;
                }
                if drag.dragged {
                    if let Some((target, position)) = self.text_mouse_position(viewport, x, y)
                        && target == drag.target
                    {
                        self.set_text_mouse_position(&target, position, Some(drag.anchor));
                    }
                } else if released && matches!(drag.target, Target::Reader(..)) {
                    self.click_reader_link(viewport, x, y);
                }
                if !released {
                    self.text_mouse_drag = Some(drag);
                }
            }
            MouseEventKind::Down(MouseButton::Right) => {
                self.text_mouse_drag = None;
                if let Some((target, position)) = self.text_mouse_position(viewport, x, y) {
                    if self.active_text_mouse_target().as_ref() != Some(&target)
                        || !self.has_text_mouse_selection(&target)
                    {
                        self.set_text_mouse_position(&target, position, None);
                    }
                    self.text_mouse_menu = Some(TextMouseMenu {
                        target,
                        origin: (x, y),
                        hover: None,
                    });
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => self.text_mouse_drag = None,
            _ => {}
        }
    }
}

fn set_reader_mouse_position(
    navigation: &mut ReaderNavigation,
    position: ReaderPosition,
    anchor: Option<Position>,
) {
    navigation.row = position.line;
    navigation.column = position.column;
    navigation.visual_anchor = match anchor {
        Some(Position::Reader(anchor) | Position::Review(anchor)) => Some(anchor),
        _ => None,
    };
    navigation.visual_linewise = false;
    navigation.preferred_column = None;
    navigation.smooth_target = None;
    navigation.pending_g = false;
}
