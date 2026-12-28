mod capture;
mod chat;
mod config;
mod engine;
mod health;
mod hotkeys;
mod keychain;
mod keycheck;
mod render;
mod streamer;
mod ui;

fn main() -> eframe::Result<()> {
    let mut args = std::env::args().skip(1);
    if let Some(a) = args.next() {
        match a.as_str() {
            "-V" | "--version" => {
                println!("broadc4ster {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "-h" | "--help" => {
                println!(
                    "BroadC4ster {} — YouTube / Twitch / Kick 同時配信スタジオ\n\n\
                     使い方: broadc4ster            アプリを起動\n\
                     \x20      broadc4ster --version  バージョンを表示\n\n\
                     設定ファイル: {}",
                    env!("CARGO_PKG_VERSION"),
                    config::StudioConfig::path().display()
                );
                return Ok(());
            }
            other => {
                eprintln!("不明な引数: {other}（--help を参照）");
                std::process::exit(2);
            }
        }
    }

    // ffmpeg exiting must not kill us through a broken pipe.
    // SAFETY: setting a signal disposition at startup, before any threads exist.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("BroadC4ster")
            .with_inner_size([1400.0, 880.0])
            .with_min_inner_size([1060.0, 680.0])
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../packaging/icon.png")).unwrap_or_default()),
        ..Default::default()
    };
    eframe::run_native("BroadC4ster", options, Box::new(|cc| Ok(Box::new(ui::App::new(cc)))))
}
