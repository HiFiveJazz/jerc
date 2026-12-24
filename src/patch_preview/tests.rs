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

#[cfg(feature = "patch-syntax")]
#[test]
fn rust_scopes_preserve_multiline_state_and_reset_between_hunks_and_files() {
    let text = concat!(
        "diff --git a/a.rs b/a.rs\n",
        "@@ -1,2 +1,5 @@\n",
        "+/* nested /* inner */\n",
        "+still comment */ let café = 42;\n",
        "+let raw = r##\"one \"#\n",
        "+two\"##; fn run() {}\n",
        "+// unfinished\n",
        "@@ -15 +18 @@\n",
        "+fn next() {}\n",
        "diff --git a/README b/README\n",
        "@@ -1 +1 @@\n",
        "+fn plain() {}\n",
        "diff --git a/a.c b/a.c\n",
        "@@ -1 +1,2 @@\n",
        "+#include <stdio.h>\n",
        "+int main(void) { return 0; }\n",
    );
    let preview = highlight_patch(text, false);
    for (line, fragments) in text.lines().zip(&preview.lines) {
        assert_eq!(
            fragments
                .iter()
                .map(|f| f.text.as_str())
                .collect::<String>(),
            line
        );
    }
    let has = |row: usize, tone: PatchTone, text: &str| {
        preview.lines[row]
            .iter()
            .any(|f| f.tone == tone && f.text.contains(text))
    };
    assert!(has(3, PatchTone::Comment, "still comment"));
    assert!(has(3, PatchTone::Keyword, "let"));
    assert!(has(3, PatchTone::Number, "42"));
    assert!(has(5, PatchTone::String, "two"));
    assert!(has(5, PatchTone::Function, "run"));
    assert!(has(8, PatchTone::Keyword, "fn"));
    assert_eq!(preview.lines[11].len(), 1);
    assert!(has(14, PatchTone::Keyword, "#include"));
    assert!(has(15, PatchTone::Type, "int"));
    assert!(has(15, PatchTone::Function, "main"));
}

#[cfg(feature = "patch-syntax")]
#[test]
fn removed_lines_do_not_change_new_source_syntax() {
    let text = "diff --git a/a.c b/a.c\n@@ -1 +1 @@\n-/*\n+int value = 4;\n";
    let preview = highlight_patch(text, false);
    assert_eq!(preview.lines[2][0].tone, PatchTone::Remove);
    assert!(preview.lines[3].iter().any(|f| f.tone == PatchTone::Type));
}

#[test]
fn limit_preview_rows() {
    let text = "+line\n".repeat(181);
    let preview = highlight_patch(&text, false);
    assert_eq!(preview.lines.len(), 180);
    assert!(preview.truncated);
}
