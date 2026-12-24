//! Cross-probing between the schematic and layout canvases.
//!
//! A GDSII shape carries no net name in this layout model, so the durable
//! names attached to a shape are its hierarchy names: every instance on the
//! path from the top cell plus the leaf cell name. Cross-probing matches those
//! labels against the names and terminal nets of a schematic instance (and
//! the net name of a routed wire), in both directions.
//!
//! The net-to-layout association is therefore name-based, not electrical: a
//! layout shape belongs to schematic net `N` exactly when `N` appears in
//! [`shape_labels`] — the shape sits under an instance named `N`, or its
//! leaf cell is named `N`. Probing one schematic instance widens the label
//! set to the instance name plus every terminal net on its pins, so shapes
//! under any of those names match; probing a net uses the singleton label
//! set from [`net_labels`].
//!
//! XL flight lines (`LayoutScene::flight_lines` in `layout_scene`) build on
//! the singleton-net association: they chain the centres of the shapes
//! [`matching_shapes`] would return for [`net_labels`], so flight lines and
//! cross-probe highlights always name the same shapes for a net.
//!
//! The reverse direction (layout -> schematic) uses exactly the same
//! predicate: a schematic instance matches a layout shape when the
//! instance's label set (its name plus every terminal net, see
//! [`instance_labels`]) intersects the shape's [`shape_labels`]. That is a
//! symmetric intersection test, so probing an instance names precisely the
//! shapes that probing any of those shapes names back for that instance.
//! [`schematic_instances_for_layout_shape`] is the reverse entry point: it
//! takes a layout shape's labels and returns the matching schematic
//! instance names in deterministic (sorted) order.
//!
//! The functions are pure: the workbench stores the resulting probe and only
//! paints what is returned here.

use std::collections::BTreeSet;

use crate::layout_scene::{LayoutScene, ShapeKey, ShapeRef};
use crate::schematic_scene::SchematicScene;

/// Labels carried by one layout shape: every instance name on its path plus
/// the leaf cell name.
pub fn shape_labels(shape: &ShapeRef) -> BTreeSet<String> {
    let mut labels: BTreeSet<String> = shape.instance_path().iter().cloned().collect();
    if let Some(cell) = shape.cell_path().last() {
        labels.insert(cell.clone());
    }
    labels
}

/// Labels reachable from one schematic instance: its name and every terminal
/// net it connects to.
pub fn instance_labels(scene: &SchematicScene, instance: &str) -> BTreeSet<String> {
    let mut labels = BTreeSet::new();
    if let Some(placed) = scene.instance(instance) {
        labels.insert(placed.name().to_string());
        for pin in placed.pins() {
            labels.insert(pin.terminal().to_string());
        }
    }
    labels
}

/// Labels carried by one routed net.
pub fn net_labels(net: &str) -> BTreeSet<String> {
    std::iter::once(net.to_string()).collect()
}

/// Layout shape keys whose labels intersect `labels`.
pub fn matching_shapes(scene: &LayoutScene, labels: &BTreeSet<String>) -> BTreeSet<ShapeKey> {
    scene
        .shapes()
        .iter()
        .filter(|shape| !shape_labels(shape).is_disjoint(labels))
        .map(ShapeRef::key)
        .collect()
}

/// Schematic instance names for one layout shape, given its
/// [`shape_labels`]: every instance whose name or a terminal net appears
/// among the shape's hierarchy labels (instance-path names plus the leaf
/// cell name), in deterministic sorted order.
///
/// This is the layout -> schematic direction of the same symmetric
/// intersection predicate the schematic -> layout direction uses (see the
/// module docs): instance `I` is returned for shape `S` exactly when
/// `instance_labels(I)` intersects `shape_labels(S)`, which is also exactly
/// when `S` is among the shapes [`matching_shapes`] returns for
/// `instance_labels(I)`.
pub fn schematic_instances_for_layout_shape(
    scene: &SchematicScene,
    shape_labels: &BTreeSet<String>,
) -> Vec<String> {
    matching_instances(scene, shape_labels)
        .into_iter()
        .collect()
}

/// Schematic instance names for one layout shape, in deterministic sorted
/// order. Convenience wrapper over [`schematic_instances_for_layout_shape`]
/// taking the shape itself instead of its precomputed labels.
pub fn schematic_instances_for_shape(scene: &SchematicScene, shape: &ShapeRef) -> Vec<String> {
    schematic_instances_for_layout_shape(scene, &shape_labels(shape))
}

/// Schematic instance names whose name or terminal nets intersect `labels`.
pub fn matching_instances(scene: &SchematicScene, labels: &BTreeSet<String>) -> BTreeSet<String> {
    scene
        .instances()
        .iter()
        .filter(|instance| {
            labels.contains(instance.name())
                || instance
                    .pins()
                    .iter()
                    .any(|pin| labels.contains(pin.terminal()))
        })
        .map(|instance| instance.name().to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout_scene::Viewport;
    use icstudio_project::{
        Geometry, Instance as LayoutInstance, Layout, LayoutCell, LayoutShape, Rect as LayoutRect,
        Transform,
    };
    use icstudio_schematic::{DeviceKind, Instance, Schematic};
    use std::collections::BTreeMap;

    fn layout() -> Layout {
        // LEAF is placed by an instance named after the net `out`, so the
        // shapes under it carry `out` as a hierarchy label.
        let leaf = LayoutCell {
            labels: Vec::new(),
            name: "LEAF".to_string(),
            shapes: vec![LayoutShape {
                layer: 1,
                datatype: 0,
                geometry: Geometry::Rectangle(LayoutRect::new(0, 0, 10, 10).unwrap()),
            }],
            instances: Vec::new(),
        };
        let top = LayoutCell {
            labels: Vec::new(),
            name: "TOP".to_string(),
            shapes: vec![LayoutShape {
                layer: 2,
                datatype: 0,
                geometry: Geometry::Rectangle(LayoutRect::new(20, 20, 30, 30).unwrap()),
            }],
            instances: vec![LayoutInstance {
                name: "out".to_string(),
                cell: "LEAF".to_string(),
                origin: (100, 0),
                transform: Transform::R0,
            }],
        };
        let mut cells = BTreeMap::new();
        cells.insert("LEAF".to_string(), leaf);
        cells.insert("TOP".to_string(), top);
        Layout {
            name: "chip".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    fn schematic() -> Schematic {
        let r1 = Instance::primitive(
            "R1",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "10k",
        )
        .expect("R1");
        let r2 = Instance::primitive(
            "R2",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "20k",
        )
        .expect("R2");
        let m1 = Instance::primitive(
            "M1",
            DeviceKind::Mosfet,
            vec!["vdd".into(), "drain".into(), "gate".into(), "gnd".into()],
            "nmos",
        )
        .expect("M1");
        Schematic::new("amp")
            .expect("schematic")
            .with_instance(r1)
            .expect("add R1")
            .with_instance(r2)
            .expect("add R2")
            .with_instance(m1)
            .expect("add M1")
    }

    #[test]
    fn a_net_name_present_in_both_views_probes_every_matching_shape() {
        let layout_scene =
            LayoutScene::build(&layout(), "TOP", Viewport::new(200.0, 100.0, 1.0, 0.0, 0.0));
        let schematic_scene = SchematicScene::layout(&schematic());

        // Schematic instance -> layout shapes on the matching net label.
        let labels = instance_labels(&schematic_scene, "R1");
        assert!(labels.contains("out"));
        let shapes = matching_shapes(&layout_scene, &labels);
        assert_eq!(shapes.len(), 1);
        let under_out = layout_scene
            .shapes()
            .iter()
            .find(|shape| shape.instance_path() == ["out"])
            .expect("shape under the out instance");
        assert!(shapes.contains(&under_out.key()));

        // Layout shape -> schematic instances on the same label.
        let instances = matching_instances(&schematic_scene, &shape_labels(under_out));
        assert_eq!(
            instances,
            ["R1".to_string(), "R2".to_string()]
                .into_iter()
                .collect::<BTreeSet<_>>()
        );

        // A routed wire probes only its own net.
        let instances = matching_instances(&schematic_scene, &net_labels("vdd"));
        assert_eq!(instances, ["M1".to_string()].into_iter().collect());
    }

    #[test]
    fn both_directions_name_the_same_shapes_and_instances() {
        let layout_scene =
            LayoutScene::build(&layout(), "TOP", Viewport::new(200.0, 100.0, 1.0, 0.0, 0.0));
        let schematic_scene = SchematicScene::layout(&schematic());

        // The association is the symmetric intersection of the two label
        // sets, so for every (instance, shape) pair the forward probe
        // (instance labels -> shapes) and the reverse probe (shape labels
        // -> instances) must agree.
        for instance in schematic_scene.instances() {
            let forward = matching_shapes(
                &layout_scene,
                &instance_labels(&schematic_scene, instance.name()),
            );
            for shape in layout_scene.shapes() {
                let reverse =
                    schematic_instances_for_layout_shape(&schematic_scene, &shape_labels(shape));
                assert_eq!(
                    forward.contains(&shape.key()),
                    reverse.contains(&instance.name().to_string()),
                    "instance {} vs shape {:?}",
                    instance.name(),
                    shape.key()
                );
            }
        }

        // The shape under the `out` instance names both resistors sharing
        // that net back, in deterministic sorted order, whether the labels
        // are passed precomputed or taken from the shape itself.
        let under_out = layout_scene
            .shapes()
            .iter()
            .find(|shape| shape.instance_path() == ["out"])
            .expect("shape under the out instance");
        assert_eq!(
            schematic_instances_for_layout_shape(&schematic_scene, &shape_labels(under_out)),
            ["R1".to_string(), "R2".to_string()]
        );
        assert_eq!(
            schematic_instances_for_shape(&schematic_scene, under_out),
            ["R1".to_string(), "R2".to_string()]
        );
    }

    #[test]
    fn schematic_instances_for_layout_shape_is_empty_without_a_match() {
        let schematic_scene = SchematicScene::layout(&schematic());
        assert!(
            schematic_instances_for_layout_shape(&schematic_scene, &net_labels("missing"))
                .is_empty()
        );
        assert!(
            schematic_instances_for_layout_shape(&schematic_scene, &BTreeSet::new()).is_empty()
        );
    }

    #[test]
    fn flight_lines_chain_the_shapes_a_net_probes() {
        // Three shapes under the instance named `out`: the flight-line
        // chain for net `out` must connect exactly the centres of the
        // shapes `matching_shapes` returns for the singleton net label,
        // in ShapeKey order. This pins the layout_scene association
        // predicate to `shape_labels` above.
        let rect = |min_x: i64| LayoutShape {
            layer: 1,
            datatype: 0,
            geometry: Geometry::Rectangle(LayoutRect::new(min_x, 0, min_x + 10, 10).unwrap()),
        };
        let leaf = LayoutCell {
            labels: Vec::new(),
            name: "LEAF".to_string(),
            shapes: vec![rect(0), rect(20), rect(40)],
            instances: Vec::new(),
        };
        let top = LayoutCell {
            labels: Vec::new(),
            name: "TOP".to_string(),
            shapes: Vec::new(),
            instances: vec![LayoutInstance {
                name: "out".to_string(),
                cell: "LEAF".to_string(),
                origin: (100, 0),
                transform: Transform::R0,
            }],
        };
        let mut cells = BTreeMap::new();
        cells.insert("LEAF".to_string(), leaf);
        cells.insert("TOP".to_string(), top);
        let layout = Layout {
            name: "chip".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        };
        let scene = LayoutScene::build(&layout, "TOP", Viewport::new(500.0, 100.0, 1.0, 0.0, 0.0));

        let mut keys: Vec<_> = matching_shapes(&scene, &net_labels("out"))
            .into_iter()
            .collect();
        keys.sort();
        assert_eq!(keys.len(), 3);

        let lines = scene.flight_lines("out");
        assert_eq!(lines.len(), keys.len() - 1);
        for (index, line) in lines.iter().enumerate() {
            assert_eq!(line.net, "out");
            assert_eq!(
                line.from,
                scene.shape(&keys[index]).expect("from shape").center()
            );
            assert_eq!(
                line.to,
                scene.shape(&keys[index + 1]).expect("to shape").center()
            );
        }
    }

    #[test]
    fn unmatched_labels_probe_nothing() {
        let layout_scene =
            LayoutScene::build(&layout(), "TOP", Viewport::new(200.0, 100.0, 1.0, 0.0, 0.0));
        let schematic_scene = SchematicScene::layout(&schematic());
        let labels = net_labels("missing");
        assert!(matching_shapes(&layout_scene, &labels).is_empty());
        assert!(matching_instances(&schematic_scene, &labels).is_empty());
    }
}
