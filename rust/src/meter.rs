//! USB connection to the meter, on its own thread.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use hidapi::{HidApi, HidDevice};

use crate::protocol::{self as p, Reading, Report};

const VENDOR_ID: u16 = 0x03eb;
const PRODUCT_ID: u16 = 0x2013;
const NO_REPLY: &str = "The meter does not answer.";
const LOST: &str = "Lost connection to the meter.";

pub enum Event {
    Connected {
        description: String,
        wavelengths: Vec<u16>,
    },
    Disconnected(String),
    Reading {
        reading: Reading,
        at: Instant,
        clock: DateTime<Local>,
    },
    Button,
}

enum Error {
    NoReply,
    Other(String),
}

impl From<Error> for String {
    fn from(error: Error) -> Self {
        match error {
            Error::NoReply => NO_REPLY.into(),
            Error::Other(text) => text,
        }
    }
}

fn lost(_: hidapi::HidError) -> Error {
    Error::Other(LOST.into())
}

/// The two operations needed from a HID device, so tests can replace it.
pub trait Port {
    fn write(&self, data: &[u8]) -> hidapi::HidResult<usize>;
    fn read(&self, buf: &mut [u8], timeout_ms: i32) -> hidapi::HidResult<usize>;
}

impl Port for HidDevice {
    fn write(&self, data: &[u8]) -> hidapi::HidResult<usize> {
        HidDevice::write(self, data)
    }
    fn read(&self, buf: &mut [u8], timeout_ms: i32) -> hidapi::HidResult<usize> {
        self.read_timeout(buf, timeout_ms)
    }
}

pub struct Meter<P: Port> {
    port: P,
    pub description: String,
    pub wavelengths: Vec<u16>,
    pub button_presses: usize,
}

pub fn open(api: &mut HidApi) -> Result<Meter<HidDevice>, String> {
    api.refresh_devices().map_err(|e| e.to_string())?;
    let info = api
        .device_list()
        .find(|d| d.vendor_id() == VENDOR_ID && d.product_id() == PRODUCT_ID)
        .ok_or("No MP-60 found. Please plug it in.")?;
    let port = info.open_device(api).map_err(|e| {
        if cfg!(target_os = "linux") {
            "No permission to use the meter. Run once in a terminal: sudo ./mp60 --install-udev-rule"
                .to_owned()
        } else {
            format!("The meter could not be opened: {e}")
        }
    })?;
    Ok(Meter::connect(port)?)
}

impl<P: Port> Meter<P> {
    fn connect(port: P) -> Result<Self, Error> {
        let mut m = Self {
            port,
            description: String::new(),
            wavelengths: Vec::new(),
            button_presses: 0,
        };
        let model = match m.ask(p::DEVICE_TYPE, &[], p::DEVICE_TYPE)?[1] {
            1 => "MP-60".to_owned(),
            other => format!("Unknown model {other}"),
        };
        let fw = m.ask(p::GET_FIRMWARE, &[], p::FIRMWARE)?;
        let reply = m.ask(p::SERIAL, &[], p::SERIAL)?;
        let serial: [u8; 7] = std::array::from_fn(|i| reply[i + 1]);
        let reply = m.ask(p::CHALLENGE, &[], p::CHALLENGE)?;
        let challenge: [u8; 4] = std::array::from_fn(|i| reply[i + 1]);
        // Without this the meter ignores requests for readings.
        if m.ask(
            p::UNLOCK,
            &p::unlock_response(&challenge, &serial),
            p::UNLOCK,
        )?[1]
            != 1
        {
            return Err(Error::Other(
                "The meter rejected the connection handshake.".into(),
            ));
        }
        let a = m.ask(p::WAVELENGTHS_A, &[], p::WAVELENGTHS_A)?;
        let b = m.receive(p::WAVELENGTHS_B, 600)?;
        let c = m.receive(p::WAVELENGTHS_C, 600)?;
        m.wavelengths = p::decode_wavelengths(&a, &b, &c);
        let serial: String = serial.iter().map(|b| format!("{b:02X}")).collect();
        m.description = format!("{model}, firmware {}.{:02}, serial {serial}", fw[1], fw[2]);
        Ok(m)
    }

    pub fn read(&mut self) -> Result<Reading, String> {
        // A button press can make the meter drop half of a reading, so ask again.
        for _ in 0..3 {
            let a = self.ask(p::GET_READING, &[], p::READING_A)?;
            match self.receive(p::READING_B, 200) {
                Ok(b) => return Ok(p::decode_reading(&a, &b)),
                Err(Error::NoReply) => {}
                Err(other) => return Err(other.into()),
            }
        }
        Err(NO_REPLY.into())
    }

    pub fn set_wavelength(&mut self, nm: u16) -> Result<(), String> {
        if !self.wavelengths.contains(&nm) {
            return Err(format!("The meter has no setting for {nm} nm."));
        }
        let reply = self.ask(p::SET_WAVELENGTH, &nm.to_be_bytes(), p::WAVELENGTH)?;
        if u16::from_be_bytes([reply[1], reply[2]]) != nm {
            return Err(format!("The meter did not accept {nm} nm."));
        }
        Ok(())
    }

    fn ask(&mut self, command: u8, payload: &[u8], wanted: u8) -> Result<Report, Error> {
        let report = p::encode(command, payload)
            .ok_or_else(|| Error::Other(format!("Command 0x{command:02x} is not allowed.")))?;
        while self.next(1)?.is_some() {} // drop stale answers
        let mut data = [0; p::REPORT_SIZE + 1]; // leading byte: HID report ID 0
        data[1..].copy_from_slice(&report);
        for _ in 0..2 {
            self.port.write(&data).map_err(lost)?;
            match self.receive(wanted, 600) {
                Err(Error::NoReply) => {}
                result => return result,
            }
        }
        Err(Error::NoReply)
    }

    fn receive(&mut self, wanted: u8, timeout_ms: u64) -> Result<Report, Error> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        loop {
            let left = deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as i32;
            if left == 0 {
                return Err(Error::NoReply);
            }
            if let Some(report) = self.next(left)?
                && report[0] == wanted
            {
                return Ok(report);
            }
        }
    }

    fn next(&mut self, timeout_ms: i32) -> Result<Option<Report>, Error> {
        let mut report = [0; p::REPORT_SIZE];
        if self.port.read(&mut report, timeout_ms).map_err(lost)? == 0 {
            return Ok(None);
        }
        if report[0] == p::BUTTON_PRESS {
            self.button_presses += 1;
        }
        Ok(Some(report))
    }
}

/// Start the thread. Send it wavelengths to select; `wake` is called after every event.
pub fn spawn(wake: impl Fn() + Send + 'static) -> (Receiver<Event>, Sender<u16>) {
    let (events, event_rx) = channel();
    let (wavelength_tx, wavelengths) = channel();
    thread::spawn(move || {
        let send = |event| {
            let ok = events.send(event).is_ok();
            wake();
            ok
        };
        let mut api = None;
        loop {
            let error = run(&mut api, &wavelengths, &send);
            // The window is gone when nobody receives any more.
            if !send(Event::Disconnected(error)) {
                return;
            }
            thread::sleep(Duration::from_secs(1));
        }
    });
    (event_rx, wavelength_tx)
}

fn run(
    api: &mut Option<HidApi>,
    wavelengths: &Receiver<u16>,
    send: &dyn Fn(Event) -> bool,
) -> String {
    let inner = || -> Result<(), String> {
        if api.is_none() {
            *api = Some(HidApi::new().map_err(|e| e.to_string())?);
        }
        let Some(api) = api else { return Ok(()) };
        let mut meter = open(api)?;
        while wavelengths.try_recv().is_ok() {} // choices made while disconnected
        send(Event::Connected {
            description: meter.description.clone(),
            wavelengths: meter.wavelengths.clone(),
        });
        let mut presses = meter.button_presses;
        loop {
            if let Some(nm) = wavelengths.try_iter().last() {
                meter.set_wavelength(nm)?;
            }
            let reading = meter.read()?;
            if !send(Event::Reading {
                reading,
                at: Instant::now(),
                clock: Local::now(),
            }) {
                return Ok(());
            }
            while presses < meter.button_presses {
                presses += 1;
                send(Event::Button);
            }
        }
    };
    let mut inner = inner;
    inner().err().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;

    const CHALLENGE: [u8; 4] = [0xbf, 0x19, 0x5f, 0xef];
    const SERIAL: [u8; 7] = [1, 2, 3, 4, 5, 6, 7];

    #[derive(Default)]
    struct Fake {
        queue: RefCell<VecDeque<Report>>,
        unlocked: Cell<bool>,
        wavelength: Cell<u16>,
        drop_second_half: Cell<bool>,
        silent: bool,
    }

    impl Fake {
        fn push(&self, bytes: &[u8]) {
            let mut r = [0; 8];
            r[..bytes.len()].copy_from_slice(bytes);
            self.queue.borrow_mut().push_back(r);
        }
    }

    impl Port for Fake {
        fn write(&self, data: &[u8]) -> hidapi::HidResult<usize> {
            assert_eq!((data.len(), data[0]), (9, 0));
            let body = &data[2..];
            if self.silent {
                return Ok(9);
            }
            match data[1] {
                p::DEVICE_TYPE => self.push(&[0x72, 1]),
                p::GET_FIRMWARE => self.push(&[0x71, 1, 28]),
                p::SERIAL => self.push(&[&[0x80], &SERIAL[..]].concat()),
                p::CHALLENGE => self.push(&[&[0x81], &CHALLENGE[..]].concat()),
                p::UNLOCK => {
                    self.unlocked
                        .set(body == p::unlock_response(&CHALLENGE, &SERIAL));
                    self.push(&[0x82, self.unlocked.get().into()]);
                }
                p::WAVELENGTHS_A => {
                    self.push(&[0x26, 2, 5, 0x1e, 6, 0x0e]);
                    self.push(&[0x27]);
                    self.push(&[0x28]);
                }
                p::SET_WAVELENGTH => {
                    self.wavelength.set(u16::from_be_bytes([body[0], body[1]]));
                    self.push(&[0x21, body[0], body[1]]);
                }
                p::GET_READING if self.unlocked.get() => {
                    let [hi, lo] = self.wavelength.get().to_be_bytes();
                    self.push(&[0x11, 1, 0, 0, 54, 6, 26]);
                    self.push(&[p::BUTTON_PRESS]);
                    if !self.drop_second_half.take() {
                        self.push(&[0x12, 0, hi, lo]);
                    }
                }
                _ => {}
            }
            Ok(9)
        }

        fn read(&self, buf: &mut [u8], timeout_ms: i32) -> hidapi::HidResult<usize> {
            if let Some(r) = self.queue.borrow_mut().pop_front() {
                buf.copy_from_slice(&r);
                return Ok(8);
            }
            thread::sleep(Duration::from_millis(timeout_ms as u64));
            Ok(0)
        }
    }

    fn connect(fake: Fake) -> Result<Meter<Fake>, String> {
        Ok(Meter::connect(fake)?)
    }

    #[test]
    fn session() {
        let mut m = connect(Fake::default()).unwrap();
        assert_eq!(m.description, "MP-60, firmware 1.28, serial 01020304050607");
        assert_eq!(m.wavelengths, [1310, 1550]);
        m.set_wavelength(1310).unwrap();
        assert!(m.set_wavelength(1234).is_err());
        let r = m.read().unwrap();
        assert_eq!((r.dbm, r.wavelength, m.button_presses), (-54.0626, 1310, 1));
    }

    #[test]
    fn reading_interrupted_by_button_is_repeated() {
        let mut m = connect(Fake::default()).unwrap();
        m.port.drop_second_half.set(true);
        assert_eq!(m.read().unwrap().dbm, -54.0626);
        assert_eq!(m.button_presses, 2);
    }

    #[test]
    fn silent_meter_is_an_error() {
        let result = connect(Fake {
            silent: true,
            ..Default::default()
        });
        assert_eq!(result.err().unwrap(), NO_REPLY);
    }

    /// Needs a meter: `cargo test -- --ignored`
    #[test]
    #[ignore]
    fn real_meter() {
        let mut m = open(&mut HidApi::new().unwrap()).unwrap();
        println!("{} {:?}", m.description, m.wavelengths);
        let original = m.read().unwrap().wavelength;
        for nm in [1310, 850, original] {
            m.set_wavelength(nm).unwrap();
            let r = m.read().unwrap();
            println!("{r:?}");
            assert_eq!(r.wavelength, nm);
        }
        let start = Instant::now();
        for _ in 0..50 {
            m.read().unwrap();
        }
        println!(
            "{:.1} readings per second",
            50.0 / start.elapsed().as_secs_f64()
        );
    }
}
