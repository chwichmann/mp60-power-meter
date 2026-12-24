//! The power meter page: diagram, selection and statistics.

use std::ops::RangeInclusive;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Color32, ColorImage, ComboBox, Layout, PointerButton, Rect, RichText, Vec2,
};
use egui_plot::{GridInput, GridMark, HLine, Line, LineStyle, Plot, PlotBounds, Span, VLine};

use super::{App, Discard, INTERVALS, Outcome, Unit, file_name, open_csv, save_as};
use crate::protocol::{dbm_to_mw, watt_unit};
use crate::recording::{Recording, References, Stats};

const WINDOWS: [(&str, f64); 4] = [
    ("Everything", f64::INFINITY),
    ("Last minute", 60.0),
    ("Last 10 minutes", 600.0),
    ("Last hour", 3600.0),
];
const SHORTEST_VIEW: f64 = 1.0;

pub struct OpenFile {
    name: String,
    recording: Recording,
    references: References,
}

struct CachedStats {
    span: (f64, f64),
    at: Instant,
    stats: Stats,
}

#[derive(Default)]
pub struct Diagram {
    /// An imported recording, shown instead of the running one.
    file: Option<OpenFile>,
    /// Index into `WINDOWS`.
    window: usize,
    /// Seconds from and to; `None` follows the recording.
    pub view: Option<(f64, f64)>,
    pub selection: Option<(f64, f64)>,
    drag_start: Option<f64>,
    /// Time of the value under the pointer.
    pub cursor: Option<f64>,
    stats: Option<CachedStats>,
    /// Where the diagram and its statistics are, for saving a picture.
    area: Option<Rect>,
}

impl Diagram {
    pub fn live(&mut self) {
        *self = Self { window: self.window, ..Self::default() };
    }

    pub fn open(&mut self, name: String, recording: Recording, references: References) {
        *self = Self { file: Some(OpenFile { name, recording, references }), ..Self::default() };
    }
}

fn clamp_view((from, to): (f64, f64), end: f64) -> (f64, f64) {
    let end = end.max(10.0);
    let span = (to - from).clamp(SHORTEST_VIEW, end);
    let from = from.clamp(0.0, end - span);
    (from, from + span)
}

impl App {
    /// What the diagram shows: the running recording or an imported file.
    fn shown(&self) -> (&Recording, &References) {
        match &self.diagram.file {
            Some(file) => (&file.recording, &file.references),
            None => (&self.recording, &self.references),
        }
    }

    /// Visible time span in seconds.
    pub(super) fn visible(&self) -> (f64, f64) {
        self.diagram.view.unwrap_or_else(|| {
            let end = self.shown().0.duration();
            let from = (end - WINDOWS[self.diagram.window].1).max(0.0);
            (from, end.max(from + 10.0))
        })
    }

    /// Level of the selection, or of the visible part: minimum, maximum, average, count.
    pub(super) fn statistics(&mut self) -> Option<(f64, f64, f64, usize)> {
        let span = self.diagram.selection.unwrap_or_else(|| self.visible());
        // The live view moves all the time. Twice per second is enough there.
        let fixed = self.diagram.selection.is_some() || self.diagram.view.is_some();
        let fresh = self.diagram.stats.as_ref().is_some_and(|c| {
            c.span == span || (!fixed && c.at.elapsed() < Duration::from_millis(500))
        });
        if !fresh {
            let stats = self.shown().0.stats(span.0, span.1);
            self.diagram.stats = Some(CachedStats { span, at: Instant::now(), stats });
        }
        let stats = &self.diagram.stats.as_ref()?.stats;
        let (min, max, average) = stats.summary(|w| self.unit.offset(self.shown().1, w))?;
        Some((min, max, average, stats.count()))
    }

    pub(super) fn show_meter_page(&mut self, ui: &mut egui::Ui) {
        self.show_controls(ui);
        self.show_recording_controls(ui);
        ui.add_space(4.0);
        let row = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
        let height = (ui.available_height() - 3.0 * row).max(40.0);
        let size = Vec2::new(ui.available_width(), height);
        let plot = ui.allocate_ui(size, |ui| self.show_plot(ui)).response.rect;
        let stats = self.show_statistics(ui);
        self.diagram.area = Some(plot.union(stats));
        self.show_actions(ui);
        self.show_message(ui);
    }

    fn show_controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            self.show_wavelength(ui);
            for unit in [Unit::Dbm, Unit::Watt, Unit::Relative] {
                ui.selectable_value(&mut self.unit, unit, unit.label());
            }
            let set = ui.add_enabled(self.reading.is_some(), egui::Button::new("Set reference"));
            if set.on_hover_text("Use the current power as 0 dB for this wavelength").clicked() {
                self.set_reference();
                self.unit = Unit::Relative;
            }
            let hold = ui.toggle_value(&mut self.max_hold, "Max hold").on_hover_text(
                "Keep showing the highest value. The recording is not affected. \
                 Switch it off and on to start again.",
            );
            if hold.changed() {
                self.held = self.reading;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add(
                    egui::DragValue::new(&mut self.alarm_limit)
                        .range(-70.0..=30.0)
                        .speed(0.1)
                        .fixed_decimals(1)
                        .suffix(" dBm"),
                );
                ui.checkbox(&mut self.alarm, "Alarm below").on_hover_text(
                    "Show the power in red and set a mark when it falls below this limit",
                );
            });
        });
    }

    fn show_recording_controls(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let interval = ComboBox::from_id_salt("interval")
                .width(170.0)
                .selected_text(INTERVALS[self.interval].0)
                .show_index(ui, &mut self.interval, INTERVALS.len(), |i| INTERVALS[i].0);
            if interval.changed() {
                self.finish_average();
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

    fn show_plot(&mut self, ui: &mut egui::Ui) {
        let (recording, references) = self.shown();
        let end = recording.duration();
        let (from, to) = self.visible();
        let segments = recording.segments(from, to, ui.available_width() as usize);

        let peak = segments.iter().flat_map(|s| &s.points).map(|p| p.1).fold(f64::MIN, f64::max);
        let (watt, factor) = watt_unit(dbm_to_mw(peak));
        let convert = |dbm: f64, wavelength: u16| {
            let level = dbm - self.unit.offset(references, wavelength)?;
            Some(if self.unit == Unit::Watt { dbm_to_mw(level) * factor } else { level })
        };
        let dark = ui.visuals().dark_mode;
        let color =
            if dark { Color32::from_rgb(90, 175, 255) } else { Color32::from_rgb(0, 95, 185) };
        let (mut low, mut high) = (f64::MAX, f64::MIN);
        let mut lines = Vec::new();
        let mut dots = Vec::new();
        for segment in &segments {
            let points: Vec<[f64; 2]> = segment
                .points
                .iter()
                .filter_map(|&(t, dbm)| Some([t, convert(dbm, segment.wavelength)?]))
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
        let limit = segments
            .last()
            .filter(|_| self.alarm && self.diagram.file.is_none())
            .and_then(|s| convert(self.alarm_limit, s.wavelength));
        if let Some(limit) = limit {
            low = low.min(limit);
            high = high.max(limit);
        }
        if low > high {
            (low, high) = (-1.0, 1.0);
        }
        let smallest = if self.unit == Unit::Watt { high.abs() * 0.05 } else { 1.0 };
        let pad = ((high - low) * 0.08).max((smallest - (high - low)) / 2.0).max(1e-9);
        let bounds = PlotBounds::from_min_max([from, low - pad], [to, high + pad]);

        let unit = match self.unit {
            Unit::Dbm => "dBm",
            Unit::Watt => watt,
            Unit::Relative => "dB",
        };
        let changes: Vec<(f64, u16)> = segments
            .windows(2)
            .filter(|w| w[0].wavelength != w[1].wavelength)
            .map(|w| (w[1].points[0].0, w[1].wavelength))
            .collect();
        let marks: Vec<(f64, &str)> = recording
            .marks
            .iter()
            .map(|(i, note)| (recording.samples[*i].t, note.as_str()))
            .filter(|(t, _)| (from..=to).contains(t))
            .collect();
        let selection = self.diagram.selection;
        let top = high + pad;
        let weak = ui.visuals().weak_text_color();
        let mark_color = ui.visuals().warn_fg_color;
        let alarm_color = ui.visuals().error_fg_color;

        let plot = Plot::new("power")
            .allow_drag(false)
            .allow_zoom(false)
            .allow_scroll(false)
            .allow_boxed_zoom(false)
            .allow_double_click_reset(false)
            .allow_axis_zoom_drag(false)
            .show_crosshair(false)
            .set_margin_fraction(Vec2::ZERO)
            .label_formatter(|_| None)
            .x_grid_spacer(time_grid)
            .x_axis_formatter(|m: GridMark, _: &RangeInclusive<f64>| format_time(m.value))
            .y_axis_label(unit)
            .show(ui, move |plot| {
                plot.set_plot_bounds(bounds);
                if let Some((a, b)) = selection {
                    let span =
                        Span::new("", a..=b).fill(color.gamma_multiply(0.18)).border_color(color);
                    plot.span(span);
                }
                if let Some(limit) = limit {
                    let style = LineStyle::dashed_loose();
                    plot.hline(HLine::new("", limit).color(alarm_color).style(style));
                }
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
            });

        let response = plot.response;
        let time_at = |x: f32| {
            let share = (x - response.rect.left()) / response.rect.width().max(1.0);
            from + f64::from(share) * (to - from)
        };
        let pointer = response.hover_pos().or_else(|| response.interact_pointer_pos());
        let cursor = pointer
            .and_then(|p| recording.nearest(time_at(p.x)))
            .filter(|s| (from..=to).contains(&s.t))
            .and_then(|s| Some((*s, convert(s.reading.dbm, s.reading.wavelength)?)));
        if let Some((s, value)) = cursor {
            let level = self.unit.offset(references, s.reading.wavelength);
            let level = level.map(|o| self.unit.format(s.reading.dbm - o)).unwrap_or_default();
            let text = format!(
                "{level}\n{} nm\n{}\n{} after start",
                s.reading.wavelength,
                s.clock.format("%Y-%m-%d %H:%M:%S"),
                format_time(s.t),
            );
            let point = egui_plot::PlotPoint::new(s.t, value);
            draw_cursor(ui, response.rect, plot.transform.position_from_point(&point), color, text);
        }
        self.diagram.cursor = cursor.map(|(s, _)| s.t);

        // Left button selects, right button moves, wheel zooms. All of them freeze the view.
        if end <= 0.0 {
            return;
        }
        if response.drag_started_by(PointerButton::Primary)
            && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        {
            self.diagram.view = Some((from, to));
            self.diagram.drag_start = Some(time_at(origin.x));
        }
        if response.dragged_by(PointerButton::Primary)
            && let Some(start) = self.diagram.drag_start
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let limit = |t: f64| t.clamp(from.max(0.0), to.min(end));
            let (a, b) = (limit(start), limit(time_at(pointer.x)));
            self.diagram.selection = Some((a.min(b), a.max(b)));
        }
        if response.clicked() {
            self.diagram.selection = None;
        }
        if response.dragged_by(PointerButton::Secondary) {
            let shift = time_at(0.0) - time_at(response.drag_delta().x);
            self.diagram.view = Some(clamp_view((from + shift, to + shift), end));
        }
        if response.hovered()
            && let Some(pointer) = response.hover_pos()
        {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta().y, i.zoom_delta()));
            let factor = f64::from((-scroll / 200.0).exp() / pinch);
            if (factor - 1.0).abs() > 1e-6 {
                let t = time_at(pointer.x);
                let zoomed = (t - (t - from) * factor, t + (to - t) * factor);
                self.diagram.view = Some(clamp_view(zoomed, end));
            }
        }
    }

    /// Returns the area of the text, which belongs on a saved picture.
    fn show_statistics(&mut self, ui: &mut egui::Ui) -> Rect {
        let statistics = self.statistics();
        let row = ui.horizontal(|ui| {
            ui.set_min_height(ui.spacing().interact_size.y);
            let (from, to) = self.diagram.selection.unwrap_or_else(|| self.visible());
            let title = if self.diagram.selection.is_some() { "Selected" } else { "Visible" };
            let seconds = (to.min(self.shown().0.duration()) - from).max(0.0);
            let length =
                if seconds < 60.0 { format!("{seconds:.1} s") } else { format_time(seconds) };
            let mut text = format!("{title} {length} from {}", format_time(from));
            if let Some((min, max, average, count)) = statistics {
                let f = |level| self.unit.format(level);
                text += &format!(
                    "   ·   max {}   ·   min {}   ·   average {}   ·   {count} values",
                    f(max),
                    f(min),
                    f(average)
                );
            } else if self.unit == Unit::Relative {
                text += "   ·   no reference";
            }
            ui.label(RichText::new(text).strong());
        });
        row.response.rect
    }

    fn show_actions(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let window = ComboBox::from_id_salt("window")
                .selected_text(WINDOWS[self.diagram.window].0)
                .show_index(ui, &mut self.diagram.window, WINDOWS.len(), |i| WINDOWS[i].0);
            if window.changed() {
                self.diagram.view = None;
            }
            if self.diagram.view.is_none() && self.diagram.file.is_none() {
                let hint = "Stop the diagram, but keep recording. Drag to select a time span, \
                            use the wheel to zoom and the right button to move.";
                if ui.button("Freeze").on_hover_text(hint).clicked() {
                    self.diagram.view = Some(self.visible());
                }
            } else if ui.button(RichText::new("Back to live").strong()).clicked() {
                self.diagram.live();
            }
            if let Some(span) = self.diagram.selection
                && ui.button("Zoom to selection").clicked()
            {
                self.diagram.view = Some(clamp_view(span, self.shown().0.duration()));
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(self.task.is_none(), |ui| {
                    ui.menu_button("Export", |ui| self.show_export_menu(ui));
                    ui.menu_button("Import", |ui| {
                        if ui.button("Exported file…").clicked() {
                            self.import(ui.ctx(), false);
                        }
                        let any = self.autosave_folder.as_ref().is_some_and(|f| f.is_dir());
                        if ui.add_enabled(any, egui::Button::new("Autosave…")).clicked() {
                            self.import(ui.ctx(), true);
                        }
                    });
                });
                let any = !self.recording.samples.is_empty() && self.diagram.file.is_none();
                if ui.add_enabled(any, egui::Button::new("Reset")).clicked() {
                    if self.unsaved() {
                        self.ask = Some(Discard::Reset);
                    } else {
                        self.reset();
                    }
                }
                let recording = self.shown().0;
                let count = recording.samples.len();
                let text = match &self.diagram.file {
                    Some(file) => format!("File {}: {count} values", file.name),
                    None => format!("{count} values in {}", format_time(recording.duration())),
                };
                ui.add(egui::Label::new(text).truncate());
            });
        });
    }

    fn show_export_menu(&mut self, ui: &mut egui::Ui) {
        let any = !self.shown().0.samples.is_empty();
        if ui.add_enabled(any, egui::Button::new("Everything as CSV…")).clicked() {
            self.export_csv(ui.ctx(), None);
        }
        let selection = self.diagram.selection;
        let selected = any && selection.is_some();
        if ui.add_enabled(selected, egui::Button::new("Selection as CSV…")).clicked() {
            self.export_csv(ui.ctx(), selection);
        }
        if ui.add_enabled(any, egui::Button::new("Diagram as picture…")).clicked() {
            self.export_picture(ui.ctx());
        }
        ui.separator();
        ui.checkbox(&mut self.decimal_comma, "Decimal comma")
            .on_hover_text("Write 3,05 instead of 3.05, for example for German Excel");
    }

    fn export_csv(&mut self, ctx: &egui::Context, span: Option<(f64, f64)>) {
        let (recording, references) = self.shown();
        let recording = match span {
            Some((from, to)) => recording.part(from, to),
            None => recording.clone(),
        };
        let references = references.clone();
        let decimal_comma = self.decimal_comma;
        let everything = (span.is_none() && self.diagram.file.is_none())
            .then_some((self.generation, recording.duration()));
        self.start_task(ctx, move || {
            let kind = if span.is_some() { "selection_" } else { "" };
            let outcome = save_as(file_name(kind, "csv"), "csv", |out| {
                recording.write_csv(out, &references, decimal_comma).map_err(|e| e.to_string())
            });
            match (outcome, everything) {
                (Outcome::Saved(path), Some((generation, until))) => {
                    Outcome::SavedAll(path, generation, until)
                }
                (outcome, _) => outcome,
            }
        });
    }

    fn import(&mut self, ctx: &egui::Context, autosave: bool) {
        let folder = self.autosave_folder.clone().filter(|_| autosave);
        self.start_task(ctx, move || {
            open_csv(folder, |name, file| {
                let (recording, references) = Recording::read_csv(file)?;
                Ok(Outcome::OpenedRecording(name, recording, references))
            })
        });
    }

    fn export_picture(&mut self, ctx: &egui::Context) {
        let Some(area) = self.diagram.area else { return };
        let area = area.expand(6.0) * ctx.pixels_per_point();
        let (tx, rx) = std::sync::mpsc::channel();
        ctx.request_screenshot(move |image| {
            let _ = tx.send(image);
        });
        self.start_task(ctx, move || match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(image) => save_as(file_name("", "png"), "png", |out| write_png(out, &image, area)),
            Err(_) => Outcome::Failed("no picture from the window".into()),
        });
    }
}

/// A dot on the curve, and a box with its values that stays inside the diagram.
fn draw_cursor(ui: &egui::Ui, area: Rect, dot: egui::Pos2, color: Color32, text: String) {
    let visuals = ui.visuals();
    let painter = ui.painter_at(area);
    painter.circle(dot, 5.0, color, egui::Stroke::new(2.0, visuals.strong_text_color()));
    let font = egui::FontId::proportional(13.0);
    let text = painter.layout_no_wrap(text, font, visuals.strong_text_color());
    let size = text.size() + Vec2::splat(12.0);
    let gap = 12.0;
    let left =
        if dot.x + gap + size.x <= area.right() { dot.x + gap } else { dot.x - gap - size.x };
    let top = if dot.y - gap - size.y >= area.top() { dot.y - gap - size.y } else { dot.y + gap };
    let frame = Rect::from_min_size(egui::pos2(left, top), size);
    painter.rect(frame, 4.0, visuals.window_fill, visuals.window_stroke, egui::StrokeKind::Inside);
    painter.galley(frame.min + Vec2::splat(6.0), text, visuals.strong_text_color());
}

/// Write the part of the image inside `area`, given in pixels.
pub(super) fn write_png(
    out: &mut dyn std::io::Write,
    image: &Arc<ColorImage>,
    area: Rect,
) -> Result<(), String> {
    let [width, height] = image.resolution();
    let limit = |v: f32, max: usize| (v.round().max(0.0) as usize).min(max);
    let (left, right) = (limit(area.left(), width), limit(area.right(), width));
    let (top, bottom) = (limit(area.top(), height), limit(area.bottom(), height));
    if left >= right || top >= bottom {
        return Err("the diagram is not visible".into());
    }
    let data: Vec<u8> = image
        .pixels()
        .chunks(width)
        .take(bottom)
        .skip(top)
        .flat_map(|row| &row[left..right])
        .flat_map(|p| [p.r(), p.g(), p.b()])
        .collect();
    let mut encoder = png::Encoder::new(out, (right - left) as u32, (bottom - top) as u32);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&data).map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())
}

pub(super) fn format_time(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Grid lines at round times.
fn time_grid(input: GridInput) -> Vec<GridMark> {
    let (from, to) = input.bounds;
    let step = [1, 2, 5, 10, 20, 30, 60, 120, 300, 600, 1200, 1800, 3600, 7200, 14400, 43200]
        .into_iter()
        .map(f64::from)
        .find(|step| (to - from) / step <= 8.0)
        .unwrap_or_else(|| ((to - from) / 8.0 / 86400.0).ceil() * 86400.0);
    let first = (from / step).ceil() as i64;
    let last = (to / step).floor() as i64;
    (first..=last).map(|i| GridMark { value: i as f64 * step, step_size: step }).collect()
}
