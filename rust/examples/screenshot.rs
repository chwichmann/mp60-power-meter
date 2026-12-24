//! Show the window with simulated data and save a picture of it:
//! `cargo run --example screenshot -- out.png WIDTH HEIGHT [light] [db|watt] [loss|select|hold|alarm]`

use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use chrono::Local;
use eframe::egui::{self, Vec2, ViewportCommand};
use mp60::app::{App, Page, Unit, native_options};
use mp60::loss::Measurement;
use mp60::meter::Event;
use mp60::protocol::{Range, Reading};

struct Shot {
    app: App,
    path: String,
    size: Vec2,
    frame: u32,
    select: bool,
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
                encoder.write_header().unwrap().write_image_data(&data).unwrap();
                std::process::exit(0);
            });
        }
        ctx.request_repaint_after(Duration::from_millis(20));
    }

    /// Drag over the diagram with a simulated mouse.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        let pos = |x| egui::pos2(x, 400.0);
        let button = |x, pressed| egui::Event::PointerButton {
            pos: pos(x),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        if !self.select {
            return;
        }
        match self.frame {
            30 => input.events.extend([egui::Event::PointerMoved(pos(230.0)), button(230.0, true)]),
            32 => input.events.push(egui::Event::PointerMoved(pos(400.0))),
            34 => input.events.push(egui::Event::PointerMoved(pos(480.0))),
            36 => input.events.push(button(480.0, false)),
            38 => input.events.push(egui::Event::PointerMoved(pos(395.0))),
            _ => {}
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    let size = Vec2::new(args[2].parse().unwrap(), args[3].parse().unwrap());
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
        let base = if (2500..3200).contains(&i) { -31.0 } else { -12.4 };
        let dbm = base
            + (t / 60.0).sin() * 0.8
            + f64::from(i * 7919 % 13) * 0.02
            + if i >= 6500 { 1.5 } else { 0.0 };
        if i == 4500 {
            send(Event::Disconnected(String::new()));
            send(connected());
        } else if !(4500..4900).contains(&i) {
            send(Event::Reading {
                reading: Reading { dbm, wavelength, tone_hz: 0, range: Range::Ok },
                at: start + Duration::from_secs_f64(t),
                clock: Local::now().naive_local() + Duration::from_secs_f64(t),
            });
        }
        if i == 2000 {
            send(Event::Button);
        }
    }
    let (select, _) = channel();
    let theme =
        if args.iter().any(|a| a == "light") { egui::Theme::Light } else { egui::Theme::Dark };
    let create = move |cc: &eframe::CreationContext<'_>| {
        let has = |name: &str| args.iter().any(|a| a == name);
        cc.egui_ctx.set_theme(theme);
        let mut app = App::with(&cc.egui_ctx, events, select, None);
        app.references = [(1310, -11.0), (1550, -12.0)].into();
        (app.max_hold, app.alarm) = (has("hold"), has("alarm"));
        if has("db") {
            app.unit = Unit::Relative;
        } else if has("watt") {
            app.unit = Unit::Watt;
        }
        if has("loss") {
            app.page = Page::Loss;
            app.port = "A1/09".into();
            app.protocol.fields =
                ["Ring North", "Example Ltd", "Rack 12", "Rack 40", "A. Smith", "Z. Jones"]
                    .map(String::from);
            let now = Local::now().naive_local();
            app.protocol.measurements = (1..=8)
                .map(|i| Measurement {
                    port: format!("A1/{i:02}"),
                    clock: now + Duration::from_secs(i * 40),
                    wavelength: 1310,
                    reference: -11.0,
                    nulled: now,
                    dbm: -11.3 - f64::from(i as u32 * 7 % 5) * 0.11,
                    meter: "MP-60".into(),
                })
                .collect();
        }
        let shot = Shot { app, path: args[1].clone(), size, frame: 0, select: has("select") };
        Ok(Box::new(shot) as Box<dyn eframe::App>)
    };
    eframe::run_native("MP-60 Power Meter", native_options(), Box::new(create))
}
