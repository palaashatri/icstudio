//! gpui-kit workbench shell for ICStudio.
//!
//! Presentation only. Authoritative engineering state is read-only here; it is
//! not owned by the UI. See ADR-0002 for the migration boundary.

use std::path::{Path, PathBuf};

use gpui_kit::component::{button::Button, label::Label};
use gpui_kit::{
    ClickEvent, Context, InteractiveElement, IntoElement, ParentElement, Render, Role,
    SharedString, StatefulInteractiveElement, Styled, TestSupportExt, Toggled, Window, div,
};
use icstudio_results::ResultSet;
use icstudio_schematic::Schematic;

use crate::project::{ObjectId, ProjectSnapshot};
use crate::schematic_scene::{PIN_RADIUS, SceneInstance, ScenePin, SchematicScene, WireSegment};
use crate::waveform_view::{PLOT_PADDING, WaveformPoint, WaveformView};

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
    waveform: Option<WaveformView>,
}

impl Workbench {
    /// Build a workbench, optionally bound read-only to an opened project.
    pub fn new(snapshot: Option<ProjectSnapshot>, project_root: Option<PathBuf>) -> Self {
        Self {
            snapshot,
            project_root,
            selection: None,
            schematic: None,
            waveform: None,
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

    /// Attaches a result set to the centre canvas as a waveform panel.
    ///
    /// A schematic takes precedence when both are attached: the canvas paints
    /// the schematic and the waveform panel is not shown.
    pub fn with_results(mut self, results: ResultSet) -> Self {
        self.waveform = Some(WaveformView::new(results));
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
                    .child(canvas(self.schematic.as_ref(), self.waveform.as_ref(), cx))
                    .child(inspector(
                        self.snapshot.as_ref(),
                        self.selection.as_ref(),
                        self.schematic.as_ref(),
                        self.waveform.as_ref(),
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

/// Centre canvas: the schematic scene when one is attached, then the waveform
/// panel, then the placeholder. A schematic wins when both are attached.
fn canvas(
    schematic: Option<&SchematicCanvas>,
    waveform: Option<&WaveformView>,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let mut area = div()
        .flex_grow(1.0)
        .relative()
        .overflow_hidden()
        .border_l_1()
        .border_r_1()
        .border_color(gpui_kit::rgb(0xd4d4d8))
        .bg(gpui_kit::rgb(0xffffff));

    if let Some(schematic) = schematic {
        // Wires first so instance boxes paint over them.
        for (index, wire) in schematic.scene.wires().iter().enumerate() {
            area = area.child(wire_segment(wire, index));
        }
        for instance in schematic.scene.instances() {
            let selected = schematic.selected.as_deref() == Some(instance.name());
            area = area.child(instance_box(instance, selected, cx));
        }
        return area;
    }

    if let Some(waveform) = waveform {
        return area.flex().flex_row().child(waveform_panel(waveform, cx));
    }

    area.flex()
        .items_center()
        .justify_center()
        .child(Label::new(CANVAS_PLACEHOLDER))
}

/// Plot size reserved by the waveform panel, in canvas units.
const WAVEFORM_WIDTH: f32 = 520.0;
const WAVEFORM_HEIGHT: f32 = 320.0;

/// One colour per visible signal, cycled deterministically.
const WAVEFORM_COLORS: [u32; 6] = [0x2563eb, 0xdc2626, 0x16a34a, 0xd97706, 0x7c3aed, 0x0891b2];

fn waveform_color(index: usize) -> u32 {
    WAVEFORM_COLORS[index % WAVEFORM_COLORS.len()]
}

/// Waveform panel: the plotted signals beside the signal list.
fn waveform_panel(view: &WaveformView, cx: &mut Context<Workbench>) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .items_start()
        .gap_3()
        .p_3()
        .child(waveform_plot(view))
        .child(waveform_signal_list(view, cx))
}

/// Axes, legend, and one staircase polyline per visible signal.
///
/// Every pair of consecutive samples becomes a 1.5px vertical span plus a 1px
/// horizontal join, so a diagonal polyline is drawn as connected div segments
/// (this gpui-kit version has no rotated div transform).
fn waveform_plot(view: &WaveformView) -> impl IntoElement {
    let plotted = view.plot_rect(WAVEFORM_WIDTH, WAVEFORM_HEIGHT);
    let mut plot = div()
        .id("waveform-plot")
        .test_support()
        .relative()
        .w(gpui_kit::px(WAVEFORM_WIDTH))
        .h(gpui_kit::px(WAVEFORM_HEIGHT))
        .bg(gpui_kit::rgb(0xffffff))
        .border_1()
        .border_color(gpui_kit::rgb(0xd4d4d8));

    plot = plot
        .child(
            div()
                .id("waveform-axis-x")
                .test_support()
                .absolute()
                .left(gpui_kit::px(PLOT_PADDING))
                .top(gpui_kit::px(WAVEFORM_HEIGHT - PLOT_PADDING))
                .w(gpui_kit::px(WAVEFORM_WIDTH - 2.0 * PLOT_PADDING))
                .h(gpui_kit::px(1.0))
                .bg(gpui_kit::rgb(0x71717a)),
        )
        .child(
            div()
                .id("waveform-axis-y")
                .test_support()
                .absolute()
                .left(gpui_kit::px(PLOT_PADDING))
                .top(gpui_kit::px(PLOT_PADDING))
                .w(gpui_kit::px(1.0))
                .h(gpui_kit::px(WAVEFORM_HEIGHT - 2.0 * PLOT_PADDING))
                .bg(gpui_kit::rgb(0x71717a)),
        );

    // Legend: one entry per visible signal; hidden signals leave no entry.
    for (index, name) in view.visible().iter().enumerate() {
        plot = plot.child(
            Label::new(*name)
                .id(format!("waveform-legend-{name}"))
                .absolute()
                .left(gpui_kit::px(PLOT_PADDING + 6.0))
                .top(gpui_kit::px(PLOT_PADDING + 6.0 + index as f32 * 16.0)),
        );
    }

    for (signal_index, (name, points)) in plotted.iter().enumerate() {
        let color = waveform_color(signal_index);
        if let [point] = points.as_slice() {
            plot = plot.child(waveform_dot(name, *point, color));
        }
        for (index, pair) in points.windows(2).enumerate() {
            let (a, b) = (pair[0], pair[1]);
            plot = plot
                .child(
                    div()
                        .id(format!("waveform-segment-{name}-{index}"))
                        .test_support()
                        .absolute()
                        .left(gpui_kit::px(a.x))
                        .top(gpui_kit::px(a.y.min(b.y)))
                        .w(gpui_kit::px(1.5))
                        .h(gpui_kit::px((b.y - a.y).abs().max(1.0)))
                        .bg(gpui_kit::rgb(color)),
                )
                .child(
                    div()
                        .id(format!("waveform-join-{name}-{index}"))
                        .test_support()
                        .absolute()
                        .left(gpui_kit::px(a.x.min(b.x)))
                        .top(gpui_kit::px(b.y))
                        .w(gpui_kit::px((b.x - a.x).abs().max(1.0)))
                        .h(gpui_kit::px(1.0))
                        .bg(gpui_kit::rgb(color)),
                );
        }
    }
    plot
}

/// A single-sample marker (operating-point results have one point per node).
fn waveform_dot(name: &str, point: WaveformPoint, color: u32) -> impl IntoElement {
    div()
        .id(format!("waveform-dot-{name}-0"))
        .test_support()
        .absolute()
        .left(gpui_kit::px(point.x - 1.0))
        .top(gpui_kit::px(point.y - 1.0))
        .w(gpui_kit::px(2.0))
        .h(gpui_kit::px(2.0))
        .rounded_full()
        .bg(gpui_kit::rgb(color))
}

/// Clickable signal list: a visibility toggle and a selection row per signal.
fn waveform_signal_list(view: &WaveformView, cx: &mut Context<Workbench>) -> impl IntoElement {
    let mut list = div()
        .flex()
        .flex_col()
        .w(gpui_kit::px(220.0))
        .gap_1()
        .child(Label::new("Signals"));

    for name in view.signals() {
        let visible = view.is_visible(name);
        let selected = view.selected() == Some(name);

        let toggle_name = name.to_string();
        let toggle = div()
            .id(format!("waveform-toggle-{name}"))
            .test_support()
            .role(Role::CheckBox)
            .aria_label(format!("toggle {name}"))
            .aria_toggled(if visible {
                Toggled::True
            } else {
                Toggled::False
            })
            .on_click(cx.listener(
                move |this: &mut Workbench,
                      _: &ClickEvent,
                      _: &mut Window,
                      cx: &mut Context<Workbench>| {
                    if let Some(waveform) = this.waveform.as_mut() {
                        waveform.toggle(&toggle_name);
                    }
                    cx.notify();
                },
            ))
            .w(gpui_kit::px(12.0))
            .h(gpui_kit::px(12.0))
            .rounded_sm()
            .border_1()
            .border_color(gpui_kit::rgb(0x71717a))
            .cursor_pointer()
            .bg(if visible {
                gpui_kit::rgb(0x2563eb)
            } else {
                gpui_kit::rgb(0xffffff)
            });

        let select_name = name.to_string();
        list = list.child(
            div()
                .id(format!("waveform-select-{name}"))
                .test_support()
                .role(Role::ListItem)
                .aria_selected(selected)
                .on_click(cx.listener(
                    move |this: &mut Workbench,
                          _: &ClickEvent,
                          _: &mut Window,
                          cx: &mut Context<Workbench>| {
                        if let Some(waveform) = this.waveform.as_mut() {
                            waveform.select(&select_name);
                        }
                        cx.notify();
                    },
                ))
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .child(toggle)
                .child(Label::new(name.to_string()).id(format!("waveform-signal-{name}"))),
        );
    }
    list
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
    waveform: Option<&WaveformView>,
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

    if let Some(waveform) = waveform {
        panel = panel
            .child(
                Label::new(format!("results: {}", waveform.results().manifest().run_id))
                    .id("inspector-waveform-run"),
            )
            .child(
                Label::new(format!("signals: {}", waveform.signals().len()))
                    .id("inspector-waveform-signals"),
            );
        match waveform
            .selected()
            .and_then(|name| waveform.stats(name).map(|stats| (name, stats)))
        {
            Some((name, stats)) => {
                panel = panel
                    .child(Label::new(format!("signal: {name}")).id("inspector-waveform-signal"))
                    .child(
                        Label::new(format!("min: {}", metric(stats.min)))
                            .id("inspector-waveform-min"),
                    )
                    .child(
                        Label::new(format!("max: {}", metric(stats.max)))
                            .id("inspector-waveform-max"),
                    )
                    .child(
                        Label::new(format!("mean: {}", metric(stats.mean)))
                            .id("inspector-waveform-mean"),
                    )
                    .child(
                        Label::new(format!("rms: {}", metric(stats.rms)))
                            .id("inspector-waveform-rms"),
                    )
                    .child(
                        Label::new(format!("samples: {}", stats.samples))
                            .id("inspector-waveform-samples"),
                    );
            }
            None => {
                panel = panel.child(Label::new("signal: none").id("inspector-waveform-signal"));
            }
        }
    }

    panel
}

/// Compact fixed-point metric text with trailing zeros removed.
fn metric(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    let mut text = format!("{value:.6}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text == "-0" { "0".to_string() } else { text }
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

    fn fixture_results() -> icstudio_results::ResultSet {
        let manifest = icstudio_results::RunManifest {
            run_id: "run-wave".to_string(),
            project_id: "0123456789abcdef0123456789abcdef".to_string(),
            project_revision: 2,
            analysis: "transient".to_string(),
            input_hash: "wave".to_string(),
            solver: "icstudio-reference".to_string(),
            solver_version: "0.1.0".to_string(),
        };
        icstudio_results::ResultSet::new(
            manifest,
            [
                icstudio_results::Signal {
                    name: "v(in)".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 1.0, 2.0, 3.0],
                    values: vec![0.0, 1.0, 0.5, 2.0],
                },
                icstudio_results::Signal {
                    name: "v(out)".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 1.0, 2.0, 3.0],
                    values: vec![1.0, 0.5, 0.25, 0.0],
                },
            ],
        )
        .expect("fixture results")
    }

    #[gpui_kit::test]
    fn renders_waveforms_toggles_visibility_and_inspects_stats(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        // Wide enough for the plot and the signal list.
                        size: size(px(1400.), px(900.)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Workbench::new(None, None).with_results(fixture_results())),
            )
            .expect("open test window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);

            // Both signals are listed, legended, and plotted.
            assert_eq!(window.find("waveform-signal-v(in)").value(), Some("v(in)"));
            assert_eq!(
                window.find("waveform-signal-v(out)").value(),
                Some("v(out)")
            );
            assert!(window.find("waveform-legend-v(in)").visible());
            assert!(window.try_find("waveform-segment-v(in)-0").is_some());
            assert!(window.try_find("waveform-segment-v(out)-0").is_some());
            assert_eq!(window.find("waveform-toggle-v(in)").checked(), Some(true));

            // Toggle v(in) off: its legend and segments disappear, but its
            // row stays so it can be enabled again.
            window.click("waveform-toggle-v(in)", cx);
            assert_eq!(window.find("waveform-toggle-v(in)").checked(), Some(false));
            assert!(window.try_find("waveform-legend-v(in)").is_none());
            assert!(window.try_find("waveform-segment-v(in)-0").is_none());
            assert!(window.try_find("waveform-segment-v(out)-0").is_some());
            assert!(window.find("waveform-signal-v(in)").visible());

            // Selecting v(out) shows its statistics in the inspector.
            window.click("waveform-select-v(out)", cx);
            assert_eq!(
                window.find("inspector-waveform-signal").value(),
                Some("signal: v(out)")
            );
            assert_eq!(
                window.find("inspector-waveform-min").value(),
                Some("min: 0")
            );
            assert_eq!(
                window.find("inspector-waveform-max").value(),
                Some("max: 1")
            );
            assert_eq!(
                window.find("inspector-waveform-rms").value(),
                Some("rms: 0.572822")
            );
            assert_eq!(
                window.find("inspector-waveform-samples").value(),
                Some("samples: 4")
            );
        })
        .unwrap();
    }
}
