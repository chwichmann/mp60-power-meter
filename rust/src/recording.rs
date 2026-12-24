//! Measured values over time, their statistics, and the CSV format.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::ops::Range as Indices;
use std::time::{Duration, Instant};

use chrono::NaiveDateTime;

use crate::protocol::{Range, Reading, dbm_to_mw, mw_to_dbm, range};

/// Reference power in dBm for each wavelength.
pub type References = BTreeMap<u16, f64>;

const COLUMNS: [&str; 11] = [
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
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    /// Seconds since the first sample.
    pub t: f64,
    /// Local time.
    pub clock: NaiveDateTime,
    pub reading: Reading,
    /// The connection was interrupted before this sample.
    pub after_gap: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recording {
    pub samples: Vec<Sample>,
    /// Sample index and note, in order.
    pub marks: Vec<(usize, String)>,
}

/// Part of the curve to draw as one connected line; values are (seconds, dBm).
#[derive(Debug, PartialEq)]
pub struct Segment {
    pub wavelength: u16,
    pub points: Vec<(f64, f64)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Group {
    count: usize,
    min: f64,
    max: f64,
    sum_mw: f64,
}

/// Statistics of a time span, kept per wavelength because references are too.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stats(BTreeMap<u16, Group>);

impl Stats {
    pub fn count(&self) -> usize {
        self.0.values().map(|g| g.count).sum()
    }

    /// Minimum, maximum and average in dB above the offset for each wavelength.
    /// The average is that of the power, not of the dB values.
    pub fn summary(&self, offset: impl Fn(u16) -> Option<f64>) -> Option<(f64, f64, f64)> {
        let (mut min, mut max, mut sum) = (f64::MAX, f64::MIN, 0.0);
        for (&wavelength, g) in &self.0 {
            let offset = offset(wavelength)?;
            min = min.min(g.min - offset);
            max = max.max(g.max - offset);
            sum += g.sum_mw / dbm_to_mw(offset);
        }
        let count = self.count();
        (count > 0).then(|| (min, max, mw_to_dbm(sum / count as f64)))
    }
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
        [i.checked_sub(1), Some(i)]
            .into_iter()
            .flatten()
            .filter_map(|i| self.samples.get(i))
            .min_by(|a, b| (a.t - t).abs().total_cmp(&(b.t - t).abs()))
    }

    fn indices(&self, from: f64, to: f64) -> Indices<usize> {
        let start = self.samples.partition_point(|s| s.t < from);
        start..self.samples.partition_point(|s| s.t <= to).max(start)
    }

    pub fn stats(&self, from: f64, to: f64) -> Stats {
        let mut stats = Stats::default();
        for Sample { reading, .. } in &self.samples[self.indices(from, to)] {
            let g = stats.0.entry(reading.wavelength).or_insert(Group {
                count: 0,
                min: f64::MAX,
                max: f64::MIN,
                sum_mw: 0.0,
            });
            g.count += 1;
            g.min = g.min.min(reading.dbm);
            g.max = g.max.max(reading.dbm);
            g.sum_mw += dbm_to_mw(reading.dbm);
        }
        stats
    }

    /// A copy of one time span, starting at 0 seconds.
    pub fn part(&self, from: f64, to: f64) -> Self {
        let indices = self.indices(from, to);
        let mut samples = self.samples[indices.clone()].to_vec();
        if let Some(first) = samples.first_mut() {
            first.after_gap = false;
            let start = first.t;
            samples.iter_mut().for_each(|s| s.t -= start);
        }
        let marks = self
            .marks
            .iter()
            .filter(|(i, _)| indices.contains(i))
            .map(|(i, note)| (i - indices.start, note.clone()))
            .collect();
        Self { samples, marks }
    }

    /// The curve between two times. Each of the `buckets` time slices is reduced to its
    /// lowest and highest value, so short peaks stay visible in long recordings.
    pub fn segments(&self, from: f64, to: f64, buckets: usize) -> Vec<Segment> {
        // One more on each side, so that the line continues to the edge.
        let Indices { start, end } = self.indices(from, to);
        let indices = start.saturating_sub(1)..(end + 1).min(self.samples.len());
        let width = ((to - from) / buckets.max(1) as f64).max(1e-9);
        let mut segments: Vec<Segment> = Vec::new();
        let mut bucket = i64::MAX;
        let mut low = (0.0, 0.0);
        let mut high = (0.0, 0.0);
        let flush = |segments: &mut Vec<Segment>, low: (f64, f64), high: (f64, f64)| {
            if let Some(segment) = segments.last_mut() {
                let (a, b) = if low.0 <= high.0 { (low, high) } else { (high, low) };
                segment.points.push(a);
                if a != b {
                    segment.points.push(b);
                }
            }
        };
        for s in &self.samples[indices] {
            let point = (s.t, s.reading.dbm);
            let index = ((s.t - from) / width).floor() as i64;
            let new_segment =
                s.after_gap || segments.last().is_none_or(|l| l.wavelength != s.reading.wavelength);
            if new_segment || index != bucket {
                flush(&mut segments, low, high);
                if new_segment {
                    segments.push(Segment { wavelength: s.reading.wavelength, points: Vec::new() });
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
        out: impl Write,
        references: &References,
        decimal_comma: bool,
    ) -> Result<(), csv::Error> {
        let mut csv = CsvWriter::new(out, decimal_comma)?;
        let mut marks = self.marks.iter().peekable();
        for (i, sample) in self.samples.iter().enumerate() {
            let mut notes = Vec::new();
            while let Some((_, note)) = marks.next_if(|(at, _)| *at == i) {
                notes.push(note.as_str());
            }
            csv.write(sample, references.get(&sample.reading.wavelength), &notes)?;
        }
        csv.flush()?;
        Ok(())
    }

    /// Read a file written by `write_csv`, with either decimal separator.
    pub fn read_csv(mut input: impl Read) -> Result<(Self, References), String> {
        let mut text = String::new();
        input.read_to_string(&mut text).map_err(|e| format!("This is not a text file: {e}"))?;
        let (mut csv, decimal_comma) = csv_reader(&text, &COLUMNS)?;
        let mut recording = Self::default();
        let mut references = References::new();
        let mut rows = csv.records().peekable();
        let mut line = 1;
        while let Some(row) = rows.next() {
            line += 1;
            let parsed = row
                .map_err(|e| e.to_string())
                .and_then(|row| parse_row(&row, decimal_comma))
                .and_then(|row| match recording.samples.last() {
                    Some(last) if row.0.t < last.t => Err("the time goes backwards".into()),
                    _ => Ok(row),
                });
            let (sample, reference, note) = match parsed {
                Ok(row) => row,
                // An autosave can end in the middle of a row after a power cut.
                Err(_) if rows.peek().is_none() && !recording.samples.is_empty() => break,
                Err(e) => return Err(format!("Row {line}: {e}")),
            };
            if let Some(reference) = reference {
                references.insert(sample.reading.wavelength, reference);
            }
            recording.samples.push(sample);
            if !note.is_empty() {
                recording.mark(&note);
            }
        }
        if recording.samples.is_empty() {
            return Err("The file contains no values.".into());
        }
        Ok((recording, references))
    }
}

/// Checks the columns and detects the separators. The flag is true for decimal commas.
pub fn csv_reader<'a>(
    text: &'a str,
    columns: &[&str],
) -> Result<(csv::Reader<&'a [u8]>, bool), String> {
    let text = text.trim_start_matches('\u{feff}');
    let decimal_comma = text.lines().next().unwrap_or_default().contains(';');
    let delimiter = if decimal_comma { b';' } else { b',' };
    let mut csv = csv::ReaderBuilder::new().delimiter(delimiter).from_reader(text.as_bytes());
    if csv.headers().map_err(|e| e.to_string())? != columns {
        return Err("This is not a file of this kind exported by this program.".into());
    }
    Ok((csv, decimal_comma))
}

fn parse_row(
    row: &csv::StringRecord,
    decimal_comma: bool,
) -> Result<(Sample, Option<f64>, String), String> {
    let text = |i: usize| {
        if decimal_comma { row[i].replace(',', ".") } else { row[i].to_owned() }
    };
    let number = |i: usize| {
        let value = text(i).parse::<f64>().ok().filter(|v| v.is_finite());
        value.ok_or_else(|| format!("\"{}\" is not a valid {}", &row[i], COLUMNS[i]))
    };
    let integer = |i: usize| {
        row[i].parse::<u16>().map_err(|_| format!("\"{}\" is not a valid {}", &row[i], COLUMNS[i]))
    };
    let clock = NaiveDateTime::parse_from_str(&text(0), "%Y-%m-%d %H:%M:%S%.f")
        .map_err(|_| format!("\"{}\" is not a valid time", &row[0]))?;
    let (dbm, wavelength) = (number(3)?, integer(2)?);
    let sample = Sample {
        t: number(1)?,
        clock,
        reading: Reading { dbm, wavelength, tone_hz: integer(7)?, range: range(dbm, wavelength) },
        after_gap: &row[9] == "1",
    };
    let reference = if row[5].is_empty() { None } else { Some(number(5)?) };
    Ok((sample, reference, row[10].to_owned()))
}

pub struct CsvWriter<W: Write> {
    csv: csv::Writer<W>,
    decimal_comma: bool,
}

impl<W: Write> CsvWriter<W> {
    pub fn new(mut out: W, decimal_comma: bool) -> Result<Self, csv::Error> {
        if decimal_comma {
            out.write_all("\u{feff}".as_bytes())?; // tells Excel the file is UTF-8
        }
        let delimiter = if decimal_comma { b';' } else { b',' };
        let mut csv = csv::WriterBuilder::new().delimiter(delimiter).from_writer(out);
        csv.write_record(COLUMNS)?;
        Ok(Self { csv, decimal_comma })
    }

    pub fn write(
        &mut self,
        s: &Sample,
        reference: Option<&f64>,
        notes: &[&str],
    ) -> Result<(), csv::Error> {
        let number = |text: String| if self.decimal_comma { text.replace('.', ",") } else { text };
        let r = &s.reading;
        let notes: Vec<_> = notes.iter().map(|n| if n.is_empty() { "mark" } else { *n }).collect();
        self.csv.write_record([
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
        ])
    }

    pub fn flush(&mut self) -> std::io::Result<()> {
        self.csv.flush()
    }
}

/// Combines readings into one average per interval, for long recordings.
#[derive(Default)]
pub struct Averager {
    sum_mw: f64,
    count: u32,
    begin: Option<Instant>,
    last: Option<(Reading, Instant, NaiveDateTime)>,
}

impl Averager {
    /// Returns a finished average, stamped with the time of its last reading.
    pub fn push(
        &mut self,
        reading: Reading,
        at: Instant,
        clock: NaiveDateTime,
        interval: Duration,
    ) -> Option<(Reading, Instant, NaiveDateTime)> {
        let changed = self.last.is_some_and(|(r, ..)| r.wavelength != reading.wavelength);
        let previous = if changed { self.take() } else { None };
        let begin = *self.begin.get_or_insert(at);
        self.sum_mw += dbm_to_mw(reading.dbm);
        self.count += 1;
        self.last = Some((reading, at, clock));
        if previous.is_none() && at.duration_since(begin) >= interval {
            return self.take();
        }
        previous
    }

    /// The average so far; starts over.
    pub fn take(&mut self) -> Option<(Reading, Instant, NaiveDateTime)> {
        let Self { sum_mw, count, last, .. } = std::mem::take(self);
        let (last, at, clock) = last?;
        let dbm = (mw_to_dbm(sum_mw / f64::from(count)) * 1e4).round() / 1e4;
        Some((Reading { dbm, range: range(dbm, last.wavelength), ..last }, at, clock))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, TimeDelta};

    pub fn recording(values: &[(f64, f64, u16, bool)]) -> Recording {
        let start = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap().and_hms_opt(12, 0, 0).unwrap();
        let samples = values
            .iter()
            .map(|&(t, dbm, wavelength, after_gap)| Sample {
                t,
                clock: start + TimeDelta::milliseconds((t * 1000.0) as i64),
                reading: Reading { dbm, wavelength, tone_hz: 0, range: range(dbm, wavelength) },
                after_gap,
            })
            .collect();
        Recording { samples, marks: Vec::new() }
    }

    fn csv(r: &Recording, references: &References, comma: bool) -> String {
        let mut out = Vec::new();
        r.write_csv(&mut out, references, comma).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn gaps_and_wavelength_changes_split_the_curve() {
        let r = recording(&[
            (0.0, -10.0, 1550, false),
            (1.0, -11.0, 1550, false),
            (5.0, -12.0, 1550, true),
            (6.0, -13.0, 1310, false),
        ]);
        let s = r.segments(0.0, 6.0, 100);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].points, [(0.0, -10.0), (1.0, -11.0)]);
        assert_eq!(s[1].points, [(5.0, -12.0)]);
        assert_eq!((s[2].wavelength, &s[2].points[..]), (1310, &[(6.0, -13.0)][..]));
        // Zoomed in between two values: both neighbours are kept.
        assert_eq!(r.segments(0.4, 0.6, 100)[0].points, [(0.0, -10.0), (1.0, -11.0)]);
    }

    #[test]
    fn long_recordings_are_reduced_but_keep_peaks() {
        let mut values: Vec<_> =
            (0..864_000).map(|i| (f64::from(i) / 10.0, -20.0, 1550, false)).collect();
        values[400_000].1 = -3.0;
        values[700_001].1 = -50.0;
        let r = recording(&values);
        let s = r.segments(0.0, r.duration(), 500);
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
        assert!(r.marks.is_empty() && r.segments(0.0, 1.0, 100).is_empty());
        assert!(r.nearest(1.0).is_none() && r.part(0.0, 1.0).samples.is_empty());
        assert_eq!(r.stats(0.0, 1.0).summary(|_| Some(0.0)), None);
    }

    #[test]
    fn nearest_sample() {
        let r = recording(&[(0.0, -1.0, 1550, false), (1.0, -2.0, 1550, false)]);
        assert_eq!(r.nearest(-5.0).unwrap().t, 0.0);
        assert_eq!(r.nearest(0.6).unwrap().t, 1.0);
        assert_eq!(r.nearest(9.0).unwrap().t, 1.0);
    }

    #[test]
    fn statistics_average_the_power() {
        let r = recording(&[
            (0.0, 9.0, 1550, false),
            (1.0, 0.0, 1550, false),
            (2.0, -10.0, 1550, false),
            (3.0, 9.0, 1550, false),
        ]);
        let stats = r.stats(1.0, 2.0);
        assert_eq!(stats.count(), 2);
        let (min, max, average) = stats.summary(|_| Some(0.0)).unwrap();
        assert_eq!((min, max), (-10.0, 0.0));
        assert!((average - mw_to_dbm(0.55)).abs() < 1e-9); // (1 mW + 0.1 mW) / 2
        let (min, _, relative) = stats.summary(|_| Some(-3.0)).unwrap();
        assert_eq!(min, -7.0);
        assert!((relative - average - 3.0).abs() < 1e-9);
        assert_eq!(stats.summary(|_| None), None);
    }

    #[test]
    fn averages_per_interval() {
        let clock = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap().and_hms_opt(12, 0, 0).unwrap();
        let start = Instant::now();
        let second = Duration::from_secs(1);
        let mut averager = Averager::default();
        let mut push = |tenths: u32, dbm, wavelength| {
            let reading = Reading { dbm, wavelength, tone_hz: 0, range: Range::Ok };
            let at = start + second * tenths / 10;
            averager.push(reading, at, clock, second).map(|(r, at, _)| (r.dbm, r.wavelength, at))
        };
        assert_eq!(push(0, 0.0, 1550), None);
        assert_eq!(push(5, -10.0, 1550), None);
        // (1 + 0.1 + 0.1) mW / 3
        assert_eq!(push(10, -10.0, 1550), Some((-3.9794, 1550, start + second)));
        assert_eq!(push(11, -7.0, 1550), None);
        // A new wavelength ends the average early.
        assert_eq!(push(12, -5.0, 1310), Some((-7.0, 1550, start + second * 11 / 10)));
        assert_eq!(averager.take().unwrap().0.wavelength, 1310);
        assert!(averager.take().is_none());
    }

    #[test]
    fn part_starts_at_zero_and_keeps_its_marks() {
        let mut r = recording(&[(0.0, -1.0, 1550, false)]);
        r.mark("before");
        r.samples.extend(recording(&[(1.0, -2.0, 1550, true), (2.0, -3.0, 1550, false)]).samples);
        r.mark("inside");
        r.samples.extend(recording(&[(3.0, -4.0, 1550, false)]).samples);
        let part = r.part(0.5, 2.5);
        assert_eq!(part.samples.iter().map(|s| s.t).collect::<Vec<_>>(), [0.0, 1.0]);
        assert!(!part.samples[0].after_gap);
        assert_eq!(part.samples[0].clock, r.samples[1].clock);
        assert_eq!(part.marks, [(1, "inside".to_owned())]);
    }

    #[test]
    fn csv_formats() {
        let mut r = recording(&[(0.0, -10.0, 1550, false), (0.1, 3.05, 1310, true)]);
        r.mark("a; b, c");
        r.mark("");
        let references = References::from([(1550, -9.5)]);
        let plain = csv(&r, &references, false);
        let lines: Vec<_> = plain.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines[1],
            "2026-12-24 12:00:00.000,0.000,1550,-10.0000,100000.000000,-9.5000,-0.5000,0,ok,0,"
        );
        assert!(lines[2].ends_with(",1310,3.0500,2018366.363682,,,0,ok,1,\"a; b, c | mark\""));
        let comma = csv(&r, &references, true);
        assert!(comma.starts_with("\u{feff}time;elapsed_s;"));
        assert!(comma.contains("2026-12-24 12:00:00,100;0,100;1310;3,0500;"));
    }

    #[test]
    fn import_restores_the_export() {
        let mut r = recording(&[
            (0.0, -10.1234, 1550, false),
            (0.1, 12.5, 1310, true),
            (0.2, -70.0, 850, false),
        ]);
        r.mark("a; \"b\", 1,5\nc");
        let references = References::from([(1550, -9.5), (850, 1.25)]);
        for comma in [false, true] {
            let text = csv(&r, &references, comma);
            let (back, refs) = Recording::read_csv(text.as_bytes()).unwrap();
            assert_eq!((&back, &refs), (&r, &references));
            assert_eq!(csv(&back, &refs, comma), text);
        }
    }

    #[test]
    fn import_rejects_other_files() {
        let read = |text: &str| Recording::read_csv(text.as_bytes()).map(|(r, _)| r.samples.len());
        let r = recording(&[(0.0, -1.0, 1550, false), (1.0, -2.0, 1550, false)]);
        let good = csv(&r, &References::new(), false);
        assert_eq!(read(&good), Ok(2));
        assert!(read("").is_err() && read("a,b\n1,2\n").is_err());
        assert!(read(good.lines().next().unwrap()).is_err());
        assert!(read(&good.replace("-1.0000", "abc")).unwrap_err().starts_with("Row 2:"));
        assert!(read(&good.replace("-1.0000", "NaN")).is_err());
        assert!(Recording::read_csv(&[0xff, 0xfe, 0][..]).is_err());
        // Cut off in the last row, as after a power cut.
        assert_eq!(read(&good[..good.len() - 30]), Ok(1));
    }
}
