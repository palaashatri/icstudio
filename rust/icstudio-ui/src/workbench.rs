//! gpui-kit workbench shell for ICStudio.
//!
//! Presentation only. Authoritative engineering state is read-only here; it is
//! not owned by the UI. See ADR-0002 for the migration boundary.

use std::path::{Path, PathBuf};

use gpui_kit::component::{button::Button, label::Label};
use gpui_kit::{
    ClickEvent, Context, InteractiveElement, IntoElement, ParentElement, Render, Role,
    SharedString, StatefulInteractiveElement, Styled, TestSupportExt, Window, div,
};

use crate::project::{ObjectId, ProjectSnapshot};

/// Placeholder text shown in the empty engineering canvas.
pub const CANVAS_PLACEHOLDER: &str =
    "Engineering canvas \u{2014} no schematic/layout rendering in the Rust shell yet";
/// Title of the application.
pub const APP_TITLE: &str = "ICStudio";

/// What a hierarchy row points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectionKind {
    Library,
    Cell,
    View,
}

impl SelectionKind {
    fn label(self) -> &'static str {
        match self {
            SelectionKind::Library => "library",
            SelectionKind::Cell => "cell",
            SelectionKind::View => "view",
        }
    }
}

/// UI-only selection of an object in the open snapshot.
///
/// The snapshot remains authoritative; this only remembers which object the
/// inspector should describe.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Selection {
    kind: SelectionKind,
    name: String,
    id: ObjectId,
}

/// The top-level workbench view.
pub struct Workbench {
    snapshot: Option<ProjectSnapshot>,
    project_root: Option<PathBuf>,
    selection: Option<Selection>,
}

impl Workbench {
    /// Build a workbench, optionally bound read-only to an opened project.
    pub fn new(snapshot: Option<ProjectSnapshot>, project_root: Option<PathBuf>) -> Self {
        Self {
            snapshot,
            project_root,
            selection: None,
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                    .child(sidebar(self.snapshot.as_ref(), self.selection.as_ref(), cx))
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
                    .child(inspector(self.snapshot.as_ref(), self.selection.as_ref())),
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

/// Project hierarchy: libraries -> cells -> views, in `BTreeMap` (lexicographic)
/// order so the rows are deterministic.
fn sidebar(
    snapshot: Option<&ProjectSnapshot>,
    selection: Option<&Selection>,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let mut panel = div()
        .flex()
        .flex_col()
        .w(gpui_kit::px(240.))
        .p_2()
        .gap_1()
        .bg(gpui_kit::rgb(0xefeff1))
        .child(Label::new("Project"));

    let Some(snapshot) = snapshot else {
        return panel.child(Label::new("no project opened"));
    };

    let counts = snapshot.hierarchy_counts();
    panel = panel.child(Label::new(format!(
        "{} libraries \u{00b7} {} cells \u{00b7} {} views",
        counts.libraries, counts.cells, counts.views
    )));

    let is_selected =
        |kind: SelectionKind, id: ObjectId| selection.is_some_and(|s| s.kind == kind && s.id == id);

    for library in snapshot.libraries.values() {
        panel = panel.child(hierarchy_row(
            cx,
            Selection {
                kind: SelectionKind::Library,
                name: library.name.clone(),
                id: library.id,
            },
            library.name.clone(),
            0,
            is_selected(SelectionKind::Library, library.id),
        ));
        for cell in library.cells.values() {
            panel = panel.child(hierarchy_row(
                cx,
                Selection {
                    kind: SelectionKind::Cell,
                    name: cell.name.clone(),
                    id: cell.id,
                },
                format!("{}/{}", library.name, cell.name),
                1,
                is_selected(SelectionKind::Cell, cell.id),
            ));
            for view in cell.views.values() {
                panel = panel.child(hierarchy_row(
                    cx,
                    Selection {
                        kind: SelectionKind::View,
                        name: view.name.clone(),
                        id: view.id,
                    },
                    format!("{}/{}/{}", library.name, cell.name, view.name),
                    2,
                    is_selected(SelectionKind::View, view.id),
                ));
            }
        }
    }
    panel
}

fn hierarchy_row(
    cx: &mut Context<Workbench>,
    selection: Selection,
    path: String,
    depth: usize,
    is_selected: bool,
) -> impl IntoElement {
    let display = path.replace('/', " / ");
    let row_id = format!("hierarchy-{}-{path}", selection.kind.label());
    let click_selection = selection.clone();
    let on_click = cx.listener(
        move |this: &mut Workbench, _: &ClickEvent, _: &mut Window, cx: &mut Context<Workbench>| {
            this.selection = Some(click_selection.clone());
            cx.notify();
        },
    );

    let mut row = div()
        .id(row_id.clone())
        .test_support()
        .role(Role::TreeItem)
        .aria_label(display.clone())
        .aria_selected(is_selected)
        .on_click(on_click)
        .flex()
        .flex_row()
        .items_center()
        .h(gpui_kit::px(22.))
        .pl(gpui_kit::px(8.0 + depth as f32 * 14.0))
        .pr_2()
        .rounded_md()
        .cursor_pointer()
        .child(Label::new(display).id(format!("{row_id}-label")));

    if is_selected {
        row = row.bg(gpui_kit::rgb(0xdbeafe));
    } else {
        row = row.hover(|style| style.bg(gpui_kit::rgb(0xe4e4e7)));
    }
    row
}

fn inspector(
    snapshot: Option<&ProjectSnapshot>,
    selection: Option<&Selection>,
) -> impl IntoElement {
    let mut panel = div()
        .flex()
        .flex_col()
        .w(gpui_kit::px(240.))
        .p_2()
        .gap_1()
        .bg(gpui_kit::rgb(0xefeff1))
        .child(Label::new("Inspector"));

    let Some(snapshot) = snapshot else {
        return panel.child(Label::new("nothing selected"));
    };

    panel = panel
        .child(Label::new(format!("name: {}", snapshot.name)).id("inspector-project-name"))
        .child(
            Label::new(format!(
                "revision: {}",
                snapshot.revision.to_unsigned_string()
            ))
            .id("inspector-revision"),
        )
        .child(
            Label::new(format!("schemaVersion: {}", snapshot.schema_version))
                .id("inspector-schema"),
        );

    match selection {
        Some(selected) => panel
            .child(Label::new(format!("kind: {}", selected.kind.label())).id("inspector-kind"))
            .child(Label::new(format!("name: {}", selected.name)).id("inspector-name"))
            .child(Label::new(format!("id: {}", selected.id.to_hex())).id("inspector-id")),
        None => panel.child(Label::new("selection: none").id("inspector-selection")),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::project::{Project, Revision};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext, Bounds, Point, TestAppContext, WindowBounds, WindowOptions, px, size,
    };

    #[test]
    fn headless_summary_matches_java_icstudio() {
        let none = Workbench::new(None, None);
        assert_eq!(none.headless_summary(), "ICStudio: no project opened");
    }

    fn fixture_snapshot() -> ProjectSnapshot {
        Project::restore(
            ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
            "demo",
            Revision(3),
            BTreeMap::new(),
        )
        .expect("restore fixture project")
        .with_library_added("analog")
        .expect("add library")
        .with_cell_added("analog", "inverter")
        .expect("add cell")
        .with_view_added("analog", "inverter", "schematic", "schematic")
        .expect("add view")
        .snapshot()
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

    #[gpui_kit::test]
    fn renders_hierarchy_and_inspector_selection(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let snapshot = fixture_snapshot();
        let view_id = snapshot.libraries["analog"].cells["inverter"].views["schematic"].id;
        let expected_view_id = format!("id: {}", view_id.to_hex());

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
                |_, cx| cx.new(|_| Workbench::new(Some(snapshot), None)),
            )
            .expect("open test window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);

            let library = window.find("hierarchy-library-analog");
            assert!(library.visible());
            assert_eq!(library.role(), Some(Role::TreeItem));
            assert_eq!(library.label(), Some("analog"));

            let cell = window.find("hierarchy-cell-analog/inverter");
            assert_eq!(cell.label(), Some("analog / inverter"));

            let view = window.find("hierarchy-view-analog/inverter/schematic");
            assert_eq!(view.label(), Some("analog / inverter / schematic"));
            assert_eq!(view.selected(), Some(false));

            window.click("hierarchy-view-analog/inverter/schematic", cx);

            let view = window.find("hierarchy-view-analog/inverter/schematic");
            assert_eq!(view.selected(), Some(true));

            assert_eq!(window.find("inspector-kind").value(), Some("kind: view"));
            assert_eq!(
                window.find("inspector-name").value(),
                Some("name: schematic")
            );
            assert_eq!(
                window.find("inspector-id").value(),
                Some(expected_view_id.as_str())
            );
            assert_eq!(
                window.find("inspector-project-name").value(),
                Some("name: demo")
            );
            assert_eq!(
                window.find("inspector-revision").value(),
                Some("revision: 3")
            );
            assert_eq!(
                window.find("inspector-schema").value(),
                Some("schemaVersion: 1")
            );
        })
        .unwrap();
    }
}
