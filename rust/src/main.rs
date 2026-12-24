// No console window on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use mp60::app::{App, native_options};

fn main() -> eframe::Result {
    #[cfg(target_os = "linux")]
    if std::env::args().nth(1).as_deref() == Some("--install-udev-rule") {
        return match install_udev_rule() {
            Ok(()) => {
                println!("Done. The meter can now be used without root.");
                Ok(())
            }
            Err(e) => {
                eprintln!("Could not install the rule: {e}\nRun this with sudo.");
                std::process::exit(1);
            }
        };
    }
    eframe::run_native(
        "MP-60 Power Meter",
        native_options(),
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}

#[cfg(target_os = "linux")]
fn install_udev_rule() -> std::io::Result<()> {
    use std::process::Command;
    std::fs::write(
        "/etc/udev/rules.d/70-jdsu-mp60.rules",
        include_str!("../../udev/70-jdsu-mp60.rules"),
    )?;
    for args in [
        &["control", "--reload"][..],
        &["trigger", "--subsystem-match=hidraw"][..],
    ] {
        if !Command::new("udevadm").args(args).status()?.success() {
            return Err(std::io::Error::other("udevadm failed"));
        }
    }
    Ok(())
}
