//! Syntax scopes are mapped to jerc's existing palette, with no bundled themes.
//! Parse only the new side of each hunk; removals keep their original diff style.

use super::{PatchFragment, PatchTone};
use std::{path::Path, sync::LazyLock};
use syntect::{
    dumps::from_uncompressed_data,
    parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet},
};

static SYNTAXES: LazyLock<Option<SyntaxSet>> = LazyLock::new(|| {
    from_uncompressed_data(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/patch-syntax.packdump"
    )))
    .ok()
});

static TONES: LazyLock<[(Scope, PatchTone); 6]> = LazyLock::new(|| {
    [
        ("comment", PatchTone::Comment),
        ("string", PatchTone::String),
        ("constant.numeric", PatchTone::Number),
        ("storage.type", PatchTone::Type),
        ("entity.name.function", PatchTone::Function),
        ("keyword", PatchTone::Keyword),
    ]
    .map(|(scope, tone)| (Scope::new(scope).expect("static scope"), tone))
});

#[derive(Default)]
pub(super) struct Highlighter {
    syntax: Option<&'static SyntaxReference>,
    parser: Option<ParseState>,
    scopes: ScopeStack,
}

impl Highlighter {
    fn reset_hunk(&mut self) {
        self.parser = self.syntax.map(ParseState::new);
        self.scopes = ScopeStack::new();
    }

    pub(super) fn line(&mut self, line: &str, base: PatchTone) -> Option<Vec<PatchFragment>> {
        if let Some(filename) = line.strip_prefix("diff --git ") {
            let filename = filename
                .rsplit_once(" b/")
                .map_or(filename, |(_, file)| file);
            self.syntax = Path::new(filename)
                .extension()
                .and_then(|extension| extension.to_str())
                .and_then(|extension| SYNTAXES.as_ref()?.find_syntax_by_extension(extension));
            self.parser = None;
            return None;
        }
        if line.starts_with("@@") {
            self.reset_hunk();
            return None;
        }
        if !matches!(base, PatchTone::Add | PatchTone::Default) {
            return None;
        }
        let code = line.strip_prefix(['+', ' '])?;
        // Keep work bounded even for adversarial patches with one enormous line.
        if code.len() > 4096 {
            self.reset_hunk();
            return None;
        }
        let result = self.highlight(code, base);
        if result.is_none() {
            self.reset_hunk();
        }
        result.map(|mut fragments| {
            fragments.insert(
                0,
                PatchFragment {
                    text: line[..1].to_owned(),
                    tone: base,
                },
            );
            fragments
        })
    }

    fn highlight(&mut self, code: &str, base: PatchTone) -> Option<Vec<PatchFragment>> {
        let set = SYNTAXES.as_ref()?;
        let parser = self.parser.as_mut()?;
        // Syntect's line parser expects a newline to close single-line scopes.
        let operations = parser.parse_line(&format!("{code}\n"), set).ok()?;
        let mut fragments = Vec::new();
        let mut start = 0;
        for (end, operation) in operations {
            let end = end.min(code.len());
            if end > start {
                fragments.push(PatchFragment {
                    text: code.get(start..end)?.to_owned(),
                    tone: tone(&self.scopes, base),
                });
            }
            self.scopes.apply(&operation).ok()?;
            start = end;
        }
        if start < code.len() {
            fragments.push(PatchFragment {
                text: code.get(start..)?.to_owned(),
                tone: tone(&self.scopes, base),
            });
        }
        Some(fragments)
    }
}

fn tone(scopes: &ScopeStack, base: PatchTone) -> PatchTone {
    scopes
        .as_slice()
        .iter()
        .rev()
        .find_map(|&scope| {
            TONES
                .iter()
                .find_map(|&(prefix, tone)| prefix.is_prefix_of(scope).then_some(tone))
        })
        .unwrap_or(base)
}
