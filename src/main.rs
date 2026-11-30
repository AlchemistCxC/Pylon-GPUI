#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod acp;
mod model;
mod ui;

fn main() {
    ui::run();
}
