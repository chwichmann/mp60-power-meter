//! The fiber loss protocol: who measured what, and the loss at each port.

use std::fmt::Write as _;
use std::io::{Read, Write};

use chrono::NaiveDateTime;

use crate::protocol::{Range, Reading, range};
use crate::recording::csv_reader;

/// Name in the window and the report, and column in the CSV file.
pub const FIELDS: [(&str, &str); 6] = [
    ("Project", "project"),
    ("Customer", "customer"),
    ("A-End", "a_end"),
    ("Z-End", "z_end"),
    ("Technician A", "technician_a"),
    ("Technician Z", "technician_z"),
];

const COLUMNS: [&str; 15] = [
    FIELDS[0].1,
    FIELDS[1].1,
    FIELDS[2].1,
    FIELDS[3].1,
    FIELDS[4].1,
    FIELDS[5].1,
    "meter",
    "port",
    "time",
    "wavelength_nm",
    "reference_dbm",
    "power_dbm",
    "loss_db",
    "range",
    "reference_time",
];

const TIME: &str = "%Y-%m-%d %H:%M:%S";

#[derive(Clone, Debug, PartialEq)]
pub struct Measurement {
    pub port: String,
    pub clock: NaiveDateTime,
    pub wavelength: u16,
    pub reference: f64,
    /// When the meter was nulled.
    pub nulled: NaiveDateTime,
    pub dbm: f64,
    /// Model and serial number.
    pub meter: String,
}

impl Measurement {
    pub fn new(
        port: &str,
        r: &Reading,
        (reference, nulled): (f64, NaiveDateTime),
        meter: &str,
        clock: NaiveDateTime,
    ) -> Self {
        Self {
            port: port.trim().to_owned(),
            clock,
            wavelength: r.wavelength,
            reference,
            nulled,
            dbm: r.dbm,
            meter: meter.to_owned(),
        }
    }

    pub fn loss(&self) -> f64 {
        self.reference - self.dbm
    }

    pub fn range(&self) -> Range {
        range(self.dbm, self.wavelength)
    }

    fn range_text(&self) -> &'static str {
        match self.range() {
            Range::Ok => "ok",
            Range::Low => "low",
            Range::High => "high",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Protocol {
    /// In the order of `FIELDS`.
    pub fields: [String; 6],
    pub measurements: Vec<Measurement>,
}

impl Protocol {
    pub fn write_csv(&self, mut out: impl Write, decimal_comma: bool) -> Result<(), csv::Error> {
        if decimal_comma {
            out.write_all("\u{feff}".as_bytes())?;
        }
        let delimiter = if decimal_comma { b';' } else { b',' };
        let number = |value: f64| {
            let text = format!("{value:.4}");
            if decimal_comma { text.replace('.', ",") } else { text }
        };
        let mut csv = csv::WriterBuilder::new().delimiter(delimiter).from_writer(out);
        csv.write_record(COLUMNS)?;
        for m in &self.measurements {
            let rest = [
                m.meter.clone(),
                m.port.clone(),
                m.clock.format(TIME).to_string(),
                m.wavelength.to_string(),
                number(m.reference),
                number(m.dbm),
                number(m.loss()),
                m.range_text().to_owned(),
                m.nulled.format(TIME).to_string(),
            ];
            csv.write_record(self.fields.iter().chain(&rest))?;
        }
        csv.flush()?;
        Ok(())
    }

    pub fn read_csv(mut input: impl Read) -> Result<Self, String> {
        let mut text = String::new();
        input.read_to_string(&mut text).map_err(|e| format!("This is not a text file: {e}"))?;
        let (mut csv, decimal_comma) = csv_reader(&text, &COLUMNS)?;
        let mut protocol = Self::default();
        for (i, row) in csv.records().enumerate() {
            let row = row.map_err(|e| e.to_string())?;
            let bad = |column: usize| {
                format!("Row {}: \"{}\" is not a valid {}", i + 2, &row[column], COLUMNS[column])
            };
            let number = |column: usize| {
                let text =
                    if decimal_comma { row[column].replace(',', ".") } else { row[column].into() };
                text.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| bad(column))
            };
            let time = |column: usize| {
                NaiveDateTime::parse_from_str(&row[column], TIME).map_err(|_| bad(column))
            };
            protocol.fields = std::array::from_fn(|i| row[i].to_owned());
            protocol.measurements.push(Measurement {
                meter: row[6].to_owned(),
                port: row[7].to_owned(),
                clock: time(8)?,
                nulled: time(14)?,
                wavelength: row[9].parse().map_err(|_| bad(9))?,
                reference: number(10)?,
                dbm: number(11)?,
            });
        }
        if protocol.measurements.is_empty() {
            return Err("The file contains no measurements.".into());
        }
        Ok(protocol)
    }

    /// A page to print, or to save as PDF from the browser.
    pub fn html(&self) -> String {
        let mut meters: Vec<&str> = self.measurements.iter().map(|m| m.meter.as_str()).collect();
        meters.sort_unstable();
        meters.dedup();
        let mut fields = String::new();
        for ((name, _), value) in FIELDS.iter().zip(&self.fields) {
            let _ = write!(fields, "<dt>{name}</dt><dd>{}</dd>", escape(value));
        }
        let mut rows = String::new();
        for m in &self.measurements {
            let warning = match m.range() {
                Range::Ok => "",
                Range::Low => " (power below range)",
                Range::High => " (power above range)",
            };
            let _ = writeln!(
                rows,
                "<tr><td>{}</td><td>{}</td><td><b>{:.2}</b>{warning}</td><td>{:.2}</td>\
                 <td>{:.2}</td><td>{}</td><td>{}</td></tr>",
                escape(&m.port),
                m.wavelength,
                m.loss(),
                m.dbm,
                m.reference,
                m.nulled.format("%m-%d %H:%M"),
                m.clock.format(TIME),
            );
        }
        format!(
            r#"<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><title>Fiber loss protocol</title><style>
body {{ font: 11pt sans-serif; max-width: 50em; margin: 2em auto; padding: 0 1em; }}
dl {{ display: grid; grid-template-columns: auto 1fr auto 1fr; gap: .4em 1em; }}
dt {{ color: #555; }} dd {{ margin: 0; font-weight: bold; overflow-wrap: anywhere; }}
table {{ width: 100%; border-collapse: collapse; margin: 1.5em 0; }}
th, td {{ border-bottom: 1px solid #bbb; padding: .35em .5em; text-align: right; }}
th:first-child, td:first-child {{ text-align: left; }}
thead {{ display: table-header-group; }} tr {{ break-inside: avoid; }}
.sign {{ display: flex; gap: 3em; margin-top: 5em; }}
.sign div {{ flex: 1; border-top: 1px solid; padding-top: .3em; }}
</style></head><body>
<h1>Fiber loss protocol</h1>
<dl>{fields}</dl>
<table><thead><tr><th>Port</th><th>Wavelength (nm)</th><th>Loss (dB)</th><th>Power (dBm)</th>
<th>Reference (dBm)</th><th>Nulled</th><th>Time</th></tr></thead><tbody>
{rows}</tbody></table>
<p>{} measurements. Meter: {}. Loss = reference &minus; power.</p>
<div class="sign"><div>Date, Technician A</div><div>Date, Technician Z</div></div>
</body></html>
"#,
            self.measurements.len(),
            escape(&meters.join("; ")),
        )
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Add `step` to the last number in the name and keep leading zeros: "A1/09" becomes "A1/10".
pub fn next_port(port: &str, step: i64) -> String {
    let Some(end) = port.rfind(|c: char| c.is_ascii_digit()).map(|i| i + 1) else {
        return port.to_owned();
    };
    let start = port[..end]
        .rfind(|c: char| !c.is_ascii_digit())
        .map_or(0, |i| i + port[i..].chars().next().map_or(1, char::len_utf8));
    let digits = &port[start..end];
    match digits.parse::<i64>().ok().and_then(|n| n.checked_add(step)).filter(|n| *n >= 0) {
        Some(n) => {
            format!("{}{n:0width$}{}", &port[..start], &port[end..], width = digits.len())
        }
        None => port.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn protocol() -> Protocol {
        let clock = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap().and_hms_opt(12, 0, 0).unwrap();
        let reading = |dbm| Reading { dbm, wavelength: 1550, tone_hz: 0, range: Range::Ok };
        let m = |port, dbm| {
            Measurement::new(port, &reading(dbm), (-3.0, clock), "MP-60, serial 1", clock)
        };
        Protocol {
            fields: ["Ring; Süd", "A & <B>", "Rack 1", "Rack 2", "Ann", "Zoe"].map(String::from),
            measurements: vec![m("01", -3.35), m("02", -65.0)],
        }
    }

    #[test]
    fn ports_count_up() {
        for (port, step, next) in [
            ("1", 1, "2"),
            ("09", 1, "10"),
            ("P-001", 2, "P-003"),
            ("A1/12", 1, "A1/13"),
            ("99", 1, "100"),
            ("Tür 7 links", 1, "Tür 8 links"),
            ("Größe5", 1, "Größe6"),
            ("10", -1, "09"),
            ("0", -1, "0"),
            ("uplink", 1, "uplink"),
            ("", 1, ""),
            ("99999999999999999999", 1, "99999999999999999999"),
        ] {
            assert_eq!(next_port(port, step), next, "{port}");
        }
    }

    #[test]
    fn csv_round_trip() {
        let p = protocol();
        for comma in [false, true] {
            let mut out = Vec::new();
            p.write_csv(&mut out, comma).unwrap();
            assert_eq!(Protocol::read_csv(&out[..]).unwrap(), p);
            let text = String::from_utf8(out).unwrap();
            assert!(
                text.contains(if comma {
                    ";0,3500;ok;2026-12-24 12:00:00"
                } else {
                    ",0.3500,ok,2026-12-24 12:00:00"
                }),
                "{text}"
            );
        }
        assert!(Protocol::read_csv(&b"time,elapsed_s\n"[..]).is_err());
    }

    #[test]
    fn report_is_escaped_and_complete() {
        let html = protocol().html();
        assert!(html.contains("A &amp; &lt;B&gt;") && !html.contains("<B>"));
        assert!(html.contains("<b>0.35</b></td>"));
        assert!(html.contains("<b>62.00</b> (power below range)"));
        assert!(html.contains("2 measurements. Meter: MP-60, serial 1."));
    }
}
