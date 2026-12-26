//! A model path overshoots each end by half its width, as the engines and
//! DEF routing assume. Stream formats must say so on write, and a path drawn
//! with other ends must keep its exact shape on read.

use std::collections::BTreeMap;

use icstudio_project::{
    Geometry, Layout, LayoutCell, LayoutShape, Rect, read_gds, read_oasis, write_gds, write_oasis,
};

fn layout(points: Vec<(i64, i64)>) -> Layout {
    let cell = LayoutCell {
        name: "top".to_string(),
        shapes: vec![LayoutShape {
            layer: 67,
            datatype: 20,
            geometry: Geometry::Path { points, width: 170 },
        }],
        instances: Vec::new(),
        labels: Vec::new(),
    };
    Layout {
        name: "lib".to_string(),
        dbu_in_meters: 1e-9,
        top: "top".to_string(),
        cells: BTreeMap::from([("top".to_string(), cell)]),
    }
}

/// Replaces the written `PATHTYPE` and, for type 0, what a foundry stream
/// (sky130) contains: flush ends.
fn with_path_type(bytes: &[u8], path_type: u8) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let mut index = 0;
    while index < out.len() {
        let length = usize::from(u16::from_be_bytes([out[index], out[index + 1]]));
        if out[index + 2] == 0x21 {
            out[index + 5] = path_type;
        }
        index += length;
    }
    out
}

fn shapes(layout: &Layout) -> Vec<Geometry> {
    layout.cells["top"]
        .shapes
        .iter()
        .map(|shape| shape.geometry.clone())
        .collect()
}

fn rect(min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> Geometry {
    Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap())
}

#[test]
fn gds_declares_square_ends_and_round_trips_the_path() {
    let original = layout(vec![(670, 380), (1855, 380)]);
    let bytes = write_gds(&original).unwrap();
    assert_eq!(with_path_type(&bytes, 2), bytes, "written as PATHTYPE 2");
    assert_eq!(read_gds(&bytes).unwrap(), original);
}

#[test]
fn a_flush_gds_path_keeps_its_exact_extent() {
    let bytes = write_gds(&layout(vec![(670, 380), (1855, 380)])).unwrap();
    let read = read_gds(&with_path_type(&bytes, 0)).unwrap();
    assert_eq!(shapes(&read), [rect(670, 295, 1855, 465)]);
}

#[test]
fn a_bent_flush_path_keeps_its_corner_and_its_flush_ends() {
    let bytes = write_gds(&layout(vec![(0, 0), (1000, 0), (1000, -500)])).unwrap();
    let read = read_gds(&with_path_type(&bytes, 0)).unwrap();
    assert_eq!(
        shapes(&read),
        [rect(0, -85, 1085, 85), rect(915, -500, 1085, 85)]
    );
}

#[test]
fn oasis_declares_square_ends_and_round_trips_the_path() {
    let original = layout(vec![(670, 380), (1855, 380)]);
    let bytes = write_oasis(&original).unwrap();
    let read = read_oasis(&bytes).unwrap();
    assert_eq!(shapes(&read), shapes(&original));
}
