//! A project's file shown in a tab, so it can be read without leaving the app. Markdown is
//! rendered and other text is shown as code. The tab reads the file again when it changes.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use gpui_kit::component::text::TextView;
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::theme::*;

/// How often the tab checks whether the file changed.
const CHECK_EVERY: Duration = Duration::from_secs(1);

/// The largest file the tab shows.
const MAX_BYTES: u64 = 2 * 1024 * 1024;

/// What a file tab asks of the tab strip.
pub enum FileEvent {
    /// Open the file in the user's editor.
    Edit(PathBuf),
}

pub struct FileView {
    path: PathBuf,
    /// The Markdown to show, or why the file cannot be shown.
    page: Option<Result<String, String>>,
    stamp: Option<(u64, Option<SystemTime>)>,
    _watch: Task<()>,
}

impl EventEmitter<FileEvent> for FileView {}

impl FileView {
    pub fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let watch = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            loop {
                if this.update(cx, |view, cx| view.reload(cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(CHECK_EVERY).await;
            }
        });
        FileView {
            path,
            page: None,
            stamp: None,
            _watch: watch,
        }
    }

    /// The file's name.
    pub fn title(&self) -> String {
        self.path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.to_string_lossy().into_owned())
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let meta = fs::metadata(&self.path).ok();
        let stamp = meta.as_ref().map(|m| (m.len(), m.modified().ok()));
        if stamp == self.stamp && self.page.is_some() {
            return;
        }
        self.stamp = stamp;
        self.page = Some(match meta {
            None => Err("This file could not be read. It may have been moved or deleted.".into()),
            Some(m) if m.is_dir() => Err("This is a folder, not a file.".into()),
            Some(m) if m.len() > MAX_BYTES => Err(format!(
                "This file is too large to show here ({} KB). Open it in your editor instead.",
                m.len() / 1024
            )),
            Some(_) => match fs::read(&self.path) {
                Ok(bytes) => page(&self.path, &bytes),
                Err(e) => Err(format!("This file could not be read: {e}")),
            },
        });
        cx.notify();
    }
}

/// The Markdown that shows a file: a Markdown file as itself, and other text as a code block.
/// A file that is not UTF-8 text cannot be shown.
pub fn page(path: &Path, bytes: &[u8]) -> Result<String, String> {
    let binary = || "This file is not text, so it cannot be shown here.".to_string();
    if bytes.contains(&0) {
        return Err(binary());
    }
    let text = std::str::from_utf8(bytes).map_err(|_| binary())?;
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if matches!(ext.as_str(), "md" | "markdown") {
        return Ok(text.to_string());
    }
    // The fence must be longer than any run of backticks in the file, so the file cannot end it.
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let body = text.strip_suffix('\n').unwrap_or(text);
    Ok(format!("{fence}{ext}\n{body}\n{fence}\n"))
}

impl Render for FileView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let path = self.path.clone();
        let toolbar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(20.0))
            .py(px(10.0))
            .border_b_1()
            .border_color(themed(BORDER))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .text_size(px(SIZE_SM))
                    .text_color(themed(SECONDARY))
                    .child(self.path.to_string_lossy().into_owned()),
            )
            .child(button("file-edit", "Open in editor").on_click(cx.listener(
                move |_, _, _, cx| {
                    cx.emit(FileEvent::Edit(path.clone()));
                },
            )));
        let body = match &self.page {
            None => div(),
            Some(Err(why)) => div()
                .p(px(24.0))
                .text_color(themed(SECONDARY))
                .child(why.clone()),
            Some(Ok(markdown)) => div().px(px(28.0)).py(px(22.0)).max_w(px(1000.0)).child(
                TextView::markdown(
                    SharedString::from(format!("file-{}", self.path.display())),
                    markdown.clone(),
                )
                .selectable(true),
            ),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(themed(BACKGROUND))
            .child(toolbar)
            .child(
                div()
                    .id("file-body")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::page;
    use std::path::Path;

    #[test]
    fn a_markdown_file_is_shown_as_itself() {
        let text = "# Plan\n\nSome *notes*.\n";
        assert_eq!(
            page(Path::new("/src/plan.md"), text.as_bytes()),
            Ok(text.into())
        );
    }

    #[test]
    fn other_text_is_a_code_block_that_its_own_backticks_cannot_close() {
        let text = "let s = \"````\";\n";
        assert_eq!(
            page(Path::new("/src/main.rs"), text.as_bytes()),
            Ok("`````rs\nlet s = \"````\";\n`````\n".into())
        );
        assert_eq!(
            page(Path::new("/src/Makefile"), b"all:\n"),
            Ok("```\nall:\n```\n".into())
        );
    }

    #[test]
    fn a_binary_file_is_not_shown() {
        assert!(page(Path::new("/src/a.png"), &[0x89, b'P', 0, 1]).is_err());
        assert!(page(Path::new("/src/a.bin"), &[0xff, 0xfe, 0xfd]).is_err());
    }
}
