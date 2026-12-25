// SPDX-License-Identifier: GPL-3.0-or-later
//
// Additional permission under GNU GPL version 3 section 7:
// You are granted permission to link, combine, or bundle this Program with
// ONNX Runtime, DirectML, CoreML, Microsoft Visual C++ App-Local runtime
// libraries, and compatible third-party OCR model weights, and distribute
// the resulting combined package.

#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

mod cli;
mod clipboard;
mod diff;
mod doc;
mod export;
mod i18n;
mod model_manager;
mod ocr;
mod session;
#[cfg(test)]
mod tests;
mod ui;

use gpui_kit::*;

use crate::cli::{LaunchMode, maybe_run_cli};
use crate::ui::DiffAnyApp;

fn main() {
    let (initial_left, initial_right) = match maybe_run_cli() {
        LaunchMode::CliExit(code) => std::process::exit(code),
        LaunchMode::Gui { left, right } => (left, right),
    };

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            ui::bind_keys(cx);

            let initial_title = crate::i18n::Lang::detect_system().app_window_title();
            let bounds = Bounds::centered(None, size(px(1520.), px(940.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(initial_title.into()),
                    ..Default::default()
                }),
                app_id: Some("DiffAny".into()),
                window_min_size: Some(size(px(1020.), px(660.))),
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| DiffAnyApp::new(initial_left, initial_right, window, cx))
            })
            .detach_and_log_err(cx);
        });
}
