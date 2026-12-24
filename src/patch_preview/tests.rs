use super::{PatchTone, highlight_patch};

#[cfg(feature = "patch-syntax")]
#[test]
fn syntax_highlighting_keeps_git_diff_structure_and_source_intact() {
    let text = "diff --git a/src/main.rs b/src/main.rs\nindex 001..002 100644\n@@ -1 +1 @@\n-fn main() {}\n+fn main() { let answer = 42; }\n";
    let preview = highlight_patch(text, false);
    assert_eq!(preview.lines.len(), 5);
    assert_eq!(preview.lines[2][0].tone, PatchTone::Hunk);
    assert_eq!(preview.lines[3][0].tone, PatchTone::Remove);
    assert!(
        preview.lines[4]
            .iter()
            .any(|frag| frag.tone == PatchTone::Keyword)
    );
    assert_eq!(
        preview.lines[4]
            .iter()
            .map(|frag| frag.text.as_str())
            .collect::<String>(),
        "+fn main() { let answer = 42; }"
    );
}
#[cfg(not(feature = "patch-syntax"))]
#[test]
fn minimal_build_keeps_diff_structure_without_syntax_parsing() {
    let text = "diff --git a/src/lib.rs b/src/lib.rs\n@@ -1 +1 @@\n-old\n+new\n";
    let preview = highlight_patch(text, false);
    assert_eq!(preview.lines.len(), 4);
    assert_eq!(preview.lines[1][0].tone, PatchTone::Hunk);
    assert_eq!(preview.lines[2][0].tone, PatchTone::Remove);
    assert_eq!(preview.lines[3][0].tone, PatchTone::Add);
}

#[test]
fn no_grammar_still_highlights_additions_and_deletions() {
    let text = "diff --git a/s.txt b/s.txt\n-old\n+new";
    let preview = highlight_patch(text, false);
    assert_eq!(preview.lines[1][0].tone, PatchTone::Remove);
    assert_eq!(preview.lines[2][0].tone, PatchTone::Add);
}
