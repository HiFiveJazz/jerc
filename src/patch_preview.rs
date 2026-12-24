//! Bounded Git patch previews for the attachment picker. Source coloring runs
//! only when preparing a preview, never in the terminal draw loop.

#[cfg(feature = "patch-syntax")]
mod syntax;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchTone {
    Default,
    Meta,
    Hunk,
    Add,
    Remove,
    Keyword,
    String,
    Comment,
    Number,
    Function,
    Type,
}

#[derive(Debug, Clone)]
pub struct PatchFragment {
    pub text: String,
    pub tone: PatchTone,
}

#[derive(Debug, Clone)]
pub struct PatchPreview {
    pub lines: Vec<Vec<PatchFragment>>,
    pub truncated: bool,
}

fn diff_tone(line: &str) -> PatchTone {
    if line.starts_with("diff --git ")
        || line.starts_with("index ")
        || line.starts_with("--- ")
        || line.starts_with("+++ ")
        || line.starts_with("new file mode")
        || line.starts_with("deleted file mode")
    {
        PatchTone::Meta
    } else if line.starts_with("@@") || line.starts_with("\\ No newline") {
        PatchTone::Hunk
    } else if line.starts_with('+') {
        PatchTone::Add
    } else if line.starts_with('-') {
        PatchTone::Remove
    } else {
        PatchTone::Default
    }
}

fn plain_line(line: &str, tone: PatchTone) -> Vec<PatchFragment> {
    vec![PatchFragment {
        text: line.to_owned(),
        tone,
    }]
}

pub fn highlight_patch(text: &str, truncated: bool) -> PatchPreview {
    // The file picker already bounds text reads to 24 KiB and 180 rows.
    const MAX_ROWS: usize = 180;
    #[cfg(feature = "patch-syntax")]
    let mut highlighter = syntax::Highlighter::default();

    let lines = text
        .lines()
        .take(MAX_ROWS)
        .map(|line| {
            let tone = diff_tone(line);
            #[cfg(feature = "patch-syntax")]
            if let Some(fragments) = highlighter.line(line, tone) {
                return fragments;
            }
            plain_line(line, tone)
        })
        .collect();
    PatchPreview {
        lines,
        truncated: truncated || text.lines().count() > MAX_ROWS,
    }
}

#[cfg(test)]
mod tests;
