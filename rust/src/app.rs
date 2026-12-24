//! The window.

use std::ops::RangeInclusive;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread;
use std::time::Instant;

use chrono::Local;
use eframe::egui::{self, Align, Color32, ComboBox, Layout, RichText, Vec2, ViewportCommand};
use egui_plot::{GridInput, GridMark, Line, Plot, PlotBounds, VLine};

use crate::meter::{self, Event};
use crate::protocol::{Range, Reading, dbm_to_mw, watt_unit};
use crate::recording::{Recording, References, Sample};

const DEFAULT_SIZE: Vec2 = Vec2::new(860.0, 600.0);
/// Ask before discarding more than this many seconds that were not exported.
const ASK_AFTER: f64 = 60.0;
const WINDOWS: [(&str, f64); 4] = [
    ("Everything", f64::INFINITY),
    ("Last minute", 60.0),
    ("Last 10 minutes", 600.0),
    ("Last hour", 3600.0),
];

#[derive(Clone, Copy, PartialEq)]
pub enum Unit {
    Dbm,
    Watt,
    Relative,
}

impl Unit {
    fn label(self) -> &'static str {
        match self {
            Unit::Dbm => "dBm",
            Unit::Watt => "Watt",
            Unit::Relative => "dB (relative)",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Discard {
    Reset,
    Close,
}

struct Export {
    result: Receiver<Option<Result<PathBuf, String>>>,
    generation: usize,
    until: f64,
}

pub struct App {
    events: Receiver<Event>,
    select_wavelength: Sender<u16>,
    wavelengths: Vec<u16>,
    pub reading: Option<Reading>,
    status: String,
    pub unit: Unit,
    pub references: References,
    pub recording: Recording,
    start: Instant,
    gap: bool,
    window: usize,
    note: String,
    decimal_comma: bool,
    export: Option<Export>,
    message: String,
    /// Counts resets, so a late export does not mark a new recording as saved.
    generation: usize,
    exported_until: f64,
    ask: Option<Discard>,
    closing: bool,
}

pub fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(DEFAULT_SIZE)
            .with_min_inner_size(DEFAULT_SIZE * 0.5),
        ..Default::default()
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let ctx = cc.egui_ctx.clone();
        let (events, select_wavelength) = meter::spawn(move || ctx.request_repaint());
        Self::with_channels(cc, events, select_wavelength)
    }

    pub fn with_channels(
        cc: &eframe::CreationContext<'_>,
        events: Receiver<Event>,
        select_wavelength: Sender<u16>,
    ) -> Self {
        // The window size decides the scale, see `scale_to_window`.
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        Self {
            events,
            select_wavelength,
            wavelengths: Vec::new(),
            reading: None,
            status: "Connecting…".into(),
            unit: Unit::Dbm,
            references: References::new(),
            recording: Recording::default(),
            start: Instant::now(),
            gap: false,
            window: 0,
            note: String::new(),
            decimal_comma: false,
            export: None,
            message: String::new(),
            generation: 0,
            exported_until: 0.0,
            ask: None,
            closing: false,
        }
    }

    fn receive(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Connected {
                    description,
                    wavelengths,
                } => {
                    self.status = description;
                    self.wavelengths = wavelengths;
                }
                Event::Disconnected(error) => {
                    self.status = error;
                    self.reading = None;
                    self.gap = !self.recording.samples.is_empty();
                }
                Event::Reading { reading, at, clock } => {
                    self.reading = Some(reading);
                    if self.recording.samples.is_empty() {
                        self.start = at;
                    }
                    let t = at.saturating_duration_since(self.start).as_secs_f64();
                    let after_gap = std::mem::take(&mut self.gap);
                    self.recording.samples.push(Sample {
                        t,
                        clock,
                        reading,
                        after_gap,
                    });
                }
                Event::Button => self.mark(),
            }
        }
        if let Some(export) = &self.export {
            match export.result.try_recv() {
                Ok(result) => {
                    match result {
                        Some(Ok(path)) => {
                            self.message = format!("Saved {}", path.display());
                            if export.generation == self.generation {
                                self.exported_until = export.until;
                            }
                        }
                        Some(Err(e)) => self.message = format!("Export failed: {e}"),
                        None => self.message.clear(),
                    }
                    self.export = None;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.message = "Export failed.".into();
                    self.export = None;
                }
            }
        }
    }

    fn mark(&mut self) {
        self.recording.mark(self.note.trim());
    }

    fn reset(&mut self) {
        self.recording = Recording::default();
        self.generation += 1;
        self.exported_until = 0.0;
        self.gap = false;
        self.message.clear();
    }

    fn start_export(&mut self, ctx: &egui::Context) {
        let (tx, result) = channel();
        let recording = self.recording.clone();
        let references = self.references.clone();
        let decimal_comma = self.decimal_comma;
        let ctx = ctx.clone();
        self.export = Some(Export {
            result,
            generation: self.generation,
            until: recording.duration(),
        });
        self.message = "Exporting…".into();
        thread::spawn(move || {
            let path = rfd::FileDialog::new()
                .add_filter("CSV", &["csv"])
                .set_file_name(format!(
                    "mp60_{}.csv",
                    Local::now().format("%Y-%m-%d_%H%M%S")
                ))
                .save_file();
            let outcome = path.map(|path| {
                std::fs::File::create(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|file| {
                        let out = std::io::BufWriter::new(file);
                        recording
                            .write_csv(out, &references, decimal_comma)
                            .map_err(|e| e.to_string())
                    })
                    .map(|()| path)
            });
            let _ = tx.send(outcome);
            ctx.request_repaint();
        });
    }

    fn unsaved(&self) -> bool {
        self.recording.duration() - self.exported_until > ASK_AFTER
    }

    /// Value in the selected unit, or `None` without a reference.
    fn convert(&self, dbm: f64, wavelength: u16, watt_factor: f64) -> Option<f64> {
        match self.unit {
            Unit::Dbm => Some(dbm),
            Unit::Watt => Some(dbm_to_mw(dbm) * watt_factor),
            Unit::Relative => self.references.get(&wavelength).map(|r| dbm - r),
        }
    }

    fn format(&self, r: &Reading) -> String {
        let (watt, factor) = watt_unit(dbm_to_mw(r.dbm));
        match (self.convert(r.dbm, r.wavelength, factor), self.unit) {
            (None, _) => "no reference".into(),
            (Some(v), Unit::Dbm) => format!("{v:.2} dBm"),
            (Some(v), Unit::Watt) => format!("{v:.3} {watt}"),
            (Some(v), Unit::Relative) => format!("{v:+.2} dB"),
        }
    }

    fn show_reading(&self, ui: &mut egui::Ui) {
        let (value, detail, color) = match &self.reading {
            None => (
                "--.--".into(),
                String::new(),
                ui.visuals().weak_text_color(),
            ),
            Some(r) => {
                let mut parts = vec![format!("{} nm", r.wavelength)];
                if let Some(reference) = self.references.get(&r.wavelength) {
                    parts.push(format!("reference {reference:.2} dBm"));
                }
                if r.tone_hz > 0 {
                    parts.push(format!("tone {} Hz", r.tone_hz));
                }
                let mut color = ui.visuals().strong_text_color();
                match r.range {
                    Range::Ok => {}
                    Range::Low => parts.push("below range".into()),
                    Range::High => {
                        parts.push("ABOVE RANGE".into());
                        color = ui.visuals().error_fg_color;
                    }
                }
                (self.format(r), parts.join("   ·   "), color)
            }
        };
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(value).size(76.0).color(color));
            ui.label(RichText::new(detail).size(16.0));
        });
    }

    fn show_controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let current = self.reading.map(|r| r.wavelength);
            let mut choice = current;
            ui.add_enabled_ui(current.is_some(), |ui| {
                ComboBox::from_id_salt("wavelength")
                    .width(90.0)
                    .height(400.0)
                    .selected_text(current.map_or("–".into(), |w| format!("{w} nm")))
                    .show_ui(ui, |ui| {
                        for &w in &self.wavelengths {
                            ui.selectable_value(&mut choice, Some(w), format!("{w} nm"));
                        }
                    });
            });
            if let Some(w) = choice
                && choice != current
            {
                let _ = self.select_wavelength.send(w);
            }
            for unit in [Unit::Dbm, Unit::Watt, Unit::Relative] {
                ui.selectable_value(&mut self.unit, unit, unit.label());
            }
            let set = ui.add_enabled(self.reading.is_some(), egui::Button::new("Set reference"));
            if let Some(r) = self.reading
                && set
                    .on_hover_text("Use the current power as 0 dB for this wavelength")
                    .clicked()
            {
                self.references.insert(r.wavelength, r.dbm);
                self.unit = Unit::Relative;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let hint = "Mark this moment in the diagram and the CSV file. \
                            The button on the meter does the same.";
                if ui.button("Mark").on_hover_text(hint).clicked() {
                    self.mark();
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.note)
                        .hint_text("Note for marks")
                        .desired_width(ui.available_width()),
                );
            });
        });
    }

    fn show_plot(&self, ui: &mut egui::Ui) {
        let end = self.recording.duration();
        let from = (end - WINDOWS[self.window].1).max(0.0);
        let segments = self.recording.segments(from, ui.available_width() as usize);

        let peak = segments
            .iter()
            .flat_map(|s| &s.points)
            .map(|p| p.1)
            .fold(f64::MIN, f64::max);
        let (watt, factor) = watt_unit(dbm_to_mw(peak));
        let (mut low, mut high) = (f64::MAX, f64::MIN);
        let color = if ui.visuals().dark_mode {
            Color32::from_rgb(90, 175, 255)
        } else {
            Color32::from_rgb(0, 95, 185)
        };
        let mut lines = Vec::new();
        let mut dots = Vec::new();
        for segment in &segments {
            let points: Vec<[f64; 2]> = segment
                .points
                .iter()
                .filter_map(|&(t, dbm)| Some([t, self.convert(dbm, segment.wavelength, factor)?]))
                .collect();
            for p in &points {
                low = low.min(p[1]);
                high = high.max(p[1]);
            }
            if points.len() == 1 {
                dots.push(points[0]);
            } else {
                lines.push(Line::new("", points).color(color).width(1.8));
            }
        }
        if low > high {
            (low, high) = (-1.0, 1.0);
        }
        let smallest = if self.unit == Unit::Watt {
            high.abs() * 0.05
        } else {
            1.0
        };
        let pad = ((high - low) * 0.08)
            .max((smallest - (high - low)) / 2.0)
            .max(1e-9);
        let bounds =
            PlotBounds::from_min_max([from, low - pad], [end.max(from + 10.0), high + pad]);

        let unit = match self.unit {
            Unit::Dbm => "dBm",
            Unit::Watt => watt,
            Unit::Relative => "dB",
        };
        let weak = ui.visuals().weak_text_color();
        let samples = &self.recording.samples;
        let changes: Vec<(f64, u16)> = segments
            .windows(2)
            .filter(|w| w[0].wavelength != w[1].wavelength)
            .map(|w| (w[1].points[0].0, w[1].wavelength))
            .collect();
        let marks: Vec<(f64, &str)> = self
            .recording
            .marks
            .iter()
            .map(|(i, note)| (samples[*i].t, note.as_str()))
            .filter(|(t, _)| *t >= from)
            .collect();
        let top = high + pad;
        let mark_color = ui.visuals().warn_fg_color;

        let response = Plot::new("power")
            .allow_drag(false)
            .allow_zoom(false)
            .allow_scroll(false)
            .allow_boxed_zoom(false)
            .allow_double_click_reset(false)
            .show_crosshair(false)
            .set_margin_fraction(Vec2::ZERO)
            .label_formatter(|_| None)
            .x_grid_spacer(time_grid)
            .x_axis_formatter(|m: GridMark, _: &RangeInclusive<f64>| format_time(m.value))
            .y_axis_label(unit)
            .show(ui, move |plot| {
                plot.set_plot_bounds(bounds);
                let label = |plot: &mut egui_plot::PlotUi<'_>, t: f64, text: String, color| {
                    plot.vline(VLine::new("", t).color(color).width(1.0));
                    plot.text(
                        egui_plot::Text::new(
                            "",
                            egui_plot::PlotPoint::new(t, top),
                            RichText::new(format!(" {text}")).size(12.0),
                        )
                        .anchor(egui::Align2::LEFT_TOP)
                        .color(color),
                    );
                };
                for (t, wavelength) in changes {
                    label(plot, t, format!("{wavelength} nm"), weak);
                }
                for (t, note) in marks {
                    let text = if note.is_empty() { "mark" } else { note };
                    label(plot, t, format!("\n{text}"), mark_color);
                }
                for line in lines {
                    plot.line(line);
                }
                if !dots.is_empty() {
                    plot.points(egui_plot::Points::new("", dots).color(color).radius(2.0));
                }
                plot.pointer_coordinate()
            });
        if let Some(pointer) = response.inner
            && response.response.hovered()
            && pointer.x <= end
            && let Some(s) = self.recording.nearest(pointer.x)
        {
            response.response.on_hover_text_at_pointer(format!(
                "{}\n{} at {} nm\n{} after start",
                s.clock.format("%H:%M:%S%.1f"),
                self.format(&s.reading),
                s.reading.wavelength,
                format_time(s.t),
            ));
        }
    }

    fn show_footer(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ComboBox::from_id_salt("window")
                .selected_text(WINDOWS[self.window].0)
                .show_index(ui, &mut self.window, WINDOWS.len(), |i| WINDOWS[i].0);
            ui.label(format!(
                "{} values in {}",
                self.recording.samples.len(),
                format_time(self.recording.duration())
            ));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let any = !self.recording.samples.is_empty();
                let ready = any && self.export.is_none();
                if ui
                    .add_enabled(ready, egui::Button::new("Export CSV…"))
                    .clicked()
                {
                    let ctx = ui.ctx().clone();
                    self.start_export(&ctx);
                }
                ui.checkbox(&mut self.decimal_comma, "Decimal comma")
                    .on_hover_text("Write 3,05 instead of 3.05, for example for German Excel");
                if ui.add_enabled(any, egui::Button::new("Reset")).clicked() {
                    if self.unsaved() {
                        self.ask = Some(Discard::Reset);
                    } else {
                        self.reset();
                    }
                }
            });
        });
        ui.horizontal(|ui| {
            ui.weak(&self.status);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(&self.message).weak()).truncate());
            });
        });
    }

    fn show_question(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.viewport().close_requested()) && !self.closing && self.unsaved() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.ask = Some(Discard::Close);
        }
        let Some(discard) = self.ask else { return };
        let modal = egui::Modal::new(egui::Id::unique("discard")).show(ctx, |ui| {
            ui.set_width(330.0);
            ui.heading("Discard the recording?");
            ui.label("It has values that were not exported.");
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button("Discard").clicked() {
                    self.ask = None;
                    match discard {
                        Discard::Reset => self.reset(),
                        Discard::Close => {
                            self.closing = true;
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }
                    }
                }
                if ui.button("Keep").clicked() {
                    self.ask = None;
                }
            });
        });
        if modal.should_close() {
            self.ask = None;
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive();
        scale_to_window(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        egui::CentralPanel::default().show(ui, |ui| {
            self.show_reading(ui);
            ui.add_space(6.0);
            self.show_controls(ui);
            ui.add_space(6.0);
            let footer = 2.0 * ui.spacing().interact_size.y + 3.0 * ui.spacing().item_spacing.y;
            let size = Vec2::new(
                ui.available_width(),
                (ui.available_height() - footer).max(40.0),
            );
            ui.allocate_ui(size, |ui| self.show_plot(ui));
            self.show_footer(ui);
        });
        self.show_question(&ctx);
    }
}

/// Make text and controls grow and shrink with the window.
fn scale_to_window(ctx: &egui::Context) {
    let zoom = ctx.zoom_factor();
    let size = ctx.viewport_rect().size() * zoom; // independent of our own zoom
    let wanted = (size.x / DEFAULT_SIZE.x)
        .min(size.y / DEFAULT_SIZE.y)
        .clamp(0.4, 8.0);
    let wanted = (wanted * 20.0).round() / 20.0; // steps, so that resizing does not flicker
    if (wanted - zoom).abs() > 0.01 {
        ctx.set_zoom_factor(wanted);
    }
}

fn format_time(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Grid lines at round times.
fn time_grid(input: GridInput) -> Vec<GridMark> {
    let (from, to) = input.bounds;
    let step = [
        1, 2, 5, 10, 20, 30, 60, 120, 300, 600, 1200, 1800, 3600, 7200, 14400, 43200,
    ]
    .into_iter()
    .map(f64::from)
    .find(|step| (to - from) / step <= 8.0)
    .unwrap_or_else(|| ((to - from) / 8.0 / 86400.0).ceil() * 86400.0);
    let first = (from / step).ceil() as i64;
    let last = (to / step).floor() as i64;
    (first..=last)
        .map(|i| GridMark {
            value: i as f64 * step,
            step_size: step,
        })
        .collect()
}
