//! Show the window with simulated data and save a picture of it:
//! `cargo run --example screenshot -- out.png WIDTH HEIGHT [light] [db|watt]`

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use chrono::Local;
use eframe::egui::{self, Vec2, ViewportCommand};
use mp60::app::{App, Unit, native_options};
use mp60::meter::Event;
use mp60::protocol::{Range, Reading};

struct Shot {
    app: App,
    path: String,
    size: Vec2,
    frame: u32,
}

impl eframe::App for Shot {
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.logic(ctx, frame);
        self.frame += 1;
        if self.frame == 5 {
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(self.size / ctx.zoom_factor()));
        }
        if self.frame == 60 {
            let (path, zoom) = (self.path.clone(), ctx.zoom_factor());
            ctx.request_screenshot(move |image| {
                let [w, h] = image.resolution();
                println!("{w} x {h}, zoom {zoom}");
                let file = std::fs::File::create(&path).unwrap();
                let mut encoder = png::Encoder::new(file, w as u32, h as u32);
                encoder.set_color(png::ColorType::Rgba);
                let data: Vec<u8> = image.pixels().iter().flat_map(|p| p.to_array()).collect();
                encoder
                    .write_header()
                    .unwrap()
                    .write_image_data(&data)
                    .unwrap();
                std::process::exit(0);
            });
        }
        ctx.request_repaint_after(Duration::from_millis(20));
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    let size = Vec2::new(args[2].parse().unwrap(), args[3].parse().unwrap());
    let has = |name: &str| args.iter().any(|a| a == name);
    let (tx, events) = channel();
    let send = |event| tx.send(event).unwrap();
    let connected = || Event::Connected {
        description: "MP-60, firmware 1.28, serial 01020304050607 (simulated)".into(),
        wavelengths: vec![850, 1310, 1550],
    };
    send(connected());
    let start = Instant::now();
    for i in 0..9000u32 {
        let t = f64::from(i) / 10.0;
        let wavelength = if i < 6500 { 1550 } else { 1310 };
        let base = if (2500..3200).contains(&i) {
            -31.0
        } else {
            -12.4
        };
        let dbm = base
            + (t / 60.0).sin() * 0.8
            + f64::from(i * 7919 % 13) * 0.02
            + if i >= 6500 { 1.5 } else { 0.0 };
        if i == 4500 {
            send(Event::Disconnected(String::new()));
            send(connected());
        } else if !(4500..4900).contains(&i) {
            send(Event::Reading {
                reading: Reading {
                    dbm,
                    wavelength,
                    tone_hz: 0,
                    range: Range::Ok,
                },
                at: start + Duration::from_secs_f64(t),
                clock: Local::now() + Duration::from_secs_f64(t),
            });
        }
        if i == 2000 {
            send(Event::Button);
        }
    }
    let (select, _) = channel();
    let light = has("light");
    let unit = if has("db") {
        Unit::Relative
    } else if has("watt") {
        Unit::Watt
    } else {
        Unit::Dbm
    };
    let path = args[1].clone();
    eframe::run_native(
        "MP-60 Power Meter",
        native_options(),
        Box::new(move |cc| {
            cc.egui_ctx.set_theme(if light {
                egui::Theme::Light
            } else {
                egui::Theme::Dark
            });
            let mut app = App::with_channels(cc, events, select);
            app.unit = unit;
            app.references.insert(1310, -11.0);
            app.references.insert(1550, -12.0);
            Ok(Box::new(Shot {
                app,
                path,
                size,
                frame: 0,
            }))
        }),
    )
}
