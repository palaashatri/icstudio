//! Composition 4: layout -> PEX -> back-annotated netlist -> simulation.
//!
//! Two labelled metal1 wires are extracted with the `icstudio-pex` engine
//! (resistance and ground capacitance per net), back-annotated into an RC
//! low-pass netlist, and simulated with the native SPICE engine. The
//! post-layout response is compared with the ideal one: the added load
//! capacitance must halve the -3 dB bandwidth while leaving the DC gain at 1.
//!
//! Bounded: [`icstudio_pex::NetParasitic`] reports capacitance in
//! **femtofarads**, while a SPICE capacitor value is unitless (the simulator
//! reads a bare number as farads). [`back_annotate`] copies the number
//! verbatim, so the raw annotated netlist is only physically scaled if the
//! caller converts fF to F. The test records the raw value and applies that
//! documented conversion at the [`PexResult`] boundary before simulating.
//! The series parasitic resistor is inserted between a net and its devices, so
//! in this self-contained netlist it carries no current; the bandwidth loss
//! comes from the extracted capacitance, which is the physically dominant term.

use std::collections::BTreeMap;

use icstudio_netlist::{Netlist, SpiceParser};
use icstudio_pex::{PexResult, PexRuleDeck, back_annotate, extract};
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, Rect};
use icstudio_spice::{Circuit, Complex, Element, from_netlist};

/// Metal1 drawing layer of the structural device package.
const METAL1: u16 = 68;
/// Label layer of the input net.
const LABEL_IN: u16 = 100;
/// Label layer of the output net.
const LABEL_OUT: u16 = 101;

/// Ideal RC low-pass: R = 1 kohm, C = 1 pF.
///
/// The first line is the SPICE title: the parser consumes the first
/// non-directive line as the title even inside a subcircuit, and
/// `SpiceWriter::canonical_text` appends `; kind=` annotations that
/// [`SpiceParser`] does not accept, so the round trip is not asserted here.
const IDEAL_NETLIST: &str = "rc low-pass\n.subckt rc in out\n\
V1 in 0 0\nR1 in out 1k\nC1 out 0 1p\n.ends rc\n";

fn shape(layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).expect("rectangle")),
    }
}

/// One top cell with two 100 x 1 um metal1 wires and a label on each.
fn layout() -> Layout {
    let cell = LayoutCell {
        name: "TOP".to_string(),
        shapes: vec![
            shape(METAL1, 0, 0, 100, 1),
            shape(LABEL_IN, 0, 0, 1, 1),
            shape(METAL1, 200, 0, 300, 1),
            shape(LABEL_OUT, 200, 0, 201, 1),
        ],
        instances: Vec::new(),
    };
    Layout {
        name: "rc_layout".to_string(),
        dbu_in_meters: 1e-6,
        top: "TOP".to_string(),
        cells: BTreeMap::from([("TOP".to_string(), cell)]),
    }
}

/// 10 ohm/square, 10 fF/um^2: a 100 x 1 um wire is 1000 ohm and 1000 fF.
fn deck() -> PexRuleDeck {
    PexRuleDeck::compile(&format!(
        "ICSTUDIO_PEX\t1\n\
conductor\tM1\t{METAL1}\t0\t10.0\t10.0\n\
label\tin\t{LABEL_IN}\t0\n\
label\tout\t{LABEL_OUT}\t0\n"
    ))
    .expect("PEX deck compiles")
}

/// The ideal netlist with a unit AC drive on its source.
fn ac_circuit(netlist: &Netlist) -> Circuit {
    let mut circuit =
        from_netlist(netlist, &BTreeMap::new(), &BTreeMap::new()).expect("the netlist binds");
    for element in circuit.elements_mut() {
        if let Element::VoltageSource { name, ac, .. } = element
            && name == "V1"
        {
            *ac = Complex::real(1.0);
        }
    }
    circuit
}

fn gain(circuit: &Circuit, node: &str, frequency: f64) -> f64 {
    circuit
        .ac(frequency)
        .expect("AC solve")
        .voltage(node)
        .expect("node exists")
        .magnitude()
}

/// -3 dB corner by bisection in log frequency (the RC magnitude is
/// monotone).
fn corner(circuit: &Circuit, node: &str) -> f64 {
    let target = std::f64::consts::FRAC_1_SQRT_2;
    let (mut low, mut high) = (1.0e3f64, 1.0e9f64);
    assert!(gain(circuit, node, low) > target);
    assert!(gain(circuit, node, high) < target);
    for _ in 0..80 {
        let middle = (low * high).sqrt();
        if gain(circuit, node, middle) > target {
            low = middle;
        } else {
            high = middle;
        }
    }
    (low * high).sqrt()
}

#[test]
fn extracted_parasitics_lower_the_bandwidth_of_the_ideal_rc() {
    let netlist = SpiceParser::parse(IDEAL_NETLIST).expect("ideal netlist parses");
    let parasitics = extract(&layout(), &deck()).expect("PEX runs over the layout");
    assert!(
        parasitics.conflicts.is_empty(),
        "{:?}",
        parasitics.conflicts
    );
    assert_eq!(parasitics.nets.len(), 2);

    // The extractor sees one 100 x 1 um conductor per net.
    let input = &parasitics.nets[0];
    let output = &parasitics.nets[1];
    assert_eq!((input.net.as_str(), output.net.as_str()), ("in", "out"));
    for net in [input, output] {
        assert_eq!(net.shapes, 1, "{}", net.net);
        assert_eq!(net.resistance, 1000.0, "{}", net.net);
        assert_eq!(net.ground_capacitance, 1000.0, "{}", net.net);
        assert!(net.coupling.is_empty(), "{}", net.net);
    }

    // Raw back-annotation carries the femtofarad numbers verbatim.
    let raw = back_annotate(&netlist, &parasitics).expect("raw annotation");
    let raw_top = &raw.circuits()[raw.top()];
    assert_eq!(raw_top.instances()["Rpar_out"].model_or_value, "1000");
    assert_eq!(raw_top.instances()["Cgnd_out"].model_or_value, "1000");

    // Documented unit conversion at the PEX boundary: fF -> F.
    let mut physical: PexResult = parasitics.clone();
    for net in &mut physical.nets {
        net.ground_capacitance *= 1e-15;
        for coupling in net.coupling.values_mut() {
            *coupling *= 1e-15;
        }
    }
    let annotated = back_annotate(&netlist, &physical).expect("physical annotation");
    let annotated_top = &annotated.circuits()[annotated.top()];
    assert_eq!(
        icstudio_spice::parse_spice_value(&annotated_top.instances()["Cgnd_out"].model_or_value)
            .expect("capacitor value"),
        1e-12
    );
    assert_eq!(
        icstudio_spice::parse_spice_value(&annotated_top.instances()["Rpar_out"].model_or_value)
            .expect("resistor value"),
        1000.0
    );

    let ideal = ac_circuit(&netlist);
    let post = ac_circuit(&annotated);
    let ideal_corner = corner(&ideal, "out");
    let post_corner = corner(&post, "out#par");

    let f0 = 1.0 / (2.0 * std::f64::consts::PI * 1e3 * 1e-12);
    assert!(
        (ideal_corner / f0 - 1.0).abs() < 1e-9,
        "ideal corner {ideal_corner} vs {f0}"
    );
    // The output net now sees C1 + Cgnd_out = 2 pF, so the corner halves.
    assert!(
        (post_corner / (f0 / 2.0) - 1.0).abs() < 1e-6,
        "post-layout corner {post_corner} vs {}",
        f0 / 2.0
    );
    assert!(post_corner < ideal_corner);

    // At the ideal corner the post-layout gain is 1/sqrt(5), well below the
    // ideal 1/sqrt(2): the extra pole costs bandwidth.
    let ideal_at_corner = gain(&ideal, "out", f0);
    let post_at_corner = gain(&post, "out#par", f0);
    assert!((ideal_at_corner - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-9);
    assert!(
        (post_at_corner - 1.0 / 5.0f64.sqrt()).abs() < 1e-6,
        "post-layout gain at f0: {post_at_corner}"
    );
    assert!(post_at_corner < ideal_at_corner * 0.7);

    // At DC the capacitors are open and the series parasitic resistor carries
    // no current, so both circuits have unity gain.
    let low = f0 / 1e6;
    assert!((gain(&ideal, "out", low) - 1.0).abs() < 1e-9);
    assert!((gain(&post, "out#par", low) - 1.0).abs() < 1e-9);
}
