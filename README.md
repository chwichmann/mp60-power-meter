# mp60-power-meter

Unofficial viewer and logger for the JDSU/VIAVI **MP-60** USB optical power meter,
for Windows and Linux. One file, no installation, and VIAVI's software is not needed.

![Window with simulated data](docs/screenshot.png)

- Power in dBm, watt, or dB relative to a reference
- Diagram of power over time, about 10 values per second, always recording
- CSV export of every recorded value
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

## Use

- **Wavelength:** select the one of your light source. The meter measures all light
  together and only corrects for the selected wavelength, so a wrong setting gives a
  wrong power.
- **Set reference** makes the current power 0 dB for the selected wavelength, for loss
  measurements. It applies to the whole diagram and to exported files.
- **Mark** puts a line with your note into the diagram and the CSV file. The button on
  the meter does the same.
- **Decimal comma** exports `3,05` instead of `3.05`, for example for German Excel.
- **Reset** clears the recording. It is kept in memory only, so export it before closing.

"Below range" and "above range" use the same limits as VIAVI's software.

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
