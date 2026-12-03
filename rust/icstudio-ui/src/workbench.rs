//! gpui-kit workbench shell for ICStudio.
//!
//! Presentation only. Authoritative engineering state is read-only here; it is
//! not owned by the UI. See ADR-0002 for the migration boundary.

use std::path::{Path, PathBuf};

use gpui_kit::component::{button::Button, label::Label};
use gpui_kit::{
    Context, InteractiveElement, IntoElement, ParentElement, Render, Role, SharedString,
    StatefulInteractiveElement, Styled, TestSupportExt, Window, div,
};

use crate::project::ProjectSnapshot;

/// Placeholder text shown in the empty engineering canvas.
pub const CANVAS_PLACEHOLDER: &str =
    "Engineering canvas \u{2014} no schematic/layout rendering in the Rust shell yet";
/// Title of the application.
pub const APP_TITLE: &str = "ICStudio";

/// The top-level workbench view.
pub struct Workbench {
    snapshot: Option<ProjectSnapshot>,
    project_root: Option<PathBuf>,
}

impl Workbench {
    /// Build a workbench, optionally bound read-only to an opened project.
    pub fn new(snapshot: Option<ProjectSnapshot>, project_root: Option<PathBuf>) -> Self {
        Self {
            snapshot,
            project_root,
        }
    }

    /// Load a project read-only from a root directory.
    pub fn open(root: &Path) -> Result<Self, crate::project::ProjectStoreError> {
        let snapshot = crate::project::ProjectStore::open_snapshot(root)?;
        Ok(Self::new(Some(snapshot), Some(root.to_path_buf())))
    }

    /// Headless summary identical to `ICStudio` headless output.
    pub fn headless_summary(&self) -> String {
        match &self.snapshot {
            Some(snapshot) => snapshot.summary_json(),
            None => "ICStudio: no project opened".to_string(),
        }
    }

    fn status_text(&self) -> SharedString {
        match &self.snapshot {
            Some(snapshot) => snapshot.status_line().into(),
            None => "no project opened".into(),
        }
    }
}

impl Render for Workbench {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let status = self.status_text();
        let project_label: SharedString = match (&self.snapshot, &self.project_root) {
            (Some(s), _) => s.name.clone().into(),
            (None, Some(p)) => format!("(no project at {})", p.display()).into(),
            (None, None) => "(no project)".into(),
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(gpui_kit::rgb(0xf7f7f8))
            .text_color(gpui_kit::rgb(0x1a1a1a))
            // Title bar
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .p_2()
                    .bg(gpui_kit::rgb(0xe8e8ea))
                    .child(Label::new(APP_TITLE))
                    .child(Label::new(project_label)),
            )
            // Body: sidebar | canvas | inspector
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_grow(1.0)
                    .child(sidebar())
                    .child(
                        div()
                            .flex()
                            .flex_grow(1.0)
                            .items_center()
                            .justify_center()
                            .border_l_1()
                            .border_r_1()
                            .border_color(gpui_kit::rgb(0xd4d4d8))
                            .child(Label::new(CANVAS_PLACEHOLDER)),
                    )
                    .child(inspector(self.snapshot.as_ref())),
            )
            // Status bar
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .p_1()
                    .bg(gpui_kit::rgb(0xe8e8ea))
                    .child(
                        div()
                            .id("status")
                            .role(Role::Status)
                            .test_support()
                            .aria_label(status.clone())
                            .child(status),
                    )
                    .child(
                        Button::new("open-project")
                            .label("Open project\u{2026}")
                            .on_click(|_, _, _| {
                                // Real open-project dialog lands with project-service wiring (ADR-0002).
                            }),
                    ),
            )
    }
}

fn sidebar() -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .w(gpui_kit::px(240.))
        .p_2()
        .gap_1()
        .bg(gpui_kit::rgb(0xefeff1))
        .child(Label::new("Project"))
        .child(Label::new("Cells"))
        .child(Label::new("Layers"))
        .child(Label::new("Technology"))
}

fn inspector(snapshot: Option<&ProjectSnapshot>) -> impl IntoElement {
    let mut panel = div()
        .flex()
        .flex_col()
        .w(gpui_kit::px(240.))
        .p_2()
        .gap_1()
        .bg(gpui_kit::rgb(0xefeff1))
        .child(Label::new("Inspector"));
    if let Some(s) = snapshot {
        panel = panel
            .child(Label::new(format!("name: {}", s.name)))
            .child(Label::new(format!(
                "revision: {}",
                s.revision.to_unsigned_string()
            )))
            .child(Label::new(format!("schemaVersion: {}", s.schema_version)));
    } else {
        panel = panel.child(Label::new("nothing selected"));
    }
    panel
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext, Bounds, Point, TestAppContext, WindowBounds, WindowOptions, px, size,
    };

    #[test]
    fn headless_summary_matches_java_icstudio() {
        let none = Workbench::new(None, None);
        assert_eq!(none.headless_summary(), "ICStudio: no project opened");
    }

    #[gpui_kit::test]
    fn renders_workbench_with_status(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(800.), px(600.)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Workbench::new(None, None)),
            )
            .expect("open test window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let status = window.find("status");
            assert!(status.visible());
            assert_eq!(status.label(), Some("no project opened"));
        })
        .unwrap();
    }
}
