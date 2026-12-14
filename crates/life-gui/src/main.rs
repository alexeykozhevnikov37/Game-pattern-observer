mod app;
mod canvas;
mod dialogs;
mod edit;
mod graph;
mod render;
mod stats_panel;
mod view;
mod worker;

use eframe::egui;
use life_core::catalogue::Catalogue;

use crate::app::App;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_fullscreen(true),
        ..Default::default()
    };
    eframe::run_native(
        "Game of Life Observer",
        options,
        Box::new(|cc| {
            let catalogue = Catalogue::load_or_init(&Catalogue::default_path());
            Ok(Box::new(App::new(cc, catalogue)))
        }),
    )
}
