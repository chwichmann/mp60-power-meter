//! Everything measured since the start or the last reset.

use std::collections::BTreeMap;
use std::io::Write;

use chrono::{DateTime, Local};

use crate::protocol::{Range, Reading, dbm_to_mw};

/// Reference power in dBm for each wavelength.
pub type References = BTreeMap<u16, f64>;

#[derive(Clone, Copy, Debug)]
pub struct Sample {
    /// Seconds since the first sample.
    pub t: f64,
    pub clock: DateTime<Local>,
    pub reading: Reading,
    /// The connection was interrupted before this sample.
    pub after_gap: bool,
}

#[derive(Clone, Default)]
pub struct Recording {
    pub samples: Vec<Sample>,
    /// Sample index and note.
    pub marks: Vec<(usize, String)>,
}

/// Part of the curve to draw as one connected line; values are (seconds, dBm).
#[derive(Debug, PartialEq)]
pub struct Segment {
    pub wavelength: u16,
    pub points: Vec<(f64, f64)>,
}

impl Recording {
    pub fn duration(&self) -> f64 {
        self.samples.last().map_or(0.0, |s| s.t)
    }

    pub fn mark(&mut self, note: &str) {
        if let Some(last) = self.samples.len().checked_sub(1) {
            self.marks.push((last, note.to_owned()));
        }
    }

    pub fn nearest(&self, t: f64) -> Option<&Sample> {
        let i = self.samples.partition_point(|s| s.t < t);
        let candidates = [i.checked_sub(1), Some(i)];
        candidates
            .into_iter()
            .flatten()
            .filter_map(|i| self.samples.get(i))
            .min_by(|a, b| (a.t - t).abs().total_cmp(&(b.t - t).abs()))
    }

    /// The curve from `from` seconds on. Each of the `buckets` time slices is reduced
    /// to its lowest and highest value, so short peaks stay visible in long recordings.
    pub fn segments(&self, from: f64, buckets: usize) -> Vec<Segment> {
        let first = self.samples.partition_point(|s| s.t < from);
        let width = ((self.duration() - from) / buckets.max(1) as f64).max(1e-9);
        let mut segments: Vec<Segment> = Vec::new();
        let mut bucket = usize::MAX;
        let mut low = (0.0, 0.0);
        let mut high = (0.0, 0.0);
        let flush = |segments: &mut Vec<Segment>, low: (f64, f64), high: (f64, f64)| {
            if let Some(segment) = segments.last_mut() {
                let (a, b) = if low.0 <= high.0 {
                    (low, high)
                } else {
                    (high, low)
                };
                segment.points.push(a);
                if a != b {
                    segment.points.push(b);
                }
            }
        };
        for s in &self.samples[first..] {
            let point = (s.t, s.reading.dbm);
            let index = ((s.t - from) / width) as usize;
            let new_segment = s.after_gap
                || segments
                    .last()
                    .is_none_or(|l| l.wavelength != s.reading.wavelength);
            if new_segment || index != bucket {
                flush(&mut segments, low, high);
                if new_segment {
                    segments.push(Segment {
                        wavelength: s.reading.wavelength,
                        points: Vec::new(),
                    });
                }
                bucket = index;
                (low, high) = (point, point);
            } else if point.1 < low.1 {
                low = point;
            } else if point.1 > high.1 {
                high = point;
            }
        }
        flush(&mut segments, low, high);
        segments
    }

    /// `decimal_comma` writes "3,05" and separates columns with ";", as Excel expects
    /// in German and many other languages.
    pub fn write_csv(
        &self,
        mut out: impl Write,
        references: &References,
        decimal_comma: bool,
    ) -> Result<(), csv::Error> {
        if decimal_comma {
            out.write_all("\u{feff}".as_bytes())?; // tells Excel the file is UTF-8
        }
        let delimiter = if decimal_comma { b';' } else { b',' };
        let number = |text: String| {
            if decimal_comma {
                text.replace('.', ",")
            } else {
                text
            }
        };
        let mut csv = csv::WriterBuilder::new()
            .delimiter(delimiter)
            .from_writer(out);
        csv.write_record([
            "time",
            "elapsed_s",
            "wavelength_nm",
            "power_dbm",
            "power_nw",
            "reference_dbm",
            "relative_db",
            "tone_hz",
            "range",
            "after_gap",
            "mark",
        ])?;
        let mut marks = self.marks.iter().peekable();
        for (i, s) in self.samples.iter().enumerate() {
            let r = &s.reading;
            let reference = references.get(&r.wavelength);
            let mut notes = Vec::new();
            while let Some((_, note)) = marks.next_if(|(at, _)| *at == i) {
                notes.push(if note.is_empty() { "mark" } else { note });
            }
            csv.write_record([
                number(s.clock.format("%Y-%m-%d %H:%M:%S%.3f").to_string()),
                number(format!("{:.3}", s.t)),
                r.wavelength.to_string(),
                number(format!("{:.4}", r.dbm)),
                number(format!("{:.6}", dbm_to_mw(r.dbm) * 1e6)),
                reference.map_or(String::new(), |v| number(format!("{v:.4}"))),
                reference.map_or(String::new(), |v| number(format!("{:.4}", r.dbm - v))),
                r.tone_hz.to_string(),
                match r.range {
                    Range::Ok => "ok",
                    Range::Low => "low",
                    Range::High => "high",
                }
                .to_owned(),
                u8::from(s.after_gap).to_string(),
                notes.join(" | "),
            ])?;
        }
        csv.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn recording(values: &[(f64, f64, u16, bool)]) -> Recording {
        let clock = Local.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap();
        let samples = values
            .iter()
            .map(|&(t, dbm, wavelength, after_gap)| Sample {
                t,
                clock,
                reading: Reading {
                    dbm,
                    wavelength,
                    tone_hz: 0,
                    range: Range::Ok,
                },
                after_gap,
            })
            .collect();
        Recording {
            samples,
            marks: Vec::new(),
        }
    }

    #[test]
    fn gaps_and_wavelength_changes_split_the_curve() {
        let r = recording(&[
            (0.0, -10.0, 1550, false),
            (1.0, -11.0, 1550, false),
            (5.0, -12.0, 1550, true),
            (6.0, -13.0, 1310, false),
        ]);
        let s = r.segments(0.0, 100);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].points, [(0.0, -10.0), (1.0, -11.0)]);
        assert_eq!(s[1].points, [(5.0, -12.0)]);
        assert_eq!(
            (s[2].wavelength, &s[2].points[..]),
            (1310, &[(6.0, -13.0)][..])
        );
        assert_eq!(r.segments(4.0, 100).len(), 2);
    }

    #[test]
    fn long_recordings_are_reduced_but_keep_peaks() {
        let mut values: Vec<_> = (0..864_000)
            .map(|i| (f64::from(i) / 10.0, -20.0, 1550, false))
            .collect();
        values[400_000].1 = -3.0;
        values[700_001].1 = -50.0;
        let r = recording(&values);
        let start = std::time::Instant::now();
        let s = r.segments(0.0, 500);
        println!("one day reduced in {:?}", start.elapsed());
        assert_eq!(s.len(), 1);
        assert!(s[0].points.len() <= 1002);
        assert!(s[0].points.contains(&(40_000.0, -3.0)));
        assert!(s[0].points.contains(&(70_000.1, -50.0)));
        assert!(s[0].points.is_sorted_by(|a, b| a.0 < b.0));
    }

    #[test]
    fn empty_recording() {
        let mut r = Recording::default();
        r.mark("ignored");
        assert!(r.marks.is_empty() && r.segments(0.0, 100).is_empty() && r.nearest(1.0).is_none());
    }

    #[test]
    fn nearest_sample() {
        let r = recording(&[(0.0, -1.0, 1550, false), (1.0, -2.0, 1550, false)]);
        assert_eq!(r.nearest(-5.0).unwrap().t, 0.0);
        assert_eq!(r.nearest(0.6).unwrap().t, 1.0);
        assert_eq!(r.nearest(9.0).unwrap().t, 1.0);
    }

    #[test]
    fn csv_formats() {
        let mut r = recording(&[(0.0, -10.0, 1550, false), (0.1, 3.05, 1310, true)]);
        r.mark("a; b, c");
        r.mark("");
        let references = References::from([(1550, -9.5)]);
        let text = |comma| {
            let mut out = Vec::new();
            r.write_csv(&mut out, &references, comma).unwrap();
            String::from_utf8(out).unwrap()
        };
        let plain = text(false);
        let lines: Vec<_> = plain.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines[1],
            "2026-12-24 12:00:00.000,0.000,1550,-10.0000,100000.000000,-9.5000,-0.5000,0,ok,0,"
        );
        assert!(lines[2].ends_with(",1310,3.0500,2018366.363682,,,0,ok,1,\"a; b, c | mark\""));
        let comma = text(true);
        assert!(comma.starts_with("\u{feff}time;elapsed_s;"));
        assert!(comma.contains("2026-12-24 12:00:00,000;0,100;1310;3,0500;"));
        assert!(comma.contains("\"a; b, c | mark\""));
    }
}
