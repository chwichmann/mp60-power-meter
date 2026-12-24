use super::*;
use chrono::TimeDelta;
use eframe::egui::{Event as Input, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2};

struct Window {
    ctx: egui::Context,
    app: App,
    events: Sender<Event>,
    selected: Receiver<u16>,
    start: Instant,
    time: f64,
}

impl Window {
    fn new(folder: Option<PathBuf>) -> Self {
        let ctx = egui::Context::default();
        let (events, rx) = channel();
        let (select, selected) = channel();
        let app = App::with(&ctx, rx, select, folder);
        let mut w = Self { ctx, app, events, selected, start: Instant::now(), time: 0.0 };
        w.send(Event::Connected { description: "MP-60".into(), wavelengths: vec![1310, 1550] });
        w
    }

    fn send(&mut self, event: Event) {
        self.events.send(event).unwrap();
        self.app.update(&self.ctx);
    }

    fn reading(&mut self, t: f64, dbm: f64, wavelength: u16) {
        let reading = Reading { dbm, wavelength, tone_hz: 0, range: Range::Ok };
        let clock = Local::now().naive_local() + TimeDelta::milliseconds((t * 1000.0) as i64);
        self.send(Event::Reading { reading, at: self.start + Duration::from_secs_f64(t), clock });
    }

    fn frame(&mut self, events: Vec<Input>) {
        self.time += 0.1;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, DEFAULT_SIZE)),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let mut output = self.ctx.run_ui(input, |ui| self.app.draw(ui));
        output.textures_delta.clear(); // nothing is painted here
    }

    fn button(&mut self, pos: Pos2, button: PointerButton, pressed: bool) {
        let modifiers = Modifiers::default();
        self.frame(vec![
            Input::PointerMoved(pos),
            Input::PointerButton { pos, button, pressed, modifiers },
        ]);
    }

    fn drag(&mut self, from: Pos2, to: Pos2, button: PointerButton) {
        self.frame(vec![Input::PointerMoved(from)]);
        self.button(from, button, true);
        self.frame(vec![Input::PointerMoved(from.lerp(to, 0.5))]);
        self.frame(vec![Input::PointerMoved(to)]);
        self.button(to, button, false);
    }
}

fn with_recording() -> Window {
    let mut w = Window::new(None);
    for i in 0..=100 {
        w.reading(f64::from(i), if (40..60).contains(&i) { -30.0 } else { -10.0 }, 1550);
    }
    w.frame(vec![]);
    w.frame(vec![]);
    w
}

const LEFT: Pos2 = pos2(300.0, 400.0);
const RIGHT: Pos2 = pos2(700.0, 400.0);

#[test]
fn dragging_freezes_and_selects() {
    let mut w = with_recording();
    assert_eq!(w.app.diagram.view, None);
    w.drag(LEFT, RIGHT, PointerButton::Primary);
    let (a, b) = w.app.diagram.selection.unwrap();
    assert!(a > 20.0 && a < 40.0 && b > 65.0 && b < 90.0, "{a} {b}");
    assert_eq!(w.app.diagram.view, Some((0.0, 100.0)));

    let (min, max, average, count) = w.app.statistics().unwrap();
    assert_eq!((min, max), (-30.0, -10.0));
    assert!(average > -13.0 && average < -11.0, "{average}");
    assert_eq!(count, (b.floor() - a.ceil()) as usize + 1);

    // The recording goes on, but the view and the statistics stay.
    w.reading(101.0, 5.0, 1550);
    w.frame(vec![]);
    assert_eq!(w.app.recording.samples.len(), 102);
    assert_eq!(w.app.visible(), (0.0, 100.0));
    assert_eq!(w.app.statistics().unwrap().1, -10.0);

    // Dragging to the left works too, and a click removes the selection.
    w.drag(RIGHT, LEFT, PointerButton::Primary);
    let (c, d) = w.app.diagram.selection.unwrap();
    assert!((a - c).abs() < 1.0 && (b - d).abs() < 1.0);
    w.time += 1.0;
    w.button(LEFT, PointerButton::Primary, true);
    w.button(LEFT, PointerButton::Primary, false);
    assert_eq!(w.app.diagram.selection, None);
    w.app.diagram.live();
    assert_eq!(w.app.visible(), (0.0, 101.0));
}

#[test]
fn cursor_follows_the_pointer() {
    let mut w = with_recording();
    assert_eq!(w.app.diagram.cursor, None);
    let mut last = 0.0;
    for x in [200.0, 400.0, 600.0, 890.0] {
        w.frame(vec![Input::PointerMoved(pos2(x, 400.0))]);
        w.frame(vec![]);
        let t = w.app.diagram.cursor.unwrap();
        assert!(t > last && t.fract() == 0.0, "{t} is the time of a sample");
        last = t;
    }
    w.app.unit = Unit::Relative; // no reference, so there is no curve
    w.frame(vec![]);
    assert_eq!(w.app.diagram.cursor, None);
    w.app.unit = Unit::Dbm;
    w.frame(vec![Input::PointerMoved(pos2(400.0, 20.0))]);
    w.frame(vec![]);
    assert_eq!(w.app.diagram.cursor, None);
}

#[test]
fn wheel_zooms_and_right_button_moves() {
    let mut w = with_recording();
    w.frame(vec![Input::PointerMoved(pos2(500.0, 400.0))]);
    let wheel = |y| Input::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        source: egui::MouseWheelSource::Wheel,
        delta: egui::vec2(0.0, y),
        phase: egui::TouchPhase::Move,
        modifiers: Modifiers::default(),
    };
    w.frame(vec![wheel(200.0)]);
    for _ in 0..20 {
        w.frame(vec![]);
    }
    let (a, b) = w.app.diagram.view.unwrap();
    assert!(a > 5.0 && b < 95.0 && b - a > 5.0, "{a} {b}");
    w.drag(LEFT, RIGHT, PointerButton::Secondary);
    let (c, d) = w.app.diagram.view.unwrap();
    assert!(c < a - 1.0 && ((d - c) - (b - a)).abs() < 1e-6, "{c} {d}");
    assert_eq!(w.app.diagram.selection, None);
    w.frame(vec![wheel(-5000.0)]);
    for _ in 0..40 {
        w.frame(vec![]);
    }
    assert_eq!(w.app.diagram.view, Some((0.0, 100.0)));
}

#[test]
fn maximum_is_held_per_wavelength() {
    let mut w = Window::new(None);
    w.app.max_hold = true;
    for (dbm, wavelength, held) in
        [(-20.0, 1550, -20.0), (-5.0, 1550, -5.0), (-9.0, 1550, -5.0), (-9.0, 1310, -9.0)]
    {
        w.reading(0.0, dbm, wavelength);
        assert_eq!(w.app.held.unwrap().dbm, held);
    }
    assert_eq!(w.app.recording.samples.len(), 4);
    w.app.reset();
    assert!(w.app.held.is_none() && w.app.recording.samples.is_empty());
}

#[test]
fn alarm_marks_once() {
    let mut w = Window::new(None);
    (w.app.alarm, w.app.alarm_limit) = (true, -20.0);
    for (i, dbm) in [-10.0, -20.1, -19.9, -20.1, -19.0, -30.0].into_iter().enumerate() {
        w.reading(i as f64, dbm, 1550);
    }
    let marks = [(1, "alarm"), (4, "alarm end"), (5, "alarm")];
    assert_eq!(w.app.recording.marks, marks.map(|(i, m)| (i, m.to_owned())));
}

#[test]
fn slow_recording_keeps_the_rest_before_a_gap() {
    let mut w = Window::new(None);
    w.app.interval = 1;
    for i in 0..=15 {
        w.reading(f64::from(i) / 10.0, -10.0, 1550);
    }
    assert_eq!(w.app.recording.samples.len(), 1);
    w.send(Event::Disconnected("unplugged".into()));
    assert_eq!(w.app.recording.samples.len(), 2);
    w.app.interval = 0;
    w.reading(9.0, -10.0, 1550);
    assert!(w.app.recording.samples[2].after_gap);
}

#[test]
fn imported_file_does_not_touch_the_recording() {
    let mut w = with_recording();
    let part = w.app.recording.part(40.0, 45.0);
    let (tx, rx) = channel();
    w.app.task = Some(rx);
    tx.send(Outcome::OpenedRecording("a.csv".into(), part, References::new())).unwrap();
    w.reading(101.0, 0.0, 1550);
    w.frame(vec![]);
    assert_eq!(w.app.statistics().unwrap(), (-30.0, -30.0, -30.0, 6));
    assert_eq!(w.app.recording.samples.len(), 102);
    w.app.diagram.live();
    assert_eq!(w.app.statistics().unwrap().3, 102);
}

#[test]
fn loss_protocol() {
    let folder = std::env::temp_dir().join(format!("mp60-loss-{}", std::process::id()));
    let mut w = Window::new(Some(folder.clone()));
    w.app.page = Page::Loss;
    w.app.port = "P-09".into();
    w.app.protocol.fields[0] = "Test".into();
    w.reading(0.0, -3.0, 1310);
    w.send(Event::Button); // not nulled yet
    assert!(w.app.protocol.measurements.is_empty() && w.app.message.starts_with("Not saved"));
    w.app.set_reference();
    w.reading(1.0, -3.4, 1310);
    w.send(Event::Button);
    w.app.port_step = 2;
    w.send(Event::Button);
    w.reading(2.0, -3.4, 1550); // other wavelength, needs its own reference
    w.send(Event::Button);
    w.frame(vec![]);
    let ports: Vec<_> = w.app.protocol.measurements.iter().map(|m| m.port.as_str()).collect();
    assert_eq!(ports, ["P-09", "P-10"]);
    assert_eq!(w.app.port, "P-12");
    assert!((w.app.protocol.measurements[0].loss() - 0.4).abs() < 1e-9);

    // Nulling again in between only affects later measurements.
    w.reading(3.0, -3.5, 1310);
    w.app.set_reference();
    w.reading(4.0, -3.7, 1310);
    w.send(Event::Button);
    let losses = w.app.protocol.measurements.iter().map(|m| (m.loss() * 10.0).round());
    assert_eq!(losses.collect::<Vec<_>>(), [4.0, 4.0, 2.0]);

    // The button marks the recording only on the other page.
    assert!(w.app.recording.marks.is_empty());

    let files: Vec<_> = std::fs::read_dir(folder.join("protocols")).unwrap().collect();
    assert_eq!(files.len(), 1);
    let stored = File::open(files[0].as_ref().unwrap().path()).unwrap();
    let stored = Protocol::read_csv(stored).unwrap();
    assert_eq!((stored.fields[0].as_str(), stored.measurements.len()), ("Test", 3));
    drop(w);
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn both_pages_draw_without_a_meter() {
    let mut w = Window::new(None);
    w.send(Event::Disconnected("No MP-60 found.".into()));
    for page in [Page::Meter, Page::Loss] {
        w.app.page = page;
        for unit in [Unit::Dbm, Unit::Watt, Unit::Relative] {
            w.app.unit = unit;
            w.frame(vec![]);
        }
    }
    assert!(w.selected.try_recv().is_err());
}

#[test]
fn picture_is_cropped() {
    let image = std::sync::Arc::new(egui::ColorImage::filled([20, 10], egui::Color32::RED));
    let area = Rect::from_min_max(pos2(5.0, 2.0), pos2(50.0, 8.0));
    let mut out = Vec::new();
    diagram::write_png(&mut out, &image, area).unwrap();
    let reader = png::Decoder::new(std::io::Cursor::new(out)).read_info().unwrap();
    assert_eq!((reader.info().width, reader.info().height), (15, 6));
}
