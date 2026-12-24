//! The window: its state, and everything both pages share.

mod diagram;
mod loss_page;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{Local, NaiveDateTime};
use eframe::egui::{self, Align, ComboBox, Layout, RichText, Vec2, ViewportCommand};

use crate::autosave::{Autosave, Entry};
use crate::loss::Protocol;
use crate::meter::{self, Event};
use crate::protocol::{Range, Reading, dbm_to_mw, watt_unit};
use crate::recording::{Averager, Recording, References, Sample};
use diagram::Diagram;

const DEFAULT_SIZE: Vec2 = Vec2::new(900.0, 680.0);
/// Without autosave, ask before discarding more than this many seconds.
const ASK_AFTER: f64 = 60.0;
const INTERVALS: [(&str, Duration); 4] = [
    ("Record every value", Duration::ZERO),
    ("Record 1 s averages", Duration::from_secs(1)),
    ("Record 10 s averages", Duration::from_secs(10)),
    ("Record 1 min averages", Duration::from_secs(60)),
];
/// The alarm ends when the power is this many dB above the limit again.
const ALARM_HYSTERESIS: f64 = 0.5;

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Meter,
    Loss,
}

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

    /// Show a level: dBm, or dB above the reference for `Relative`.
    fn format(self, level: f64) -> String {
        match self {
            Unit::Dbm => format!("{level:.2} dBm"),
            Unit::Watt => {
                let mw = dbm_to_mw(level);
                let (unit, factor) = watt_unit(mw);
                format!("{:.3} {unit}", mw * factor)
            }
            Unit::Relative => format!("{level:+.2} dB"),
        }
    }

    /// What to subtract from dBm to get the level, or `None` without a reference.
    fn offset(self, references: &References, wavelength: u16) -> Option<f64> {
        match self {
            Unit::Dbm | Unit::Watt => Some(0.0),
            Unit::Relative => references.get(&wavelength).copied(),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Discard {
    Reset,
    Close,
}

/// Result of something done on another thread, because file dialogs block.
enum Outcome {
    Saved(PathBuf),
    /// The whole recording was saved: number of resets before it, and its duration.
    SavedAll(PathBuf, usize, f64),
    OpenedRecording(String, Recording, References),
    OpenedProtocol(Protocol),
    Failed(String),
    Cancelled,
}

pub struct App {
    events: Receiver<Event>,
    select_wavelength: Sender<u16>,
    wavelengths: Vec<u16>,
    reading: Option<Reading>,
    status: String,
    meter: String,

    pub page: Page,
    pub unit: Unit,
    pub references: References,
    nulled_at: BTreeMap<u16, NaiveDateTime>,
    pub max_hold: bool,
    held: Option<Reading>,
    pub alarm: bool,
    alarm_limit: f64,
    alarm_active: bool,

    recording: Recording,
    start: Instant,
    gap: bool,
    interval: usize,
    averager: Averager,
    autosave: Option<Autosave>,
    autosave_folder: Option<PathBuf>,
    /// Counts resets, so a late export does not mark a new recording as saved.
    generation: usize,
    exported_until: f64,

    diagram: Diagram,
    note: String,

    pub protocol: Protocol,
    protocol_file: Option<PathBuf>,
    pub port: String,
    port_step: i64,

    decimal_comma: bool,
    task: Option<Receiver<Outcome>>,
    message: String,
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
    pub fn new(ctx: &egui::Context) -> Self {
        let repaint = ctx.clone();
        let (events, select_wavelength) = meter::spawn(move || repaint.request_repaint());
        Self::with(ctx, events, select_wavelength, crate::autosave::folder())
    }

    /// Without a real meter, and without autosave if there is no folder.
    pub fn with(
        ctx: &egui::Context,
        events: Receiver<Event>,
        select_wavelength: Sender<u16>,
        autosave_folder: Option<PathBuf>,
    ) -> Self {
        // The window size decides the scale, see `scale_to_window`.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
        Self {
            events,
            select_wavelength,
            wavelengths: Vec::new(),
            reading: None,
            status: "Connecting…".into(),
            meter: String::new(),
            page: Page::Meter,
            unit: Unit::Dbm,
            references: References::new(),
            nulled_at: BTreeMap::new(),
            max_hold: false,
            held: None,
            alarm: false,
            alarm_limit: -20.0,
            alarm_active: false,
            recording: Recording::default(),
            start: Instant::now(),
            gap: false,
            interval: 0,
            averager: Averager::default(),
            autosave: autosave_folder.clone().map(Autosave::start),
            autosave_folder,
            generation: 0,
            exported_until: 0.0,
            diagram: Diagram::default(),
            note: String::new(),
            protocol: Protocol::default(),
            protocol_file: None,
            port: "1".into(),
            port_step: 1,
            decimal_comma: false,
            task: None,
            message: String::new(),
            ask: None,
            closing: false,
        }
    }

    /// Handle everything that happened since the last frame.
    pub fn update(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Connected { description, wavelengths } => {
                    self.meter.clone_from(&description);
                    self.status = description;
                    self.wavelengths = wavelengths;
                }
                Event::Disconnected(error) => {
                    self.finish_average();
                    self.status = error;
                    self.reading = None;
                    self.gap = !self.recording.samples.is_empty();
                }
                Event::Reading { reading, at, clock } => {
                    self.reading = Some(reading);
                    self.hold(reading);
                    let interval = INTERVALS[self.interval].1;
                    if let Some(sample) = self.averager.push(reading, at, clock, interval) {
                        self.record(sample);
                    }
                    self.check_alarm(ctx, &reading);
                }
                Event::Button if self.page == Page::Loss => self.save_measurement(),
                Event::Button => self.mark(),
            }
        }
        if let Some(autosave) = &self.autosave
            && let Ok(error) = autosave.errors.try_recv()
        {
            self.message = format!("Autosave does not work: {error}");
            self.autosave = None;
        }
        self.finish_task();
    }

    fn hold(&mut self, reading: Reading) {
        let keep =
            self.held.is_some_and(|h| h.wavelength == reading.wavelength && h.dbm >= reading.dbm);
        if !keep {
            self.held = Some(reading);
        }
    }

    fn record(&mut self, (reading, at, clock): (Reading, Instant, NaiveDateTime)) {
        if self.recording.samples.is_empty() {
            self.start = at;
        }
        let t = at.saturating_duration_since(self.start).as_secs_f64();
        let sample = Sample { t, clock, reading, after_gap: std::mem::take(&mut self.gap) };
        self.recording.samples.push(sample);
        self.autosave(Entry::Sample(sample));
    }

    fn finish_average(&mut self) {
        if let Some(sample) = self.averager.take() {
            self.record(sample);
        }
    }

    fn autosave(&self, entry: Entry) {
        if let Some(autosave) = &self.autosave {
            autosave.send(entry);
        }
    }

    fn add_mark(&mut self, note: &str) {
        self.recording.mark(note);
        self.autosave(Entry::Mark(note.to_owned()));
    }

    fn mark(&mut self) {
        let note = self.note.trim().to_owned();
        self.add_mark(&note);
    }

    fn check_alarm(&mut self, ctx: &egui::Context, reading: &Reading) {
        if !self.alarm {
            self.alarm_active = false;
        } else if !self.alarm_active && reading.dbm < self.alarm_limit {
            self.alarm_active = true;
            self.add_mark("alarm");
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(
                egui::UserAttentionType::Critical,
            ));
        } else if self.alarm_active && reading.dbm >= self.alarm_limit + ALARM_HYSTERESIS {
            self.alarm_active = false;
            self.add_mark("alarm end");
        }
    }

    /// Use the current power as 0 dB for its wavelength.
    fn set_reference(&mut self) {
        if let Some(r) = self.reading {
            self.references.insert(r.wavelength, r.dbm);
            self.nulled_at.insert(r.wavelength, Local::now().naive_local());
            self.autosave(Entry::Reference(r.wavelength, r.dbm));
        }
    }

    fn reset(&mut self) {
        self.recording = Recording::default();
        self.averager = Averager::default();
        self.autosave(Entry::Reset);
        self.diagram.live();
        self.held = None;
        self.generation += 1;
        self.exported_until = 0.0;
        self.gap = false;
        self.message.clear();
    }

    fn unsaved(&self) -> bool {
        self.autosave.is_none() && self.recording.duration() - self.exported_until > ASK_AFTER
    }

    fn start_task(&mut self, ctx: &egui::Context, work: impl FnOnce() -> Outcome + Send + 'static) {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        self.task = Some(rx);
        self.message = "Working…".into();
        thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
    }

    fn finish_task(&mut self) {
        let Some(task) = &self.task else { return };
        let outcome = match task.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Outcome::Failed("unexpected error".into()),
        };
        self.task = None;
        self.message.clear();
        match outcome {
            Outcome::Saved(path) => self.message = format!("Saved {}", path.display()),
            Outcome::SavedAll(path, generation, until) => {
                self.message = format!("Saved {}", path.display());
                if generation == self.generation {
                    self.exported_until = until;
                }
            }
            Outcome::OpenedRecording(name, recording, references) => {
                self.page = Page::Meter;
                self.diagram.open(name, recording, references);
            }
            Outcome::OpenedProtocol(protocol) => {
                if let Some(last) = protocol.measurements.last() {
                    self.port = crate::loss::next_port(&last.port, self.port_step);
                }
                self.protocol = protocol;
                self.protocol_file = None;
            }
            Outcome::Failed(error) => self.message = format!("Failed: {error}"),
            Outcome::Cancelled => {}
        }
    }

    fn show_reading(&self, ui: &mut egui::Ui) {
        let visuals = ui.visuals();
        let loss = self.page == Page::Loss;
        let shown = if self.max_hold && !loss { self.held } else { self.reading };
        let (value, detail, color) = match shown {
            None => ("--.--".to_owned(), String::new(), visuals.weak_text_color()),
            Some(r) => {
                let reference = self.references.get(&r.wavelength);
                let level = |r: &Reading| {
                    self.unit
                        .offset(&self.references, r.wavelength)
                        .map_or("no reference".into(), |o| self.unit.format(r.dbm - o))
                };
                let value = match reference {
                    _ if !loss => level(&r),
                    Some(reference) => format!("{:.2} dB", reference - r.dbm),
                    None => "not nulled".into(),
                };
                let mut parts = vec![format!("{} nm", r.wavelength)];
                if loss {
                    parts.push(format!("power {:.2} dBm", r.dbm));
                } else if self.max_hold {
                    let now = self.reading.as_ref().map_or("–".into(), level);
                    parts.push(format!("MAXIMUM, now {now}"));
                }
                if let Some(reference) = reference {
                    let time = self.nulled_at.get(&r.wavelength).map(|t| t.format(" from %H:%M"));
                    let time = time.map(|t| t.to_string()).unwrap_or_default();
                    parts.push(format!("reference {reference:.2} dBm{time}"));
                }
                if r.tone_hz > 0 {
                    parts.push(format!("tone {} Hz", r.tone_hz));
                }
                match r.range {
                    Range::Ok => {}
                    Range::Low => parts.push("below range".into()),
                    Range::High => parts.push("ABOVE RANGE".into()),
                }
                if self.alarm_active {
                    parts.push(format!("ALARM below {:.1} dBm", self.alarm_limit));
                }
                let bad = self.alarm_active || r.range == Range::High;
                let color = if bad { visuals.error_fg_color } else { visuals.strong_text_color() };
                (value, parts.join("   ·   "), color)
            }
        };
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(value).size(76.0).color(color));
            ui.label(RichText::new(detail).size(16.0));
        });
    }

    fn show_wavelength(&mut self, ui: &mut egui::Ui) {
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
    }

    fn show_top(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.page, Page::Meter, "Power meter");
            ui.selectable_value(&mut self.page, Page::Loss, "Fiber loss");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(&self.status).weak()).truncate());
            });
        });
    }

    fn show_message(&self, ui: &mut egui::Ui) {
        ui.add(egui::Label::new(RichText::new(&self.message).weak()).truncate());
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
            ui.label("It has values that were not exported, and autosave does not work.");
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

    pub fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::CentralPanel::default().show(ui, |ui| {
            self.show_top(ui);
            self.show_reading(ui);
            ui.add_space(4.0);
            match self.page {
                Page::Meter => self.show_meter_page(ui),
                Page::Loss => self.show_loss_page(ui),
            }
        });
        self.show_question(&ctx);
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.update(ctx);
        scale_to_window(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
    }
}

/// Make text and controls grow and shrink with the window.
fn scale_to_window(ctx: &egui::Context) {
    let zoom = ctx.zoom_factor();
    let size = ctx.viewport_rect().size() * zoom; // independent of our own zoom
    let wanted = (size.x / DEFAULT_SIZE.x).min(size.y / DEFAULT_SIZE.y).clamp(0.4, 8.0);
    let wanted = (wanted * 20.0).round() / 20.0; // steps, so that resizing does not flicker
    if (wanted - zoom).abs() > 0.01 {
        ctx.set_zoom_factor(wanted);
    }
}

fn file_name(kind: &str, extension: &str) -> String {
    format!("mp60_{kind}{}.{extension}", Local::now().format("%Y-%m-%d_%H%M%S"))
}

/// Ask for a file name and write the file. Blocks, so only for `start_task`.
fn save_as(
    name: String,
    extension: &str,
    write: impl FnOnce(&mut dyn Write) -> Result<(), String>,
) -> Outcome {
    let dialog = rfd::FileDialog::new()
        .add_filter(extension.to_uppercase(), &[extension])
        .set_file_name(name);
    let Some(path) = dialog.save_file() else { return Outcome::Cancelled };
    match write_file(&path, write) {
        Ok(()) => Outcome::Saved(path),
        Err(e) => Outcome::Failed(e),
    }
}

fn write_file(
    path: &std::path::Path,
    write: impl FnOnce(&mut dyn Write) -> Result<(), String>,
) -> Result<(), String> {
    let mut out = BufWriter::new(File::create(path).map_err(|e| e.to_string())?);
    write(&mut out)?;
    out.flush().map_err(|e| e.to_string())
}

/// Ask for a CSV file and read it. Blocks, so only for `start_task`.
fn open_csv(
    folder: Option<PathBuf>,
    read: impl FnOnce(String, File) -> Result<Outcome, String>,
) -> Outcome {
    let mut dialog = rfd::FileDialog::new().add_filter("CSV", &["csv"]);
    if let Some(folder) = folder {
        dialog = dialog.set_directory(folder);
    }
    let Some(path) = dialog.pick_file() else { return Outcome::Cancelled };
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    File::open(&path)
        .map_err(|e| e.to_string())
        .and_then(|file| read(name, file))
        .unwrap_or_else(Outcome::Failed)
}

#[cfg(test)]
mod tests;
