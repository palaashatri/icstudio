//! `icstudio-ui` desktop entry point.
//!
//! Usage: `icstudio-ui [--project PATH] [--headless]`.
//!
//! Mirrors `dev.icstudio.app.ICStudio`: opens a project read-only; in headless
//! mode (or with `--headless`, or `ICSTUDIO_HEADLESS` set) prints the
//! authoritative summary instead of opening a window.

use std::path::PathBuf;
use std::process::ExitCode;

use gpui_kit::AppContext;
use icstudio_ui::{ProjectStore, Workbench};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let project_root = match parse_project(&args) {
        Ok(p) => p,
        Err(message) => {
            eprintln!("icstudio-ui: {message}");
            return ExitCode::from(2);
        }
    };

    let headless = args.iter().any(|a| a == "--headless")
        || std::env::var_os("ICSTUDIO_HEADLESS").is_some()
        || headless_environment();

    let snapshot = match &project_root {
        Some(root) => match ProjectStore::open_snapshot(root) {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!(
                    "icstudio-ui: failed to open project at {}: {e}",
                    root.display()
                );
                return ExitCode::FAILURE;
            }
        },
        None => None,
    };

    if headless {
        let workbench = Workbench::new(snapshot, project_root);
        println!("{}", workbench.headless_summary());
        return ExitCode::SUCCESS;
    }

    let workbench = Workbench::new(snapshot, project_root);

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, move |_, cx| {
                cx.new(|_| workbench)
            })
            .expect("failed to open ICStudio window");
        });

    ExitCode::SUCCESS
}

/// `ICStudio.parseProject`.
fn parse_project(args: &[String]) -> Result<Option<PathBuf>, String> {
    for (index, arg) in args.iter().enumerate() {
        if arg == "--project" {
            let value = args
                .get(index + 1)
                .ok_or_else(|| "--project requires a value".to_string())?;
            return Ok(Some(PathBuf::from(value)));
        }
    }
    Ok(None)
}

/// No display available (mirrors `GraphicsEnvironment.isHeadless`).
fn headless_environment() -> bool {
    // `CI` is not treated as headless; only explicit signals.
    std::env::var_os("ICSTUDIO_HEADLESS").is_some()
}
