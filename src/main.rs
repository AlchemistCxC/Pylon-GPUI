#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod acp;
mod archive;
mod external_history;
mod media;
mod model;
mod terminal_auth;
mod ui;

fn main() {
    ui::run();
    archive::flush();
}
