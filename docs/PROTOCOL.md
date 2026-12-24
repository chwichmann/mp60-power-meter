# MP-60 USB protocol

Worked out for interoperability from VIAVI's FiberChekMOBILE app (build 214) and
checked against an MP-60 with firmware 1.28. This is not vendor documentation.

USB HID, `03EB:2013`. Input and output reports are 8 bytes with no report ID (HID
APIs want a leading `00` when writing). Byte 0 is the message type. Unused bytes
are zero and 16-bit numbers are big-endian. The meter only speaks when asked,
except for button events.

## Connecting

The meter answers identity requests immediately, but ignores requests for
readings and the current wavelength until this handshake is done:

1. Send `80`; the reply is `80` + 7 serial number bytes `s[0..6]`.
2. Send `81`; the reply is `81` + 4 challenge bytes `c[0..3]`.
3. For n = 7 down to 1, compute `c[n % 4] XOR s[n - 1]`. Swap the first and last
   of the 7 results.
4. Send `82` + the 7 bytes; the reply is `82 01` on success.

## Messages used

| Send | Reply | Meaning |
|---|---|---|
| `72` | `72 tt` | Device type: 1 = MP-60, 5 = MP-80 |
| `70` | `71 MM mm` | Firmware version, decimal (`01 1c` = 1.28) |
| `26` | `26 nn …`, `27 …`, `28 …` | Count, then wavelengths in nm over three reports |
| `21` | `21 hh ll` | Current wavelength in nm |
| `20 hh ll` | `21 hh ll` | Set wavelength |
| `10` | `11 …`, `12 …` | Reading, in two reports |
| – | `31`, `30` | Button pressed, released |

A reading takes about 100 ms. A button press can make the meter drop the second
report, in which case the request has to be repeated.

## Reading

Example: `11 01 a0 51 36 06 1a 00`, `12 00 06 0e 01 00 00 00` = −54.0626 dBm at 1550 nm.

| Report | Byte | Meaning |
|---|---|---|
| `11` | 1 | Sign: 0 = positive, otherwise negative |
| `11` | 2–3 | Called temperature by the app; values are implausible on the MP-60 |
| `11` | 4, 5, 6 | dBm: whole part, then two decimal digits per byte (`36 06 1a` = 54.0626) |
| `11` | 7 | Detected tone in units of 10 Hz (not tested) |
| `12` | 1 | Amplifier range |
| `12` | 2–3 | Wavelength in nm |
| `12` | 4 | 1 = above the meter's stored threshold |
| `12` | 5 | 1 = automatic wavelength mode |
| `12` | 6 | 1 = reference mode |

## Never send

These can damage the meter's configuration. `protocol::encode()` refuses
everything that is not on its allow-list.

| Command | Effect |
|---|---|
| `0A` | Start the bootloader |
| `50`–`61` | Calibration |
| `83` | Overwrite the serial number |

The 4-byte HID feature report is undocumented and is not used either.
