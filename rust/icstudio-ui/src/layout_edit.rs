//! Pure layout edit operations used by the workbench editor.
//!
//! The editor never mutates the open layout in place: it builds an operation,
//! applies it here to produce a candidate [`Layout`], and only adopts the
//! candidate after the revision-checked store accepted it. Every operation
//! addresses a shape by its instance path from the top cell plus the shape
//! index inside the resolved cell, matching [`crate::layout_scene::ShapeKey`].

use icstudio_project::{Geometry, Instance, Layout, LayoutError, LayoutShape, Rect, Transform};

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
        /// Name of the new instance in the target layout's top cell.
        instance_name: String,
        /// Instance origin in the target layout's database units.
        origin: (i64, i64),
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
                instance_name,
                origin,
            } => format!(
                "insert PCell {} as instance {instance_name} at ({},{})",
                fragment.top, origin.0, origin.1
            ),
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
        LayoutOperation::InsertPcell {
            fragment,
            instance_name,
            origin,
        } => insert_pcell(layout, fragment, instance_name, *origin).map_err(LayoutError),
    }
}

/// Merges a generated PCell `fragment` into `layout` and adds one instance of
/// the fragment's top cell to `layout`'s top cell at `origin`.
///
/// Pure: the input layout is left untouched and the merged layout is returned
/// only when it validates. Every generated cell name must be new to `layout`;
/// a collision fails with an error naming the colliding cell instead of
/// renaming silently, because generated cell names are the PCell/cache
/// identity of their contents. The instance name must likewise be unused in
/// the top cell. A fragment whose database unit differs from the layout's by
/// more than a relative `1e-6` is rejected rather than silently rescaled.
pub fn insert_pcell(
    layout: &Layout,
    fragment: &Layout,
    instance_name: &str,
    origin: (i64, i64),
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
    let Some(top) = layout.cells.get(&layout.top) else {
        return Err(format!(
            "top cell '{}' is not defined in layout '{}'",
            layout.top, layout.name
        ));
    };
    if top
        .instances
        .iter()
        .any(|instance| instance.name == instance_name)
    {
        return Err(format!(
            "instance name collision: instance '{instance_name}' already exists in top cell '{}'",
            layout.top
        ));
    }

    let mut next = layout.clone();
    for (name, cell) in &fragment.cells {
        next.cells.insert(name.clone(), cell.clone());
    }
    let Some(target) = next.cells.get_mut(&layout.top) else {
        return Err(format!(
            "top cell '{}' is not defined in layout '{}'",
            layout.top, layout.name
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
            name: "LEAF".to_string(),
            shapes: vec![rectangle(0, 0, 10, 10)],
            instances: Vec::new(),
        };
        let top = LayoutCell {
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
                instance_name: "M1".to_string(),
                origin: (1000, -500),
            },
        )
        .unwrap();
        assert_eq!(via_operation, merged);
        assert!(
            LayoutOperation::InsertPcell {
                fragment,
                instance_name: "M1".to_string(),
                origin: (1000, -500),
            }
            .describe()
            .contains("nmos")
        );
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
                        name: "EMPTY".to_string(),
                        shapes: Vec::new(),
                        instances: Vec::new(),
                    },
                )]),
            })
            .is_none()
        );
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
