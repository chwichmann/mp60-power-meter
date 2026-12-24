//! Writes the running recording to disk, so that a crash or power cut loses little.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crate::recording::{CsvWriter, References, Sample};

const PREFIX: &str = "mp60_autosave_";
const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);
const WRITE_EVERY: Duration = Duration::from_secs(2);

pub enum Entry {
    Sample(Sample),
    /// Belongs to the last sample.
    Mark(String),
    Reference(u16, f64),
    /// Continue in a new file.
    Reset,
}

pub struct Autosave {
    entries: Option<Sender<Entry>>,
    pub errors: Receiver<String>,
    thread: Option<JoinHandle<()>>,
}

/// Folder for autosaves, private to the user.
pub fn folder() -> Option<PathBuf> {
    let var = |name| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else {
        var("XDG_DATA_HOME").or_else(|| Some(var("HOME")?.join(".local/share")))
    };
    Some(base?.join("mp60-power-meter"))
}

impl Autosave {
    pub fn start(folder: PathBuf) -> Self {
        let (entries, entry_rx) = channel();
        let (error_tx, errors) = channel();
        let thread = thread::spawn(move || {
            delete_old(&folder);
            if let Err(e) = run(&folder, &entry_rx) {
                let _ = error_tx.send(e.to_string());
            }
        });
        Self { entries: Some(entries), errors, thread: Some(thread) }
    }

    pub fn send(&self, entry: Entry) {
        if let Some(entries) = &self.entries {
            let _ = entries.send(entry); // a failure was already reported in `errors`
        }
    }
}

impl Drop for Autosave {
    fn drop(&mut self) {
        self.entries = None; // ends the thread after it has written everything
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn delete_old(folder: &Path) {
    let now = SystemTime::now();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let ours = name.to_str().is_some_and(|n| n.starts_with(PREFIX) && n.ends_with(".csv"));
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|m| now.duration_since(m).is_ok_and(|age| age > KEEP));
        if ours && old {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// A new file, readable only by the user on Linux.
fn create(folder: &Path, first: &Sample) -> io::Result<File> {
    fs::create_dir_all(folder)?;
    let name = format!("{PREFIX}{}", first.clock.format("%Y-%m-%d_%H%M%S"));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut result = options.open(folder.join(format!("{name}.csv")));
    for i in 2..100 {
        match &result {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                result = options.open(folder.join(format!("{name}_{i}.csv")));
            }
            _ => break,
        }
    }
    result
}

fn run(folder: &Path, entries: &Receiver<Entry>) -> Result<(), csv::Error> {
    let mut references = References::new();
    let mut csv: Option<CsvWriter<BufWriter<File>>> = None;
    // The last sample waits for the next one, because marks for it may still come.
    let mut waiting: Option<(Sample, Vec<String>)> = None;
    let mut written = Instant::now();
    loop {
        let entry = match entries.recv_timeout(WRITE_EVERY) {
            Ok(entry) => Some(entry),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => {
                return write(folder, &mut csv, &mut waiting, &references, true);
            }
        };
        match entry {
            Some(Entry::Sample(sample)) => {
                write(folder, &mut csv, &mut waiting, &references, false)?;
                waiting = Some((sample, Vec::new()));
            }
            Some(Entry::Mark(note)) => {
                if let Some((_, notes)) = &mut waiting {
                    notes.push(note);
                }
            }
            Some(Entry::Reference(wavelength, dbm)) => {
                references.insert(wavelength, dbm);
            }
            Some(Entry::Reset) => {
                write(folder, &mut csv, &mut waiting, &references, true)?;
                csv = None;
            }
            None => {}
        }
        if written.elapsed() >= WRITE_EVERY {
            written = Instant::now();
            if let Some(csv) = &mut csv {
                csv.flush()?;
            }
        }
    }
}

fn write(
    folder: &Path,
    csv: &mut Option<CsvWriter<BufWriter<File>>>,
    waiting: &mut Option<(Sample, Vec<String>)>,
    references: &References,
    flush: bool,
) -> Result<(), csv::Error> {
    if let Some((sample, notes)) = waiting.take() {
        let writer = match csv {
            Some(writer) => writer,
            None => {
                let file = BufWriter::new(create(folder, &sample)?);
                csv.insert(CsvWriter::new(file, false)?)
            }
        };
        let notes: Vec<&str> = notes.iter().map(String::as_str).collect();
        writer.write(&sample, references.get(&sample.reading.wavelength), &notes)?;
    }
    if flush && let Some(csv) = csv {
        csv.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{Range, Reading};
    use crate::recording::Recording;
    use chrono::NaiveDate;

    fn sample(t: f64) -> Sample {
        let clock = NaiveDate::from_ymd_opt(2026, 12, 24).unwrap().and_hms_opt(12, 0, 0).unwrap();
        let reading = Reading { dbm: -t, wavelength: 1550, tone_hz: 0, range: Range::Ok };
        Sample { t, clock, reading, after_gap: false }
    }

    #[test]
    fn autosaves_can_be_imported() {
        let folder = std::env::temp_dir().join(format!("mp60-test-{}", std::process::id()));
        let autosave = Autosave::start(folder.clone());
        autosave.send(Entry::Sample(sample(0.0)));
        autosave.send(Entry::Mark("note".into()));
        autosave.send(Entry::Sample(sample(1.0)));
        autosave.send(Entry::Reset);
        autosave.send(Entry::Reference(1550, -3.0));
        autosave.send(Entry::Sample(sample(0.0)));
        assert!(autosave.errors.try_recv().is_err());
        drop(autosave);
        let read =
            |name: &str| Recording::read_csv(File::open(folder.join(name)).unwrap()).unwrap();
        let (first, references) = read("mp60_autosave_2026-12-24_120000.csv");
        assert_eq!(first.samples, [sample(0.0), sample(1.0)]);
        assert_eq!(first.marks, [(0, "note".to_owned())]);
        assert!(references.is_empty());
        let (second, references) = read("mp60_autosave_2026-12-24_120000_2.csv");
        assert_eq!(second.samples, [sample(0.0)]);
        assert_eq!(references[&1550], -3.0);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn only_old_autosaves_are_deleted() {
        let folder = std::env::temp_dir().join(format!("mp60-old-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let old = SystemTime::now() - KEEP - Duration::from_secs(60);
        for (name, time) in [
            ("mp60_autosave_old.csv", old),
            ("mp60_autosave_new.csv", SystemTime::now()),
            ("my_own_file.csv", old),
        ] {
            File::create(folder.join(name)).unwrap().set_modified(time).unwrap();
        }
        delete_old(&folder);
        let mut left: Vec<_> =
            fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["mp60_autosave_new.csv", "my_own_file.csv"]);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn unusable_folder_is_reported() {
        let file = std::env::temp_dir().join(format!("mp60-file-{}", std::process::id()));
        File::create(&file).unwrap();
        let autosave = Autosave::start(file.join("sub"));
        autosave.send(Entry::Sample(sample(0.0)));
        autosave.send(Entry::Sample(sample(1.0)));
        assert!(autosave.errors.recv_timeout(Duration::from_secs(5)).is_ok());
        fs::remove_file(&file).unwrap();
    }
}
