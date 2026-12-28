mod app;
mod config;
mod midi;
mod practice;
mod scheduler;
mod shutdown;
mod song;
mod staff;
mod state;
mod tempo;

use clap::Parser;

/// Interactive MIDI keyboard to musical staff trainer. Run with no arguments to launch the GUI.
#[derive(Parser)]
#[command(version)]
struct Args {}

fn main() -> eframe::Result {
    // No actual flags -- this just gets --version/--help for free, and
    // exits immediately on either rather than launching the GUI.
    Args::parse();

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("MIDI Staff Trainer")
            .with_inner_size([800.0, 500.0]),
        ..Default::default()
    };
    eframe::run_native(
        "MIDI Staff Trainer",
        native_options,
        Box::new(|cc| Ok(Box::new(app::TrainerApp::new(cc)))),
    )
}
