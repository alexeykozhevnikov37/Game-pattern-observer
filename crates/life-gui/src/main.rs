// Nothing but the tests uses these yet; the app and canvas will.
#[allow(dead_code)]
mod render;
#[allow(dead_code)]
mod view;
#[allow(dead_code)]
mod worker;

// For the file dialogs.
use rfd as _;

fn main() -> eframe::Result {
    eframe::run_ui_native(
        "Game of Life Observer",
        eframe::NativeOptions::default(),
        |_ui, _frame| {},
    )
}
