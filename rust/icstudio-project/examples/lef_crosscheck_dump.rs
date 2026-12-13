//! Dump LEF layers parsed by `icstudio-project` as JSON on stdout.
//!
//! Usage: `lef_crosscheck_dump <in.lef>` (or env var `LEF_CROSSCHECK_LEF`).
//! Output is a single JSON object:
//! `{"layers":[{"name":...,"width":...,"spacing":...,"pitch":...,
//! "direction":...}, ...]}`, with `null` wherever the parser carries no
//! value for that field. Field order in the file is preserved.

use std::env;
use std::error::Error;
use std::fs;
use std::process::ExitCode;

use icstudio_project::parse_lef;

fn escape_json(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

fn opt_number(value: Option<f64>) -> String {
    match value {
        Some(value) => format!("{value:?}"),
        None => "null".to_string(),
    }
}

fn opt_string(value: &Option<String>) -> String {
    match value {
        Some(value) => format!("\"{}\"", escape_json(value)),
        None => "null".to_string(),
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let path = args
        .first()
        .cloned()
        .or_else(|| env::var("LEF_CROSSCHECK_LEF").ok())
        .filter(|value| !value.is_empty())
        .ok_or("missing LEF path argument (or env var LEF_CROSSCHECK_LEF)")?;

    let text = fs::read_to_string(&path)?;
    let library = parse_lef(&text)?;

    let mut out = String::from("{\"layers\":[");
    for (index, layer) in library.layers.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"name\":\"{}\",\"width\":{},\"spacing\":{},\"pitch\":{},\"direction\":{}}}",
            escape_json(&layer.name),
            opt_number(layer.width),
            opt_number(layer.spacing),
            opt_number(layer.pitch),
            opt_string(&layer.direction),
        ));
    }
    out.push_str("]}");
    println!("{out}");
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("lef_crosscheck_dump: {error}");
            ExitCode::FAILURE
        }
    }
}
