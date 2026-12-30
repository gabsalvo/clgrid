//! clgrid: every Claude Code session on one fixed grid.
#[cfg(not(windows))]
compile_error!("clgrid runs on Windows only for now");

mod app;
mod console;
mod hook;
mod model;
mod profiles;
mod ram;
#[allow(dead_code)] // Used by the Control Panel, which is not built yet.
mod safe_json;
mod session;
#[cfg(test)]
mod shots;
mod state;
mod toast;
mod ui;
mod vtscan;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("hook") => hook::run(&args.next().unwrap_or_default()),
        Some("--version" | "-V") => println!("clgrid {}", env!("CARGO_PKG_VERSION")),
        Some(other) => anyhow::bail!("unknown argument {other}. Run clgrid with no arguments"),
        None => app::App::new()?.run()?,
    }
    Ok(())
}
