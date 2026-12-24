//! WebP Forge — Rust + GPUI 重写版入口。
//! 默认启动 GUI；`webp-forge convert ...` 为命令行模式（与 GUI 同源核心）。
mod cli;
mod core;
mod gui;

fn main() {
    env_logger::init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|s| s == "convert").unwrap_or(false) {
        std::process::exit(cli::run(&args[1..]));
    }
    gui::run();
}