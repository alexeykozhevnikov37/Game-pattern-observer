mod app;
mod canvas;
mod dialogs;
mod edit;
mod graph;
mod logfile;
mod render;
mod rewind;
mod stats_panel;
mod view;
mod worker;

use eframe::egui;
use life_core::catalogue::Catalogue;

use crate::app::App;

fn main() -> eframe::Result {
    logfile::install(logfile::default_path());
    log::info!("started");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_fullscreen(true),
        ..Default::default()
    };
    let result = eframe::run_native(
        "Game of Life Observer",
        options,
        Box::new(|cc| {
            let catalogue = Catalogue::load(&Catalogue::default_path());
            Ok(Box::new(App::new(cc, catalogue)))
        }),
    );
    // A run that leaves neither line died without unwinding: out of memory,
    // or ended by the system.
    match &result {
        Ok(()) => log::info!("closed"),
        Err(e) => log::error!("the window failed: {e}"),
    }
    result
}
