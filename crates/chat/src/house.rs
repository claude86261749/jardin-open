//! Instructions the app adds to every conversation, so answers come back as text it can show.
//!
//! - **Plain text from the Gemini app.** The app has interactive and visual features (quizzes
//!   and flashcards in a side panel, Canvas documents, mini-apps, image generation, Workspace
//!   actions, timelines, inline definitions, suggested follow-ups). None of them reach this app
//!   as text, and the app has no setting to turn them off (checked December 2026: not in
//!   Settings, the "+" tools menu or Developer Mode), so the model is asked not to use them.
//! - **Files.** The model writes a file as a line "File: `name`" followed by a `~~~~`-fenced
//!   block with the whole content. `jardin_pages::files_in` finds these and the runner saves
//!   them with your uploads, to download or attach again.
//!
//! Runner settings turn each part off (`plain_answers`, `output_files`). The texts are the ones
//! the Python server sent, word for word: the sites' answers were tested against them.

use crate::settings::RunnerSettings;

pub const PLAIN: &str = "This conversation is shown in a plain-text program that only sees the text of your answers. Write everything as Markdown text in the answer itself (tables, lists, code blocks, LaTeX maths between $ signs).
Do not use any of the Gemini app's interactive, visual or connected features, because none of them can be shown here: no interactive quizzes, flashcards or questionnaires, no Canvas or immersive documents, no interactive visualizations, charts or mini-apps, no image generation or editing, no image galleries, no structured timelines or step-by-step sequence widgets, no inline definitions or explain-links for terms, no Google Workspace actions (Gmail, Drive, Docs, Sheets, Calendar, Keep, Tasks), and no suggested next-step prompts or follow-up buttons. For a quiz, write the questions as text and give the answers at the end.";

pub const FILES: &str = "When the user asks for a file, or the output is naturally a file (a script, a data file such as CSV or JSON, a document, a config, a web page), write each file as a line with the file name in backticks, then the file's complete content (no \"...\" placeholders) in a block fenced with four tildes, like this:
File: `name.ext`
~~~~ext
content
~~~~
Always tildes (~~~~), never backticks, for these file blocks, so code blocks inside the file (in a Markdown file, say) stay part of it. The program saves these blocks as downloadable files. Use this only for files, not for short code examples.";

/// What a site's conversations are told, for these settings. `wants_plain` is whether the site
/// has widgets to ask away (the Gemini app); `structured` whether the chat wants JSON
/// (Structured outputs), where file blocks would break the answer.
pub fn instructions(wants_plain: bool, cfg: &RunnerSettings, structured: bool) -> String {
    let mut parts = Vec::new();
    if wants_plain && cfg.plain_answers {
        parts.push(PLAIN);
    }
    if cfg.output_files && !structured {
        parts.push(FILES);
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instructions_follow_the_settings() {
        let on = RunnerSettings::default();
        assert_eq!(
            instructions(true, &on, false),
            format!("{PLAIN}\n\n{FILES}")
        );
        assert_eq!(
            instructions(false, &on, false),
            FILES,
            "AI Studio has no widgets to ask away"
        );
        assert_eq!(
            instructions(true, &on, true),
            PLAIN,
            "no file blocks in structured output"
        );
        assert_eq!(instructions(false, &on, true), "");
        let off = RunnerSettings {
            plain_answers: false,
            output_files: false,
            ..Default::default()
        };
        assert_eq!(instructions(true, &off, false), "");
        let files_only = RunnerSettings {
            plain_answers: false,
            ..Default::default()
        };
        assert_eq!(instructions(true, &files_only, false), FILES);
    }

    #[test]
    fn texts_are_unchanged() {
        assert!(PLAIN.starts_with("This conversation is shown in a plain-text program"));
        assert!(FILES.contains("File: `name.ext`\n~~~~ext\ncontent\n~~~~\n"));
        assert!(
            FILES.contains("downloadable files"),
            "the end-to-end test looks for this"
        );
    }
}
