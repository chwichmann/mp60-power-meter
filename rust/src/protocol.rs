//! Message encoding and decoding. No I/O here; see docs/PROTOCOL.md.

pub const REPORT_SIZE: usize = 8;
pub type Report = [u8; REPORT_SIZE];

pub const GET_READING: u8 = 0x10;
pub const READING_A: u8 = 0x11;
pub const READING_B: u8 = 0x12;
pub const SET_WAVELENGTH: u8 = 0x20;
pub const WAVELENGTH: u8 = 0x21;
pub const WAVELENGTHS_A: u8 = 0x26;
pub const WAVELENGTHS_B: u8 = 0x27;
pub const WAVELENGTHS_C: u8 = 0x28;
pub const BUTTON_PRESS: u8 = 0x31;
pub const GET_FIRMWARE: u8 = 0x70;
pub const FIRMWARE: u8 = 0x71;
pub const DEVICE_TYPE: u8 = 0x72;
pub const SERIAL: u8 = 0x80;
pub const CHALLENGE: u8 = 0x81;
pub const UNLOCK: u8 = 0x82;

/// The only commands this program may send. The meter also accepts commands that
/// overwrite its calibration or serial number, or start its bootloader.
const ALLOWED_COMMANDS: [u8; 9] = [
    GET_READING,
    SET_WAVELENGTH,
    WAVELENGTH,
    WAVELENGTHS_A,
    GET_FIRMWARE,
    DEVICE_TYPE,
    SERIAL,
    CHALLENGE,
    UNLOCK,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Range {
    Ok,
    Low,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub dbm: f64,
    pub wavelength: u16,
    pub tone_hz: u16,
    pub range: Range,
}

/// Build a report, or `None` if the command is not on the allow-list.
pub fn encode(command: u8, payload: &[u8]) -> Option<Report> {
    if !ALLOWED_COMMANDS.contains(&command) || payload.len() >= REPORT_SIZE {
        return None;
    }
    let mut report = [0; REPORT_SIZE];
    report[0] = command;
    report[1..=payload.len()].copy_from_slice(payload);
    Some(report)
}

/// Answer the per-connection handshake.
pub fn unlock_response(challenge: &[u8; 4], serial: &[u8; 7]) -> [u8; 7] {
    let mut out = [0; 7];
    for n in 1..=7 {
        out[7 - n] = challenge[n % 4] ^ serial[n - 1];
    }
    out.swap(0, 6);
    out
}

/// Same display limits as the vendor software.
pub fn range(dbm: f64, wavelength: u16) -> Range {
    let low = if wavelength <= 1100 { -55.0 } else { -60.0 };
    if dbm >= 10.0 {
        Range::High
    } else if dbm < low {
        Range::Low
    } else {
        Range::Ok
    }
}

pub fn decode_reading(a: &Report, b: &Report) -> Reading {
    // Decimal digits are packed two per byte: 54, 06, 26 means 54.0626.
    let digits = i32::from(a[4]) * 10_000 + i32::from(a[5]) * 100 + i32::from(a[6]);
    let magnitude = f64::from(digits) / 10_000.0;
    let dbm = if a[1] == 0 { magnitude } else { -magnitude };
    let wavelength = u16::from_be_bytes([b[2], b[3]]);
    Reading {
        dbm,
        wavelength,
        tone_hz: u16::from(a[7]) * 10,
        range: range(dbm, wavelength),
    }
}

pub fn decode_wavelengths(a: &Report, b: &Report, c: &Report) -> Vec<u16> {
    let data = [&a[2..], &b[1..], &c[1..]].concat();
    data.as_chunks()
        .0
        .iter()
        .take(usize::from(a[1]))
        .map(|w| u16::from_be_bytes(*w))
        .collect()
}

pub fn dbm_to_mw(dbm: f64) -> f64 {
    10f64.powf(dbm / 10.0)
}

/// Unit and factor from mW that give a readable number for this power.
pub fn watt_unit(mw: f64) -> (&'static str, f64) {
    [("mW", 1.0), ("µW", 1e3), ("nW", 1e6)]
        .into_iter()
        .find(|(_, factor)| mw * factor >= 1.0)
        .unwrap_or(("pW", 1e9))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured from a real MP-60.
    const A: Report = [0x11, 0x01, 0xa0, 0x51, 0x36, 0x06, 0x1a, 0x00];
    const B: Report = [0x12, 0x00, 0x06, 0x0e, 0x01, 0x00, 0x00, 0x00];

    #[test]
    fn decodes_captured_reading() {
        let r = decode_reading(&A, &B);
        assert_eq!(
            r,
            Reading {
                dbm: -54.0626,
                wavelength: 1550,
                tone_hz: 0,
                range: Range::Ok
            }
        );
    }

    #[test]
    fn decodes_positive_reading_and_tone() {
        let r = decode_reading(&[0x11, 0, 0, 0, 3, 5, 7, 27], &B);
        assert_eq!((r.dbm, r.tone_hz), (3.0507, 270));
    }

    #[test]
    fn decodes_wavelength_list() {
        let list = decode_wavelengths(
            &[0x26, 0x0a, 0x03, 0x0c, 0x03, 0x34, 0x03, 0x52],
            &[0x27, 0x03, 0xd4, 0x05, 0x14, 0x05, 0x1e, 0x05],
            &[0x28, 0xc8, 0x05, 0xd2, 0x06, 0x0e, 0x06, 0x59],
        );
        assert_eq!(
            list,
            [780, 820, 850, 980, 1300, 1310, 1480, 1490, 1550, 1625]
        );
    }

    #[test]
    fn dangerous_commands_are_blocked() {
        for command in 0..=255u8 {
            assert_eq!(
                encode(command, &[]).is_some(),
                ALLOWED_COMMANDS.contains(&command)
            );
        }
        for command in [0x0a, 0x50, 0x51, 0x5f, 0x61, 0x83, 0x85, 0xaa] {
            assert!(encode(command, &[]).is_none());
        }
    }

    #[test]
    fn handshake() {
        let out = unlock_response(&[0xbf, 0x19, 0x5f, 0xef], &[1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(out, [0x18, 0x59, 0x1c, 0xbb, 0xec, 0x5d, 0xe8]);
    }

    #[test]
    fn range_limits() {
        assert_eq!(range(10.0, 1550), Range::High);
        assert_eq!(range(-60.1, 1550), Range::Low);
        assert_eq!(range(-56.0, 850), Range::Low);
        assert_eq!(range(-56.0, 1310), Range::Ok);
    }

    #[test]
    fn watt_units() {
        assert_eq!(watt_unit(2.0).0, "mW");
        assert_eq!(watt_unit(0.0015).0, "µW");
        assert_eq!(watt_unit(3.9e-6).0, "nW");
        assert_eq!(watt_unit(5e-7).0, "pW");
    }
}
