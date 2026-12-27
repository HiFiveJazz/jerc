//! Optional key aliases in keymap.toml, next to config.toml.
//! Raw terminal events are translated once; text input and modal prompts are not.
use anyhow::{Context, Result, ensure};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::Deserialize;
use std::{collections::BTreeMap, path::Path};

#[derive(Debug, Default)]
pub(crate) struct Keymap {
    mail: Vec<(KeyEvent, KeyEvent)>,
    reader: Vec<(KeyEvent, KeyEvent)>,
    compose_normal: Vec<(KeyEvent, KeyEvent)>,
    compose_review: Vec<(KeyEvent, KeyEvent)>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct File {
    mail: BTreeMap<String, String>,
    reader: BTreeMap<String, String>,
    compose_normal: BTreeMap<String, String>,
    compose_review: BTreeMap<String, String>,
}

fn parse_key(raw: &str) -> Result<KeyEvent> {
    let mut key = raw;
    let mut mods = KeyModifiers::NONE;
    while let Some((prefix, rest)) = key.split_once('-') {
        let modifier = match prefix {
            "Ctrl" => KeyModifiers::CONTROL,
            "Alt" => KeyModifiers::ALT,
            "Shift" => KeyModifiers::SHIFT,
            _ => break,
        };
        ensure!(!mods.contains(modifier), "duplicate modifier in {raw:?}");
        mods.insert(modifier);
        key = rest;
    }
    let code = match key {
        "Enter" => KeyCode::Enter,
        "Esc" => KeyCode::Esc,
        "Tab" => KeyCode::Tab,
        "Backspace" => KeyCode::Backspace,
        "Space" => KeyCode::Char(' '),
        "Up" => KeyCode::Up,
        "Down" => KeyCode::Down,
        "Left" => KeyCode::Left,
        "Right" => KeyCode::Right,
        "PageUp" => KeyCode::PageUp,
        "PageDown" => KeyCode::PageDown,
        "Home" => KeyCode::Home,
        "End" => KeyCode::End,
        "Delete" => KeyCode::Delete,
        _ => {
            let mut chars = key.chars();
            let ch = chars.next().context("empty key")?;
            ensure!(chars.next().is_none() && !ch.is_control(), "unknown key {raw:?}");
            if ch.is_ascii_uppercase() { mods.insert(KeyModifiers::SHIFT); }
            KeyCode::Char(ch)
        }
    };
    Ok(KeyEvent::new(code, mods))
}

fn convert(values: BTreeMap<String, String>) -> Result<Vec<(KeyEvent, KeyEvent)>> {
    let mut result = Vec::new();
    for (source, target) in values {
        let source = parse_key(&source)?;
        let target = parse_key(&target)?;
        ensure!(!matches!(source.code, KeyCode::Esc), "Esc cannot be remapped");
        ensure!(!result.iter().any(|(previous, _)| *previous == source), "duplicate key alias");
        result.push((source, target));
    }
    Ok(result)
}

impl Keymap {
    pub(crate) fn load(config: &Path) -> Result<Self> {
        let path = config.with_file_name("keymap.toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text).with_context(|| format!("parsing {}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn parse(text: &str) -> Result<Self> {
        let file: File = toml::from_str(text)?;
        Ok(Self {
            mail: convert(file.mail)?,
            reader: convert(file.reader)?,
            compose_normal: convert(file.compose_normal)?,
            compose_review: convert(file.compose_review)?,
        })
    }

    pub(crate) fn translate(&self, context: &str, event: KeyEvent) -> KeyEvent {
        let bindings = match context {
            "mail" => &self.mail,
            "reader" => &self.reader,
            "compose_normal" => &self.compose_normal,
            "compose_review" => &self.compose_review,
            _ => return event,
        };
        bindings.iter().find(|(source, _)| {
            source.code == event.code && source.modifiers == event.modifiers
        }).map_or(event, |(_, target)| KeyEvent {
            code: target.code, modifiers: target.modifiers, ..event
        })
    }
}

#[cfg(test)]
mod tests;
