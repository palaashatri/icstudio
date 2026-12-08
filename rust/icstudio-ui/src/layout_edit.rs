//! Pure layout edit operations used by the workbench editor.
//!
//! The editor never mutates the open layout in place: it builds an operation,
//! applies it here to produce a candidate [`Layout`], and only adopts the
//! candidate after the revision-checked store accepted it. Every operation
//! addresses a shape by its instance path from the top cell plus the shape
//! index inside the resolved cell, matching [`crate::layout_scene::ShapeKey`].

use icstudio_project::{Geometry, Layout, LayoutError, LayoutShape, Rect};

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
    }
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
