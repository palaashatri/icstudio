//! `icstudio-ui` desktop entry point.
//!
//! Usage: `icstudio-ui [--project PATH] [--headless]
//! [--startup-commands FILE]`.
//!
//! Mirrors `dev.icstudio.app.ICStudio`: opens a project read-only; in headless
//! mode (or with `--headless`, `ICSTUDIO_HEADLESS` set, or no display on Linux)
//! prints the authoritative summary instead of opening a window.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use gpui_kit::{AppContext, SharedString, TitlebarOptions, WindowOptions};
use icstudio_ui::{ProjectStore, Workbench};

/// Parsed command line: the project root and the design files to open in it.
#[derive(Debug, Default, PartialEq, Eq)]
struct LaunchOptions {
    project: Option<PathBuf>,
    schematic: Option<String>,
    layout: Option<String>,
    drc_run: Option<String>,
    results: Option<String>,
    startup_commands: Option<String>,
}

impl LaunchOptions {
    /// Parses `--flag value` options; every flag is optional and last wins
    /// is not supported (the first occurrence is used).
    fn parse(args: &[String]) -> Result<Self, String> {
        Ok(LaunchOptions {
            project: parse_value(args, "--project")?.map(PathBuf::from),
            schematic: parse_value(args, "--schematic")?,
            layout: parse_value(args, "--layout")?,
            drc_run: parse_value(args, "--drc-run")?,
            results: parse_value(args, "--results")?,
            startup_commands: parse_value(args, "--startup-commands")?,
        })
    }

    /// Whether any design file was requested.
    fn has_design(&self) -> bool {
        self.schematic.is_some()
            || self.layout.is_some()
            || self.drc_run.is_some()
            || self.results.is_some()
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();

    let options = match LaunchOptions::parse(&args) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("icstudio-ui: {message}");
            return ExitCode::from(2);
        }
    };
    let project_root = options.project.clone();

    let explicit_headless =
        args.iter().any(|a| a == "--headless") || std::env::var_os("ICSTUDIO_HEADLESS").is_some();
    let no_display = headless_environment();
    let headless = explicit_headless || no_display;
    if no_display && !explicit_headless {
        eprintln!(
            "icstudio-ui: no display; running headless \
             (set DISPLAY or WAYLAND_DISPLAY to open the window)"
        );
    }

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

    let mut workbench = Workbench::new(snapshot, project_root.clone());
    if options.has_design() {
        if project_root.is_none() {
            eprintln!(
                "icstudio-ui: --schematic, --layout, --drc-run and --results require --project"
            );
            return ExitCode::from(2);
        }
        if let Err(message) = open_designs(&mut workbench, &options) {
            eprintln!("icstudio-ui: {message}");
            return ExitCode::FAILURE;
        }
    }

    // Console phase 3: after restore/opens complete (the `open_designs`
    // point above), before headless printing / window show, run any
    // `--startup-commands` file through the same allowlisted dispatch
    // as typed console input. Failures (a missing/unreadable file, a
    // refused or failing line) are named in the workbench's
    // `workspace_error`/`last_error` slots and logged per line. In the
    // windowed launch they never abort the open (the slots surface in
    // the UI); in headless mode the failure is printed to stderr and
    // the process exits nonzero below, so a headless caller cannot
    // mistake a failed startup file for a successful launch.
    if let Some(file) = &options.startup_commands {
        workbench.run_startup_commands_file(Path::new(file));
    }

    if headless {
        println!("{}", workbench.headless_summary());
        for line in workbench.design_summary() {
            println!("{line}");
        }
        let startup_error = if options.startup_commands.is_some() {
            workbench.startup_error()
        } else {
            None
        };
        if let Some(error) = startup_error {
            eprintln!("icstudio-ui: {error}");
        }
        return headless_startup_exit_code(startup_error);
    }

    let title = window_title(project_root.as_deref());

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let component_mode = match workbench.theme_mode() {
                icstudio_ui::design_system::ThemeMode::Dark => gpui_kit::component::ThemeMode::Dark,
                icstudio_ui::design_system::ThemeMode::Light => {
                    gpui_kit::component::ThemeMode::Light
                }
            };
            gpui_kit::component::Theme::change(component_mode, None, cx);
            gpui_kit::open_window(
                WindowOptions {
                    titlebar: Some(TitlebarOptions {
                        title: Some(SharedString::from(title.clone())),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                cx,
                move |_, cx| cx.new(|_| workbench),
            )
            .expect("failed to open ICStudio window");
        });

    ExitCode::SUCCESS
}

/// Opens every requested stored design into the workbench.
fn open_designs(workbench: &mut Workbench, options: &LaunchOptions) -> Result<(), String> {
    if let Some(name) = &options.schematic {
        workbench
            .open_stored_schematic(name)
            .map_err(|error| format!("cannot open schematic '{name}': {error}"))?;
    }
    if let Some(name) = &options.layout {
        workbench
            .open_stored_layout(name)
            .map_err(|error| format!("cannot open layout '{name}': {error}"))?;
    }
    if let Some(run) = &options.drc_run {
        workbench
            .open_stored_drc(run)
            .map_err(|error| format!("cannot open DRC run '{run}': {error}"))?;
    }
    if let Some(run) = &options.results {
        workbench
            .open_stored_results(run)
            .map_err(|error| format!("cannot open results '{run}': {error}"))?;
    }
    Ok(())
}

/// Value of one `--flag value` option.
fn parse_value(args: &[String], flag: &str) -> Result<Option<String>, String> {
    for (index, arg) in args.iter().enumerate() {
        if arg == flag {
            let value = args
                .get(index + 1)
                .ok_or_else(|| format!("{flag} requires a value"))?;
            return Ok(Some(value.clone()));
        }
    }
    Ok(None)
}

/// Operating system family that decides whether a GUI can be opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Platform {
    Linux,
    MacOs,
    Other,
}

/// The platform this binary was built for.
fn current_platform() -> Platform {
    if cfg!(target_os = "linux") {
        Platform::Linux
    } else if cfg!(target_os = "macos") {
        Platform::MacOs
    } else {
        Platform::Other
    }
}

/// Whether the environment has no display server.
///
/// Mirrors `GraphicsEnvironment.isHeadless`: only Linux desktops are detected
/// through `DISPLAY`/`WAYLAND_DISPLAY`; macOS and Windows always have a
/// window server. An empty variable counts as unset.
fn headless_without_display(
    platform: Platform,
    display: Option<&str>,
    wayland_display: Option<&str>,
) -> bool {
    if platform != Platform::Linux {
        return false;
    }
    let present = |value: Option<&str>| value.is_some_and(|text| !text.is_empty());
    !present(display) && !present(wayland_display)
}

/// No display available in this process's environment.
fn headless_environment() -> bool {
    let display = std::env::var("DISPLAY").ok();
    let wayland = std::env::var("WAYLAND_DISPLAY").ok();
    headless_without_display(current_platform(), display.as_deref(), wayland.as_deref())
}

/// Exit code of a headless launch after any startup commands ran:
/// a recorded startup failure (`Some`) is `ExitCode::FAILURE` (1),
/// so the failure is visible to the calling process instead of only
/// landing in the workbench's error slots; no failure is success.
fn headless_startup_exit_code(startup_error: Option<&str>) -> ExitCode {
    if startup_error.is_some() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Native window title: the product and the opened project.
fn window_title(project: Option<&Path>) -> String {
    match project
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
    {
        Some(name) => format!("ICStudio \u{2014} {name}"),
        None => "ICStudio".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_linux_process_without_a_display_is_headless() {
        assert!(headless_without_display(Platform::Linux, None, None));
        assert!(headless_without_display(
            Platform::Linux,
            Some(""),
            Some("")
        ));
        assert!(!headless_without_display(Platform::Linux, Some(":0"), None));
        assert!(!headless_without_display(
            Platform::Linux,
            None,
            Some("wayland-0")
        ));
        // macOS and Windows always have a window server.
        assert!(!headless_without_display(Platform::MacOs, None, None));
        assert!(!headless_without_display(Platform::Other, None, None));
    }

    #[test]
    fn headless_startup_exit_code_fails_only_on_a_recorded_startup_error() {
        assert_eq!(
            headless_startup_exit_code(Some("cannot read startup commands 'x': nope")),
            ExitCode::FAILURE
        );
        assert_eq!(headless_startup_exit_code(None), ExitCode::SUCCESS);
    }

    #[test]
    fn window_title_names_the_project() {
        assert_eq!(window_title(None), "ICStudio");
        assert_eq!(
            window_title(Some(Path::new("/designs/inverter"))),
            "ICStudio \u{2014} inverter"
        );
    }

    #[test]
    fn launch_options_parse_every_design_flag() {
        let args: Vec<String> = [
            "--project",
            "/designs/chip",
            "--schematic",
            "amp",
            "--layout",
            "chip",
            "--drc-run",
            "drc-1",
            "--results",
            "run-1",
            "--startup-commands",
            "/designs/chip/startup.txt",
        ]
        .iter()
        .map(|text| text.to_string())
        .collect();
        let options = LaunchOptions::parse(&args).expect("parse");
        assert_eq!(options.project, Some(PathBuf::from("/designs/chip")));
        assert_eq!(options.schematic.as_deref(), Some("amp"));
        assert_eq!(options.layout.as_deref(), Some("chip"));
        assert_eq!(options.drc_run.as_deref(), Some("drc-1"));
        assert_eq!(options.results.as_deref(), Some("run-1"));
        assert_eq!(
            options.startup_commands.as_deref(),
            Some("/designs/chip/startup.txt")
        );
        assert!(options.has_design());

        assert_eq!(
            LaunchOptions::parse(&[]).expect("empty"),
            LaunchOptions::default()
        );
        assert!(
            LaunchOptions::parse(&["--schematic".to_string()]).is_err(),
            "a flag without a value is rejected"
        );
        assert!(
            LaunchOptions::parse(&["--startup-commands".to_string()]).is_err(),
            "the startup-commands flag without a value is rejected"
        );
    }
}
