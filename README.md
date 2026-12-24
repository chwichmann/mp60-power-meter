# mp60-power-meter

Unofficial viewer and logger for the JDSU/VIAVI **MP-60** USB optical power meter,
for Windows and Linux. One file, no installation, and VIAVI's software is not needed.

![Window with simulated data](docs/screenshot.png)

- Power in dBm, watt, or dB relative to a reference, with maximum hold and alarm limit
- Diagram of power over time, about 10 values per second, always recording
- Freeze, zoom, and select a time span to see its maximum, minimum and average
- CSV export of everything or only the selection, and import for later analysis
- Fiber loss protocol: null, save port by port, export as CSV or printable report
- Text and diagram grow with the window

> This project is not affiliated with or endorsed by VIAVI Solutions or JDSU. It comes
> without any warranty. Do not rely on it for laser safety. JDSU, VIAVI and FiberChek
> are trademarks of their owners.

## Start

**Windows:** start `mp60.exe`. No driver is needed. The file is not signed, so Windows
may warn about an unknown publisher.

**Linux:** allow access to the meter once, then start the program:

```sh
chmod +x mp60
sudo ./mp60 --install-udev-rule
./mp60
```

## Power meter

- **Wavelength:** select the one of your light source. The meter measures all light
  together and only corrects for the selected wavelength, so a wrong setting gives a
  wrong power.
- **Set reference** makes the current power 0 dB for the selected wavelength. It applies
  to the whole diagram and to exported files.
- **Max hold** keeps the highest value on the display. The recording is not affected.
- **Alarm below** shows the power in red and sets a mark when it falls below the limit.
- **Record** every value, or averages over 1 s, 10 s or 1 min for long measurements.
  Short peaks disappear in averages.
- **Mark** puts a line with your note into the diagram and the CSV file. The button on
  the meter does the same.

A dot on the curve shows the value at the mouse pointer. Drag to **select** a time span,
turn the wheel to **zoom**, and drag with the right button to move. This freezes the
diagram while the recording goes on. **Back to live** follows the recording again. The
average is that of the power in watt, not of the dBm numbers.

**Export** saves everything, only the selection, or a picture of the diagram. **Import**
shows an exported CSV file in the diagram; the recording goes on in the background.
**Decimal comma** writes `3,05` instead of `3.05`, for example for German Excel. Both
kinds can be imported, but not after Excel has saved them in its own format.

## Fiber loss

![Fiber loss protocol with simulated data](docs/loss.png)

1. Select the wavelength, connect the light source with the reference cable only, and
   press **Null**. Do this for each wavelength.
2. Connect the fiber. The display shows its loss.
3. Enter the port and press **Save measurement**, Enter, or the button on the meter. The
   last number in the port then counts up by the chosen step.

You can null again at any time. Every measurement keeps the reference it was taken with.
**Export** writes a CSV file, or a report that you can print or save as PDF from the
browser.

## Autosave

Recordings and loss protocols are saved continuously and can be opened from the Import
and Open menus. They are in `~/.local/share/mp60-power-meter` on Linux and
`%LOCALAPPDATA%\mp60-power-meter` on Windows. Recordings are deleted after 30 days,
protocols never. One day of recording every value takes about 60 MB.

## Status

Tested with one MP-60 (firmware 1.28) on Linux. Not tested yet: Windows, tone
detection, and accuracy against a calibrated source. The MP-80 is not supported.

## Build

Install [Rust](https://rustup.rs) and a C linker (`sudo apt install gcc`), then:

```sh
cd rust
cargo test                  # no meter needed
cargo test -- --ignored     # with a meter
cargo build --release
```

To build both release files on Linux, install Zig and
[cargo-zigbuild](https://github.com/rust-cross/cargo-zigbuild):

```sh
rustup target add x86_64-pc-windows-gnu
cargo zigbuild --release --target x86_64-pc-windows-gnu
cargo zigbuild --release --target x86_64-unknown-linux-gnu.2.28
```

The protocol is described in [docs/PROTOCOL.md](docs/PROTOCOL.md).

## License

[MIT](LICENSE)
