//! `schematic check`: the shared electrical rule check from the command line.

use std::path::Path;
use std::process::Command;

fn icstudio(project: &Path, args: &[&str]) -> (i32, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_icstudio-cli"))
        .args(args)
        .arg("--path")
        .arg(project)
        .output()
        .expect("run icstudio-cli");
    let text = String::from_utf8_lossy(&output.stdout).into_owned()
        + &String::from_utf8_lossy(&output.stderr);
    (output.status.code().unwrap_or(-1), text)
}

#[test]
fn check_reports_floating_pins_and_fails_on_errors() {
    let project = std::env::temp_dir().join(format!("icstudio-erc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&project);
    let netlist = project.with_extension("cdl");
    // Two voltage sources drive `a`; R1 leaves `lonely` floating.
    std::fs::write(
        &netlist,
        "*.SUBCKT top\nV1 a 0 1\nV2 a 0 2\nR1 a lonely 1k\n*.ENDS top\n",
    )
    .unwrap();

    let (code, text) = icstudio(&project, &["project", "create", "--name", "p"]);
    assert_eq!(code, 0, "{text}");
    let input = netlist.to_str().unwrap();
    let import = ["schematic", "import", "--input", input, "--format", "cdl"];
    let (code, text) = icstudio(&project, &import);
    assert_eq!(code, 0, "{text}");

    let (code, text) = icstudio(&project, &["schematic", "check", "--name", "top"]);
    assert_eq!(code, 1, "{text}");
    assert!(text.contains("\"rule\":\"multiple_drivers\""), "{text}");
    assert!(text.contains("\"rule\":\"floating_pin\""), "{text}");
    assert!(text.contains("\"net\":\"lonely\""), "{text}");

    let _ = std::fs::remove_dir_all(&project);
    let _ = std::fs::remove_file(&netlist);
}

/// Shared ground, series sources and a current bias on a rail are all legal.
#[test]
fn check_accepts_ordinary_source_hookups() {
    let project = std::env::temp_dir().join(format!("icstudio-erc-ok-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&project);
    let netlist = project.with_extension("cdl");
    std::fs::write(
        &netlist,
        "*.SUBCKT top\nVDD vdd 0 1.8\nVIN in 0 0.9\nVSHIFT up in 0.1\nIB vdd bias 1u\n\
         M1 bias up 0 0 nmos W=1u L=1u\nM2 vdd bias 0 0 nmos W=1u L=1u\n*.ENDS top\n",
    )
    .unwrap();

    let (code, text) = icstudio(&project, &["project", "create", "--name", "p"]);
    assert_eq!(code, 0, "{text}");
    let input = netlist.to_str().unwrap();
    let import = ["schematic", "import", "--input", input, "--format", "cdl"];
    let (code, text) = icstudio(&project, &import);
    assert_eq!(code, 0, "{text}");

    let (code, text) = icstudio(&project, &["schematic", "check", "--name", "top"]);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("\"errors\":0"), "{text}");

    let _ = std::fs::remove_dir_all(&project);
    let _ = std::fs::remove_file(&netlist);
}
