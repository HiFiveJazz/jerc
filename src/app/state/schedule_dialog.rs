//! Local-time scheduling. Only an explicitly confirmed, valid instant reaches the outbox.
use chrono::{Datelike, Days, Local, LocalResult, Months, NaiveDateTime, TimeDelta, TimeZone, Timelike};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScheduleStage { Presets, Custom, Confirm }

impl ScheduleStage {
    pub(crate) fn keymap_context(self) -> &'static str {
        match self {
            Self::Presets => "schedule_presets",
            Self::Custom => "schedule_custom",
            Self::Confirm => "schedule_confirm",
        }
    }

    pub(crate) fn help_entries(self) -> &'static [crate::app::HelpEntry] {
        use crate::app::HelpEntry;
        match self {
            Self::Presets => &[
                HelpEntry { category: "Navigation", key: "j", description: "next delivery option (counts allowed)" },
                HelpEntry { category: "Navigation", key: "k", description: "previous delivery option (counts allowed)" },
                HelpEntry { category: "Navigation", key: "Down", description: "next delivery option (arrow)" },
                HelpEntry { category: "Navigation", key: "Up", description: "previous delivery option (arrow)" },
                HelpEntry { category: "Navigation", key: "gg", description: "first delivery option (Vim)" },
                HelpEntry { category: "Navigation", key: "Home", description: "first delivery option" },
                HelpEntry { category: "Navigation", key: "G", description: "last delivery option (Vim)" },
                HelpEntry { category: "Navigation", key: "End", description: "last delivery option" },
                HelpEntry { category: "Actions", key: "Enter", description: "select preset or custom date" },
                HelpEntry { category: "Actions", key: "Esc", description: "return to email review" },
                HelpEntry { category: "Actions", key: "?", description: "search schedule shortcuts" },
            ],
            Self::Custom => &[
                HelpEntry { category: "Navigation", key: "j", description: "select time field" },
                HelpEntry { category: "Navigation", key: "k", description: "select date field" },
                HelpEntry { category: "Navigation", key: "Down", description: "select time field (arrow)" },
                HelpEntry { category: "Navigation", key: "Up", description: "select date field (arrow)" },
                HelpEntry { category: "Date & time", key: "h", description: "previous day or minute" },
                HelpEntry { category: "Date & time", key: "l", description: "next day or minute" },
                HelpEntry { category: "Date & time", key: "Left", description: "previous day or minute (arrow)" },
                HelpEntry { category: "Date & time", key: "Right", description: "next day or minute (arrow)" },
                HelpEntry { category: "Date & time", key: "H", description: "previous month or hour" },
                HelpEntry { category: "Date & time", key: "L", description: "next month or hour" },
                HelpEntry { category: "Date & time", key: "Space", description: "toggle AM/PM or add 12 hours" },
                HelpEntry { category: "Actions", key: "Enter", description: "review delivery time" },
                HelpEntry { category: "Actions", key: "Esc", description: "return to presets" },
                HelpEntry { category: "Actions", key: "?", description: "search schedule shortcuts" },
            ],
            Self::Confirm => &[
                HelpEntry { category: "Actions", key: "Enter", description: "confirm scheduled send" },
                HelpEntry { category: "Actions", key: "Esc", description: "edit delivery time" },
                HelpEntry { category: "Actions", key: "?", description: "search schedule shortcuts" },
            ],
        }
    }
}

#[derive(Debug)]
pub(crate) struct ScheduleDialog {
    pub stage: ScheduleStage,
    pub selected: usize,
    pub custom_time: NaiveDateTime,
    pub time_field: bool,
    pub presets: Vec<(&'static str, NaiveDateTime)>,
    pub error: Option<String>,
    pub help: bool,
    pub help_query: String,
    pub help_selected: usize,
    pub help_scroll: usize,
    back: ScheduleStage,
    pending_g: bool,
    count: Option<usize>,
}

pub(super) enum ScheduleOutcome { Stay, Close, Submit(u64) }

impl ScheduleDialog {
    pub fn new(now: NaiveDateTime) -> Self {
        let today = now.date();
        let tomorrow = today.succ_opt().unwrap_or(today);
        let at = |date: chrono::NaiveDate, hour| date.and_hms_opt(hour, 0, 0).expect("valid hour");
        let (day_label, day_time) = if now < at(today, 13) {
            ("This afternoon", at(today, 13))
        } else if now < at(today, 18) {
            ("This evening", at(today, 18))
        } else {
            ("Tomorrow afternoon", at(tomorrow, 13))
        };
        let monday_days = 7 - u64::from(today.weekday().num_days_from_monday());
        let monday_days = if monday_days == 1 { 8 } else { monday_days };
        let monday = today.checked_add_days(Days::new(monday_days)).unwrap_or(tomorrow);
        Self {
            stage: ScheduleStage::Presets, selected: 0,
            custom_time: (now + TimeDelta::hours(1)).with_second(0).and_then(|time| time.with_nanosecond(0)).unwrap_or(now), time_field: false,
            presets: vec![("Tomorrow morning", at(tomorrow, 8)), (day_label, day_time),
                ("Monday morning", at(monday, 8))],
            error: None, help: false, help_query: String::new(), help_selected: 0, help_scroll: 0, back: ScheduleStage::Presets, pending_g: false, count: None,
        }
    }

    fn validate(&mut self) -> Option<u64> {
        let instant = match Local.from_local_datetime(&self.custom_time) {
            LocalResult::Single(value) => value,
            LocalResult::Ambiguous(_, _) => {
                self.error = Some("This local time occurs twice. Choose another time.".into());
                return None;
            }
            LocalResult::None => {
                self.error = Some("This local time does not exist. Choose another time.".into());
                return None;
            }
        };
        if instant <= Local::now() {
            self.error = Some("Choose a future delivery time.".into());
            return None;
        }
        u64::try_from(instant.timestamp_millis()).ok()
    }

    fn confirm(&mut self) {
        if self.validate().is_some() {
            self.back = self.stage;
            self.stage = ScheduleStage::Confirm;
        }
    }

    pub(crate) fn help_entries(&self) -> &'static [crate::app::HelpEntry] {
        self.stage.help_entries()
    }

    pub(super) fn handle_key(&mut self, key: KeyEvent) -> ScheduleOutcome {
        if self.help {
            if crate::app::help_palette::handle_help_key(
                key, self.help_entries(), &mut self.help_query, &mut self.help_selected,
                &mut self.help_scroll, crate::app::help_palette::HelpKeys::MODAL,
            ) {
                self.help = false;
            }
            return ScheduleOutcome::Stay;
        }
        if key.code == KeyCode::Char('?') {
            self.help = true;
            self.help_query.clear();
            self.help_selected = 0;
            self.help_scroll = 0;
            return ScheduleOutcome::Stay;
        }
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return ScheduleOutcome::Stay;
        }
        self.error = None;
        if self.stage == ScheduleStage::Presets && let KeyCode::Char(d @ '0'..='9') = key.code {
            self.count = Some((self.count.unwrap_or(0).saturating_mul(10) + d.to_digit(10).unwrap_or(0) as usize).min(9999));
            return ScheduleOutcome::Stay;
        }
        let count = self.count.take().unwrap_or(1);
        let second_g = self.pending_g && key.code == KeyCode::Char('g');
        self.pending_g = false;
        match self.stage {
            ScheduleStage::Presets => match key.code {
                KeyCode::Esc => return ScheduleOutcome::Close,
                KeyCode::Char('g') if second_g => self.selected = 0,
                KeyCode::Char('g') => self.pending_g = true,
                KeyCode::Home => self.selected = 0,
                KeyCode::Char('G') | KeyCode::End => self.selected = 3,
                KeyCode::Down | KeyCode::Char('j') => self.selected = self.selected.saturating_add(count).min(3),
                KeyCode::Up | KeyCode::Char('k') => self.selected = self.selected.saturating_sub(count),
                KeyCode::Enter => {
                    if let Some((_, time)) = self.presets.get(self.selected) {
                        self.custom_time = *time;
                        self.confirm();
                    } else {
                        self.stage = ScheduleStage::Custom;
                    }
                }
                _ => {}
            },
            ScheduleStage::Custom => match key.code {
                KeyCode::Esc => self.stage = ScheduleStage::Presets,
                KeyCode::Enter => self.confirm(),
                KeyCode::Down | KeyCode::Char('j') => self.time_field = true,
                KeyCode::Up | KeyCode::Char('k') => self.time_field = false,
                code @ (KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'l' | 'H' | 'L' | ' ')) => {
                    let backwards = matches!(code, KeyCode::Left | KeyCode::Char('h' | 'H'));
                    let large = matches!(code, KeyCode::Char('H' | 'L'));
                    let date = self.custom_time.date();
                    if self.time_field {
                        let minutes = if code == KeyCode::Char(' ') { 720 } else if large { 60 } else { 1 };
                        let delta = TimeDelta::minutes(if backwards { -minutes } else { minutes });
                        let (time, _) = self.custom_time.time().overflowing_add_signed(delta);
                        self.custom_time = date.and_time(time);
                    } else if code != KeyCode::Char(' ') {
                        let next = match (large, backwards) {
                            (true, true) => date.checked_sub_months(Months::new(1)),
                            (true, false) => date.checked_add_months(Months::new(1)),
                            (false, true) => date.checked_sub_days(Days::new(1)),
                            (false, false) => date.checked_add_days(Days::new(1)),
                        };
                        if let Some(next) = next {
                            self.custom_time = next.and_time(self.custom_time.time());
                        }
                    }
                }
                _ => {}
            },
            ScheduleStage::Confirm => match key.code {
                KeyCode::Esc => self.stage = self.back,
                KeyCode::Enter => {
                    if let Some(due) = self.validate() { return ScheduleOutcome::Submit(due); }
                }
                _ => {}
            },
        }
        ScheduleOutcome::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn presets_support_vim_first_and_last() {
        let mut dialog = ScheduleDialog::new(Local::now().naive_local());
        dialog.handle_key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT));
        assert_eq!(dialog.selected, 3);
        for _ in 0..2 { dialog.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE)); }
        assert_eq!(dialog.selected, 0);
    }

    #[test]
    fn preset_counts_move_multiple_rows_and_are_consumed() {
        let mut dialog = ScheduleDialog::new(Local::now().naive_local());
        for ch in ['2', 'j'] {
            dialog.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        assert_eq!(dialog.selected, 2);
        for ch in ['2', 'k'] {
            dialog.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        assert_eq!(dialog.selected, 0);
        dialog.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        assert_eq!(dialog.selected, 1);
    }

    #[test]
    fn presets_and_custom_navigation() {
        let now = chrono::NaiveDate::from_ymd_opt(2027, 1, 4).unwrap().and_hms_opt(14, 0, 0).unwrap();
        let mut dialog = ScheduleDialog::new(now);
        assert_eq!(dialog.presets[1].0, "This evening");
        assert!(dialog.presets.iter().all(|(_, time)| *time > now));
        dialog.selected = 3;
        dialog.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(dialog.stage, ScheduleStage::Custom);
        dialog.handle_key(KeyEvent::new(KeyCode::Char('l'), KeyModifiers::NONE));
        assert_eq!(dialog.custom_time.date(), now.date().succ_opt().unwrap());
        dialog.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        dialog.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert_eq!(dialog.custom_time.time(), chrono::NaiveTime::from_hms_opt(3, 0, 0).unwrap());
    }
}

#[cfg(test)]
mod render_regressions {
    use super::*;
    use crate::app::App;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn clock_only_appears_when_both_panels_fit() {
        let config: crate::config::Config = toml::from_str("[ui]\n").unwrap();
        let mut app = App::new(&config, vec![]);
        app.setup = None;
        let mut dialog = ScheduleDialog::new(Local::now().naive_local());
        dialog.stage = ScheduleStage::Custom;
        app.schedule_input = Some(dialog);
        for (width, height, expect_clock) in [(80, 24, true), (41, 14, true), (41, 13, false), (35, 16, false), (45, 9, false)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|frame| {
                crate::ui::draw(frame, &mut app);
                let buffer = frame.buffer_mut();
                let has_clock = buffer.content.iter().any(|cell| {
                    cell.symbol().chars().any(|ch| ('\u{2801}'..='\u{28ff}').contains(&ch))
                });
                assert_eq!(has_clock, expect_clock, "{width}x{height}");
                assert!(buffer.content.iter().any(|cell| cell.symbol() == "›"));
            }).unwrap();
        }
    }
}
