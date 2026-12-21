# Open-EDA UI Study and ICStudio Workbench Interaction Spec

Status: research + interaction design proposal. Date: 2026-12-08.
Owner: ICStudio workbench UX. No code changes accompany this document.

## 1. Scope, method, and source policy

This study looks **only** at publicly licensed open-source EDA user interfaces:

- Xschem schematic editor (including its built-in graph viewer) and the xschem-gaw waveform viewer;
- KLayout layout viewer/editor, including its marker browser, netlist browser, and LVS cross-reference;
- Magic VLSI layout editor;
- OpenROAD GUI;
- ngspice's interactive interpreter/nutmeg plotting and its frontends.

**Clean-room statement.** No Cadence, Synopsys, or Siemens documentation, binaries, leaked
material, or videos derived from them were consulted. Every interaction pattern below is
attributed to a public open-source source in the References section. This document records
interaction patterns in original wording; it copies no source code, manual text, or assets.
Each project's own license governs its material (for example the OpenROAD GUI README is
BSD-3-Clause and the ngspice manual states CC-BY-SA 4.0 for its documentation); ICStudio's
MIT license does not relicense them.

How to read this document:

- Section 3 contains **sourced findings**: statements I read in the public material cited.
- Section 4 is **synthesis** across tools.
- Section 5 is a **design proposal** for ICStudio, not a claim about any existing tool.
- Section 6 is a **gap analysis** grounded in the ICStudio source read for this study.

## 2. Sources consulted

| ID | Project | Public source used | What it was used for |
|---|---|---|---|
| S1 | Xschem | Editor commands, <http://repo.hu/projects/xschem/xschem_man/commands.html> | Selection-first editing, mouse bindings, key map, net highlight, ERC hint |
| S2 | Xschem | Viewing simulation data, <http://repo.hu/projects/xschem/xschem_man/graphs.html> | Embedded graph viewer, A/B cursors, graph gestures |
| S3 | xschem-gaw | <https://github.com/StefanSchippers/xschem-gaw> | External waveform frontend lineage |
| S4 | KLayout | The Main Window, <https://www.klayout.de/doc-qt5/manual/main_window.html> | Panel layout, hierarchy/current/context cell, dockable panels |
| S5 | KLayout | Selecting Rulers, Shapes Or Instances, <https://www.klayout.de/doc-qt5/manual/selecting.html> | Selection modifiers, top-level mode, property dialog |
| S6 | KLayout | The Marker Browser, <https://www.klayout.de/doc-qt5/manual/marker_browser.html> | Report database, categories, tags, review workflow |
| S7 | KLayout | Doing Measurements, <https://www.klayout.de/doc-qt5/manual/measure.html> | Ruler types, constraints, numeric entry |
| S8 | KLayout | Net Tracing Feature, <https://www.klayout.de/doc-qt5/manual/net_tracing.html> | Netlist browser, probe mode, net highlight |
| S9 | KLayout | LVS Overview, <https://www.klayout.de/doc-qt5/manual/lvs_overview.html> | Cross-reference between layout and schematic objects |
| S10 | KLayout | Partial Editing, <https://www.klayout.de/doc-qt5/manual/partial.html> | Vertex/edge editing mode |
| S11 | KLayout | Moving The Selection, <https://www.klayout.de/doc-qt5/manual/move_sel.html> | Reference-point move, numeric dx/dy entry |
| S12 | KLayout | Editor Options, <https://www.klayout.de/doc-qt5/manual/editor_options.html> | Top-level vs hierarchical selection |
| S13 | Magic | Select command, <https://opencircuitdesign.com/magic/commandref/select.html> | Selection set algebra, chunk/region/net, short finder |
| S14 | Magic | DRC command, <https://opencircuitdesign.com/magic/commandref/drc.html> | Error find/why/count, background checking |
| S15 | Magic | Tool command, <https://opencircuitdesign.com/magic/commandref/changetool.html> | Box/Wiring/Netlist/Pick tool modes |
| S16 | Magic | Tutorial 2, <https://opencircuitdesign.com/magic/tutorials/tut2.html> | Paint/erase/select/undo basics |
| S17 | OpenROAD | GUI README (BSD-3-Clause), <https://siliconspace.org/docs/openroad/main/src/gui/README> (mirror of the GUI page under <https://openroad.readthedocs.io/>) | Selection command, highlight groups, focus net, timing cone, rulers, marker selection |
| S18 | ngspice | User manual (HTML), <https://ngspice.sourceforge.io/docs/ngspice-html-manual/manual.xhtml> | Vectors and plots, plot options, meas, let, setplot, display, write |
| S19 | ngspice | Documentation index, <https://ngspice.sourceforge.io/docs.html> | Manual and frontend entry points |

OpenROAD note: the official readthedocs GUI page returned 404 when fetched during this study, so
the GUI README content was read through the public SiliconSpace mirror of the same OpenROAD
docs page. It is OpenROAD's own BSD-licensed documentation.

## 3. Sourced findings

### 3.1 Xschem

Xschem's editing principle is explicitly "first you select something in the circuit then you
decide what to do with the selection": select with the mouse, then press `q` to edit
properties, `m` to move, `c` to copy, or Delete to delete [S1].

Selection and movement:

- Left click clears the selection and selects a graphic object; Shift+left click adds;
  left-drag selects by area; Shift+left-drag adds an area; Alt+left click or Alt+left-drag
  unselects [S1].
- Ctrl+left-drag starts an area selection for a subsequent "stretch" move; the `m` verb then
  moves objects while keeping crossing wires connected [S1].
- Wheel zooms; middle-drag pans; right-drag zooms to an area [S1].
- Shift+right click selects all connected wires/labels/pins; Ctrl+right click does the same but
  stops at wire junctions; Alt+right click cuts a wire at the pointer [S1].

Key verbs include `w` (wire), `W` (wire snapping to the closest pin or net endpoint), `h`/`v`
(constrain a move or wire to horizontal/vertical), Space (toggle Manhattan H-V, V-H, or oblique
while wiring), `m` (move), `c` (copy), Shift+R (rotate), Shift+F/Shift+V (flip), `q` (edit
properties), `u`/Shift+U (undo/redo), `e`/Ctrl+E (descend/ascend hierarchy), `f` (zoom full),
`z` (zoom box), Shift+Z/Ctrl+Z (zoom in/out), and Insert (insert symbol) [S1].

Net highlighting and electrical feedback:

- `k` highlights selected nets; Shift+K unhighlights all; Ctrl+K unhighlights selected;
  Alt+K selects all nets attached to a selected wire, label, or pin [S1].
- `#` highlights components with duplicate reference designators; Ctrl+# renames them [S1].
- Shift+X highlights discrepancies between an object's ports and the nets attached to them
  [S1].
- `5` shows only probes; Alt+G sends selected nets/pins to the waveform viewer [S1][S2].

Waveform graphs (Xschem's embedded viewer, successor to gaw-style interaction [S2][S3]):

- `a`/`b` place vertical cursors A/B; `A`/`B` place horizontal cursors. The sweep-variable
  difference between a and b is shown, and the values of all signals at cursor a's X position
  are shown [S2].
- Arrow keys pan/zoom inside the graph; `f` fits X (center) or Y (left of the Y axis);
  right-drag zooms an X or Y range; double-click opens the graph configuration; double-click
  a wave label changes its color; right-click a wave label makes it bold [S2].
- `m` probes the value at the pointer; with multiple datasets `t` switches the displayed
  dataset; on a Smith chart, right-clicking a cursor prompts for an exact frequency [S2].
- `graph_use_ctrl_key` makes graph gestures require Ctrl, so the same keys keep their
  schematic meaning when the pointer is outside a graph [S2].

### 3.2 KLayout

Panel layout [S4]: the main window is a three-part arrangement - left hierarchy browser plus
library view and optional navigator, center canvas, right layer list/layer toolbox - and every
component can be rearranged by dragging its title bar or detached into a floating window. The
hierarchy distinguishes the *current* cell (shown), the *selected* cell(s) (acted on), and the
*context* cell (where drawing happens), rendered with bold/underline typography [S4].

Selection model [S5][S10][S11][S12]:

- Click or drag a rectangle in Select mode. Shift extends the selection, Ctrl removes, and
  Shift+Ctrl toggles.
- Objects can be selected through the hierarchy (a shape inside a child cell can be selected
  many times through multiple instances) or restricted to the current cell with "Select Top
  Level Objects Only" (F3 options).
- Properties: Edit > Properties shows the first selected object; Next/Previous walk the set;
  Apply, OK, and Apply To All commit; Apply To All applies changes "in some smart way" to other
  objects of the same kind (for example the same width for all selected paths). User properties
  and the instantiation path are also shown.
- Partial mode selects edges or vertices of a polygon/path, then a click enters move mode;
  Tab reaches numeric edit fields; Esc cancels.
- Move mode asks for a reference point, right-click rotates the selection 90 degrees
  counter-clockwise, Tab reaches dx/dy fields, Enter applies, Esc cancels.

Marker browser [S6]: KLayout stores errors in a generic "Report database" (RDB) rather than a
flat list. Marker items belong to hierarchical categories, carry tags such as `important`,
`waived`, and `visited`, and can carry a screenshot. The browser has three panels - Directory
(categories and cells), Markers (the filtered list), Info (details) - with next/previous
navigation for markers, categories, and cells. Unvisited entries are bold; categories/cells
with no markers are green; the visited flag persists in the database file, like the read flag
in a mail client. The list sorts by count or by tagged values, and multiple categories/cells
can be selected at once to show their union [S6].

Netlist browsing and cross-reference [S8][S9]: after net tracing, the netlist browser opens
with circuit hierarchy on the left and nets on the right; clicking a net highlights it,
"Probe" mode highlights a net by clicking layout geometry, and back/forward buttons navigate
history. In LVS, the cross-reference pairs layout and schematic circuits, nets, devices, and
pins, keeps a status for matches, mismatches, and "inexact pairs", and is used to debug where
a mismatch originates [S8][S9].

Measurement rulers [S7]: ruler modes include a plain two-click Ruler, a single-click Measure
that snaps to nearby edges, Measure Edge, Cross, Multi-Ruler, Angle, Radius, Box, and Ellipse.
While dragging, Shift constrains to horizontal/vertical, Ctrl allows horizontal/vertical/
diagonal, and both release the constraint. Tab enters numeric fields at the top of the view;
Enter applies; Esc cancels; Delete deletes a selected ruler; "Clear all rulers" clears them.

### 3.3 Magic

Magic is built around a small set of **tool modes** bound to the mouse [S15]. Space cycles
tools; Shift+Space returns to the box tool. Each tool has distinct button semantics:

| Tool | Left | Middle | Right |
|---|---|---|---|
| Box | Move box | Paint material under pointer | Resize box |
| Wiring | Pick wire material/size and start placing | Place wire and continue | Cancel |
| Netlist | Select the net at the nearest terminal | Join the current net with the nearest terminal's net | Toggle the nearest terminal into/out of the current net |
| Pick | Pick selection into the buffer | Place a copy of the buffer and continue | Cancel |

The mouse wheel changes wire size in wiring mode [S15]. Magic is command-line-first:
single-key macros and long commands are both commands, and `:` or `;` moves keyboard focus
to the console [S16].

Selection [S13] is a separate editable cell definition. `select` replaces the selection;
`select more` adds; `select less` subtracts. Shortcut macros are `s`/`S`/Ctrl+S and
`a`/`A`/Ctrl+A for visible material, and `i`/`I`/Ctrl+I for cells; `,` clears. Network
selection has three granularities: a *chunk* (largest single-layer rectangle), a *region*
(largest single-layer network area), and a *net* (the entire electrical network). `select net`
follows drawn material and label connectivity, and `select short label1 label2` finds and
highlights a conductive path between two labeled points [S13].

DRC [S14]: the background checker runs after layout changes. `drc check` rechecks the box
area; `drc find [nth|text]` locates the next, nth, or next error whose type contains text;
`drc why` prints the reasons for errors under the box; `drc count` reports error counts.
The Tcl version also returns structured results (`drc list find`, `drc listall why` with
bounding boxes), which is what lets a GUI navigate errors.

### 3.4 OpenROAD GUI

OpenROAD GUI exposes its objects through Tcl commands [S17]:

- `select -type Inst|Net|Marker [-name glob] [-filter attribute=value] [-case_insensitive]
  [-highlight group]` selects objects; highlight groups are numbered 0-7.
- `gui::highlight_net name [group]` and `gui::highlight_inst name [group]` add highlights;
  `gui::clear_highlights [group]` clears one group or all with -1.
- `focus_net net [-remove|-clear]` limits drawing to specific nets.
- `display_timing_cone pin [-fanin|-fanout|-off]` shows a timing cone.
- Rulers: press `k` and drag; Ctrl disables snapping, Shift allows non-horizontal/vertical;
  `gui::add_ruler`, `gui::delete_ruler`, and `gui::clear_rulers` are the command equivalents.
- Marker interaction: `select -type Marker`, `gui::select_marker_category category`.
- Display controls are named paths (`Layers/metal1`, `Signals/Power`, `Tracks/Pref`) with
  `visible`, `selectable`, and `color` properties.
- The inspector exposes selection properties (`gui::get_selection_property name`) and can
  animate a selection; selection next/previous navigate the selected set.

The GUI is explicitly scriptable: custom toolbar buttons and menu items can be registered
with Tcl callbacks and shortcuts [S17]. This matters for ICStudio because the same commands
must work in the GUI, the CLI, and MCP.

### 3.5 ngspice and waveform frontends

ngspice's interactive interpreter works on *vectors* grouped into *plots* (one plot per
simulation run) [S18]:

- `display` lists known vectors and types; `setplot` switches the active plot or creates one;
  `let` assigns expressions to vectors; `linearize` interpolates onto a fixed scale;
  `write`/`wrdata` export; `plot` draws.
- `plot` accepts axis limits (`xlimit`, `ylimit`), point ranges (`xindices`), compression
  (`xcompress`), log axes (`xlog`, `ylog`, `loglog`), plot styles (`linplot`, `combplot`,
  `pointplot`), `retraceplot` for non-monotonic X, `polar`, `smith`, per-plot labels, and
  `samep` to reuse the previous plot's parameters [S18].
- `meas` evaluates simulation data with a small language: `TRIG`/`TARG` variable and
  `VAL=`, optional `TD=`, `CROSS=#|LAST`, `RISE=#|LAST`, `FALL=#|LAST`, or single-cursor
  `FIND ... AT=`. Inside `.control`, `meas` also stores its result as a vector usable by the
  next script line, and `let` replaces unsupported `par()` expressions [S18].
- The manual documents several frontends: the MS Windows GUI, Gnuplot, pyplot, and
  integration with CAD software and third-party GUIs [S18][S19].

GAW and Xschem's internal graph viewer supply the interactive cursor layer that nutmeg
lacks: A/B cursors, per-signal readouts at the cursor X, delta between cursors, wave styling,
and exact-frequency entry on Smith charts [S2][S3].

## 4. Cross-tool patterns distilled

1. **Selection first, verb second.** Xschem, Magic, and KLayout all treat the selection as the
   operand: pick objects, then apply a verb (`q`, `m`, `c`, Delete) [S1][S5][S13].
2. **Modal tools are normal, but must be visible.** Magic's four mouse tools and KLayout's
   Select/Move/Partial/Ruler modes only work because the current mode is always shown
   [S10][S11][S15].
3. **Modifier grammar is nearly universal.** Plain click = replace, Shift = add, Ctrl = remove,
   Shift+Ctrl = toggle; Alt is an unselect alias in Xschem [S1][S5].
4. **Hierarchy needs three states.** KLayout's current/selected/context distinction and
   top-level-only toggle are the clearest model found [S4][S12].
5. **Inspectors are multi-object forms.** KLayout's Next/Previous/Apply To All and mixed
   properties are the strongest public model for property editing [S5].
6. **Errors are a database, not a text log.** KLayout's RDB with categories, tags, visited
   state, and screenshots is more robust than Magic's command-line `drc find`/`why`, though
   Magic's structured Tcl returns are the right backend shape [S6][S14].
7. **Netlists are the cross-view bus.** KLayout's netlist browser pairs layout and schematic
   objects; OpenROAD selects nets/instances/markers by name; Magic selects an entire net
   [S8][S9][S13][S17].
8. **Highlight groups beat a single highlight color.** OpenROAD's groups 0-7 let a user keep
   several nets visually distinct while debugging [S17].
9. **Waveform work is cursor-centric.** A/B vertical cursors, a shared X, per-signal readouts,
   and delta values are the common denominator of Xschem graphs and ngspice-style viewers
   [S2][S18].
10. **A scriptable command spine is non-negotiable.** Magic's console, OpenROAD's Tcl, and
    ngspice's nutmeg commands all make the GUI a facade over a command language
    [S15][S17][S18].

## 5. ICStudio workbench interaction spec

### 5.0 Design rules

1. **Keyboard-first, mouse-complete.** Every action has a key and a menu/palette entry; every
   pointer action has a keyboard equivalent.
2. **The selection is the bus.** Canvas, hierarchy, inspector, marker browser, netlist, and
   waveform all read the same selection. Panels never own private copies of selected objects.
3. **Modes are visible and escapable.** The active tool, its next click semantics, and the
   `Esc` unwind path are always shown in the status bar.
4. **One authoritative state.** Selection, cursors, and layout are UI state; engineering edits
   go through revision-checked ICStudio transactions (constitution §8 and §12).
5. **Progressive, cancellable, exact.** Large scenes are drawn progressively; every long
   operation has Cancel; coordinates and measurements are exact until displayed.
6. **Context-scoped keys.** Modifier chords are global; bare-letter verbs belong to the
   focused panel. The focused panel has a visible focus ring.
7. **Remappable.** Every binding lives in one keymap file and is user-remappable; conflicts
   are reported, not silently resolved.

### 5.1 Panel layout

Default three-column plus bottom-dock layout:

```
+----------------------------------------------------------------------------------+
| Menu   Activity: [Schematic] Layout  Waveform  Signoff    Command palette  Search |
+----------------+---------------------------------------------+-------------------+
| PROJECT        |  DOCUMENT TABS                              | INSPECTOR         |
| libraries      |  +---------------------------------------+  | type / name / path|
| cells / views  |  |                                       |  | properties        |
+----------------+  |              ACTIVE CANVAS            |  | mixed values      |
| HIERARCHY      |  |     schematic | layout | waveform     |  | validation        |
| instances      |  |                                       |  | Apply / Apply All |
+----------------+  +---------------------------------------+  +-------------------+
| CONNECTIVITY   |                                             | MARKERS           |
| nets / pins    |                                             | DRC / ERC / LVS   |
| highlight key  |                                             | filters / tags    |
+----------------+                                             +-------------------+
| LAYERS (layout activity only, tabbed with CONNECTIVITY)     | TASKS / JOBS      |
| visibility / color / z-order                                 | sim / DRC / LVS   |
+----------------+---------------------------------------------+-------------------+
| CONSOLE / LOG (collapsible)                                                       |
+----------------------------------------------------------------------------------+
| STATUS: mode | x,y | selection summary | DRC 12 | sim running 42% | rev 118      |
+----------------------------------------------------------------------------------+
```

Rules:

- **Zones.** Left = project knowledge; Center = documents; Right = object detail and
  problems; Bottom = messages and job output; Status = mode and counts.
- **Docking.** Every panel drags to any edge, tabs with another panel, splits, floats, or
  detaches into a second window. Double-click a panel header to maximize it; "Reset layout"
  restores the default.
- **Activity presets.** Schematic, Layout, Waveform, and Signoff each remember their own
  panel arrangement. Named workspaces persist per project; the last workspace is restored on
  open (constitution §11.2).
- **Tabbed documents.** One tab per open view, dirty dot, close button, drag to split or
  detach. Ctrl+Tab cycles; Ctrl+1..9 jumps; the tab context menu has Close Others/All.
- **Linked panels.** A chain icon on each panel toggles selection sync. Default linked:
  Hierarchy, Connectivity, Inspector, Markers. Default unlinked: Layers, Tasks, Console.
- **Sizes.** Default left 280 px, right 340 px, bottom 180 px; minimum 200/260/120 px.
  Splitters persist per activity.
- **Focus.** F6/Shift+F6 cycle panels; Ctrl+1..4 focus left/canvas/right/bottom. The focused
  panel has a 2 px accent ring and owns bare-letter keys.

Waveform activity swaps the left column for a **Signals/Datasets** panel and puts a
**Measurements** table in the bottom dock. Signoff activity expands Markers and Tasks and
shows the marker-cross-probe canvas.

### 5.2 Tool modes

Each canvas owns one `CanvasMode`. The status bar always shows `Mode: <name> - <next click
does ...>` and the `Esc` path. `Esc` unwinds in this order: cancel the in-progress gesture ->
leave the tool and return to Select -> clear the selection -> move focus to the canvas.

| Mode | Enter | Left drag / click | Modifiers | Right / middle | Exit |
|---|---|---|---|---|---|
| Select | default; Esc | Click replaces; drag selects area | Shift add; Ctrl remove; Shift+Ctrl toggle; Alt unselect | Right: context menu; middle: pan | `m`, `w`, `r`, `n` |
| Pan | Space hold or middle drag | Drags viewport | Wheel zooms | - | Release / Esc |
| Zoom | `z` | Drag a rectangle to zoom | Shift+Z zoom in; `-` zoom out | Right-drag also zooms | Esc |
| Move | `m` | Pick reference point, then place | `h`/`v` constrain; Tab numeric dx/dy; `o` rotate 90 | Right-click rotates during move | Esc / Enter |
| Copy | `c` | Same as Move, keeps original | Same as Move | Same as Move | Esc / Enter |
| Wire / Path | `w` (schematic), `w` (layout wiring tool) | Click start, vertices, double-click or Enter to end | `W` snaps to nearest pin/net endpoint; Space cycles H-V / V-H / oblique; Backspace removes last vertex | Right-click cancels | Esc / Enter |
| Shape | `b` box, Shift+B polygon, Shift+W path (layout) | Drag box; click polygon vertices; double-click closes polygon | Shift constrain square; `h`/`v` constrain | Right-click cancels | Esc / double-click |
| Measure | `r` | Two clicks (or one click in Measure mode) | Shift ortho; Ctrl diagonal; Shift+Ctrl free; Tab numeric; Enter applies | Right-click cancels | Esc / Enter |
| Probe / Net | `n` (schematic and layout) | Hover previews net; click pins it to highlight group 0 | Shift+click adds to active group; Ctrl+click removes; Alt+click picks the group 0-7; `Alt+K` expands attached | Right-click cycles the net under the pointer | Esc |
| Pick | `p` (layout) | Picks the selection into the buffer | Middle places a copy and continues; Shift+middle copies current selection | Right-click cancels | Esc |
| Partial / Vertex | F2 (layout) | Select edges/vertices; click enters move | Shift add; Ctrl remove; `m` moves; Delete deletes | Right-click cancels | Esc / F2 |
| Marker Review | F8 | Select marker row; Enter zooms | n/p next/prev; Shift+Enter selects objects; v visited; w waive; i important | Right-click marker menu | Esc |
| Wave Cursor | `a` / `b` | Place or drag cursor A/B | Arrows nudge; Shift+arrows coarse; Tab exact X; `A`/`B` horizontal cursors | Right-drag zooms X; wheel zooms | Esc |

Disambiguation rule: when several objects overlap, repeated clicks at the same point cycle
through them (Magic's select cycles tile types; KLayout selects through instances). The
status bar shows `2 of 3: net VOUT (layout)`, and Alt+click opens a list picker.

### 5.3 Keyboard shortcuts

All shortcuts are defaults and remappable. `Cmd` replaces `Ctrl` on macOS for application
chords; canvas verbs stay bare letters on every platform.

Global / application:

| Key | Action |
|---|---|
| Ctrl+Shift+P | Command palette |
| Ctrl+P | Quick open document |
| Ctrl+S / Ctrl+Shift+S | Save / Save all |
| Ctrl+W | Close document |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous document |
| Ctrl+Z / Ctrl+Shift+Z | Undo / redo (canvas `u` / Shift+U aliases) |
| Ctrl+A | Select all in focused panel |
| Ctrl+F | Search in focused browser |
| F1 | Contextual help |
| F3 | Options for focused canvas |
| F5 | Run simulation |
| F7 | Run DRC/ERC |
| F8 | Toggle marker browser |
| F6 / Shift+F6 | Cycle panels |
| Ctrl+1..4 | Focus left / canvas / right / bottom |
| `?` | Shortcut cheat sheet overlay |
| Esc | Unwind (see 5.2) |
| Delete | Delete selection |

Schematic canvas:

| Key | Action |
|---|---|
| `q` | Edit properties of selection |
| `m` / `c` | Move / copy |
| `w` / `W` | Wire / wire with pin-net snapping |
| `h` / `v` | Constrain horizontal / vertical |
| Space | Toggle routing mode while drawing |
| `e` / Ctrl+E | Descend / ascend hierarchy (Backspace also ascends) |
| `i` / Insert | Descend into symbol / insert symbol |
| Shift+R / Shift+F / Shift+V | Rotate / flip horizontal / flip vertical |
| `k` / Shift+K / Ctrl+K / Alt+K | Highlight net / clear all / unhighlight / select attached |
| Alt+G | Send selected nets to waveform |
| Shift+X | Check port-to-net discrepancies (ERC) |
| `#` / Ctrl+# | Highlight duplicate refdes / rename duplicates |
| `5` | Toggle probe-only view |
| `f` / `z` / `+` / `-` | Fit / zoom box / zoom in / zoom out |

Layout canvas:

| Key | Action |
|---|---|
| Space | Cycle Box -> Wiring -> Net -> Pick tools |
| `b` / `w` / `n` / `p` | Box / Wiring / Net / Pick tool |
| `s` | Select at cursor |
| Shift / Ctrl / Shift+Ctrl | Add / remove / toggle in selection |
| `,` | Clear selection |
| `i` / Shift+I | Select instance/cell / add cell |
| `r` / Shift+R | Place ruler / clear all rulers |
| `m` / `c` | Move / copy |
| `o` | Rotate 90 degrees |
| F2 | Partial/vertex edit mode |
| `f` / `z` / `+` / `-` | Fit / zoom box / zoom in / zoom out |
| `u` / Shift+U | Undo / redo |

Waveform canvas:

| Key | Action |
|---|---|
| `a` / `b` | Toggle vertical cursor A / B |
| `A` / `B` | Toggle horizontal cursor A / B |
| Left/Right | Nudge active cursor one sample |
| Shift+Left/Right | Nudge ten samples |
| Tab | Focus exact-X entry |
| `m` | Measurement editor |
| `d` | Toggle A-B delta readout |
| `t` | Cycle dataset (setplot-style) |
| `p` | Pin/unpin selected measurement |
| `f` / `z` | Fit / zoom box |
| Delete | Delete selected cursor or measurement |

Marker browser (when focused):

| Key | Action |
|---|---|
| `n` / `p` | Next / previous marker in the filtered order |
| Enter | Zoom to marker |
| Shift+Enter | Select the marker's objects in the canvas |
| `v` / `w` / `i` | Toggle visited / waive / important |
| `f` | Filter bar |
| Space | Expand/collapse category |
| Backspace | Go to parent category |

Inspector (when focused): Tab/Shift+Tab move fields, Enter commits, Esc reverts,
Ctrl+Enter applies to all, Alt+click reverts one field.

### 5.4 Selection model

**Canonical reference.** One selection entry is an object path, not a bare id:

```text
SelectionRef {
  document: DocumentId,        // open view
  path:     [InstanceId],      // hierarchy from top cell
  kind:     Instance | Net | Pin | Shape | Text | Ruler | Marker | Signal,
  id:       StableId,          // 128-bit stable object id
  display:  String             // cached human path, e.g. "top/u1:met1#17"
}
```

This mirrors KLayout's instantiation-path selection [S5][S8] and OpenROAD's typed selection
sets [S17]. The set is ordered, deduplicated by `(document, path, kind, id)`, and has one
**primary** entry (the most recently added) that drives the Inspector.

**Set operations.** Replace, Add, Remove, Toggle, Clear. Mouse grammar is the cross-tool
standard [S1][S5]: plain = replace, Shift = add, Ctrl = remove, Shift+Ctrl = toggle, Alt =
unselect (Xschem alias). Area drag selects everything intersecting the rectangle; a second
modifier-drag unions/subtracts. `,` clears (Magic) [S13]; Ctrl+A selects all in the focused
panel.

**Hierarchy policy.** A toggle "Select top-level objects only" (KLayout) defaults on for
editing and off for probing. In top-level mode a click on a shape inside an instance selects
the instance. In probe mode it selects the shape and shows the breadcrumb
`top/u1/u2:met1#17`. The hierarchy panel and canvas breadcrumb always agree. Entering an
instance (`e`) changes the edit scope but does not change the selection.

**Net selection.** In Net mode the click selects a net at one of three granularities, cycled
with repeated clicks or `[`/`]`: chunk -> region -> net (Magic's model) [S13]. `Alt+K` expands
the selection to every attached wire, label, and pin [S1]. `select short` equivalent: with
exactly two nets selected, "Find short path" highlights a conductive path and lists its
segments in the Inspector.

**Cross-view propagation.** Linked views receive the selection as a *derived* highlight, not
as their own selection. Mapping rules: schematic instance <-> layout instances with matching
hierarchy labels; net name <-> layout net from extraction; waveform signal <-> net by exact
name. Unmapped objects are reported in the Inspector as "not found in layout" instead of
being silently dropped.

**History.** Back/forward per document (Alt+Left/Alt+Right) remembers selection plus viewport,
so marker review and cross-probing are reversible.

**Invariant.** Selection is presentation state only. It never mutates the project and never
appears in persisted design data (constitution §8 and ADR-0002).

### 5.5 Property editing

The Inspector is the single property surface; `q` opens a floating quick-edit form at the
pointer using the same form model. `q` is a convenience, not a second implementation.

Form structure:

1. **Header** - object type, name, full path, stable id, revision. Clicking the path selects
   the parent instance.
2. **Sections** - Identity, Geometry (x/y/w/h/angle/layer), Electrical (net, pin, model),
   Parameters (key/value list), User properties.
3. **Footer** - Apply, Revert, Apply to all, and a dirty-count badge.

Multi-selection rules:

- Same kind: show the union of fields. Fields that differ show `-- mixed --`; editing one sets
  all selected objects. A per-field revert arrow restores the mixed state.
- Mixed kinds: group by kind in collapsible sections; only base fields (name, layer, bbox) are
  editable across groups.
- **Apply to all** is offered only for the same kind and follows KLayout's relative semantics:
  a width change applies the new width to all paths; a position change applies the same delta
  to all objects, not the same absolute position [S5].

Commit semantics:

- Edits are staged. Enter or Apply validates and commits one revision-checked transaction;
  Esc reverts. Ctrl+Enter = Apply to all. A commit that hits a stale revision shows a
  conflict banner with Reload / Merge / Cancel.
- Validation is inline: type, unit, range, layer existence, expression parse. The commit
  button stays disabled until every visible field is valid.
- Numeric fields are value + unit (nm, um, mm, ps, ns, MHz...). Expressions such as
  `2*w_min` are accepted; the evaluated value is shown as a read-only preview.
- Parameter lists are key/value rows with add/remove/reorder, not a free-text blob.
- Layer fields open the layer palette picker with search; they never require typing `layer/datatype`.

### 5.6 Net highlighting

- **Highlight groups 0-7**, each with a color and a legend row in Connectivity (OpenROAD's
  model) [S17]. Group 0 is the active group; `Alt+1..8` switches the active group.
- **Probe mode** (`n`): hover shows a transient highlight and tooltip (net name, driver,
  loads, voltage if a result is loaded); click pins to the active group; Shift+click adds;
  Ctrl+click removes.
- **Focus mode** (`Shift+F`): dims everything except the highlighted groups and their
  attached geometry, equivalent to OpenROAD's `focus_net` [S17]. Esc leaves focus, not the
  highlight.
- **Clear:** Ctrl+K clears the selected net's highlight; Shift+K clears all groups.
- **Attached expansion:** Alt+K adds every wire, label, and pin on the same net [S1].
- **Cross-view:** a highlighted net lights up in schematic, layout, netlist browser, and the
  waveform signal list. If a view cannot map it, its legend row shows a "not mapped" badge.
- **Short finder:** two selected nets -> "Find short path" renders the path in a distinct
  pattern and lists segments with layer and length.
- **Persistence:** highlights are session state, saved in the workspace layout (not the
  project). A "Pin group" action keeps a group across document switches.

### 5.7 ERC/DRC marker navigation

**Marker record.** One record per violation, stored in a review database separate from the
raw tool report:

```text
Marker {
  id: stable hash of (tool, rule, cell, bbox, objects)
  tool: ERC | DRC | LVS | PEX | SPICE
  rule: "min_width" | "floating_pin" | "port_net_mismatch" | ...
  severity: info | warning | error | fatal
  category: ["DRC", "metal1", "min_width"]
  cell: "inv", view: "layout"
  bbox: [x0, y0, x1, y1]         // database units
  layers: ["met1"]
  objects: [SelectionRef]       // cross-probe targets
  message: "..."
  source_run: "drc-2026-12-08-001"
  tags: { visited: false, waived: false, important: false }
  waiver: { reason, author, expires } | null
}
```

The raw report is immutable; `visited`, `waived`, `important`, and waiver reasons live in a
sidecar keyed by the stable marker hash, so re-running the same ruleset preserves review state
where markers are unchanged. This follows KLayout's RDB tags [S6] while keeping ICStudio's
run artifacts immutable.

**Browser layout.** Three panels, matching the KLayout model [S6]:

- *Directory* - hierarchical category tree plus cells, with counts. Bold = unvisited.
  Green = no markers. Multi-select shows the union.
- *Markers* - sortable table: severity icon, rule, cell, bbox, message, tags. Columns sort;
  the filter bar narrows by tool, severity, rule, cell, tag, and free text.
- *Info* - full message, object links, source run, waiver state, and actions
  (Waive, Important, Visited, Cross-probe).

**Navigation.**

- `n`/`p` move next/previous in the current filtered order and wrap.
- Enter zooms to the marker with an animated viewport; Shift+Enter selects its objects.
- Esc returns to the previous viewport (view history).
- The current marker gets a spotlight overlay: its bbox pulses, others are dimmed to 25%
  alpha. Hovering any marker shows a rule/message tooltip.
- Clicking a marker in the canvas selects its row and scrolls the browser to it.
- `w` opens a waiver dialog requiring a reason; waivers are visible in the list and report,
  and can expire.
- The marker count in the status bar is clickable and opens the browser filtered to errors.

**ERC specifics (schematic).** ERC markers anchor to pins, wires, and instances. Initial
rules: floating pin, unconnected port, port-to-net name mismatch (Xschem's Shift+X check)
[S1], duplicate reference designator [S1], missing model, and multiple drivers. The Info
panel explains *why* (Magic's `drc why` shape) [S14] and offers "select offending objects".

**DRC specifics (layout).** Markers anchor to a bbox and layers; cross-probe selects the
intersecting shapes. The browser works with no layout open (current behavior) and shows
"open a layout to inspect" in Info. Categories come from the ruleset, and edge/area
violations carry the measured value and the required value.

**LVS markers.** Pair layout and schematic objects through the cross-reference (KLayout's
model) [S9]; Info shows both sides and "go to counterpart".

### 5.8 Waveform cursor and measure workflows

**Cursor model.**

```text
Cursor { id: A | B, x: f64, y: Option<f64>, snap: Sample | Interpolate | Free }
```

- A and B are vertical cursors; a and b keys toggle them [S2]. Uppercase A/B toggles
  horizontal cursors.
- The readout strip under the plot shows, for cursor A and B: x, 1/x, and each visible
  signal's value; a delta column shows B-A. Values at a non-sample X are marked
  "interpolated".
- **Shared X:** all stacked plots in a family share the cursor X. A "link cursors" toggle can
  unlink them. Dataset switching (`t`) keeps the cursor X and re-evaluates values [S2].
- **Placement:** click sets the active cursor; drag moves it; Left/Right nudges one sample;
  Shift+arrows nudge 10; Tab focuses the exact-X field; Enter sets it. This combines KLayout's
  numeric ruler entry [S7] with Xschem's cursor gestures [S2].
- **Snap:** nearest sample by default; Alt temporarily frees it; Interpolate mode is explicit.
- Cursor position and visibility persist in the workspace layout.

**Measure model.**

```text
Measurement {
  name: "t_rise_out",
  template: RiseTime { signal: "v(out)", low: 10%, high: 90% },
  expression: "...",             // editable calculator expression
  value: f64, unit: "s",
  cursors: (A, B) | Range(t0, t1),
  dataset: "tran1", run: "sim-...", corner: "tt",
  spice_equivalent: ".meas tran t_rise_out TRIG v(out) VAL=0.33 RISE=1 ..."
}
```

Templates map directly onto ngspice `meas` vocabulary [S18]: Vpp, rise time, fall time,
propagation delay (TRIG/TARG with VAL, TD, CROSS/RISE/FALL), period, frequency, duty cycle,
average, RMS, min, max, integral, power, gain in dB20, and Custom.

Workflow:

1. Place A and B around the event (or select a range).
2. Press `m`; the measurement editor opens with the template list and a live preview.
3. Choose a template; its fields (signal, thresholds, edge number, window) are pre-filled
   from the cursors and editable with Tab.
4. The preview updates as cursors move; a stale badge appears when the cursors no longer
   cover the required events.
5. Enter commits. The row appears in the Measurements dock with value, unit, expression,
   cursors, run, corner, and timestamp.
6. Clicking a measurement row restores its cursors and plot state; `p` pins it; Delete
   removes it; the context menu copies the expression or the `.meas` line.

Calculator expressions are infix (ngspice `let`-style) with autocomplete over signal names
and functions [S18]. Every measurement is provenance-tagged: run id, corner, dataset, raw
file, and the exact expression. Export writes CSV plus the generated `.meas` block.

Plot families, overlays, histograms, scatter and Smith charts share the same cursor X; Smith
charts additionally support exact-frequency entry by right-clicking a cursor [S2].

### 5.9 Command palette and discoverability

- Ctrl+Shift+P searches every command, mode, and panel action with fuzzy matching, showing
  the current shortcut, a category, and "recently used".
- Every UI action maps to the same command the CLI and MCP expose (constitution §12.2), so the
  palette is a live index of the automation surface.
- `?` opens a keymap cheat sheet (Xschem's bindkey screen) [S1], filtered to the focused
  panel.
- After a command runs, the status bar shows the next available verbs (a "what can I do
  here" hint), not just the last result.
- The command line in the Console is the escape hatch: every command is typeable, with
  history and completion (Magic's console model) [S15].

### 5.10 Feedback and performance

- Status bar: mode chip, coordinates, selection summary, DRC/ERC counts, simulation
  state/progress, project revision.
- Long operations (DRC, LVS, simulation) run as Tasks with progress, log tail, cancel, and
  completion notification; the UI never blocks.
- Pointer-to-feedback p95 < 16 ms, command acknowledgement < 100 ms unless explicitly
  asynchronous, and no event-loop block > 8 ms (constitution §11.6). Hit-testing uses the
  spatial index and draw lists, never UI element trees for engineering data.

## 6. Gap analysis against the current ICStudio UI

Read for this study: `rust/icstudio-ui/src/workbench.rs`, `waveform_view.rs`,
`layout_edit.rs`, `schematic_scene.rs`, `layout_scene.rs`, `cross_probe.rs`, `main.rs`, and
`docs/CONSTITUTION.md` §11.

| Area | Current state (verified in source) | Gap |
|---|---|---|
| Panels | Fixed three-column body: sidebar / canvas / inspector, plus status bar (`workbench.rs` render) | No docking, tabs, detachable documents, per-activity layouts, saved workspaces |
| Modes | No `CanvasMode`; controls are direct click handlers | No explicit tool state, no mode indicator, no Esc unwind |
| Keyboard | No keymap found in the UI crate; only pointer handlers | No shortcuts, no command palette, no cheat sheet, no remapping |
| Selection | Single `Selection` for hierarchy rows; single `selected` instance/shape per canvas | No multi-select, no modifier grammar, no set algebra, no hierarchy path model |
| Properties | Text-entry forms for schematic/layout edits | No multi-object inspector, mixed values, validation, or Apply-to-all |
| Net highlight | Cross-probe between schematic labels and layout shapes/instances exists (`cross_probe.rs`) | No net highlight groups, focus mode, probe mode, or netlist browser |
| Markers | DRC list capped at 200 rows (`MAX_DRC_MARKERS`), click selects marker on canvas | No categories, tags, visited/waived, filters, next/prev, info pane, ERC/LVS unification |
| Waveform | `WaveformView`: visibility, single selected signal, min/max/mean/rms, normalized plotting (`waveform_view.rs`) | No cursors, measurements, expressions, datasets, provenance rows |
| Layout editing | `layout_edit.rs` operations over layout store | No partial/vertex mode, rulers, or tool modes |

These gaps are consistent with ICStudio being pre-alpha; this document proposes the
interaction contract, not a claim of existing behavior.

## 7. Top 10 concrete changes to make next

1. **Add a `CanvasMode` state machine** per canvas (Select, Move, Copy, Wire, Shape, Measure,
   Probe/Net, Pick, Partial, Marker, WaveCursor) with a status-bar mode chip and Esc unwind.
2. **Build one context-scoped keymap service** - remappable bindings, focus-aware dispatch,
   `?` cheat sheet, and a command palette that indexes every command.
3. **Replace single-object selection with an ordered `SelectionSet`** of stable object paths
   supporting Replace/Add/Remove/Toggle, one primary entry, and selection history.
4. **Add hierarchy-aware selection** - top-level-edit vs through-hierarchy probe toggle,
   click-cycle disambiguation, and a canvas/hierarchy breadcrumb.
5. **Implement net highlighting groups 0-7** with probe mode, focus/dim mode, attached-net
   expansion, and cross-view net linking (schematic <-> layout <-> waveform).
6. **Rebuild DRC browsing as a marker database** with category tree, sortable/filterable
   list, info pane, visited/waived/important tags, and next/prev/zoom-to navigation.
7. **Unify ERC, DRC, and LVS markers** in that browser, with severity, object links,
   source-run provenance, and reason-required waivers.
8. **Replace the edit forms with a staged multi-select Inspector** - mixed values, per-field
   revert, unit-aware fields, inline validation, and Apply/Apply-to-all as one
   revision-checked transaction.
9. **Add waveform cursors and measurements** - A/B cursors with shared X, readout/delta
   table, exact-X entry, snap/free modes, ngspice-`meas`-style templates, live preview, and
   provenance-tagged results.
10. **Introduce dockable, tabbed panels** with per-activity presets, named workspaces, and
    session restore on top of the existing three-column layout.

## 8. References

- [S1] Xschem, *Editor Commands*, <http://repo.hu/projects/xschem/xschem_man/commands.html>
- [S2] Xschem, *Viewing Simulation Data with Xschem*, <http://repo.hu/projects/xschem/xschem_man/graphs.html>
- [S3] xschem-gaw, <https://github.com/StefanSchippers/xschem-gaw>
- [S4] KLayout, *The Main Window*, <https://www.klayout.de/doc-qt5/manual/main_window.html>
- [S5] KLayout, *Selecting Rulers, Shapes Or Instances*, <https://www.klayout.de/doc-qt5/manual/selecting.html>
- [S6] KLayout, *The Marker Browser*, <https://www.klayout.de/doc-qt5/manual/marker_browser.html>
- [S7] KLayout, *Doing Measurements*, <https://www.klayout.de/doc-qt5/manual/measure.html>
- [S8] KLayout, *Net Tracing Feature*, <https://www.klayout.de/doc-qt5/manual/net_tracing.html>
- [S9] KLayout, *LVS Overview*, <https://www.klayout.de/doc-qt5/manual/lvs_overview.html>
- [S10] KLayout, *Partial Editing*, <https://www.klayout.de/doc-qt5/manual/partial.html>
- [S11] KLayout, *Moving The Selection*, <https://www.klayout.de/doc-qt5/manual/move_sel.html>
- [S12] KLayout, *Editor Options*, <https://www.klayout.de/doc-qt5/manual/editor_options.html>
- [S13] Magic, *select*, <https://opencircuitdesign.com/magic/commandref/select.html>
- [S14] Magic, *drc*, <https://opencircuitdesign.com/magic/commandref/drc.html>
- [S15] Magic, *tool*, <https://opencircuitdesign.com/magic/commandref/changetool.html>
- [S16] Magic, *Tutorial 2: Basic Painting and Selection*, <https://opencircuitdesign.com/magic/tutorials/tut2.html>
- [S17] OpenROAD, *GUI README* (BSD-3-Clause), <https://siliconspace.org/docs/openroad/main/src/gui/README>
- [S18] ngspice, *User's Manual* (HTML), <https://ngspice.sourceforge.io/docs/ngspice-html-manual/manual.xhtml>
- [S19] ngspice, *Documentation*, <https://ngspice.sourceforge.io/docs.html>
