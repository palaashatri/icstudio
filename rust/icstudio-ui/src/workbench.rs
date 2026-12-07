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
use icstudio_schematic::Schematic;

use crate::project::{ObjectId, ProjectSnapshot};
use crate::schematic_scene::{PIN_RADIUS, SceneInstance, ScenePin, SchematicScene, WireSegment};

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

/// Schematic canvas state: the laid-out scene plus the selected instance.
struct SchematicCanvas {
    scene: SchematicScene,
    selected: Option<String>,
}

/// The top-level workbench view.
pub struct Workbench {
    snapshot: Option<ProjectSnapshot>,
    project_root: Option<PathBuf>,
    selection: Option<Selection>,
    schematic: Option<SchematicCanvas>,
}

impl Workbench {
    /// Build a workbench, optionally bound read-only to an opened project.
    pub fn new(snapshot: Option<ProjectSnapshot>, project_root: Option<PathBuf>) -> Self {
        Self {
            snapshot,
            project_root,
            selection: None,
            schematic: None,
        }
    }

    /// Attaches a schematic to the centre canvas, laid out deterministically.
    pub fn with_schematic(mut self, schematic: Schematic) -> Self {
        self.schematic = Some(SchematicCanvas {
            scene: SchematicScene::layout(&schematic),
            selected: None,
        });
        self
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
                    .child(canvas(self.schematic.as_ref(), cx))
                    .child(inspector(
                        self.snapshot.as_ref(),
                        self.selection.as_ref(),
                        self.schematic.as_ref(),
                    )),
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

/// Centre canvas: the schematic scene when one is attached, the placeholder otherwise.
fn canvas(schematic: Option<&SchematicCanvas>, cx: &mut Context<Workbench>) -> impl IntoElement {
    let mut area = div()
        .flex_grow(1.0)
        .relative()
        .overflow_hidden()
        .border_l_1()
        .border_r_1()
        .border_color(gpui_kit::rgb(0xd4d4d8))
        .bg(gpui_kit::rgb(0xffffff));

    let Some(schematic) = schematic else {
        return area
            .flex()
            .items_center()
            .justify_center()
            .child(Label::new(CANVAS_PLACEHOLDER));
    };

    // Wires first so instance boxes paint over them.
    for (index, wire) in schematic.scene.wires().iter().enumerate() {
        area = area.child(wire_segment(wire, index));
    }
    for instance in schematic.scene.instances() {
        let selected = schematic.selected.as_deref() == Some(instance.name());
        area = area.child(instance_box(instance, selected, cx));
    }
    area
}

/// One thin div per orthogonal wire segment.
fn wire_segment(wire: &WireSegment, index: usize) -> impl IntoElement {
    let from = wire.from();
    let to = wire.to();
    div()
        .id(format!("schematic-wire-{}-{index}", wire.net()))
        .absolute()
        .left(gpui_kit::px(from.x.min(to.x)))
        .top(gpui_kit::px(from.y.min(to.y)))
        .w(gpui_kit::px((to.x - from.x).abs().max(1.0)))
        .h(gpui_kit::px((to.y - from.y).abs().max(1.0)))
        .bg(gpui_kit::rgb(0x71717a))
}

/// One absolutely positioned, clickable instance box with pin dots.
fn instance_box(
    instance: &SceneInstance,
    selected: bool,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let name = instance.name().to_string();
    let rect = instance.rect();
    let subtitle = if instance.model().is_empty() {
        instance.master().to_string()
    } else {
        instance.model().to_string()
    };
    let click_name = name.clone();
    let on_click = cx.listener(
        move |this: &mut Workbench, _: &ClickEvent, _: &mut Window, cx: &mut Context<Workbench>| {
            if let Some(schematic) = this.schematic.as_mut() {
                schematic.selected = Some(click_name.clone());
            }
            cx.notify();
        },
    );

    let mut card = div()
        .id(format!("schematic-instance-{name}"))
        .test_support()
        .role(Role::ListItem)
        .aria_label(name.clone())
        .aria_selected(selected)
        .on_click(on_click)
        .absolute()
        .left(gpui_kit::px(rect.x))
        .top(gpui_kit::px(rect.y))
        .w(gpui_kit::px(rect.width))
        .h(gpui_kit::px(rect.height))
        .rounded_md()
        .border_1()
        .cursor_pointer()
        .bg(if selected {
            gpui_kit::rgb(0xdbeafe)
        } else {
            gpui_kit::rgb(0xffffff)
        })
        .border_color(if selected {
            gpui_kit::rgb(0x2563eb)
        } else {
            gpui_kit::rgb(0xa1a1aa)
        })
        .hover(|style| style.bg(gpui_kit::rgb(0xf4f4f5)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .child(Label::new(name.clone()).id(format!("schematic-instance-{name}-title")))
                .child(Label::new(subtitle).id(format!("schematic-instance-{name}-model"))),
        );

    for pin in instance.pins() {
        card = card.child(pin_dot(instance, pin));
    }
    card
}

/// A terminal pin dot, positioned inside its instance box.
fn pin_dot(instance: &SceneInstance, pin: &ScenePin) -> impl IntoElement {
    let rect = instance.rect();
    div()
        .id(format!("schematic-pin-{}-{}", instance.name(), pin.index()))
        .test_support()
        .aria_label(format!("{} terminal {}", pin.terminal(), pin.index()))
        .absolute()
        .left(gpui_kit::px(pin.position().x - rect.x - PIN_RADIUS))
        .top(gpui_kit::px(pin.position().y - rect.y - PIN_RADIUS))
        .w(gpui_kit::px(PIN_RADIUS * 2.0))
        .h(gpui_kit::px(PIN_RADIUS * 2.0))
        .rounded_full()
        .bg(gpui_kit::rgb(0x2563eb))
}

fn inspector(
    snapshot: Option<&ProjectSnapshot>,
    selection: Option<&Selection>,
    schematic: Option<&SchematicCanvas>,
) -> impl IntoElement {
    let mut panel = div()
        .flex()
        .flex_col()
        .w(gpui_kit::px(240.))
        .p_2()
        .gap_1()
        .bg(gpui_kit::rgb(0xefeff1))
        .child(Label::new("Inspector"));

    match snapshot {
        Some(snapshot) => {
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
                Some(selected) => {
                    panel = panel
                        .child(
                            Label::new(format!("kind: {}", selected.kind.label()))
                                .id("inspector-kind"),
                        )
                        .child(Label::new(format!("name: {}", selected.name)).id("inspector-name"))
                        .child(
                            Label::new(format!("id: {}", selected.id.to_hex())).id("inspector-id"),
                        );
                }
                None => {
                    panel = panel.child(Label::new("selection: none").id("inspector-selection"));
                }
            }
        }
        None => {
            panel = panel.child(Label::new("nothing selected"));
        }
    }

    if let Some(schematic) = schematic {
        panel = panel.child(
            Label::new(format!("schematic: {}", schematic.scene.name()))
                .id("inspector-schematic-name"),
        );
        match schematic
            .selected
            .as_deref()
            .and_then(|name| schematic.scene.instance(name))
        {
            Some(instance) => {
                let terminals = instance
                    .pins()
                    .iter()
                    .map(ScenePin::terminal)
                    .collect::<Vec<_>>()
                    .join(", ");
                let parameters = if instance.parameters().is_empty() {
                    "none".to_string()
                } else {
                    instance
                        .parameters()
                        .iter()
                        .map(|(key, value)| format!("{key}={value}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                let model = if instance.model().is_empty() {
                    "\u{2014}"
                } else {
                    instance.model()
                };
                panel = panel
                    .child(
                        Label::new(format!("name: {}", instance.name()))
                            .id("inspector-instance-name"),
                    )
                    .child(
                        Label::new(format!("master: {}", instance.master()))
                            .id("inspector-instance-master"),
                    )
                    .child(Label::new(format!("model: {model}")).id("inspector-instance-model"))
                    .child(
                        Label::new(format!("terminals: {terminals}"))
                            .id("inspector-instance-terminals"),
                    )
                    .child(
                        Label::new(format!("parameters: {parameters}"))
                            .id("inspector-instance-parameters"),
                    );
            }
            None => {
                panel = panel.child(Label::new("instance: none").id("inspector-instance-none"));
            }
        }
    }

    panel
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

    /// Two instances sharing `out`/`gnd`, with a parameter on M1.
    fn fixture_schematic() -> icstudio_schematic::Schematic {
        use icstudio_schematic::{DeviceKind, Instance};

        let m1 = Instance::primitive(
            "M1",
            DeviceKind::Mosfet,
            vec!["vdd".into(), "out".into(), "in".into(), "gnd".into()],
            "nmos",
        )
        .expect("mosfet instance")
        .with_parameter("w", "1u")
        .expect("parameter");
        let r1 = Instance::primitive(
            "R1",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "10k",
        )
        .expect("resistor instance");
        icstudio_schematic::Schematic::new("amp")
            .expect("schematic")
            .with_instance(m1)
            .expect("add M1")
            .with_instance(r1)
            .expect("add R1")
    }

    #[gpui_kit::test]
    fn renders_schematic_canvas_and_selects_instance(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        // Wide enough for two instance boxes beside both panels.
                        size: size(px(1200.), px(800.)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Workbench::new(None, None).with_schematic(fixture_schematic())),
            )
            .expect("open test window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);

            let m1 = window.find("schematic-instance-M1");
            assert!(m1.visible());
            assert_eq!(m1.label(), Some("M1"));
            assert_eq!(m1.selected(), Some(false));
            let r1 = window.find("schematic-instance-R1");
            assert!(r1.visible());
            assert_eq!(
                window.find("schematic-instance-M1-title").value(),
                Some("M1")
            );
            assert_eq!(
                window.find("schematic-instance-R1-title").value(),
                Some("R1")
            );

            window.click("schematic-instance-M1", cx);

            assert_eq!(window.find("schematic-instance-M1").selected(), Some(true));
            assert_eq!(window.find("schematic-instance-R1").selected(), Some(false));
            assert_eq!(
                window.find("inspector-instance-name").value(),
                Some("name: M1")
            );
            assert_eq!(
                window.find("inspector-instance-master").value(),
                Some("master: primitive:mosfet")
            );
            assert_eq!(
                window.find("inspector-instance-model").value(),
                Some("model: nmos")
            );
            assert_eq!(
                window.find("inspector-instance-terminals").value(),
                Some("terminals: vdd, out, in, gnd")
            );
            assert_eq!(
                window.find("inspector-instance-parameters").value(),
                Some("parameters: w=1u")
            );
        })
        .unwrap();
    }
}
