# Driver delivery protocol, version 1 (draft)

How a running system obtains a driver it does not have, without a reboot. This
file is the contract between the OS, the driver service and the `drivers`
repository. Implemented so far: the system signs in and sends the request of § 1
for PCI devices (#35), and then asks again in the background, downloads, checks
(§ 4, steps 1 to 6) and stores without asking (#44). No driver is loaded yet
(#46), and there is no release key: a system for people refuses every package
and downloads none.

## Shape

```text
 OS                        Service (Cloudflare Worker)        drivers repo (GitHub)
 1 find device, no driver
 2 POST /drivers  ───────▶ 3 look it up in the catalogue
                             found: "available" ──┐
                             not found: open a job
                             "preparing"          │
                             4 Claude writes it ──┼─────────▶ branch, pull request
                                                  │           5 CI builds, tests, scans
                                                  │           6 a person approves
                             7 package in R2 ◀────┼────────── CI signs and publishes
 8 ask again later ───────▶  "available" ◀────────┘
 9 GET the package ──────▶ from R2
10 verify, load, start, keep on disk
```

The service never compiles: a Worker cannot run `cargo`. It cannot answer a
request for a missing driver with a binary either, because writing, building and
approving one takes far longer than a request. So the API is asynchronous.

## What ships with the system

Enough to boot, show a screen, accept a password and reach the service. All of
it is generic, so that one driver covers many machines:

| Need | Built in |
|---|---|
| Boot | BIOS today; UEFI (#22) |
| Screen | the framebuffer the firmware leaves (#34) |
| Keyboard | PS/2, USB HID over UHCI and xHCI (#58) |
| Disk | IDE (#38), AHCI (#55), NVMe (#56), USB storage (#57) |
| Wired network | the most common families (#37) |

Everything else arrives through this protocol. A machine whose network card is
not covered installs the same package from a USB stick (§ Offline).

## 1. Request

`POST /drivers`, over HTTPS with a verified certificate, `Authorization: Bearer`.

```json
{
  "schema": 1,
  "system": { "version": "0.4.0", "arch": "x86_64", "driver_abi": 1 },
  "devices": [
    { "bus": "pci", "vendor_id": "8086", "device_id": "27d8",
      "subsystem_vendor_id": "106b", "subsystem_id": "2200",
      "class": "04", "subclass": "03", "prog_if": "00", "revision": "02" },
    { "bus": "usb", "vendor_id": "05ac", "device_id": "8205",
      "class": "e0", "subclass": "01", "protocol": "01", "revision": "0100" }
  ]
}
```

At most 32 devices and 16 KiB. Hardware ids only: never serial numbers, MAC
addresses or anything typed by the user. The OS sends the list by itself after the
sign-in, without a question, and shows what it sends (D-63); it remembers that,
and sends it again when the list changes (#35). For now only PCI devices are
sent, each with all of its fields: one invalid device, or an empty list, makes the whole request a `400`.

The bearer credential comes from `POST /login` with
`{"email":"…","enrollment_code":"…"}`, which have to belong to the same
licence. The code is six characters of `A-H J-N P-Z 2-9` and works once. The
credential has no expiry; a `401` means that a new code is needed.

## 2. Answer

`200`, one entry per device in the order sent, and `Retry-After` when any is
`preparing`:

```json
{
  "schema": 1,
  "devices": [
    { "status": "available", "channel": "stable",
      "driver": { "name": "hda", "build": 7, "size": 183296,
                  "url": "/drivers/packages/hda/7/x86_64/1" } },
    { "status": "preparing" }
  ],
  "revocations": 12
}
```

| `status` | Meaning | What the OS does |
|---|---|---|
| `available` | an approved package exists for this ABI and architecture | download it |
| `preparing` | a job is open, or was opened by this request | ask again after `Retry-After`, never before |
| `unsupported` | nobody will write it, with a short `reason` | stop asking until the system version changes |

The same request is the poll: it is idempotent, and two machines with the same
device share one job. A driver matches on exact ids first, then on class, so a
generic driver answers for hardware nobody has reported.

The answer is a hint, not an authority: nothing in it is signed. `url` is a path
on the same host. `channel` is only shown early; the one that counts is in the
signed manifest. `revocations` is the number of the newest revocation list
(§ 5); when it is higher than the stored one, the OS fetches that list first.
Until § 5 is implemented it has none, and installs nothing if there is one.

Errors: `400` malformed, `401` sign in again, `413` too large, `429` with
`Retry-After`, `5xx` retry with growing waits. The person can skip those waits, and
never a `Retry-After`. An error never removes a driver.

## 3. Package

One file, at most 4 MiB, immutable once published:

```text
magic "RZDRV001" | key id u32 | manifest length u32 | module length u32
| signature (64) | manifest (JSON) | module (ELF)
```

Integers are little-endian; the manifest is at most 16 KiB. The signature is
Ed25519 over `"reemplazo-driver-v1\n"`, the key id, both lengths and the
manifest bytes. The manifest binds everything else:

```json
{
  "name": "hda", "build": 7, "driver_abi": 1, "arch": "x86_64",
  "module_sha256": "…", "module_size": 182784,
  "match": [ { "bus": "pci", "class": "04", "subclass": "03" } ],
  "uses": [ "mmio", "dma", "irq" ],
  "channel": "stable", "commit": "…"
}
```

- `build` only grows. It is what prevents a downgrade.
- Each `match` entry names vendor and device, or class and subclass. Anything
  wider is invalid.
- `channel` is `experimental` until someone has seen the driver work on the real
  device. The OS installs those only after asking.
- `uses` documents what the driver needs, for the reviewer and the screen. It
  does not contain it: kernel code can reach any address or port.

The kernel holds two release public keys, so that one can be retired, and one
recovery public key that signs only revocation lists (§ 5).

## 4. Verification and loading

In this order, stopping at the first failure, with nothing changed:

1. `magic`, and the file length equal to header + manifest + module, with every
   length capped and added with overflow checks
2. the key id is known and not revoked; the signature, before parsing anything
3. `arch` and `driver_abi` equal to the kernel's
4. `match` covers the device it was requested for
5. not revoked, not set aside (below), and `build` higher than the one installed
6. `module_size` equal to the header's length, and the SHA-256 of the module
7. ELF: allowed relocations and imports only, no segment both writable and
   executable

Then it is stored beside the installed build, never over it, and the switch to
the new one is a single small write. Until that write, a power loss leaves the
old build in use.

The place is a partition of its own, the fourth one that the installer makes (8
MiB, or 64 MiB on a disk of 4 GiB or more). It starts
with two copies of a table, written in turn with a number and a hash, and then
come the packages as they arrived. The table says which build of each driver is
stored, was stored before, waits to be stored or was declined
(`driver-wire/src/store.rs`). A disk installed before this has no such
partition, and the Drivers tab says so.

**The person.** A package that passed every check is stored at once, an
experimental one too: nobody is asked. If the disk does not take it, it waits,
and the system tries again in a later round or boot. A build that the person
declined before this was so is not downloaded again until they take that back,
and an older one never replaces a newer one that waits.

**One owner per device.** Exact ids win over a class match. A device that already
has a working driver, built in or not, is not handed to another without asking.

**Trial.** A new build is recorded as being tried before it starts, and becomes
proven after a minute without trouble or a clean shutdown. A boot that finds the
record counts a failure for that build; success sets the count back to zero. At
the second failure in a row the build is set aside, kept in a list on disk so
that it is not installed again, and the previous one is used. The Drivers tab
shows it and lets the user try again.

To blame the right one, proven drivers start first and unproven ones after them,
one at a time. If the system fails twice in a row before its first minute with
nothing on trial, the next boot starts only the built-in drivers and puts the
others back on trial, one by one.

**At boot** the stored package passes the same checks, except that its `build`
equals the installed one.

**System upgrades.** A new kernel may change `driver_abi`. The upgrade first
downloads the drivers in use for the new version, and does not start while the
network or disk driver is missing.

Loading, unloading and hot-plug belong to #46. A driver for a device that had
none takes effect at once; replacing the one of the running disk or screen may
need a reboot.

## 5. Revocation

A signed list, `GET /drivers/revocations`, with a number that only grows, the
builds that must not be loaded, and the keys no longer trusted. It is signed
under its own prefix with the recovery key, which signs nothing else and is kept
offline: with a stolen release key nobody can retire the good one.

The OS keeps the newest list on disk and refuses an older one. It applies to
downloads, to USB packages and at every boot. A revoked driver that is installed
is no longer loaded; if the device is in use, that happens at the next boot, and
the user is told.

A taken-over service can still hide the newest list. It cannot sign anything:
the worst it can do is offer a build that was once approved.

## Offline

The package is self-contained: copied to a USB stick from another computer, it
goes through the same § 4. The revocation list travels with it. The OS writes the
request of § 1 to a file for that.

## How a missing driver is made

1. The service opens one job per (match, `driver_abi`, `arch`).
2. The Worker starts a Claude agent session through the Anthropic TypeScript SDK,
   with the `drivers` repository mounted. Claude edits, builds and tests there,
   and pushes a branch. Branch rules keep it out of `main`, and it cannot publish.
3. CI builds that branch in a job with no secrets: a build script is code written
   by a model. It runs tests, lints, the x86-64-v1 instruction scan and, where
   QEMU has the device, a boot test. The agent's token cannot change CI files.
4. A second model reviews it, and a person approves.
5. After the merge, a job with no secrets builds the final module from `main`. A
   second job, which holds the key behind that approval, runs nothing from the
   repository: it checks the manifest and the module, signs, and hands the
   package to the service, which stores it in R2.

## Trust

A driver has full control of the machine: it runs in the kernel, and the
reference machine has no IOMMU. Therefore:

- The signature is the security boundary, not HTTPS, the Worker or R2. Taking
  over the service must not be enough to run code on a machine.
- The private key exists only in the approved signing job, never in the Worker,
  R2, a repository or the agent's sandbox.
- A signature says who approved a driver, not that it is correct. Nothing is
  signed without review, and no check at load time replaces that review.
- Device data is untrusted input: fixed-width hex, never free text, before it
  reaches a prompt, a branch name or a CI input.
- Compiling proves little. Without the hardware or a QEMU model, a driver stays
  `experimental`.

## Open decisions (operator)

- Who holds the release and recovery keys, and who approves.
- Who signs the commits the agent writes. `AGENTS.md` allows only the operator's
  identity; the agent must never hold that key. Proposal: its branches are the
  exception, and the operator signs the merge.
- Spending limit per driver and per month.
- License of the `drivers` repository. It decides which existing drivers may be
  used as a source; Linux's are GPL-2.0.

Tracked in #35 (sign-in), #44 (request and download), #46 (loading) and #37
(network cards).
