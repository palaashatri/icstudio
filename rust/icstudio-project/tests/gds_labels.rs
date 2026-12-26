//! GDSII `TEXT` elements (pin and net labels) survive read, write, and the
//! layout store. Real standard cells carry them on every pin.

use std::collections::BTreeMap;

use icstudio_project::{
    Layout, LayoutCell, LayoutLabel, LayoutStore, read_gds, write_gds, write_oasis,
};

fn labelled() -> Layout {
    let cell = LayoutCell {
        name: "inv".to_string(),
        shapes: Vec::new(),
        instances: Vec::new(),
        labels: vec![
            LayoutLabel {
                layer: 67,
                texttype: 5,
                position: (230, 1190),
                text: "A".to_string(),
            },
            LayoutLabel {
                layer: 68,
                texttype: 5,
                position: (-10, 0),
                text: "VGND".to_string(),
            },
        ],
    };
    Layout {
        name: "lib".to_string(),
        dbu_in_meters: 1e-9,
        top: "inv".to_string(),
        cells: BTreeMap::from([("inv".to_string(), cell)]),
    }
}

/// The same stream with the display-only records other writers add to a
/// `TEXT` element (`PRESENTATION`, `STRANS`, `MAG`) before its `XY`.
fn with_display_records(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let (mut index, mut in_text) = (0usize, false);
    while index < bytes.len() {
        let length = usize::from(u16::from_be_bytes([bytes[index], bytes[index + 1]]));
        let kind = bytes[index + 2];
        in_text |= kind == 0x0c;
        if in_text && kind == 0x10 {
            out.extend_from_slice(&[0, 6, 0x17, 1, 0, 5]);
            out.extend_from_slice(&[0, 6, 0x1a, 1, 0, 0]);
            out.extend_from_slice(&[0, 12, 0x1b, 5, 0x40, 0x2b, 0x85, 0x1e, 0xb8, 0x51, 0, 0]);
            in_text = false;
        }
        out.extend_from_slice(&bytes[index..index + length]);
        index += length;
    }
    out
}

#[test]
fn labels_round_trip_through_gds() {
    let layout = labelled();
    let bytes = write_gds(&layout).expect("write");
    assert_eq!(read_gds(&bytes).expect("read"), layout);
    assert_eq!(write_gds(&read_gds(&bytes).unwrap()).unwrap(), bytes);
}

#[test]
fn display_only_text_records_are_accepted() {
    let bytes = with_display_records(&write_gds(&labelled()).expect("write"));
    assert_eq!(read_gds(&bytes).expect("read"), labelled());
}

#[test]
fn the_layout_store_keeps_labels() {
    let root = std::env::temp_dir().join(format!("icstudio-labels-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    LayoutStore::save(&root, &labelled()).expect("save");
    let (reopened, _) = LayoutStore::open(&root, "lib").expect("open");
    assert_eq!(reopened, labelled());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn oasis_export_refuses_labels_instead_of_dropping_them() {
    let error = write_oasis(&labelled()).unwrap_err().to_string();
    assert!(error.contains("label"), "{error}");
}

#[test]
fn an_unprintable_or_empty_label_is_rejected() {
    for text in ["", "a\nb"] {
        let mut layout = labelled();
        layout.cells.get_mut("inv").unwrap().labels[0].text = text.to_string();
        assert!(write_gds(&layout).is_err(), "{text:?}");
    }
}
