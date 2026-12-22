# Devices

What Oscairn does on each instrument, and what was tested. Every page starts with the same
**Status & Support Matrix**, then its **Hardware**.

| Device | Tier | Physically tested | Sound / Performance conversion |
| --- | --- | --- | --- |
| [Roland FANTOM-0](roland-fantom-0/index.md) (06, 07, 08) | Supported | Yes: FANTOM-07, Ver. 1.08 | 0% (planned) |
| [Yamaha MONTAGE M / MODX M](yamaha-montage-modx-m.md) | Conversion | Not a host target | 83.5% of active stock parts |
| [Behringer KICK/IGNITE](behringer-kick-ignite.md) | Experimental | No | N/A |

## Reading the tables

**Tier**

- **Supported:** Oscairn runs on the instrument itself, and has been played on a real one.
- **Experimental:** there is a profile and something to try on a computer or an
  emulator. Nothing has run on the instrument.
- **Conversion:** Oscairn does not run on it. Its sounds are studied and converted, to be played by
  Oscairn's own plugins elsewhere.
- **Controller:** it plays and controls Oscairn running on something else. No page yet has this tier.

**Sound / Performance conversion** is how much of the instrument's own sound library Oscairn's
converter carries over. The figure is the share of active synth and drum parts whose every
engine setting the matching Oscairn plugin covers. It counts settings; it is not a listening
comparison. `N/A` means there is no sound library to convert.

A device's hardware is described to Oscairn by a [profile](../rfcs/0024-device-profiles.md)
([built-in profiles](../../hosts/common/profiles), [schema](../developing/formats/profile.schema.json)).

## Adding a device

Copy the matrix and the hardware table from one of the pages above and fill every row. Start the
tier with one of the four words above: the website shows it as the page's badge. Write `Untested` rather than
leaving a row out, name the exact model and firmware version under "Physically tested", and add
the device to the table here. Vendor files, firmware and code never go in this repository.
