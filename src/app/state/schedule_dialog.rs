//! Local-time scheduling. Only an explicitly confirmed, valid instant reaches the outbox.
use chrono::{Datelike, Days, Local, LocalResult, Months, NaiveDateTime, TimeDelta, TimeZone, Timelike};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScheduleStage { Presets, Custom, Confirm }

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
            error: None, help: false, help_query: String::new(), help_selected: 0, help_scroll: 0, back: ScheduleStage::Presets,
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
        use crate::app::HelpEntry;
        match self.stage {
            ScheduleStage::Presets => &[
                HelpEntry { category: "Navigation", key: "j / k / ↑ / ↓", description: "select delivery time" },
                HelpEntry { category: "Actions", key: "Enter", description: "select preset or custom date" },
                HelpEntry { category: "Actions", key: "Esc", description: "return to email review" },
            ],
            ScheduleStage::Custom => &[
                HelpEntry { category: "Navigation", key: "j / k", description: "select date or time field" },
                HelpEntry { category: "Date & time", key: "h / l", description: "previous/next day or minute" },
                HelpEntry { category: "Date & time", key: "H / L", description: "previous/next month or hour" },
                HelpEntry { category: "Date & time", key: "Space", description: "toggle AM/PM or add 12 hours" },
                HelpEntry { category: "Actions", key: "Enter", description: "review delivery time" },
                HelpEntry { category: "Actions", key: "Esc", description: "return to presets" },
            ],
            ScheduleStage::Confirm => &[
                HelpEntry { category: "Actions", key: "Enter", description: "confirm scheduled send" },
                HelpEntry { category: "Actions", key: "Esc", description: "edit delivery time" },
            ],
        }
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
        match self.stage {
            ScheduleStage::Presets => match key.code {
                KeyCode::Esc => return ScheduleOutcome::Close,
                KeyCode::Down | KeyCode::Char('j') => self.selected = (self.selected + 1).min(3),
                KeyCode::Up | KeyCode::Char('k') => self.selected = self.selected.saturating_sub(1),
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
