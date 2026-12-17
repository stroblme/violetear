# Tethering Sony Alphas, research of 2026-12-17

This is the research behind tethering a Sony α7C II (ILCE-7CM2) to colibri, over USB first and Wi-Fi later, with an Android companion after that.
Sizes are estimates in lines of Rust, not measurements, and the user's decisions on it close the document.

## Recommendation

Talk to the camera with colibri's own PTP in Rust, a new crate `crates/camera` (`colibri-camera`) over `nusb` for USB and plain TCP for PTP/IP, with libgphoto2's Sony code as the reference and its `gphoto2` CLI as the oracle.
libgphoto2 is the only open implementation that drives this body over USB, but no release lists it yet, it is C with no static build that loads its drivers as plugins, and a Flatpak has to bundle it.
Sony's SDK is binary-only under terms that do not sit with GPL distribution, and it has no Android build.
For images over Wi-Fi, take the camera's documented FTP push first (Auto FTP Transfer), which Sony's own phone app receives the same way.
Wi-Fi control comes after it as a spike, since the camera's Access Authen. turns out to be an SSH login forwarding to its PTP/IP port, which one open project already uses.
Start with an hour on the laptop with the `gphoto2` CLI and a USB capture (Phase 0), which proves the body and yields the recorded session the tests need.

## 1. What the α7C II offers

| Channel | What it gives a computer | Camera setting | Firmware | Source |
|---|---|---|---|---|
| USB, PC Remote | PTP with Sony's vendor extension (ID `0x11`), capture, live view, settings, each shot sent to the computer | Setup › USB › USB Connection Mode › PC Remote (or Sel. When Connect), Network › Remote Shoot Setting › Still Img. Save Dest. (Destination Only / Dest.+Camera / Camera Only), RAW+J Save Image (RAW & JPEG / JPEG Only / RAW Only), Save Image Size (Original / 2M) | none stated | [S2] [S3] [S4] [S16] |
| USB, MTP or Mass Storage | the card's files, which colibri's import reads today through gvfs | USB Connection Mode › MTP or MassStorage | none | [S4] |
| USB Streaming | a webcam stream (MJPEG or YUV420 up to 4K 30p, PCM audio), no control | USB Connection Mode › USB Streaming, network functions off meanwhile | none | [S8] |
| Wi-Fi, PC Remote | the same remote shooting over the network (Wi-Fi Direct or an access point) | Network › Cnct./PC Remote › PC Remote Function, then Access Authen. (user, password, fingerprint) or Pairing | none stated | [S2] [S5] |
| Wired LAN | network through a USB-C LAN adapter (gigabit recommended) | Network › Wired LAN | none stated | [S6] |
| FTP push | each shot uploaded while shooting (Auto FTP Transfer), queued and resent after a dropped link, FTPES with a root certificate, nine servers, passive mode, over Wi-Fi, a phone's hotspot, USB tethering or wired LAN | Network › FTP Transfer › FTP Transfer Func. | 2.00+ for Protect Only and Only Shot Mark targets | [S9] [S11] |
| Creators' App | Bluetooth pairing, then Wi-Fi remote shooting and Select on Cam & Send | Network › Cnct./PC Remote › Smartphone Connection | 2.00+ with Creators' App 2.9.0+ for shooting during a transfer | [S7] [S10] |
| Camera Remote API (JSON over HTTP) | nothing, Sony closed it when the SDK came, and Imaging Edge Mobile gave way to Creators' App | none | none | [S15] |

- Sony's own desktop tool is Imaging Edge Desktop (Remote), which the guide names for PC Remote [S2], and which Alpha-Fairy's author found speaking PTP over USB and the network alike [S24].
- The latest firmware is 2.01 (2025-11-11), and 2.00 (2025-04-22) added the FTP and network features, removing WPA and WEP [S10].
  Sony's SDK and its PTP documentation both say they support only the latest firmware [S12] [S14].
- libgphoto2 holds a dump of this body at firmware 2.01 in PC Remote mode [S16].
  It answers as USB `054c:0e8c`, lists no storage, deletes no files and reports only a few dozen properties, ISO (`0xD21E`) and shutter speed (`0xD20D`) among them without a list of choices and image quality with several unknown values.
- libgphoto2's source shows how it drives the newer Alphas [S17].
  It sends `SDIO_Connect` (`0x9201`) in phases 1 and 2, asks `SDIO_GetExtDeviceInfo` (`0x9202`) for protocol 3.00 (`0x12c`), falling back to 2, and sends phase 3 once the vendor codes are in.
  It reads every setting in one `SDIO_GetAllExtDevicePropInfo` (`0x9209`) blob, writes settings through `SDIO_SetExtDevicePropValue` (`0x9205`) and presses buttons through `SDIO_ControlDevice` (`0x9207`).
  A shot is a half press (`0xD2C1`) and a full press (`0xD2C2`) held until focus or one second, after which the image waits in the camera's memory as object `0xffffc001` once `ObjectInMemory` (`0xD215`) reaches `0x8000` or event `0xC201` comes.
  Live view is a JPEG at object `0xffffc002` behind a header whose first four bytes give the JPEG's offset.
- Over the network with Access Authen. on, the camera runs an SSH server that takes the user and password it shows by keyboard-interactive login, and the client forwards a local port to the camera's PTP/IP port 15740 [S26].
  The α7C II's guide says that with Access Authen. off the camera talks "without authentication or encryption via SSH connection", and it shows the fingerprint to compare [S2] [S5].
  With it off a network connection needs Pairing, which Alpha-Fairy warns stays until the camera is reset [S24], while the α7C II's guide says initialising the camera deletes it [S2].
- Sony warns that "Camera Control PTP 2 commands may become unusable on some models from 2027" [S14].
  Third-party sources suggest that "PTP 3" is the protocol of bodies from 2020 on, an FX30 and an a6700 among them [S26], and libgphoto2 counts the A7C and A7 IV among its version 3 bodies [S17], so the α7C II most likely answers 3 and the warning aims at 2.
  That is unverified, and libgphoto2's debug log in Phase 0 prints the version the body answers.

## 2. Ways to talk to it

| | libgphoto2 + `gphoto2` crate | Sony Camera Remote SDK | Own PTP in Rust (`nusb`, TCP) |
|---|---|---|---|
| α7C II over USB | capture and preview reported working at fw 2.01 (one issue) [S16], settings partial (ISO and shutter with no choices), events untested on this body | listed since SDK 1.10 (2023) [S12] | to be written, reference code is libgphoto2's |
| α7C II over Wi-Fi | generic PTP/IP, no SSH, untested on this body | per-model interfaces only in the API reference (not public) | to be written, SSH forward as in [S26] |
| Release status | model entry in master since 2026-11-08, after 2.5.34 (2026-05-30) [S16] [S17] | 2.02.00 (2026-06-10) | n/a |
| Licence | LGPL-2.1-or-later (library), crate LGPL-2.1-only [S19] | proprietary, binary libraries, no reverse engineering, end users licensed "solely" to control the device, Japanese law [S13] | colibri's own, `nusb` MIT or Apache-2.0 [S22] |
| GPL-3.0-or-later | compatible | in practice not (below) | yes |
| Build | C, bindgen, `pkg-config libgphoto2` fails on an Ubuntu 26.04 host (no dev files, runtime 2.5.33 only) | prebuilt `.so` | pure Rust |
| Flatpak | GNOME 51 runtime has libusb but no libgphoto2, so a module, as darktable bundles 2.5.34 with `--device=all` [S20] | binary blob redistributed by Flathub | `--device=usb` (Flatpak 1.15.11+) or the USB portal's fd [S21] |
| musl `colibri-cli` | no static build (configure disables it) and camlibs load through libltdl at run time [S17] | no | yes, though the server needs no camera |
| Android | an fd can be handed in (`gp_port_usb_set_sys_device`, wrapped by `libusb_wrap_sys_device`) [S17], but the C, libusb, libltdl and camlib directories all need cross-building | no Android build (Windows x64, macOS, Linux x86_64, ARMv7, ARMv8) [S12] | `nusb` compiles for `target_os="android"` and has `Device::from_fd` (unverified on Android) [S22] |
| Size in colibri | about 1.5k for bindings use and UI | about 1.5k plus FFI | about 2.2k crate (incl. fake camera) plus UI |

- **libgphoto2** is the proof that this body works with an open stack, and its `ptp.c`, `library.c` and `config.c` say "version 2 of the License, or (at your option) any later version".
  LGPL-2.1 §3 lets a copy be put under GPL-2.0-or-later, so colibri may port that code into GPL-3.0-or-later with the copyright lines kept, which the user allowed with attribution on 2026-12-17.
  Its virtual camera emulates a generic PTP camera and a Nikon D750 behind its own port layer, so it tests nothing Sony and nothing on a `nusb` path [S18].
  The `gphoto2` crate is 3.3.1, last pushed 2025-05, with a `test` feature that builds libgphoto2 with that virtual camera [S19].
- **Sony's SDK** grants incorporating "a binary form of the library file … in an inseparable way", forbids deriving source, modifying or reverse engineering it, binds end users to normal use of the device, and ends with destroying all copies within two weeks [S13].
  GPL-3.0 asks for the Corresponding Source of every library the program links, a System Library apart, and the SDK's `.so` is neither, so a GPL build linked to it needs an extra permission under §7 from every copyright holder while Sony's terms still bind each recipient (a reading, not legal advice).
  It is free on application by region [S12], and **Camera Remote Command**, the PTP documentation behind it, "is only available for corporate customers" and may not be shared [S14].
- **Own PTP** is a PTP codec (containers, DeviceInfo, ObjectInfo, PropDesc) of about 400 lines, a USB transport on `nusb` of about 250, a PTP/IP transport of about 300, Sony's session (handshake, the version 3 property blob, settings) of about 500, capture and live view of about 350 and a fake camera of about 400.
  Alpha-Fairy (MIT, an ESP32 remote) documents the newer property format with several choice lists per property, choices that change with the lens and shutter type, the PTP/IP handshake, and that a shot left in the camera's memory stalls the camera until it is read [S24].
  sony-alpha-python (no licence, so facts only and no code) connects a PTP 3 body over PTP/IP through the SSH forward [S26].
  Its repository also carries a PDF named "Camera Control PTP 3 Reference", which looks like Sony's corporate-only reference whose licence forbids sharing, so colibri should not read or build on it.
  `mtp-rs` (MIT or Apache-2.0, on `nusb`, 0.43) already has a `ptp::` session with vendor operations and event polling [S23], which could stand in for the codec and the USB transport, at the cost of an async API that changes often and a custom transport only behind `unstable-raw`.
- The SSH forward can go through the system `ssh` on the desktop, which colibri already drives with an askpass for remote libraries, and through `russh` (Apache-2.0) where no `ssh` is, as on Android.

## 3. Images straight to a phone over Wi-Fi

- Creators' App pairs over Bluetooth and then moves to Wi-Fi [S7], and its protocol is not publicly documented, nor was any open implementation of it found.
- Sony's documented route is FTP, and Sony's own phone app Transfer & Tagging runs an FTP server on the phone [S11].
  The camera joins the phone's hotspot, or both join one access point, or they share a USB cable or a LAN adapter, and Auto FTP Transfer sends every shot while shooting.
  The α7C II is listed for FTP over Wi-Fi, USB and Ethernet tethering, and import over USB PC Remote from firmware 2.00 [S11].
- PC Remote over Wi-Fi (PTP/IP through the SSH forward) gives control and each shot in one link where Still Img. Save Dest. is Dest.+Camera [S2] [S26].
- Both FTP and PTP/IP are `std::net` code, so one Rust receiver and one PTP/IP client serve the desktop and an Android app alike.
  Android adds only joining the camera or opening a hotspot, and the USB permission for a cable, in Kotlin.

## 4. Testing without the camera

| Means | Covers | Leaves out |
|---|---|---|
| Unit tests on recorded bytes (handshake, property blob, live-view frame) | the codec and the Sony parsers | timing, USB |
| A fake camera answering PTP/IP on localhost in the crate's tests and in a `COLIBRI_BENCH_*` drill | the session, settings, capture and its fetch, the live-view loop, naming shots into the library | the `nusb` transport, SSH, the real camera's quirks |
| An FTP test client uploading generated photos | the whole FTP receiver | the camera's FTP client |
| libgphoto2's virtual camera | nothing Sony, nothing on `nusb` | everything here |

- The recordings come from Phase 0 (`gphoto2 --debug --debug-logfile`, and `usbmon` with Wireshark), their image payloads replaced by generated photos and the serial number stripped, since tests never hold the user's photos.
- By hand on the laptop with the α7C II, and not here.
  - Whether PC Remote mode shows a PTP interface (`lsusb -v`, class `06/01/01`), which systemd's `70-uaccess.rules` gives the seat user, as it does on Ubuntu 26.04.
  - Whether GNOME automounts the camera through gvfs (its gphoto2 volume always asks to be automounted [S25]) and so holds the interface colibri needs, and what colibri's import toast offers for a camera with no storage.
  - Which Sony protocol version the body answers, the property choices, capture from colibri and from the shutter button, RAW+JPEG arriving as two objects, live-view frame rate and size, every setting, unplugging, the camera sleeping, and a Flatpak's USB permission.
  - For Wi-Fi, the FTP push to colibri over the same network, and PTP/IP through the SSH forward with the camera's fingerprint compared.

## 5. Plan

**Phase 0, protocol check on the laptop (no code, about an hour, by the user).**
`docs/research/sony-phase0.sh` runs the steps below and writes the logs, the capture and the shots into one folder.
Set USB Connection Mode to PC Remote, plug the camera in and unmount what gvfs mounted (`gio mount -l`, then `gio mount -u` on its `gphoto2://` address).
Run the `gphoto2` CLI with `--summary`, `--list-all-config`, `--capture-image-and-download` and `--capture-preview`, each with `--debug --debug-logfile`, with a `usbmon` capture beside it.
The issue's reporter captured and previewed before the model entry existed, so the distribution's libgphoto2 most likely drives the body through its generic PTP match, and only where it does not does libgphoto2's master need building into a scratch prefix.
That proves the body on this stack, gives the protocol version (`camera version is …` in the log), and records the session for the fake camera.

**Phase 1a, shoot into a library folder over USB (about 2.5k with tests).**
`crates/camera` with the codec, the `nusb` transport, Sony's session and capture, and the fake camera, kept out of `colibri-cli` as `crates/dav` is kept out of the server.
The app picks a folder of a local library, as import takes only local ones, unmounts the camera's gvfs mount, connects, shoots from a button and a key, and also takes shots fired on the camera.
Each shot is named by the import's template and lands as an import's copy does (temp file, `RENAME_NOREPLACE`), RAW and JPEG held together before naming so a pair stays a pair, and the watcher sees it land.
Risks are gvfs holding the device, a shot left in memory stalling the camera, and `{seq}` counting a batch, which restarts at 1 for one shot at a time (question 3).

**Phase 1b, live view and settings (about 1.2k).**
Live view as JPEG frames into a `gdk::Texture`, and ISO, shutter, aperture, exposure compensation and focus mode with a half press for focus, taken from the camera's own choice lists.
Risks are choice lists that change at run time, and settings that take seconds to apply [S24].

**Phase 2a, FTP receiver (about 0.6k, 0.8k with FTPES).**
colibri listens as an FTP server for the camera's Auto FTP Transfer and lands each upload as Phase 1a does, on `std::net` threads, since `libunftp` brings tokio and the app runs none.
It listens only while the user has it on, with a password made for the session and typed on the camera, takes nothing but photo uploads into the chosen folder, and refuses a name that leaves it.
Risks are a desktop firewall blocking the port, and FTPES needing a certificate the camera trusts (`cacert.pem` on the card) where plain FTP sends the password in the clear.

**Phase 2b, Wi-Fi control spike (about 0.6k, go or no-go).**
The PTP/IP transport through the SSH forward, first with the system `ssh` and the askpass colibri has, against the α7C II with Access Authen. on.
A go reuses everything from Phase 1 over the network, while a no-go leaves Wi-Fi control unmet on desktop and phone alike and FTP still delivers the images.
Risks are the SSH dialect the camera speaks (keyboard-interactive login, `aes128-ctr` in [S26]) and connecting without Pairing where the camera insists on it.

**Phase 3, Android companion (largest, months).**
As in accent, Kotlin and Compose over the shared Rust core through UniFFI, built with cargo-ndk, with `crates/camera` and the FTP receiver unchanged and `russh` for the SSH forward.
Whether `colibri-core` builds for Android (bundled SQLite, `notify`, `lensfun`) is unverified, and viewing and basic editing need a phone UI of their own.

## Decisions (user, 2026-12-17)

1. The stack is colibri's own PTP in Rust, a crate `crates/camera` over `nusb` for USB and plain TCP for PTP/IP, with libgphoto2 as the reference and its `gphoto2` CLI as the oracle.
2. libgphoto2 (LGPL-2.1-or-later) joins the references that may be read and ported with attribution.
3. Tethered shots are named by the import's template, `{seq}` counting a session's shots from the first free number in the folder, a RAW+JPEG pair kept together.
4. Tethering lives in a Camera tab beside the map and compare tabs, its live view above a strip of settings, opened from the palette and from the camera's "is connected" toast.
5. Over Wi-Fi the FTP receiver and the control spike are built side by side.
6. Android is wanted later, after accent's model with a mobile design document of its own, once the desktop phases stand.
7. Phase 0 runs from a script the user starts with the camera on the laptop.

## Not verified

- That the a7C II answers Sony protocol 3, that the distribution's libgphoto2 drives it without the model entry, and that gvfs holds its interface.
- That `nusb`'s `Device::from_fd` works on Android, and that `colibri-core` builds for Android.
- The SSH forward on the α7C II itself (seen on an FX30 [S26]), and the Camera Remote SDK's interfaces for this body.
- Whether Creators' App's transfer protocol could be used, since nothing public describes it.

## Sources

- [S1] a7C II Help Guide, https://helpguide.sony.net/ilc/2360/v1/en/index.html
- [S2] PC Remote Function, https://helpguide.sony.net/ilc/2360/v1/en/contents/0903_pc_remote_function.html
- [S3] Remote Shoot Setting, https://helpguide.sony.net/ilc/2360/v1/en/contents/201h_remote_shoot_setting.html
- [S4] USB Connection Mode, https://helpguide.sony.net/ilc/2360/v1/en/contents/0601_usb_connection.html
- [S5] Access Authen. Settings, https://helpguide.sony.net/ilc/2360/v1/en/contents/221h_access_authentication_settings.html
- [S6] Wired LAN, https://helpguide.sony.net/ilc/2360/v1/en/contents/0706L_wired_lan_settting.html
- [S7] Creators' App and Select on Cam & Send, https://helpguide.sony.net/ilc/2360/v1/en/contents/221h_creators_app.html and https://helpguide.sony.net/ilc/2360/v1/en/contents/201h_transfer_select_on_camera.html
- [S8] USB Streaming, https://helpguide.sony.net/ilc/2360/v1/en/contents/211h_usb_streaming.html
- [S9] FTP Help Guide, https://helpguide.sony.net/di/ftp_2360/v1/en/contents/auto_transfer.html and https://helpguide.sony.net/di/ftp_2360/v1/en/contents/FTP_server_registration.html
- [S10] Firmware history, https://support.d-imaging.sony.co.jp/www/cscs/firm/?mdl=ILCE-7CM2
- [S11] Transfer & Tagging, https://support.d-imaging.sony.co.jp/app/transfer/en/instruction/21_ftp.php, https://support.d-imaging.sony.co.jp/app/transfer/en/instruction/23_usbpc.php and https://support.d-imaging.sony.co.jp/app/transfer/en/devices/cameras.php
- [S12] Camera Remote SDK, https://support.d-imaging.sony.co.jp/app/sdk/en/index.html
- [S13] SDK licences, https://support.d-imaging.sony.co.jp/app/sdk/licenseagreement_d/en.html and https://support.d-imaging.sony.co.jp/app/sdk/licenseagreement/en.html
- [S14] Camera Remote Command and its licence, https://support.d-imaging.sony.co.jp/app/cameraremotecommand/en/index.html and https://support.d-imaging.sony.co.jp/app/cameraremotecommand/licenseagreement_d/en.html
- [S15] Sony Europe's press release closing the Camera Remote API, https://www.mynewsdesk.com/sony-europe/pressreleases/sony-expands-imaging-eco-system-with-launch-of-new-camera-remote-software-development-kit-2971459, and Imaging Edge Mobile to Creators' App, https://support.d-imaging.sony.co.jp/app/iemobile/l/?id=portal
- [S16] libgphoto2 issue 1304, https://github.com/gphoto/libgphoto2/issues/1304, commit `ccf5f7ba26` "added SONY ILCE-7CM2", and the dump https://github.com/gphoto/libgphoto2/blob/master/camlibs/ptp2/cameras/sony-ilce-7cm2.txt
- [S17] libgphoto2 source, `camlibs/ptp2/library.c` (connect, `camera_sony_capture`, live view), `ptp.c` (`SONY_PROTOCOL_3_00`, the version 3 bodies), `ptp.h`, `libgphoto2_port/libusb1/libusb1.c`, `configure.ac`, `libgphoto2/gphoto2-abilities-list.c`, https://github.com/gphoto/libgphoto2, release 2.5.34 tagged 2026-05-30
- [S18] libgphoto2 virtual camera, https://github.com/gphoto/libgphoto2/tree/master/libgphoto2_port/vusb
- [S19] gphoto2-rs, https://github.com/maxicarlos08/gphoto2-rs
- [S20] darktable's Flatpak, https://github.com/flathub/org.darktable.Darktable/blob/master/org.darktable.Darktable.json
- [S21] Flatpak USB permission and portal, https://github.com/flatpak/flatpak/blob/main/doc/flatpak-metadata.xml, Flatpak 1.15.11 release notes, https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Usb.html
- [S22] nusb, https://github.com/kevinmehall/nusb and https://docs.rs/nusb
- [S23] mtp-rs, https://github.com/vdavid/mtp-rs (`docs/ptp-camera-features.md`)
- [S24] Alpha-Fairy, https://github.com/frank26080115/alpha-fairy (`doc/Camera-Reverse-Engineering.md`)
- [S25] gvfs gphoto2 volume, https://gitlab.gnome.org/GNOME/gvfs/-/blob/master/monitor/gphoto2/ggphoto2volume.c
- [S26] sony-alpha-python, https://github.com/jakkuh/sony-alpha-python (`README.md`, `sony_camera/connection.py`)
- Local checks on an Ubuntu 26.04 development host, where `pkg-config libgphoto2` fails, the runtime is 2.5.33, the GNOME 51 runtime ships `libusb-1.0` and no libgphoto2, `70-uaccess.rules` tags `*:060101:*` with `uaccess`, and accent's `docs/DESIGN.md` names Kotlin, Compose and UniFFI for its Android app.
