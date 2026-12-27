//! Action-named keybindings, shared with the searchable help palette.
use anyhow::{Context, Result, ensure};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io::Write, path::{Path, PathBuf}};
use super::HelpEntry;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
enum Keys { One(String), Many(Vec<String>) }

impl Keys {
    fn names(&self) -> Vec<&str> {
        match self { Self::One(key) => vec![key], Self::Many(keys) => keys.iter().map(String::as_str).collect() }
    }
    fn label(&self) -> String { self.names().join(" / ") }
}

type Bindings = BTreeMap<String, Keys>;
type Translation = Vec<(KeyEvent, KeyEvent)>;

const CONTEXTS: &[&str] = &["mail", "reader", "compose_normal", "compose_review"];

#[derive(Debug, Default)]
pub(crate) struct Keymap {
    file: BTreeMap<String, Bindings>,
    translations: BTreeMap<String, Translation>,
    path: Option<PathBuf>,
}

fn entries(context: &str) -> Vec<&'static HelpEntry> {
    let all = match context {
        "mail" | "reader" => super::HELP_ENTRIES,
        "compose_normal" => super::COMPOSE_HELP_ENTRIES,
        "compose_review" => super::SEND_PREVIEW_HELP_ENTRIES,
        _ => return Vec::new(),
    };
    all.iter().filter(|entry| match context {
        "mail" => !matches!(entry.category, "Message" | "Global search" | "Scheduled"),
        "reader" => !matches!(entry.category, "Global search" | "Scheduled")
            && !(entry.category == "Mail actions" && matches!(entry.key, "m" | "v / V"))
            && !(entry.category == "Navigation" && matches!(entry.key, "o" | "O" | "t" | "/" | "F" | "Enter")),
        "compose_review" => entry.category != "Schedule",
        "compose_normal" => entry.category != "Send preview",
        _ => true,
    }).collect()
}

fn defaults() -> BTreeMap<String, Bindings> {
    CONTEXTS.iter().map(|&context| {
        (context.to_owned(), entries(context).into_iter().map(|entry|
            (entry.description.to_owned(), Keys::One(entry.key.to_owned()))).collect())
    }).collect()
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


fn same(a: KeyEvent, b: KeyEvent) -> bool {
    a.code == b.code && a.modifiers == b.modifiers
}

// Compound help rows may describe several different actions or Vim sequences.
// Keep those fixed rather than incorrectly treating each sequence as an alias.
fn canonical(entry: &HelpEntry) -> Option<KeyEvent> {
    let key = parse_key(entry.key).ok()?;
    (!matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('?'))).then_some(key)
}

fn event_name(key: KeyEvent) -> Result<String> {
    let mut name = String::new();
    if key.modifiers.contains(KeyModifiers::CONTROL) { name.push_str("Ctrl-"); }
    if key.modifiers.contains(KeyModifiers::ALT) { name.push_str("Alt-"); }
    if key.modifiers.contains(KeyModifiers::SHIFT) && !matches!(key.code, KeyCode::Char(ch) if ch.is_ascii_uppercase()) {
        name.push_str("Shift-");
    }
    let code = match key.code {
        KeyCode::Char(' ') => "Space".into(),
        KeyCode::Char(ch) if !ch.is_control() => ch.to_string(),
        KeyCode::Backspace => "Backspace".into(),
        KeyCode::Tab => "Tab".into(),
        KeyCode::Up => "Up".into(),
        KeyCode::Down => "Down".into(),
        KeyCode::Left => "Left".into(),
        KeyCode::Right => "Right".into(),
        KeyCode::PageUp => "PageUp".into(),
        KeyCode::PageDown => "PageDown".into(),
        KeyCode::Home => "Home".into(),
        KeyCode::End => "End".into(),
        KeyCode::Delete => "Delete".into(),
        _ => anyhow::bail!("That key is reserved or unsupported"),
    };
    name.push_str(&code);
    parse_key(&name)?;
    Ok(name)
}

impl Keymap {
    pub(crate) fn load(config: &Path) -> Result<Self> {
        let path = config.with_file_name("keymap.toml");
        let mut map = match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text).with_context(|| format!("parsing {}", path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let map = Self::from_file(defaults())?;
                if !cfg!(test) { Self::write(&path, &map.file, true)?; }
                map
            }
            Err(error) => return Err(error).with_context(|| format!("reading {}", path.display())),
        };
        map.path = Some(path);
        Ok(map)
    }

    fn write(path: &Path, file: &BTreeMap<String, Bindings>, create: bool) -> Result<()> {
        let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        writeln!(temp, "# jerc keybindings. Action names match ?; a list assigns multiple keys.")?;
        writeln!(temp, "# Compound Vim sequences and reserved confirmation keys are fixed.")?;
        temp.write_all(toml::to_string_pretty(file)?.as_bytes())?;
        temp.as_file().sync_all()?;
        if create { temp.persist_noclobber(path)?; } else { temp.persist(path)?; }
        Ok(())
    }

    fn parse(text: &str) -> Result<Self> {
        Self::from_file(toml::from_str(text)?)
    }

    fn from_file(file: BTreeMap<String, Bindings>) -> Result<Self> {
        let mut translations = BTreeMap::new();
        for (context, bindings) in &file {
            ensure!(CONTEXTS.contains(&context.as_str()), "unknown keymap section {context}");
            let catalog = entries(context);
            let mut changed = Vec::new();
            let mut removed = Vec::new();
            let mut assigned = Vec::new();
            for (name, keys) in bindings {
                if let Some(entry) = catalog.iter().find(|entry| entry.description == name) {
                    if keys.label() == entry.key { continue; }
                    let target = canonical(entry).with_context(|| format!("fixed keybinding: {name}"))?;
                    ensure!(!keys.names().is_empty(), "empty keybinding: {name}");
                    for raw in keys.names() {
                        let source = parse_key(raw)?;
                        ensure!(!matches!(source.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('?')), "reserved key {raw}");
                        ensure!(!assigned.iter().any(|&prior| same(prior, source)), "duplicate key {raw}");
                        // Do not steal a fixed command or the canonical key of a different action.
                        for other in &catalog {
                            if other.description == name { continue; }
                            if other.key.split(" / ").any(|part| parse_key(part).is_ok_and(|event| same(event, source))) {
                                anyhow::bail!("Key {raw} is reserved for {}", other.description);
                            }
                        }
                        assigned.push(source);
                        changed.push((source, target));
                    }
                    removed.push(target);
                } else {
                    // Backward compatibility with pre-1.0 shortcut-to-shortcut aliases.
                    let source = parse_key(name).with_context(|| format!("unknown action {name}"))?;
                    ensure!(source.code != KeyCode::Esc && keys.names().len() == 1, "invalid legacy alias");
                    let target = parse_key(keys.names()[0])?;
                    ensure!(!assigned.iter().any(|&prior| same(prior, source)), "duplicate key alias");
                    assigned.push(source);
                    changed.push((source, target));
                }
            }
            for target in removed {
                if !assigned.iter().any(|&source| same(source, target)) {
                    changed.push((target, KeyEvent::new(KeyCode::Null, KeyModifiers::NONE)));
                }
            }
            translations.insert(context.clone(), changed);
        }
        Ok(Self { file, translations, path: None })
    }

    pub(crate) fn display_key(&self, context: &str, entry: &HelpEntry) -> String {
        // The main palette documents both browser and reader-specific actions.
        let scope = if context == "mail" && entry.category == "Message" { "reader" } else if context == "reader" &&
            (entry.category == "Navigation" || entry.category == "Mail actions") &&
            !entries("reader").contains(&entry) { "mail" } else { context };
        self.file.get(scope).and_then(|map| map.get(entry.description)).map_or_else(|| entry.key.to_owned(), Keys::label)
    }

    pub(crate) fn rebind(&mut self, context: &str, entry: &HelpEntry, key: KeyEvent) -> Result<()> {
        let scope = if context == "mail" && entry.category == "Message" { "reader" }
            else if context == "reader" && (entry.category == "Navigation" || entry.category == "Mail actions")
                && !entries("reader").contains(&entry) { "mail" } else { context };
        ensure!(entries(scope).contains(&entry) && canonical(entry).is_some(), "This shortcut is fixed or has multiple Vim actions");
        let path = self.path.clone().context("No writable keymap file for this session")?;
        let mut file = defaults();
        for (section, values) in &self.file {
            file.entry(section.clone()).or_default().extend(values.clone());
        }
        file.entry(scope.to_owned()).or_default().insert(entry.description.to_owned(), Keys::One(event_name(key)?));
        let mut updated = Self::from_file(file)?;
        Self::write(&path, &updated.file, false)?;
        updated.path = Some(path);
        *self = updated;
        Ok(())
    }

    pub(crate) fn translate(&self, context: &str, event: KeyEvent) -> KeyEvent {
        self.translations.get(context).and_then(|bindings| bindings.iter().find(|(source, _)| same(*source, event)))
            .map_or(event, |(_, target)| KeyEvent { code: target.code, modifiers: target.modifiers, ..event })
    }
}

#[cfg(test)]
mod tests;
