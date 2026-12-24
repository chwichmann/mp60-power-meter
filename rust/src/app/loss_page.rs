//! The fiber loss page: null the meter, then save the loss port by port.

use std::path::PathBuf;

use chrono::Local;
use eframe::egui::{self, Align, Layout, RichText, ScrollArea, TextEdit};

use super::{App, Outcome, file_name, open_csv, save_as, write_file};
use crate::loss::{FIELDS, Measurement, Protocol, next_port};
use crate::protocol::Range;

impl App {
    pub(super) fn show_loss_page(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            self.show_wavelength(ui);
            let null = ui.add_enabled(self.reading.is_some(), egui::Button::new("Null"));
            let hint = "Connect the light source to the meter with the reference cable only, \
                        then press this. Repeat it for each wavelength, and \
                        whenever you want a fresh zero. Saved measurements keep theirs.";
            if null.on_hover_text(hint).clicked() {
                self.set_reference();
            }
            ui.weak("Null with the reference cable, then connect the fiber.");
        });
        ui.add_space(6.0);
        ui.columns(2, |columns| {
            for (i, (name, _)) in FIELDS.iter().enumerate() {
                columns[i % 2].horizontal(|ui| {
                    ui.add_sized([90.0, 20.0], egui::Label::new(*name));
                    let field = TextEdit::singleline(&mut self.protocol.fields[i]);
                    ui.add(field.desired_width(f32::INFINITY));
                });
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("Port");
            let port = ui.add(TextEdit::singleline(&mut self.port).desired_width(150.0));
            let entered = port.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let ready = self.ready();
            let save = ui.add_enabled(
                ready.is_ok(),
                egui::Button::new(RichText::new("Save measurement").strong()),
            );
            let save = save.on_hover_text("The button on the meter does the same");
            if save.clicked() || entered {
                self.save_measurement();
            }
            ui.label("then count up by");
            ui.add(egui::DragValue::new(&mut self.port_step).range(-100..=100).speed(0.05));
            if let Err(reason) = ready {
                ui.weak(reason);
            }
        });
        ui.add_space(4.0);

        let row = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
        let height = (ui.available_height() - 2.0 * row).max(40.0);
        ui.allocate_ui(egui::vec2(ui.available_width(), height), |ui| {
            ui.set_min_height(height);
            self.show_table(ui);
        });
        self.show_loss_actions(ui);
        self.show_message(ui);
    }

    fn show_table(&mut self, ui: &mut egui::Ui) {
        let mut delete = None;
        ScrollArea::vertical().auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
            let width = (ui.available_width() / 7.0 - ui.spacing().item_spacing.x).max(40.0);
            let grid = egui::Grid::new("measurements").striped(true).min_col_width(width);
            grid.show(ui, |ui| {
                for title in ["Port", "Wavelength", "Loss", "Power", "Reference", "Time", ""] {
                    ui.strong(title);
                }
                ui.end_row();
                for (i, m) in self.protocol.measurements.iter().enumerate() {
                    ui.label(&m.port);
                    ui.label(format!("{} nm", m.wavelength));
                    let loss = RichText::new(format!("{:.2} dB", m.loss())).strong();
                    match m.range() {
                        Range::Ok => ui.label(loss),
                        Range::Low => ui
                            .label(loss.color(ui.visuals().error_fg_color))
                            .on_hover_text("The power was below the range of the meter"),
                        Range::High => ui
                            .label(loss.color(ui.visuals().error_fg_color))
                            .on_hover_text("The power was above the range of the meter"),
                    };
                    ui.label(format!("{:.2} dBm", m.dbm));
                    ui.label(format!("{:.2} dBm", m.reference));
                    ui.label(m.clock.format("%H:%M:%S").to_string());
                    if ui.small_button("Delete").clicked() {
                        delete = Some(i);
                    }
                    ui.end_row();
                }
            });
        });
        if let Some(i) = delete {
            self.protocol.measurements.remove(i);
            self.store_protocol();
        }
    }

    fn show_loss_actions(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let any = !self.protocol.measurements.is_empty();
            ui.label(format!("{} measurements", self.protocol.measurements.len()));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_enabled_ui(self.task.is_none(), |ui| {
                    ui.menu_button("Export", |ui| {
                        if ui.add_enabled(any, egui::Button::new("Report to print…")).clicked() {
                            self.export_protocol(ui.ctx(), true);
                        }
                        if ui.add_enabled(any, egui::Button::new("CSV…")).clicked() {
                            self.export_protocol(ui.ctx(), false);
                        }
                        ui.separator();
                        ui.checkbox(&mut self.decimal_comma, "Decimal comma")
                            .on_hover_text("For CSV files opened in German Excel, for example");
                    });
                    ui.menu_button("Open", |ui| {
                        if ui.button("Exported CSV…").clicked() {
                            self.open_protocol(ui.ctx(), None);
                        }
                        let folder = self.protocol_folder().filter(|f| f.is_dir());
                        if ui
                            .add_enabled(folder.is_some(), egui::Button::new("Autosave…"))
                            .clicked()
                        {
                            self.open_protocol(ui.ctx(), folder);
                        }
                    });
                });
                let hint = "Start an empty list. The names stay, and the old list can still be \
                            opened under Open, Autosave.";
                let new = ui.add_enabled(any, egui::Button::new("New protocol"));
                if new.on_hover_text(hint).clicked() {
                    self.protocol.measurements.clear();
                    self.protocol_file = None;
                }
            });
        });
    }

    /// Whether a measurement can be saved now, or why not.
    fn ready(&self) -> Result<Measurement, &'static str> {
        let reading = self.reading.ok_or("no reading from the meter")?;
        let reference = self.references.get(&reading.wavelength);
        let reference = *reference.ok_or("null the meter for this wavelength first")?;
        if self.port.trim().is_empty() {
            return Err("enter a port");
        }
        let now = Local::now().naive_local();
        let nulled = self.nulled_at.get(&reading.wavelength).copied().unwrap_or(now);
        Ok(Measurement::new(&self.port, &reading, (reference, nulled), &self.meter, now))
    }

    pub(super) fn save_measurement(&mut self) {
        match self.ready() {
            Ok(measurement) => {
                self.message = format!(
                    "Saved port {}: {:.2} dB at {} nm",
                    measurement.port,
                    measurement.loss(),
                    measurement.wavelength
                );
                self.protocol.measurements.push(measurement);
                self.port = next_port(&self.port, self.port_step);
                self.store_protocol();
            }
            Err(reason) => self.message = format!("Not saved: {reason}"),
        }
    }

    fn protocol_folder(&self) -> Option<PathBuf> {
        Some(self.autosave_folder.as_ref()?.join("protocols"))
    }

    /// Keep a copy on disk after every change.
    fn store_protocol(&mut self) {
        let Some(folder) = self.protocol_folder() else { return };
        let path = self
            .protocol_file
            .get_or_insert_with(|| folder.join(file_name("loss_", "csv")))
            .clone();
        // Write a second file first, so that the old one survives a power cut.
        let new = path.with_extension("tmp");
        let result = std::fs::create_dir_all(&folder)
            .map_err(|e| e.to_string())
            .and_then(|()| {
                write_file(&new, |out| {
                    self.protocol.write_csv(out, false).map_err(|e| e.to_string())
                })
            })
            .and_then(|()| std::fs::rename(&new, &path).map_err(|e| e.to_string()));
        if let Err(e) = result {
            self.message = format!("Autosave of the protocol does not work: {e}");
        }
    }

    fn export_protocol(&mut self, ctx: &egui::Context, report: bool) {
        let protocol = self.protocol.clone();
        let decimal_comma = self.decimal_comma;
        self.start_task(ctx, move || {
            if report {
                save_as(file_name("loss_", "html"), "html", |out| {
                    out.write_all(protocol.html().as_bytes()).map_err(|e| e.to_string())
                })
            } else {
                save_as(file_name("loss_", "csv"), "csv", |out| {
                    protocol.write_csv(out, decimal_comma).map_err(|e| e.to_string())
                })
            }
        });
    }

    fn open_protocol(&mut self, ctx: &egui::Context, folder: Option<PathBuf>) {
        self.start_task(ctx, move || {
            open_csv(folder, |_, file| Ok(Outcome::OpenedProtocol(Protocol::read_csv(file)?)))
        });
    }
}
