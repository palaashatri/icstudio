//! Pure layout edit operations used by the workbench editor.
//!
//! The editor never mutates the open layout in place: it builds an operation,
//! applies it here to produce a candidate [`Layout`], and only adopts the
//! candidate after the revision-checked store accepted it. Every operation
//! addresses a shape by its instance path from the top cell plus the shape
//! index inside the resolved cell, matching [`crate::layout_scene::ShapeKey`].

use icstudio_project::{Geometry, Instance, Layout, LayoutError, LayoutShape, Rect, Transform};

/// Edge of a rectangle moved by [`LayoutOperation::StretchShape`].
///
/// `Bottom` is the rectangle's `min_y` edge and `Top` its `max_y` edge, in
/// database coordinates (y grows upward), matching [`Rect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StretchEdge {
    /// The `min_x` edge.
    Left,
    /// The `max_x` edge.
    Right,
    /// The `min_y` edge.
    Bottom,
    /// The `max_y` edge.
    Top,
}

impl StretchEdge {
    /// Short name used in history descriptions and errors.
    pub fn label(self) -> &'static str {
        match self {
            StretchEdge::Left => "left",
            StretchEdge::Right => "right",
            StretchEdge::Bottom => "bottom",
            StretchEdge::Top => "top",
        }
    }
}

/// Axis of the cut made by [`LayoutOperation::ChopShape`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChopAxis {
    /// A vertical cut: the line `x = at.0` from the bottom edge to the top
    /// edge, splitting the rectangle into left and right pieces. Only
    /// `at.0` is used.
    Vertical,
    /// A horizontal cut: the line `y = at.1` from the left edge to the
    /// right edge, splitting the rectangle into bottom and top pieces.
    /// Only `at.1` is used.
    Horizontal,
}

impl ChopAxis {
    /// Short name used in history descriptions and errors.
    pub fn label(self) -> &'static str {
        match self {
            ChopAxis::Vertical => "vertical",
            ChopAxis::Horizontal => "horizontal",
        }
    }
}

/// One edit to apply to a layout.
#[derive(Debug, Clone, PartialEq)]
pub enum LayoutOperation {
    /// Append a shape to a cell.
    AddShape {
        /// Target cell name.
        cell: String,
        /// Shape to append.
        shape: LayoutShape,
    },
    /// Append a batch of shapes to a cell, atomically.
    ///
    /// Every shape is validated before any is appended, and an empty
    /// batch is rejected, so a failed batch leaves the layout untouched
    /// (the pure apply returns no layout at all). Committing this one
    /// operation through the revision-checked store records exactly one
    /// revision for the whole batch — the shape the maze router's
    /// segments need.
    AddShapes {
        /// Target cell name.
        cell: String,
        /// Shapes to append, in order.
        shapes: Vec<LayoutShape>,
    },
    /// Remove one shape from the cell reached by `instance_path`.
    RemoveShape {
        /// Instance names from the top cell to the owning cell.
        instance_path: Vec<String>,
        /// Shape index inside the owning cell.
        shape_index: usize,
    },
    /// Translate one shape by `(dx, dy)` database units.
    MoveShape {
        /// Instance names from the top cell to the owning cell.
        instance_path: Vec<String>,
        /// Shape index inside the owning cell.
        shape_index: usize,
        /// Horizontal delta in database units.
        dx: i64,
        /// Vertical delta in database units.
        dy: i64,
    },
    /// Merge a generated PCell fragment into the layout and instance its top
    /// cell once, at the given origin.
    ///
    /// The merge and the instance are one pure step ([`insert_pcell`]), so a
    /// placement commits through the revision-checked store as exactly one
    /// revision. A generated cell name that already exists in the layout is
    /// an error naming the colliding cell; nothing is renamed silently.
    InsertPcell {
        /// Generated layout whose cells are merged in.
        fragment: Layout,
        /// Cell that receives the new instance: the layout's top cell, or
        /// the defining cell while editing in place inside `cell`.
        cell: String,
        /// Name of the new instance in `cell`.
        instance_name: String,
        /// Instance origin in the target layout's database units.
        origin: (i64, i64),
    },
    /// Move one edge of a rectangle shape by `delta` database units.
    ///
    /// `delta` is already grid-snapped by the caller (see [`snap_dbu`]);
    /// this operation only validates and applies it, with checked
    /// arithmetic. Non-rectangle shapes and results whose width or height
    /// would be zero or negative are rejected.
    StretchShape {
        /// Name of the cell defining the shape.
        cell: String,
        /// Shape index inside `cell`.
        index: usize,
        /// Edge to move.
        edge: StretchEdge,
        /// Signed displacement of that edge, in database units.
        delta: i64,
    },
    /// Split a rectangle shape into two rectangles along a straight cut.
    ///
    /// The cut is the vertical line through `at.0` for
    /// [`ChopAxis::Vertical`] or the horizontal line through `at.1` for
    /// [`ChopAxis::Horizontal`]; the other coordinate of `at` is ignored.
    /// The cut must lie strictly inside the rectangle, so both pieces
    /// keep a positive width and height, and the pieces together cover
    /// exactly the original rectangle. Both pieces replace the original
    /// at its index, keeping its layer/datatype.
    ChopShape {
        /// Name of the cell defining the shape.
        cell: String,
        /// Shape index inside `cell`.
        index: usize,
        /// Direction of the cut.
        axis: ChopAxis,
        /// Point on the cut (see the variant docs for which coordinate
        /// is used), in database units.
        at: (i64, i64),
    },
    /// Replace two rectangle shapes by their union rectangle.
    ///
    /// The rectangles must share a full edge with equal perpendicular
    /// extent (side-by-side with equal y extents, or stacked with equal
    /// x extents) and the same layer/datatype, so the union is exactly
    /// one rectangle; any other pair is rejected with a named error.
    /// The union takes the lower of the two indices.
    MergeShapes {
        /// Name of the cell defining both shapes.
        cell: String,
        /// Index of the first shape inside `cell`.
        first: usize,
        /// Index of the second shape inside `cell`.
        second: usize,
    },
    /// Set the transform of one existing instance to an absolute value.
    ///
    /// Addressing: `cell` is the *defining* cell — the cell whose
    /// `instances` list holds the instance — and `instance` is that
    /// instance's name inside `cell` (unique within a cell by layout
    /// validation). This differs from [`LayoutOperation::MoveShape`]'s
    /// `instance_path`, which walks instance names from the top cell down
    /// to the *owning* cell to address a *shape* inside a leaf cell: an
    /// instance occurrence carries no shape index, so the UI translates a
    /// selected occurrence path (`["mid", "leaf"]`) into the defining cell
    /// reached by all but the last element (`MID`) plus the last element
    /// as the instance name (`leaf`).
    ///
    /// The operation sets the transform absolutely; successive rotations
    /// and mirrors are composed by the caller computing the next value
    /// (see [`rotated_transform`] and [`mirrored_transform`]).
    SetInstanceTransform {
        /// Name of the cell defining the instance.
        cell: String,
        /// Name of the instance inside `cell`.
        instance: String,
        /// Absolute GDS `STRANS` transform to set (one of the eight).
        transform: Transform,
    },
    /// Translate one existing instance's origin by `(dx, dy)` database
    /// units.
    ///
    /// Addressing mirrors [`LayoutOperation::SetInstanceTransform`]:
    /// `cell` is the *defining* cell holding the instance and
    /// `instance` is its name inside `cell`. The origin moves with
    /// checked arithmetic; an unknown cell/instance or an overflowing
    /// coordinate is a named error and no layout is returned.
    MoveInstance {
        /// Name of the cell defining the instance.
        cell: String,
        /// Name of the instance inside `cell`.
        instance: String,
        /// Horizontal delta in database units.
        dx: i64,
        /// Vertical delta in database units.
        dy: i64,
    },
}

impl LayoutOperation {
    /// Short human-readable description recorded in the durable layout
    /// history and shown by the inspector.
    pub fn describe(&self) -> String {
        fn path_text(instance_path: &[String]) -> String {
            if instance_path.is_empty() {
                "TOP".to_string()
            } else {
                instance_path.join("/")
            }
        }
        match self {
            LayoutOperation::AddShape { cell, shape } => format!(
                "add shape layer {}/{} to {cell}",
                shape.layer, shape.datatype
            ),
            LayoutOperation::AddShapes { cell, shapes } => match shapes.first() {
                Some(first)
                    if shapes.iter().all(|shape| {
                        (shape.layer, shape.datatype) == (first.layer, first.datatype)
                    }) =>
                {
                    format!(
                        "add {} shapes layer {}/{} to {cell}",
                        shapes.len(),
                        first.layer,
                        first.datatype
                    )
                }
                _ => format!("add {} shapes to {cell}", shapes.len()),
            },
            LayoutOperation::RemoveShape {
                instance_path,
                shape_index,
            } => format!("remove shape {shape_index} at {}", path_text(instance_path)),
            LayoutOperation::MoveShape {
                instance_path,
                shape_index,
                dx,
                dy,
            } => format!(
                "move shape {shape_index} at {} by ({dx},{dy})",
                path_text(instance_path)
            ),
            LayoutOperation::InsertPcell {
                fragment,
                cell,
                instance_name,
                origin,
            } => format!(
                "insert PCell {} as instance {instance_name} in {cell} at ({},{})",
                fragment.top, origin.0, origin.1
            ),
            LayoutOperation::StretchShape {
                cell,
                index,
                edge,
                delta,
            } => format!(
                "stretch shape {index} in {cell}: {} edge by {delta}",
                edge.label()
            ),
            LayoutOperation::ChopShape {
                cell,
                index,
                axis,
                at,
            } => format!(
                "chop shape {index} in {cell}: {} cut at ({},{})",
                axis.label(),
                at.0,
                at.1
            ),
            LayoutOperation::MergeShapes {
                cell,
                first,
                second,
            } => format!("merge shapes {first} and {second} in {cell}"),
            LayoutOperation::SetInstanceTransform {
                cell,
                instance,
                transform,
            } => format!(
                "set instance {instance} in {cell} transform to {}",
                transform_name(*transform)
            ),
            LayoutOperation::MoveInstance {
                cell,
                instance,
                dx,
                dy,
            } => format!("move instance {instance} in {cell} by ({dx},{dy})"),
        }
    }
}

/// Name of the cell reached by an instance path from the top cell.
pub fn cell_name_at(layout: &Layout, instance_path: &[String]) -> Option<String> {
    resolve_cell(layout, instance_path).ok()
}

/// The shape addressed by a scene key, read from the durable layout.
pub fn shape_at<'a>(
    layout: &'a Layout,
    key: &crate::layout_scene::ShapeKey,
) -> Option<&'a LayoutShape> {
    let cell = cell_name_at(layout, key.instance_path())?;
    layout.cells.get(&cell)?.shapes.get(key.shape_index())
}

/// The rectangle of a shape, when it is a rectangle.
pub fn rectangle_of(geometry: &Geometry) -> Option<Rect> {
    match geometry {
        Geometry::Rectangle(rect) => Some(*rect),
        _ => None,
    }
}

/// Short kind name of a shape's geometry (`rectangle`, `path`, `polygon`).
pub fn geometry_kind(geometry: &Geometry) -> &'static str {
    match geometry {
        Geometry::Rectangle(_) => "rectangle",
        Geometry::Path { .. } => "path",
        Geometry::Polygon(_) => "polygon",
    }
}

/// Short name of one of the eight GDS `STRANS` transforms (`R0`, `R90`,
/// `R180`, `R270`, `MX`, `MY`, `MXR90`, `MYR90`).
pub fn transform_name(transform: Transform) -> &'static str {
    match transform {
        Transform::R0 => "R0",
        Transform::R90 => "R90",
        Transform::R180 => "R180",
        Transform::R270 => "R270",
        Transform::MX => "MX",
        Transform::MY => "MY",
        Transform::MXR90 => "MXR90",
        Transform::MYR90 => "MYR90",
    }
}

/// The transform one step (+90 degrees counter-clockwise) from `current`:
/// the GDS `STRANS` angle advances by 90 degrees and the mirror bit is
/// preserved, so rotations cycle `R0 -> R90 -> R180 -> R270 -> R0` for an
/// unmirrored instance and `MX -> MXR90 -> MY -> MYR90 -> MX` for a
/// mirrored one.
pub fn rotated_transform(current: Transform) -> Transform {
    match current {
        Transform::R0 => Transform::R90,
        Transform::R90 => Transform::R180,
        Transform::R180 => Transform::R270,
        Transform::R270 => Transform::R0,
        Transform::MX => Transform::MXR90,
        Transform::MXR90 => Transform::MY,
        Transform::MY => Transform::MYR90,
        Transform::MYR90 => Transform::MX,
    }
}

/// `current` with the GDS `STRANS` mirror bit toggled and the angle
/// preserved: `R0 <-> MX`, `R90 <-> MXR90`, `R180 <-> MY` and
/// `R270 <-> MYR90`.
pub fn mirrored_transform(current: Transform) -> Transform {
    match current {
        Transform::R0 => Transform::MX,
        Transform::MX => Transform::R0,
        Transform::R90 => Transform::MXR90,
        Transform::MXR90 => Transform::R90,
        Transform::R180 => Transform::MY,
        Transform::MY => Transform::R180,
        Transform::R270 => Transform::MYR90,
        Transform::MYR90 => Transform::R270,
    }
}

/// Current transform of the instance named `instance` in the defining cell
/// `cell`, when both resolve.
pub fn instance_transform(layout: &Layout, cell: &str, instance: &str) -> Option<Transform> {
    layout
        .cells
        .get(cell)?
        .instances
        .iter()
        .find(|candidate| candidate.name == instance)
        .map(|candidate| candidate.transform)
}

/// Centre of a rectangle in database units: `min + (max - min) / 2` per
/// axis, computed in `i128` (floored, never overflowing) and clamped back
/// to `i64`. Callers snap it with [`snap_dbu`] before chopping.
pub fn rectangle_center(rect: &Rect) -> (i64, i64) {
    fn midpoint(min: i64, max: i64) -> i64 {
        let midpoint = i128::from(min) + (i128::from(max) - i128::from(min)).div_euclid(2);
        midpoint.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
    }
    (
        midpoint(rect.min_x, rect.max_x),
        midpoint(rect.min_y, rect.max_y),
    )
}

/// Whether two rectangles share a boundary segment of positive length.
///
/// Touching means side-by-side or stacked with overlapping perpendicular
/// extent (a corner-only contact has zero shared length and does not
/// count). Overlapping interiors do not count either: the rectangles must
/// meet at an edge. Touching is weaker than mergeable — see
/// [`merged_rectangle`].
pub fn rectangles_touch(a: &Rect, b: &Rect) -> bool {
    let overlap_x = i128::from(a.max_x.min(b.max_x)) - i128::from(a.min_x.max(b.min_x));
    let overlap_y = i128::from(a.max_y.min(b.max_y)) - i128::from(a.min_y.max(b.min_y));
    (a.max_x == b.min_x || b.max_x == a.min_x) && overlap_y > 0
        || (a.max_y == b.min_y || b.max_y == a.min_y) && overlap_x > 0
}

/// First rectangle shape in `cell` (in shape order) that touches the
/// rectangle at `index`, for the inspector's merge affordance.
///
/// The scan is deterministic: shapes are visited in their stored order and
/// the first touching rectangle wins, regardless of distance. Non-rectangle
/// shapes and the shape itself are skipped. `None` when the cell or index
/// does not resolve, the shape is not a rectangle, or nothing touches it.
/// Note the neighbour is merely *touching*: a partial-edge touch is found
/// here and then rejected by [`LayoutOperation::MergeShapes`].
pub fn first_touching_neighbor(layout: &Layout, cell: &str, index: usize) -> Option<usize> {
    let cell = layout.cells.get(cell)?;
    let selected = rectangle_of(&cell.shapes.get(index)?.geometry)?;
    (0..cell.shapes.len()).find(|&candidate| {
        candidate != index
            && rectangle_of(&cell.shapes[candidate].geometry)
                .is_some_and(|rect| rectangles_touch(&selected, &rect))
    })
}

/// Union of two rectangles when it is exactly one rectangle: they must be
/// side-by-side with equal y extents, or stacked with equal x extents, and
/// both must have positive width and height. Otherwise a named error says
/// the union is not a rectangle.
pub fn merged_rectangle(a: &Rect, b: &Rect) -> Result<Rect, LayoutError> {
    for rect in [a, b] {
        positive_extent(rect).map_err(|message| {
            LayoutError(format!(
                "degenerate rectangle [{},{}]..[{},{}]: {message}",
                rect.min_x, rect.min_y, rect.max_x, rect.max_y
            ))
        })?;
    }
    let side_by_side =
        (a.max_x == b.min_x || b.max_x == a.min_x) && a.min_y == b.min_y && a.max_y == b.max_y;
    let stacked =
        (a.max_y == b.min_y || b.max_y == a.min_y) && a.min_x == b.min_x && a.max_x == b.max_x;
    if !side_by_side && !stacked {
        return Err(LayoutError(
            "union is not a rectangle: rectangles do not share a full edge with equal perpendicular extent"
                .to_string(),
        ));
    }
    let union = Rect {
        min_x: a.min_x.min(b.min_x),
        min_y: a.min_y.min(b.min_y),
        max_x: a.max_x.max(b.max_x),
        max_y: a.max_y.max(b.max_y),
    };
    positive_extent(&union).map_err(|message| {
        LayoutError(format!(
            "union is not a rectangle: merged rectangle would be degenerate: {message}"
        ))
    })?;
    Ok(union)
}

/// Error message when a rectangle has no positive area extent.
fn positive_extent(rect: &Rect) -> Result<(), String> {
    let width = i128::from(rect.max_x) - i128::from(rect.min_x);
    let height = i128::from(rect.max_y) - i128::from(rect.min_y);
    if width <= 0 {
        return Err(format!("width {width} is not positive"));
    }
    if height <= 0 {
        return Err(format!("height {height} is not positive"));
    }
    Ok(())
}

/// Checked coordinate displacement with a named context for overflow.
fn checked_coordinate(value: i64, delta: i64, what: &str) -> Result<i64, LayoutError> {
    value.checked_add(delta).ok_or_else(|| {
        LayoutError(format!(
            "coordinate overflow: {what}={value} cannot move by {delta}"
        ))
    })
}

/// Applies one operation, returning the edited layout and leaving the input
/// untouched. On error nothing is returned.
pub fn apply_layout_operation(
    layout: &Layout,
    operation: &LayoutOperation,
) -> Result<Layout, LayoutError> {
    match operation {
        LayoutOperation::AddShape { cell, shape } => {
            shape.validate()?;
            let mut next = layout.clone();
            let target = next.cells.get_mut(cell).ok_or_else(|| {
                LayoutError(format!(
                    "cell '{cell}' does not exist in layout '{}'",
                    next.name
                ))
            })?;
            target.shapes.push(shape.clone());
            Ok(next)
        }
        LayoutOperation::AddShapes { cell, shapes } => {
            if shapes.is_empty() {
                return Err(LayoutError(format!(
                    "cannot add an empty shape batch to cell '{cell}'"
                )));
            }
            // Validate the whole batch before cloning/appending anything:
            // one invalid shape rejects the batch as a unit.
            for (index, shape) in shapes.iter().enumerate() {
                shape.validate().map_err(|error| {
                    LayoutError(format!("shape {index} in batch for cell '{cell}': {error}"))
                })?;
            }
            let mut next = layout.clone();
            let target = next.cells.get_mut(cell).ok_or_else(|| {
                LayoutError(format!(
                    "cell '{cell}' does not exist in layout '{}'",
                    next.name
                ))
            })?;
            target.shapes.extend(shapes.iter().cloned());
            Ok(next)
        }
        LayoutOperation::RemoveShape {
            instance_path,
            shape_index,
        } => {
            let cell_name = resolve_cell(layout, instance_path)?;
            let mut next = layout.clone();
            let shapes = &mut next
                .cells
                .get_mut(&cell_name)
                .expect("resolved cell exists")
                .shapes;
            if *shape_index >= shapes.len() {
                return Err(LayoutError(format!(
                    "shape index {shape_index} does not exist in cell '{cell_name}' ({} shapes)",
                    shapes.len()
                )));
            }
            shapes.remove(*shape_index);
            Ok(next)
        }
        LayoutOperation::MoveShape {
            instance_path,
            shape_index,
            dx,
            dy,
        } => {
            let cell_name = resolve_cell(layout, instance_path)?;
            let mut next = layout.clone();
            let shapes = &mut next
                .cells
                .get_mut(&cell_name)
                .expect("resolved cell exists")
                .shapes;
            let count = shapes.len();
            let shape = shapes.get_mut(*shape_index).ok_or_else(|| {
                LayoutError(format!(
                    "shape index {shape_index} does not exist in cell '{cell_name}' ({count} shapes)"
                ))
            })?;
            shape.geometry = translate(&shape.geometry, *dx, *dy)?;
            Ok(next)
        }
        LayoutOperation::StretchShape {
            cell,
            index,
            edge,
            delta,
        } => {
            let mut next = layout.clone();
            let target = next.cells.get_mut(cell).ok_or_else(|| {
                LayoutError(format!(
                    "cell '{cell}' does not exist in layout '{}'",
                    next.name
                ))
            })?;
            let count = target.shapes.len();
            let shape = target.shapes.get_mut(*index).ok_or_else(|| {
                LayoutError(format!(
                    "shape index {index} does not exist in cell '{cell}' ({count} shapes)"
                ))
            })?;
            let rect = rectangle_of(&shape.geometry).ok_or_else(|| {
                LayoutError(format!(
                    "stretch requires a rectangle shape, found {} shape {index} in cell '{cell}'",
                    geometry_kind(&shape.geometry)
                ))
            })?;
            let mut stretched = rect;
            match edge {
                StretchEdge::Left => {
                    stretched.min_x = checked_coordinate(rect.min_x, *delta, "left edge")?;
                }
                StretchEdge::Right => {
                    stretched.max_x = checked_coordinate(rect.max_x, *delta, "right edge")?;
                }
                StretchEdge::Bottom => {
                    stretched.min_y = checked_coordinate(rect.min_y, *delta, "bottom edge")?;
                }
                StretchEdge::Top => {
                    stretched.max_y = checked_coordinate(rect.max_y, *delta, "top edge")?;
                }
            }
            if let Err(message) = positive_extent(&stretched) {
                return Err(LayoutError(format!(
                    "stretch shape {index} in cell '{cell}' by {delta} would be degenerate: {message}"
                )));
            }
            shape.geometry = Geometry::Rectangle(stretched);
            shape.validate()?;
            Ok(next)
        }
        LayoutOperation::ChopShape {
            cell,
            index,
            axis,
            at,
        } => {
            let mut next = layout.clone();
            let target = next.cells.get_mut(cell).ok_or_else(|| {
                LayoutError(format!(
                    "cell '{cell}' does not exist in layout '{}'",
                    next.name
                ))
            })?;
            let count = target.shapes.len();
            let (layer, datatype, rect) = {
                let shape = target.shapes.get(*index).ok_or_else(|| {
                    LayoutError(format!(
                        "shape index {index} does not exist in cell '{cell}' ({count} shapes)"
                    ))
                })?;
                let rect = rectangle_of(&shape.geometry).ok_or_else(|| {
                    LayoutError(format!(
                        "chop requires a rectangle shape, found {} shape {index} in cell '{cell}'",
                        geometry_kind(&shape.geometry)
                    ))
                })?;
                (shape.layer, shape.datatype, rect)
            };
            let (first_rect, second_rect) = match axis {
                ChopAxis::Vertical => {
                    let cut = at.0;
                    if cut <= rect.min_x || cut >= rect.max_x {
                        return Err(LayoutError(format!(
                            "chop vertical cut at x={cut} must lie strictly inside rectangle [{},{}]..[{},{}] in cell '{cell}'",
                            rect.min_x, rect.min_y, rect.max_x, rect.max_y
                        )));
                    }
                    (
                        Rect {
                            min_x: rect.min_x,
                            min_y: rect.min_y,
                            max_x: cut,
                            max_y: rect.max_y,
                        },
                        Rect {
                            min_x: cut,
                            min_y: rect.min_y,
                            max_x: rect.max_x,
                            max_y: rect.max_y,
                        },
                    )
                }
                ChopAxis::Horizontal => {
                    let cut = at.1;
                    if cut <= rect.min_y || cut >= rect.max_y {
                        return Err(LayoutError(format!(
                            "chop horizontal cut at y={cut} must lie strictly inside rectangle [{},{}]..[{},{}] in cell '{cell}'",
                            rect.min_x, rect.min_y, rect.max_x, rect.max_y
                        )));
                    }
                    (
                        Rect {
                            min_x: rect.min_x,
                            min_y: rect.min_y,
                            max_x: rect.max_x,
                            max_y: cut,
                        },
                        Rect {
                            min_x: rect.min_x,
                            min_y: cut,
                            max_x: rect.max_x,
                            max_y: rect.max_y,
                        },
                    )
                }
            };
            for piece in [&first_rect, &second_rect] {
                if let Err(message) = positive_extent(piece) {
                    return Err(LayoutError(format!(
                        "chop shape {index} in cell '{cell}' would create a degenerate piece: {message}"
                    )));
                }
            }
            let shapes = &mut target.shapes;
            shapes[*index] = LayoutShape {
                layer,
                datatype,
                geometry: Geometry::Rectangle(first_rect),
            };
            shapes.insert(
                *index + 1,
                LayoutShape {
                    layer,
                    datatype,
                    geometry: Geometry::Rectangle(second_rect),
                },
            );
            Ok(next)
        }
        LayoutOperation::MergeShapes {
            cell,
            first,
            second,
        } => {
            if first == second {
                return Err(LayoutError(format!(
                    "cannot merge shape {first} with itself in cell '{cell}'"
                )));
            }
            let mut next = layout.clone();
            let target = next.cells.get_mut(cell).ok_or_else(|| {
                LayoutError(format!(
                    "cell '{cell}' does not exist in layout '{}'",
                    next.name
                ))
            })?;
            let count = target.shapes.len();
            let (first_shape, second_shape) = {
                let at = |index: usize| -> Result<(u16, u16, Rect), LayoutError> {
                    let shape = target.shapes.get(index).ok_or_else(|| {
                        LayoutError(format!(
                            "shape index {index} does not exist in cell '{cell}' ({count} shapes)"
                        ))
                    })?;
                    let rect = rectangle_of(&shape.geometry).ok_or_else(|| {
                        LayoutError(format!(
                            "merge requires rectangle shapes, found {} shape {index} in cell '{cell}'",
                            geometry_kind(&shape.geometry)
                        ))
                    })?;
                    Ok((shape.layer, shape.datatype, rect))
                };
                (at(*first)?, at(*second)?)
            };
            let (layer, datatype, first_rect) = first_shape;
            let (second_layer, second_datatype, second_rect) = second_shape;
            if (layer, datatype) != (second_layer, second_datatype) {
                return Err(LayoutError(format!(
                    "cannot merge shapes {first} and {second} in cell '{cell}': layer/datatype mismatch ({layer}/{datatype} versus {second_layer}/{second_datatype})"
                )));
            }
            let union = merged_rectangle(&first_rect, &second_rect).map_err(|error| {
                LayoutError(format!(
                    "cannot merge shapes {first} and {second} in cell '{cell}': {}",
                    error.0
                ))
            })?;
            let (keep, drop) = if first < second {
                (*first, *second)
            } else {
                (*second, *first)
            };
            let shapes = &mut target.shapes;
            shapes[keep] = LayoutShape {
                layer,
                datatype,
                geometry: Geometry::Rectangle(union),
            };
            shapes.remove(drop);
            Ok(next)
        }
        LayoutOperation::SetInstanceTransform {
            cell,
            instance,
            transform,
        } => {
            // `Transform` has exactly the eight variants matched
            // exhaustively by `transform_name`, so any value reaching
            // here is one of the eight by construction.
            let _ = transform_name(*transform);
            let mut next = layout.clone();
            let target = next.cells.get_mut(cell).ok_or_else(|| {
                LayoutError(format!(
                    "cell '{cell}' does not exist in layout '{}'",
                    next.name
                ))
            })?;
            let existing = target
                .instances
                .iter_mut()
                .find(|candidate| &candidate.name == instance)
                .ok_or_else(|| {
                    LayoutError(format!(
                        "instance '{instance}' does not exist in cell '{cell}'"
                    ))
                })?;
            existing.transform = *transform;
            Ok(next)
        }
        LayoutOperation::MoveInstance {
            cell,
            instance,
            dx,
            dy,
        } => {
            let mut next = layout.clone();
            let target = next.cells.get_mut(cell).ok_or_else(|| {
                LayoutError(format!(
                    "cell '{cell}' does not exist in layout '{}'",
                    next.name
                ))
            })?;
            let existing = target
                .instances
                .iter_mut()
                .find(|candidate| &candidate.name == instance)
                .ok_or_else(|| {
                    LayoutError(format!(
                        "instance '{instance}' does not exist in cell '{cell}'"
                    ))
                })?;
            let origin_x = checked_coordinate(existing.origin.0, *dx, "instance origin x")?;
            let origin_y = checked_coordinate(existing.origin.1, *dy, "instance origin y")?;
            existing.origin = (origin_x, origin_y);
            Ok(next)
        }
        LayoutOperation::InsertPcell {
            fragment,
            cell,
            instance_name,
            origin,
        } => insert_pcell_in_cell(layout, fragment, instance_name, *origin, cell)
            .map_err(LayoutError),
    }
}

/// Merges a generated PCell `fragment` into `layout` and adds one instance of
/// the fragment's top cell to `layout`'s top cell at `origin`.
pub fn insert_pcell(
    layout: &Layout,
    fragment: &Layout,
    instance_name: &str,
    origin: (i64, i64),
) -> Result<Layout, String> {
    insert_pcell_in_cell(layout, fragment, instance_name, origin, &layout.top.clone())
}

/// Merges a generated PCell `fragment` into `layout` and adds one instance of
/// the fragment's top cell to `target_cell` at `origin` (the top cell, or the
/// defining cell while editing in place inside it).
///
/// Pure: the input layout is left untouched and the merged layout is returned
/// only when it validates. Every generated cell name must be new to `layout`;
/// a collision fails with an error naming the colliding cell instead of
/// renaming silently, because generated cell names are the PCell/cache
/// identity of their contents. The instance name must likewise be unused in
/// `target_cell`. A fragment whose database unit differs from the layout's by
/// more than a relative `1e-6` is rejected rather than silently rescaled.
pub fn insert_pcell_in_cell(
    layout: &Layout,
    fragment: &Layout,
    instance_name: &str,
    origin: (i64, i64),
    target_cell: &str,
) -> Result<Layout, String> {
    fragment.validate().map_err(|error| error.to_string())?;
    if instance_name.is_empty() {
        return Err("PCell instance name must not be empty".to_string());
    }
    let scale = layout.dbu_in_meters.abs().max(fragment.dbu_in_meters.abs());
    if scale > 0.0 && (layout.dbu_in_meters - fragment.dbu_in_meters).abs() / scale > 1e-6 {
        return Err(format!(
            "PCell fragment '{}' database unit {} differs from layout '{}' database unit {}",
            fragment.name, fragment.dbu_in_meters, layout.name, layout.dbu_in_meters
        ));
    }
    for name in fragment.cells.keys() {
        if layout.cells.contains_key(name) {
            return Err(format!(
                "cell name collision: PCell cell '{name}' already exists in layout '{}'",
                layout.name
            ));
        }
    }
    let Some(top) = layout.cells.get(target_cell) else {
        return Err(format!(
            "target cell '{target_cell}' is not defined in layout '{}'",
            layout.name
        ));
    };
    if top
        .instances
        .iter()
        .any(|instance| instance.name == instance_name)
    {
        return Err(format!(
            "instance name collision: instance '{instance_name}' already exists in cell '{target_cell}'"
        ));
    }

    let mut next = layout.clone();
    for (name, cell) in &fragment.cells {
        next.cells.insert(name.clone(), cell.clone());
    }
    let Some(target) = next.cells.get_mut(target_cell) else {
        return Err(format!(
            "target cell '{target_cell}' is not defined in layout '{}'",
            layout.name
        ));
    };
    target.instances.push(Instance {
        name: instance_name.to_string(),
        cell: fragment.top.clone(),
        origin,
        transform: Transform::R0,
    });
    next.validate().map_err(|error| error.to_string())?;
    Ok(next)
}

/// Database-unit bounds of a generated fragment's top cell, for the ghost
/// preview while a PCell placement is armed.
///
/// The fragment layouts produced by the built-in PCells are single-cell, so
/// this is the extent of every shape in that cell (paths expanded by half
/// their width, matching `layout_scene::layout_bounds`); it returns `None`
/// for an empty or missing top cell.
pub fn pcell_top_bounds(fragment: &Layout) -> Option<Rect> {
    let cell = fragment.cells.get(&fragment.top)?;
    let mut bounds: Option<(i64, i64, i64, i64)> = None;
    let mut include = |min_x: i64, min_y: i64, max_x: i64, max_y: i64| {
        bounds = Some(match bounds {
            Some((a, b, c, d)) => (a.min(min_x), b.min(min_y), c.max(max_x), d.max(max_y)),
            None => (min_x, min_y, max_x, max_y),
        });
    };
    for shape in &cell.shapes {
        match &shape.geometry {
            Geometry::Rectangle(rect) => {
                include(rect.min_x, rect.min_y, rect.max_x, rect.max_y);
            }
            Geometry::Path { points, width } => {
                let half = width.div_euclid(2) + width.rem_euclid(2);
                for (x, y) in points {
                    include(x - half, y - half, x + half, y + half);
                }
            }
            Geometry::Polygon(points) => {
                for (x, y) in points {
                    include(*x, *y, *x, *y);
                }
            }
        }
    }
    bounds.map(|(min_x, min_y, max_x, max_y)| Rect {
        min_x,
        min_y,
        max_x,
        max_y,
    })
}

/// Snaps one coordinate to the nearest multiple of `step` database units.
///
/// Ties (exactly half a step) round toward positive infinity. A
/// non-positive step leaves the value unchanged, so callers can pass a
/// configured step without guarding the degenerate case.
pub fn snap_dbu(value: i64, step: i64) -> i64 {
    if step <= 0 {
        return value;
    }
    let remainder = value.rem_euclid(step);
    let down = value - remainder;
    if remainder * 2 < step {
        down
    } else {
        down.checked_add(step).unwrap_or(i64::MAX)
    }
}

/// Snaps both coordinates of a point with [`snap_dbu`].
pub fn snap_point(point: (i64, i64), step: i64) -> (i64, i64) {
    (snap_dbu(point.0, step), snap_dbu(point.1, step))
}

/// Builds the rectangle spanned by two corners, normalised so `min <= max`
/// on each axis (a drag may run in any direction).
pub fn rectangle_shape(
    layer: u16,
    datatype: u16,
    start: (i64, i64),
    end: (i64, i64),
) -> Result<LayoutShape, LayoutError> {
    let rect = Rect::new(
        start.0.min(end.0),
        start.1.min(end.1),
        start.0.max(end.0),
        start.1.max(end.1),
    )?;
    let shape = LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Rectangle(rect),
    };
    shape.validate()?;
    Ok(shape)
}

/// Builds a path through `points` with the given total `width` (database
/// units). Validation requires at least two points and a non-negative
/// width.
pub fn path_shape(
    layer: u16,
    datatype: u16,
    points: &[(i64, i64)],
    width: i64,
) -> Result<LayoutShape, LayoutError> {
    let shape = LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Path {
            points: points.to_vec(),
            width,
        },
    };
    shape.validate()?;
    Ok(shape)
}

/// Builds a polygon from `points`, whose closing point is implied.
///
/// A final point that repeats the first is dropped so explicitly closed
/// outlines store the same shape as implicitly closed ones. Validation
/// requires at least three points after that normalisation.
pub fn polygon_shape(
    layer: u16,
    datatype: u16,
    points: &[(i64, i64)],
) -> Result<LayoutShape, LayoutError> {
    let mut points = points.to_vec();
    if points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    let shape = LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Polygon(points),
    };
    shape.validate()?;
    Ok(shape)
}

/// Builds the square via rectangle of side `size_dbu` centred on `center`.
///
/// An odd size extends one extra unit toward positive infinity on each
/// axis, keeping the side exact; coordinate overflow is rejected.
pub fn via_shape(
    layer: u16,
    datatype: u16,
    center: (i64, i64),
    size_dbu: i64,
) -> Result<LayoutShape, LayoutError> {
    if size_dbu <= 0 {
        return Err(LayoutError(format!(
            "via size must be positive, found {size_dbu}"
        )));
    }
    let checked = |value: i64, delta: i64| {
        value.checked_add(delta).ok_or_else(|| {
            LayoutError(format!(
                "coordinate overflow: {value} cannot move by {delta}"
            ))
        })
    };
    let low = size_dbu / 2;
    let high = size_dbu - low;
    let rect = Rect::new(
        checked(center.0, -low)?,
        checked(center.1, -low)?,
        checked(center.0, high)?,
        checked(center.1, high)?,
    )?;
    let shape = LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Rectangle(rect),
    };
    shape.validate()?;
    Ok(shape)
}

/// Cell reached from the top cell by following instance names.
fn resolve_cell(layout: &Layout, instance_path: &[String]) -> Result<String, LayoutError> {
    let mut cell_name = layout.top.clone();
    for (step, instance_name) in instance_path.iter().enumerate() {
        let cell = layout.cells.get(&cell_name).ok_or_else(|| {
            LayoutError(format!(
                "cell '{cell_name}' does not exist in layout '{}'",
                layout.name
            ))
        })?;
        let instance = cell
            .instances
            .iter()
            .find(|instance| &instance.name == instance_name)
            .ok_or_else(|| {
                LayoutError(format!(
                    "instance '{}' does not exist in cell '{}' at path step {step}",
                    instance_name, cell_name
                ))
            })?;
        cell_name = instance.cell.clone();
    }
    Ok(cell_name)
}

/// A copy of `shape` translated by `(dx, dy)` database units (checked
/// arithmetic via [`translate`], then validated): the clone-half of a
/// duplicate-selected-shapes edit, leaving the source shape untouched.
pub fn translated_shape(shape: &LayoutShape, dx: i64, dy: i64) -> Result<LayoutShape, LayoutError> {
    let translated = LayoutShape {
        layer: shape.layer,
        datatype: shape.datatype,
        geometry: translate(&shape.geometry, dx, dy)?,
    };
    translated.validate()?;
    Ok(translated)
}

/// Translates geometry with checked coordinate arithmetic.
fn translate(geometry: &Geometry, dx: i64, dy: i64) -> Result<Geometry, LayoutError> {
    fn shift(value: i64, delta: i64, axis: &str) -> Result<i64, LayoutError> {
        value.checked_add(delta).ok_or_else(|| {
            LayoutError(format!(
                "coordinate overflow: {axis}={value} cannot move by {delta}"
            ))
        })
    }
    let point = |x: i64, y: i64| -> Result<(i64, i64), LayoutError> {
        Ok((shift(x, dx, "x")?, shift(y, dy, "y")?))
    };
    Ok(match geometry {
        Geometry::Rectangle(rect) => {
            let (min_x, min_y) = point(rect.min_x, rect.min_y)?;
            let (max_x, max_y) = point(rect.max_x, rect.max_y)?;
            Geometry::Rectangle(Rect {
                min_x,
                min_y,
                max_x,
                max_y,
            })
        }
        Geometry::Path { points, width } => Geometry::Path {
            points: points
                .iter()
                .map(|(x, y)| point(*x, *y))
                .collect::<Result<_, _>>()?,
            width: *width,
        },
        Geometry::Polygon(points) => Geometry::Polygon(
            points
                .iter()
                .map(|(x, y)| point(*x, *y))
                .collect::<Result<_, _>>()?,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use icstudio_project::{Instance, LayoutCell, Transform};
    use std::collections::BTreeMap;

    fn rectangle(min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
        LayoutShape {
            layer: 1,
            datatype: 0,
            geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
        }
    }

    fn fixture() -> Layout {
        let leaf = LayoutCell {
            labels: Vec::new(),
            name: "LEAF".to_string(),
            shapes: vec![rectangle(0, 0, 10, 10)],
            instances: Vec::new(),
        };
        let top = LayoutCell {
            labels: Vec::new(),
            name: "TOP".to_string(),
            shapes: vec![rectangle(100, 100, 200, 200)],
            instances: vec![Instance {
                name: "leaf".to_string(),
                cell: "LEAF".to_string(),
                origin: (300, 0),
                transform: Transform::R0,
            }],
        };
        let mut cells = BTreeMap::new();
        cells.insert("LEAF".to_string(), leaf);
        cells.insert("TOP".to_string(), top);
        Layout {
            name: "CHIP".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    #[test]
    fn adds_a_shape_to_the_top_and_to_an_instantiated_cell() {
        let layout = fixture();
        let added = apply_layout_operation(
            &layout,
            &LayoutOperation::AddShape {
                cell: "TOP".to_string(),
                shape: rectangle(5, 5, 15, 15),
            },
        )
        .unwrap();
        assert_eq!(added.cells["TOP"].shapes.len(), 2);
        assert_eq!(layout.cells["TOP"].shapes.len(), 1, "input is untouched");

        let nested = apply_layout_operation(
            &layout,
            &LayoutOperation::AddShape {
                cell: "LEAF".to_string(),
                shape: rectangle(20, 20, 30, 30),
            },
        )
        .unwrap();
        assert_eq!(nested.cells["LEAF"].shapes.len(), 2);

        let error = apply_layout_operation(
            &layout,
            &LayoutOperation::AddShape {
                cell: "GHOST".to_string(),
                shape: rectangle(0, 0, 1, 1),
            },
        )
        .unwrap_err();
        assert!(error.0.contains("GHOST"), "{error}");
    }

    #[test]
    fn add_shapes_appends_the_whole_batch_in_order() {
        let layout = fixture();
        let batch = vec![
            rectangle(5, 5, 15, 15),
            LayoutShape {
                layer: 1,
                datatype: 0,
                geometry: Geometry::Path {
                    points: vec![(0, 0), (50, 0)],
                    width: 4,
                },
            },
            rectangle(20, 20, 30, 30),
        ];
        let operation = LayoutOperation::AddShapes {
            cell: "TOP".to_string(),
            shapes: batch.clone(),
        };
        let added = apply_layout_operation(&layout, &operation).unwrap();
        assert_eq!(
            added.cells["TOP"].shapes.len(),
            4,
            "1 original + 3 appended"
        );
        assert_eq!(added.cells["TOP"].shapes[1..], batch[..]);
        assert_eq!(layout.cells["TOP"].shapes.len(), 1, "input is untouched");
        assert_eq!(
            operation.describe(),
            "add 3 shapes layer 1/0 to TOP",
            "uniform layers are named in the history description"
        );

        // A mixed-layer batch is described without a single layer pair.
        let mixed = LayoutOperation::AddShapes {
            cell: "LEAF".to_string(),
            shapes: vec![
                rectangle(1, 1, 2, 2),
                LayoutShape {
                    layer: 7,
                    datatype: 3,
                    geometry: Geometry::Rectangle(Rect::new(3, 3, 4, 4).unwrap()),
                },
            ],
        };
        assert_eq!(mixed.describe(), "add 2 shapes to LEAF");
        let added = apply_layout_operation(&layout, &mixed).unwrap();
        assert_eq!(added.cells["LEAF"].shapes.len(), 3);
    }

    #[test]
    fn add_shapes_is_atomic_when_any_shape_is_invalid() {
        let layout = fixture();
        // The invalid shape sits in the middle of the batch: nothing in the
        // batch may be appended, and the input layout is untouched.
        let invalid_path = LayoutShape {
            layer: 1,
            datatype: 0,
            geometry: Geometry::Path {
                points: vec![(0, 0)],
                width: 4,
            },
        };
        let error = apply_layout_operation(
            &layout,
            &LayoutOperation::AddShapes {
                cell: "TOP".to_string(),
                shapes: vec![
                    rectangle(5, 5, 15, 15),
                    invalid_path,
                    rectangle(20, 20, 30, 30),
                ],
            },
        )
        .unwrap_err();
        assert!(
            error.0.contains("shape 1 in batch for cell 'TOP'"),
            "{error}"
        );
        assert!(error.0.contains("at least 2 points"), "{error}");
        assert_eq!(
            layout.cells["TOP"].shapes.len(),
            1,
            "a rejected batch appends nothing"
        );

        // An inverted rectangle is likewise rejected with its batch index.
        let inverted = LayoutShape {
            layer: 1,
            datatype: 0,
            geometry: Geometry::Rectangle(Rect {
                min_x: 10,
                min_y: 10,
                max_x: 0,
                max_y: 0,
            }),
        };
        let error = apply_layout_operation(
            &layout,
            &LayoutOperation::AddShapes {
                cell: "TOP".to_string(),
                shapes: vec![inverted],
            },
        )
        .unwrap_err();
        assert!(error.0.contains("shape 0 in batch"), "{error}");
        assert_eq!(layout.cells["TOP"].shapes.len(), 1);

        // An empty batch and a missing cell are named rejections too.
        let error = apply_layout_operation(
            &layout,
            &LayoutOperation::AddShapes {
                cell: "TOP".to_string(),
                shapes: Vec::new(),
            },
        )
        .unwrap_err();
        assert!(error.0.contains("empty shape batch"), "{error}");
        let error = apply_layout_operation(
            &layout,
            &LayoutOperation::AddShapes {
                cell: "GHOST".to_string(),
                shapes: vec![rectangle(0, 0, 1, 1)],
            },
        )
        .unwrap_err();
        assert!(error.0.contains("GHOST"), "{error}");
        assert_eq!(layout.cells["TOP"].shapes.len(), 1, "input is untouched");
    }

    #[test]
    fn removes_a_shape_by_instance_path() {
        let layout = fixture();
        let removed = apply_layout_operation(
            &layout,
            &LayoutOperation::RemoveShape {
                instance_path: vec!["leaf".to_string()],
                shape_index: 0,
            },
        )
        .unwrap();
        assert!(removed.cells["LEAF"].shapes.is_empty());
        assert_eq!(removed.cells["TOP"].shapes.len(), 1);

        let error = apply_layout_operation(
            &layout,
            &LayoutOperation::RemoveShape {
                instance_path: vec!["leaf".to_string()],
                shape_index: 3,
            },
        )
        .unwrap_err();
        assert!(error.0.contains("shape index 3"), "{error}");

        let error = apply_layout_operation(
            &layout,
            &LayoutOperation::RemoveShape {
                instance_path: vec!["ghost".to_string()],
                shape_index: 0,
            },
        )
        .unwrap_err();
        assert!(error.0.contains("ghost"), "{error}");
    }

    #[test]
    fn moves_every_geometry_kind() {
        let layout = fixture();

        let moved = apply_layout_operation(
            &layout,
            &LayoutOperation::MoveShape {
                instance_path: Vec::new(),
                shape_index: 0,
                dx: 7,
                dy: -3,
            },
        )
        .unwrap();
        assert_eq!(
            moved.cells["TOP"].shapes[0].geometry,
            Geometry::Rectangle(Rect::new(107, 97, 207, 197).unwrap())
        );

        let mut path_layout = fixture();
        path_layout.cells.get_mut("TOP").unwrap().shapes[0].geometry = Geometry::Path {
            points: vec![(0, 0), (10, 10)],
            width: 4,
        };
        let moved = apply_layout_operation(
            &path_layout,
            &LayoutOperation::MoveShape {
                instance_path: Vec::new(),
                shape_index: 0,
                dx: 1,
                dy: 2,
            },
        )
        .unwrap();
        assert_eq!(
            moved.cells["TOP"].shapes[0].geometry,
            Geometry::Path {
                points: vec![(1, 2), (11, 12)],
                width: 4
            }
        );

        let mut polygon_layout = fixture();
        polygon_layout.cells.get_mut("TOP").unwrap().shapes[0].geometry =
            Geometry::Polygon(vec![(0, 0), (10, 0), (5, 5)]);
        let moved = apply_layout_operation(
            &polygon_layout,
            &LayoutOperation::MoveShape {
                instance_path: Vec::new(),
                shape_index: 0,
                dx: -1,
                dy: -2,
            },
        )
        .unwrap();
        assert_eq!(
            moved.cells["TOP"].shapes[0].geometry,
            Geometry::Polygon(vec![(-1, -2), (9, -2), (4, 3)])
        );
    }

    #[test]
    fn snapping_rounds_to_the_nearest_step_with_ties_up() {
        assert_eq!(snap_dbu(0, 50), 0);
        assert_eq!(snap_dbu(24, 50), 0);
        assert_eq!(
            snap_dbu(25, 50),
            50,
            "a tie rounds toward positive infinity"
        );
        assert_eq!(snap_dbu(26, 50), 50);
        assert_eq!(snap_dbu(74, 50), 50);
        assert_eq!(snap_dbu(-24, 50), 0);
        assert_eq!(
            snap_dbu(-25, 50),
            0,
            "a negative tie rounds toward positive infinity"
        );
        assert_eq!(snap_dbu(-26, 50), -50);
        assert_eq!(snap_dbu(-74, 50), -50);
        assert_eq!(snap_dbu(-76, 50), -100);
        assert_eq!(snap_dbu(123, 0), 123, "a degenerate step is a no-op");
        assert_eq!(snap_point((26, -26), 50), (50, -50));
    }

    #[test]
    fn drawn_shape_builders_normalise_and_validate() {
        // A rectangle drag may run up-left; corners normalise.
        let shape = rectangle_shape(2, 3, (100, 80), (20, 10)).unwrap();
        assert_eq!(shape.layer, 2);
        assert_eq!(shape.datatype, 3);
        assert_eq!(
            shape.geometry,
            Geometry::Rectangle(Rect::new(20, 10, 100, 80).unwrap())
        );

        let path = path_shape(1, 0, &[(0, 0), (50, 50)], 20).unwrap();
        assert_eq!(
            path.geometry,
            Geometry::Path {
                points: vec![(0, 0), (50, 50)],
                width: 20
            }
        );
        assert!(
            path_shape(1, 0, &[(0, 0)], 20)
                .unwrap_err()
                .0
                .contains("at least 2"),
            "a one-point path is rejected"
        );
        assert!(
            path_shape(1, 0, &[(0, 0), (1, 1)], -1)
                .unwrap_err()
                .0
                .contains("non-negative"),
            "a negative width is rejected"
        );

        // Polygons close implicitly: an explicit repeat of the first point
        // is dropped, and fewer than three points are rejected.
        let polygon = polygon_shape(4, 1, &[(0, 0), (50, 0), (50, 50), (0, 0)]).unwrap();
        assert_eq!(
            polygon.geometry,
            Geometry::Polygon(vec![(0, 0), (50, 0), (50, 50)])
        );
        assert!(
            polygon_shape(4, 1, &[(0, 0), (50, 0)])
                .unwrap_err()
                .0
                .contains("at least 3"),
            "a two-point polygon is rejected"
        );

        // A via is centred on its click; an odd side stays exact.
        let via = via_shape(7, 3, (100, 100), 100).unwrap();
        assert_eq!(
            via.geometry,
            Geometry::Rectangle(Rect::new(50, 50, 150, 150).unwrap())
        );
        let odd = via_shape(7, 3, (100, 100), 5).unwrap();
        assert_eq!(
            odd.geometry,
            Geometry::Rectangle(Rect::new(98, 98, 103, 103).unwrap())
        );
        assert!(
            via_shape(7, 3, (0, 0), 0).is_err(),
            "a zero-size via is rejected"
        );
    }

    #[test]
    fn drawn_shapes_commit_through_add_shape() {
        let layout = fixture();
        let shape = polygon_shape(6, 2, &[(0, 0), (50, 0), (25, 50)]).unwrap();
        let added = apply_layout_operation(
            &layout,
            &LayoutOperation::AddShape {
                cell: "TOP".to_string(),
                shape,
            },
        )
        .unwrap();
        assert_eq!(added.cells["TOP"].shapes.len(), 2);
        assert_eq!(layout.cells["TOP"].shapes.len(), 1, "input is untouched");
    }

    fn pcell_fragment(name: &str) -> Layout {
        let cell = LayoutCell {
            labels: Vec::new(),
            name: name.to_string(),
            shapes: vec![
                rectangle(100, 200, 300, 400),
                LayoutShape {
                    layer: 901,
                    datatype: 0,
                    geometry: Geometry::Rectangle(Rect::new(150, 100, 250, 500).unwrap()),
                },
            ],
            instances: Vec::new(),
        };
        Layout {
            name: name.to_string(),
            dbu_in_meters: 1e-9,
            top: name.to_string(),
            cells: BTreeMap::from([(name.to_string(), cell)]),
        }
    }

    #[test]
    fn insert_pcell_merges_cells_and_places_one_instance() {
        let layout = fixture();
        let fragment = pcell_fragment("nmos");
        let merged = insert_pcell(&layout, &fragment, "M1", (1000, -500)).unwrap();

        // Pure: the input layout is untouched.
        assert_eq!(layout.cells.len(), 2);
        assert_eq!(layout.cells["TOP"].instances.len(), 1);

        // The fragment cell merged in unchanged, and one instance of its top
        // cell at the exact origin was added to the target top cell.
        assert_eq!(merged.cells.len(), 3);
        assert_eq!(merged.cells["nmos"].shapes.len(), 2);
        assert_eq!(merged.cells["nmos"].shapes[0].layer, 1);
        let placed = &merged.cells["TOP"].instances[1];
        assert_eq!(placed.name, "M1");
        assert_eq!(placed.cell, "nmos");
        assert_eq!(placed.origin, (1000, -500));
        assert_eq!(placed.transform, Transform::R0);
        merged.validate().unwrap();

        // The same merge is reachable as one layout operation.
        let via_operation = apply_layout_operation(
            &layout,
            &LayoutOperation::InsertPcell {
                fragment: fragment.clone(),
                cell: "TOP".to_string(),
                instance_name: "M1".to_string(),
                origin: (1000, -500),
            },
        )
        .unwrap();
        assert_eq!(via_operation, merged);
        assert!(
            LayoutOperation::InsertPcell {
                fragment,
                cell: "TOP".to_string(),
                instance_name: "M1".to_string(),
                origin: (1000, -500),
            }
            .describe()
            .contains("nmos")
        );

        // Placing into a non-top (defining) cell instances there instead.
        let nested =
            insert_pcell_in_cell(&layout, &pcell_fragment("nmos"), "M9", (10, 20), "LEAF").unwrap();
        assert_eq!(nested.cells["LEAF"].instances.len(), 1);
        assert_eq!(nested.cells["LEAF"].instances[0].name, "M9");
        assert_eq!(nested.cells["LEAF"].instances[0].cell, "nmos");
        assert_eq!(nested.cells["TOP"].instances.len(), 1);
    }

    #[test]
    fn insert_pcell_rejects_cell_name_collisions_by_name() {
        let layout = fixture();
        // Any generated cell name already present in the layout collides,
        // whether it is a leaf or the top cell itself.
        for name in ["LEAF", "TOP"] {
            let error = insert_pcell(&layout, &pcell_fragment(name), "M1", (0, 0)).unwrap_err();
            assert!(error.contains("collision"), "{error}");
            assert!(error.contains(&format!("'{name}'")), "{error}");
        }
        // Placing the same PCell twice collides on the second placement:
        // the merged layout already holds the generated cell.
        let fragment = pcell_fragment("nmos");
        let once = insert_pcell(&layout, &fragment, "M1", (0, 0)).unwrap();
        let error = insert_pcell(&once, &fragment, "M2", (100, 100)).unwrap_err();
        assert!(error.contains("collision"), "{error}");
        assert!(error.contains("'nmos'"), "{error}");
    }

    #[test]
    fn insert_pcell_rejects_instance_name_collisions_and_bad_fragments() {
        let layout = fixture();
        let error = insert_pcell(&layout, &pcell_fragment("nmos"), "leaf", (0, 0)).unwrap_err();
        assert!(error.contains("instance name collision"), "{error}");
        assert!(error.contains("'leaf'"), "{error}");

        let error = insert_pcell(&layout, &pcell_fragment("nmos"), "", (0, 0)).unwrap_err();
        assert!(error.contains("must not be empty"), "{error}");

        let mut ghost = pcell_fragment("nmos");
        ghost.top = "GHOST".to_string();
        let error = insert_pcell(&layout, &ghost, "M1", (0, 0)).unwrap_err();
        assert!(error.contains("GHOST"), "{error}");
    }

    #[test]
    fn pcell_preview_bounds_cover_the_generated_shapes() {
        let bounds = pcell_top_bounds(&pcell_fragment("nmos")).unwrap();
        assert_eq!(
            bounds,
            Rect {
                min_x: 100,
                min_y: 100,
                max_x: 300,
                max_y: 500,
            }
        );
        assert!(
            pcell_top_bounds(&Layout {
                name: "empty".to_string(),
                dbu_in_meters: 1e-9,
                top: "EMPTY".to_string(),
                cells: BTreeMap::from([(
                    "EMPTY".to_string(),
                    LayoutCell {
                        labels: Vec::new(),
                        name: "EMPTY".to_string(),
                        shapes: Vec::new(),
                        instances: Vec::new(),
                    },
                )]),
            })
            .is_none()
        );
    }

    fn area(rect: &Rect) -> i128 {
        (i128::from(rect.max_x) - i128::from(rect.min_x))
            * (i128::from(rect.max_y) - i128::from(rect.min_y))
    }

    fn layout_with_top_shapes(shapes: Vec<LayoutShape>) -> Layout {
        let mut layout = fixture();
        layout.cells.get_mut("TOP").unwrap().shapes = shapes;
        layout
    }

    #[test]
    fn stretch_moves_each_edge_and_preserves_the_other_bounds() {
        let layout = fixture();
        let cases = [
            (StretchEdge::Left, -10, (90, 100, 200, 200)),
            (StretchEdge::Left, 10, (110, 100, 200, 200)),
            (StretchEdge::Right, 10, (100, 100, 210, 200)),
            (StretchEdge::Right, -10, (100, 100, 190, 200)),
            (StretchEdge::Bottom, -10, (100, 90, 200, 200)),
            (StretchEdge::Bottom, 10, (100, 110, 200, 200)),
            (StretchEdge::Top, 10, (100, 100, 200, 210)),
            (StretchEdge::Top, -10, (100, 100, 200, 190)),
        ];
        for (edge, delta, expected) in cases {
            let stretched = apply_layout_operation(
                &layout,
                &LayoutOperation::StretchShape {
                    cell: "TOP".to_string(),
                    index: 0,
                    edge,
                    delta,
                },
            )
            .unwrap();
            assert_eq!(
                stretched.cells["TOP"].shapes[0].geometry,
                Geometry::Rectangle(
                    Rect::new(expected.0, expected.1, expected.2, expected.3).unwrap()
                ),
                "{edge:?} by {delta}"
            );
            assert_eq!(
                stretched.cells["TOP"].shapes[0].layer, 1,
                "layer is preserved"
            );
        }
        assert_eq!(
            layout.cells["TOP"].shapes[0].geometry,
            Geometry::Rectangle(Rect::new(100, 100, 200, 200).unwrap()),
            "input is untouched"
        );
        assert!(
            LayoutOperation::StretchShape {
                cell: "TOP".to_string(),
                index: 0,
                edge: StretchEdge::Right,
                delta: 50,
            }
            .describe()
            .contains("right edge by 50")
        );
    }

    #[test]
    fn stretch_rejects_degenerate_results_and_non_rectangles() {
        let layout = fixture();
        // Collapsing a width or a height to zero (or through it) is rejected.
        for (edge, delta) in [
            (StretchEdge::Left, 100),
            (StretchEdge::Left, 101),
            (StretchEdge::Right, -100),
            (StretchEdge::Bottom, 100),
            (StretchEdge::Top, -101),
        ] {
            let error = apply_layout_operation(
                &layout,
                &LayoutOperation::StretchShape {
                    cell: "TOP".to_string(),
                    index: 0,
                    edge,
                    delta,
                },
            )
            .unwrap_err();
            assert!(error.0.contains("degenerate"), "{edge:?} {delta}: {error}");
        }

        let mut path_layout = fixture();
        path_layout.cells.get_mut("TOP").unwrap().shapes[0].geometry = Geometry::Path {
            points: vec![(0, 0), (10, 10)],
            width: 4,
        };
        let error = apply_layout_operation(
            &path_layout,
            &LayoutOperation::StretchShape {
                cell: "TOP".to_string(),
                index: 0,
                edge: StretchEdge::Right,
                delta: 10,
            },
        )
        .unwrap_err();
        assert!(error.0.contains("rectangle"), "{error}");
        assert!(error.0.contains("path"), "{error}");

        let error = apply_layout_operation(
            &layout,
            &LayoutOperation::StretchShape {
                cell: "GHOST".to_string(),
                index: 0,
                edge: StretchEdge::Right,
                delta: 10,
            },
        )
        .unwrap_err();
        assert!(error.0.contains("GHOST"), "{error}");
        let error = apply_layout_operation(
            &layout,
            &LayoutOperation::StretchShape {
                cell: "TOP".to_string(),
                index: 9,
                edge: StretchEdge::Right,
                delta: 10,
            },
        )
        .unwrap_err();
        assert!(error.0.contains("shape index 9"), "{error}");
    }

    #[test]
    fn chop_splits_a_rectangle_into_pieces_covering_the_original() {
        let layout = layout_with_top_shapes(vec![
            rectangle(0, 0, 100, 200),
            rectangle(100, 100, 200, 200),
            rectangle(300, 300, 400, 400),
        ]);
        let original_area = area(&rectangle_of(&layout.cells["TOP"].shapes[1].geometry).unwrap());

        let vertical = apply_layout_operation(
            &layout,
            &LayoutOperation::ChopShape {
                cell: "TOP".to_string(),
                index: 1,
                axis: ChopAxis::Vertical,
                at: (160, 0),
            },
        )
        .unwrap();
        let shapes = &vertical.cells["TOP"].shapes;
        assert_eq!(shapes.len(), 4, "one shape becomes two");
        assert_eq!(
            shapes[1].geometry,
            Geometry::Rectangle(Rect::new(100, 100, 160, 200).unwrap())
        );
        assert_eq!(
            shapes[2].geometry,
            Geometry::Rectangle(Rect::new(160, 100, 200, 200).unwrap())
        );
        assert_eq!(
            shapes[3].geometry,
            Geometry::Rectangle(Rect::new(300, 300, 400, 400).unwrap()),
            "the following shape shifts by one, unchanged"
        );
        let piece_area: i128 = shapes[1..3]
            .iter()
            .map(|shape| area(&rectangle_of(&shape.geometry).unwrap()))
            .sum();
        assert_eq!(piece_area, original_area, "total area is preserved");
        assert_eq!(layout.cells["TOP"].shapes.len(), 3, "input is untouched");

        let horizontal = apply_layout_operation(
            &layout,
            &LayoutOperation::ChopShape {
                cell: "TOP".to_string(),
                index: 1,
                axis: ChopAxis::Horizontal,
                at: (0, 140),
            },
        )
        .unwrap();
        let shapes = &horizontal.cells["TOP"].shapes;
        assert_eq!(
            shapes[1].geometry,
            Geometry::Rectangle(Rect::new(100, 100, 200, 140).unwrap())
        );
        assert_eq!(
            shapes[2].geometry,
            Geometry::Rectangle(Rect::new(100, 140, 200, 200).unwrap())
        );
        let piece_area: i128 = shapes[1..3]
            .iter()
            .map(|shape| area(&rectangle_of(&shape.geometry).unwrap()))
            .sum();
        assert_eq!(piece_area, original_area, "total area is preserved");

        assert!(
            LayoutOperation::ChopShape {
                cell: "TOP".to_string(),
                index: 1,
                axis: ChopAxis::Vertical,
                at: (150, 150),
            }
            .describe()
            .contains("vertical")
        );
    }

    #[test]
    fn chop_rejects_cuts_at_or_outside_the_bounds_and_non_rectangles() {
        let layout = fixture();
        for (axis, at) in [
            (ChopAxis::Vertical, (100, 150)),
            (ChopAxis::Vertical, (200, 150)),
            (ChopAxis::Vertical, (99, 150)),
            (ChopAxis::Vertical, (201, 150)),
            (ChopAxis::Horizontal, (150, 100)),
            (ChopAxis::Horizontal, (150, 200)),
            (ChopAxis::Horizontal, (150, 99)),
            (ChopAxis::Horizontal, (150, 201)),
        ] {
            let error = apply_layout_operation(
                &layout,
                &LayoutOperation::ChopShape {
                    cell: "TOP".to_string(),
                    index: 0,
                    axis,
                    at,
                },
            )
            .unwrap_err();
            assert!(
                error.0.contains("strictly inside"),
                "{axis:?} {at:?}: {error}"
            );
        }

        let mut polygon_layout = fixture();
        polygon_layout.cells.get_mut("TOP").unwrap().shapes[0].geometry =
            Geometry::Polygon(vec![(0, 0), (10, 0), (5, 5)]);
        let error = apply_layout_operation(
            &polygon_layout,
            &LayoutOperation::ChopShape {
                cell: "TOP".to_string(),
                index: 0,
                axis: ChopAxis::Vertical,
                at: (150, 150),
            },
        )
        .unwrap_err();
        assert!(error.0.contains("rectangle"), "{error}");
        assert!(error.0.contains("polygon"), "{error}");
    }

    #[test]
    fn merge_combines_side_by_side_and_stacked_rectangles() {
        // Side-by-side with equal y extents.
        let layout = layout_with_top_shapes(vec![
            rectangle(0, 0, 10, 10),
            rectangle(10, 0, 20, 10),
            rectangle(100, 100, 110, 110),
        ]);
        for (first, second) in [(0, 1), (1, 0)] {
            let merged = apply_layout_operation(
                &layout,
                &LayoutOperation::MergeShapes {
                    cell: "TOP".to_string(),
                    first,
                    second,
                },
            )
            .unwrap();
            let shapes = &merged.cells["TOP"].shapes;
            assert_eq!(shapes.len(), 2);
            assert_eq!(
                shapes[0].geometry,
                Geometry::Rectangle(Rect::new(0, 0, 20, 10).unwrap()),
                "union at the lower index, either operand order"
            );
            assert_eq!(
                shapes[1].geometry,
                Geometry::Rectangle(Rect::new(100, 100, 110, 110).unwrap()),
                "the remaining shape is unchanged"
            );
        }
        assert_eq!(layout.cells["TOP"].shapes.len(), 3, "input is untouched");

        // Stacked with equal x extents.
        let layout =
            layout_with_top_shapes(vec![rectangle(0, 10, 10, 25), rectangle(0, 0, 10, 10)]);
        let merged = apply_layout_operation(
            &layout,
            &LayoutOperation::MergeShapes {
                cell: "TOP".to_string(),
                first: 0,
                second: 1,
            },
        )
        .unwrap();
        assert_eq!(merged.cells["TOP"].shapes.len(), 1);
        assert_eq!(
            merged.cells["TOP"].shapes[0].geometry,
            Geometry::Rectangle(Rect::new(0, 0, 10, 25).unwrap())
        );
        assert!(
            LayoutOperation::MergeShapes {
                cell: "TOP".to_string(),
                first: 0,
                second: 1,
            }
            .describe()
            .contains("merge shapes 0 and 1")
        );
    }

    #[test]
    fn merge_rejects_unions_that_are_not_rectangles() {
        // Partial-edge side-by-side touch and partial-edge stack, a disjoint
        // pair, an overlapping pair, and a corner-only touch.
        let pairs = [
            (rectangle(0, 0, 10, 10), rectangle(10, 5, 20, 15)),
            (rectangle(0, 0, 10, 10), rectangle(5, 10, 15, 20)),
            (rectangle(0, 0, 10, 10), rectangle(20, 0, 30, 10)),
            (rectangle(0, 0, 20, 20), rectangle(10, 0, 30, 20)),
            (rectangle(0, 0, 10, 10), rectangle(10, 10, 20, 20)),
        ];
        for (a, b) in pairs {
            let layout = layout_with_top_shapes(vec![a, b]);
            let error = apply_layout_operation(
                &layout,
                &LayoutOperation::MergeShapes {
                    cell: "TOP".to_string(),
                    first: 0,
                    second: 1,
                },
            )
            .unwrap_err();
            assert!(error.0.contains("not a rectangle"), "{error}");
            assert_eq!(layout.cells["TOP"].shapes.len(), 2, "input is untouched");
        }

        // Merging a shape with itself, with a non-rectangle, and across
        // layers are all rejected by name.
        let layout = layout_with_top_shapes(vec![rectangle(0, 0, 10, 10)]);
        let error = apply_layout_operation(
            &layout,
            &LayoutOperation::MergeShapes {
                cell: "TOP".to_string(),
                first: 0,
                second: 0,
            },
        )
        .unwrap_err();
        assert!(error.0.contains("itself"), "{error}");

        let mut mixed = layout_with_top_shapes(vec![
            rectangle(0, 0, 10, 10),
            LayoutShape {
                layer: 2,
                datatype: 0,
                geometry: Geometry::Path {
                    points: vec![(10, 0), (20, 10)],
                    width: 2,
                },
            },
        ]);
        let error = apply_layout_operation(
            &mixed,
            &LayoutOperation::MergeShapes {
                cell: "TOP".to_string(),
                first: 0,
                second: 1,
            },
        )
        .unwrap_err();
        assert!(error.0.contains("rectangle"), "{error}");

        mixed.cells.get_mut("TOP").unwrap().shapes[1] = LayoutShape {
            layer: 9,
            datatype: 0,
            geometry: Geometry::Rectangle(Rect::new(10, 0, 20, 10).unwrap()),
        };
        let error = apply_layout_operation(
            &mixed,
            &LayoutOperation::MergeShapes {
                cell: "TOP".to_string(),
                first: 0,
                second: 1,
            },
        )
        .unwrap_err();
        assert!(error.0.contains("layer/datatype mismatch"), "{error}");
    }

    #[test]
    fn touching_neighbor_is_the_first_touching_rectangle_in_shape_order() {
        let layout = layout_with_top_shapes(vec![
            rectangle(0, 0, 10, 10),
            rectangle(50, 50, 60, 60),
            rectangle(10, 20, 20, 30),
            rectangle(10, 0, 20, 10),
            rectangle(0, 10, 10, 20),
        ]);
        // Shape 2 is disjoint, shape 3 is the first that touches shape 0
        // (shape 4 touches too, but later in shape order).
        assert_eq!(first_touching_neighbor(&layout, "TOP", 0), Some(3));
        // A corner-only contact is not touching.
        assert_eq!(first_touching_neighbor(&layout, "TOP", 1), None);
        // Missing cells, indices and non-rectangles yield no neighbour.
        assert_eq!(first_touching_neighbor(&layout, "GHOST", 0), None);
        assert_eq!(first_touching_neighbor(&layout, "TOP", 99), None);
        let mut path_layout = layout;
        path_layout.cells.get_mut("TOP").unwrap().shapes[0].geometry = Geometry::Path {
            points: vec![(0, 0), (10, 10)],
            width: 2,
        };
        assert_eq!(first_touching_neighbor(&path_layout, "TOP", 0), None);
    }

    #[test]
    fn rectangle_center_is_the_midpoint_without_overflow() {
        assert_eq!(
            rectangle_center(&Rect::new(100, 100, 300, 200).unwrap()),
            (200, 150)
        );
        assert_eq!(
            rectangle_center(&Rect::new(-101, -1, 0, 0).unwrap()),
            (-51, -1),
            "floored midpoint of an odd, negative span"
        );
        assert_eq!(
            rectangle_center(&Rect::new(i64::MIN, 0, i64::MAX, 10).unwrap()),
            (-1, 5),
            "extreme spans do not overflow"
        );
    }

    #[test]
    fn set_instance_transform_sets_each_of_the_eight_transforms() {
        let layout = fixture();
        let all = [
            Transform::R0,
            Transform::R90,
            Transform::R180,
            Transform::R270,
            Transform::MX,
            Transform::MY,
            Transform::MXR90,
            Transform::MYR90,
        ];
        for transform in all {
            let updated = apply_layout_operation(
                &layout,
                &LayoutOperation::SetInstanceTransform {
                    cell: "TOP".to_string(),
                    instance: "leaf".to_string(),
                    transform,
                },
            )
            .unwrap();
            let instance = &updated.cells["TOP"].instances[0];
            assert_eq!(instance.transform, transform, "{transform:?}");
            assert_eq!(instance.name, "leaf", "identity is preserved");
            assert_eq!(instance.cell, "LEAF", "placed cell is preserved");
            assert_eq!(instance.origin, (300, 0), "origin is preserved");
            assert_eq!(
                instance_transform(&updated, "TOP", "leaf"),
                Some(transform),
                "the lookup helper reads the new transform back"
            );
        }
        assert_eq!(
            layout.cells["TOP"].instances[0].transform,
            Transform::R0,
            "input is untouched"
        );
    }

    #[test]
    fn set_instance_transform_rejects_unknown_cell_and_instance() {
        let layout = fixture();
        // Unknown defining cell.
        let error = apply_layout_operation(
            &layout,
            &LayoutOperation::SetInstanceTransform {
                cell: "GHOST".to_string(),
                instance: "leaf".to_string(),
                transform: Transform::R90,
            },
        )
        .unwrap_err();
        assert!(error.0.contains("GHOST"), "{error}");

        // Unknown instance name inside a known cell.
        let error = apply_layout_operation(
            &layout,
            &LayoutOperation::SetInstanceTransform {
                cell: "TOP".to_string(),
                instance: "ghost".to_string(),
                transform: Transform::MX,
            },
        )
        .unwrap_err();
        assert!(error.0.contains("ghost"), "{error}");
        assert!(error.0.contains("TOP"), "{error}");

        // The instance name alone is not enough: `leaf` is defined in
        // TOP, not in LEAF, so addressing it through LEAF is an error.
        let error = apply_layout_operation(
            &layout,
            &LayoutOperation::SetInstanceTransform {
                cell: "LEAF".to_string(),
                instance: "leaf".to_string(),
                transform: Transform::R180,
            },
        )
        .unwrap_err();
        assert!(error.0.contains("leaf"), "{error}");
        assert!(error.0.contains("LEAF"), "{error}");

        assert_eq!(
            layout.cells["TOP"].instances[0].transform,
            Transform::R0,
            "input is untouched after every rejection"
        );
    }

    #[test]
    fn move_instance_translates_origin_describes_and_rejects_unknowns() {
        let layout = fixture();
        let operation = LayoutOperation::MoveInstance {
            cell: "TOP".to_string(),
            instance: "leaf".to_string(),
            dx: 5,
            dy: -7,
        };
        assert_eq!(operation.describe(), "move instance leaf in TOP by (5,-7)");
        let next = apply_layout_operation(&layout, &operation).expect("move leaf");
        assert_eq!(next.cells["TOP"].instances[0].origin, (305, -7));
        assert_eq!(
            layout.cells["TOP"].instances[0].origin,
            (300, 0),
            "input untouched on success"
        );

        // Unknown cell, unknown instance, and overflow are named errors.
        for (op, needle) in [
            (
                LayoutOperation::MoveInstance {
                    cell: "GHOST".to_string(),
                    instance: "leaf".to_string(),
                    dx: 1,
                    dy: 0,
                },
                "GHOST",
            ),
            (
                LayoutOperation::MoveInstance {
                    cell: "TOP".to_string(),
                    instance: "ghost".to_string(),
                    dx: 1,
                    dy: 0,
                },
                "ghost",
            ),
            (
                LayoutOperation::MoveInstance {
                    cell: "TOP".to_string(),
                    instance: "leaf".to_string(),
                    dx: i64::MAX,
                    dy: 0,
                },
                "overflow",
            ),
        ] {
            let error = apply_layout_operation(&layout, &op).unwrap_err();
            assert!(error.0.contains(needle), "{error}");
        }
        assert_eq!(layout.cells["TOP"].instances[0].origin, (300, 0));
    }

    #[test]
    fn set_instance_transform_describes_itself_and_helpers_cycle() {
        let operation = LayoutOperation::SetInstanceTransform {
            cell: "TOP".to_string(),
            instance: "leaf".to_string(),
            transform: Transform::R90,
        };
        assert_eq!(
            operation.describe(),
            "set instance leaf in TOP transform to R90"
        );

        // Rotation advances the angle by 90 degrees, mirror bit preserved.
        assert_eq!(rotated_transform(Transform::R0), Transform::R90);
        assert_eq!(rotated_transform(Transform::R90), Transform::R180);
        assert_eq!(rotated_transform(Transform::R180), Transform::R270);
        assert_eq!(rotated_transform(Transform::R270), Transform::R0);
        assert_eq!(rotated_transform(Transform::MX), Transform::MXR90);
        assert_eq!(rotated_transform(Transform::MXR90), Transform::MY);
        assert_eq!(rotated_transform(Transform::MY), Transform::MYR90);
        assert_eq!(rotated_transform(Transform::MYR90), Transform::MX);

        // Mirroring toggles the mirror bit, angle preserved: R0 <-> MX.
        assert_eq!(mirrored_transform(Transform::R0), Transform::MX);
        assert_eq!(mirrored_transform(Transform::MX), Transform::R0);
        assert_eq!(mirrored_transform(Transform::R90), Transform::MXR90);
        assert_eq!(mirrored_transform(Transform::MXR90), Transform::R90);
        assert_eq!(mirrored_transform(Transform::R180), Transform::MY);
        assert_eq!(mirrored_transform(Transform::MY), Transform::R180);
        assert_eq!(mirrored_transform(Transform::R270), Transform::MYR90);
        assert_eq!(mirrored_transform(Transform::MYR90), Transform::R270);

        assert_eq!(transform_name(Transform::R0), "R0");
        assert_eq!(transform_name(Transform::R90), "R90");
        assert_eq!(transform_name(Transform::R180), "R180");
        assert_eq!(transform_name(Transform::R270), "R270");
        assert_eq!(transform_name(Transform::MX), "MX");
        assert_eq!(transform_name(Transform::MY), "MY");
        assert_eq!(transform_name(Transform::MXR90), "MXR90");
        assert_eq!(transform_name(Transform::MYR90), "MYR90");
    }

    #[test]
    fn move_rejects_overflow() {
        let mut layout = fixture();
        layout.cells.get_mut("TOP").unwrap().shapes[0].geometry =
            Geometry::Rectangle(Rect::new(i64::MAX - 1, 0, i64::MAX, 10).unwrap());
        let error = apply_layout_operation(
            &layout,
            &LayoutOperation::MoveShape {
                instance_path: Vec::new(),
                shape_index: 0,
                dx: 10,
                dy: 0,
            },
        )
        .unwrap_err();
        assert!(error.0.contains("overflow"), "{error}");
    }
}
