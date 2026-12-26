// Ported from libgphoto2 (LGPL-2.1-or-later): the product ids of Sony's bodies in PC Remote
// mode, the "Control" entries of the model list in camlibs/ptp2/library.c.
//
// Copyright (C) 2003-2026 Marcus Meissner <marcus@jet.franken.de> and libgphoto2's contributors.

//! The cameras on USB and the transport to one on `nusb`: its still-image interface claimed whole,
//! with its two bulk pipes and its interrupt pipe.

use crate::{Error, Result, Transport};
use nusb::MaybeFuture as _;
use nusb::descriptors::TransferType;
use nusb::transfer::{Buffer, Bulk, Direction, In, Interrupt, Out, TransferError};
use std::time::Duration;

const SONY: u16 = 0x054c;

/// The product ids Sony's bodies answer with in PC Remote mode, which in MTP or Mass Storage mode
/// they answer with others, as libgphoto2 lists them. The a7C II is 0x0e8c.
const PC_REMOTE: [u16; 48] = [
    0x0737, 0x079b, 0x079c, 0x079d, 0x079e, 0x07a3, 0x07a4, 0x07c6, 0x094c, 0x094d, 0x094e, 0x0953,
    0x0954, 0x0957, 0x096f, 0x0a6a, 0x0a6b, 0x0a70, 0x0a71, 0x0c2a, 0x0c2f, 0x0c32, 0x0c33, 0x0c34,
    0x0c38, 0x0c44, 0x0ca6, 0x0caa, 0x0cae, 0x0cb2, 0x0ccc, 0x0d10, 0x0d14, 0x0d18, 0x0d1c, 0x0d2b,
    0x0d97, 0x0d9b, 0x0d9f, 0x0da3, 0x0da7, 0x0e0c, 0x0e78, 0x0e80, 0x0e8c, 0x0e90, 0x0eed, 0x0f56,
];

/// How long one transfer may take, as long as libgphoto2 gives its port.
const TIMEOUT: Duration = Duration::from_secs(20);

/// A Sony camera on USB with a still-image interface, not opened yet.
#[derive(Debug, Clone)]
pub struct Found {
    /// Its maker and model as its USB descriptors name them, as "Sony ILCE-7CM2".
    pub name: String,
    /// Whether its product id is one a body answers with in PC Remote mode.
    pub remote: bool,
    info: nusb::DeviceInfo,
    interface: u8,
}

/// The Sony cameras on USB, those in PC Remote mode first. Nothing is opened, so a camera another
/// program holds is listed too.
pub fn find() -> Result<Vec<Found>> {
    let devices = nusb::list_devices().wait().map_err(usb)?;
    let mut found: Vec<Found> = (devices.filter(|d| d.vendor_id() == SONY))
        .filter_map(|info| {
            let still =
                |i: &&nusb::InterfaceInfo| (i.class(), i.subclass(), i.protocol()) == (6, 1, 1);
            let interface = info.interfaces().find(still)?.interface_number();
            let maker = info.manufacturer_string().unwrap_or("Sony");
            let name = format!("{maker} {}", info.product_string().unwrap_or("camera"));
            let remote = PC_REMOTE.contains(&info.product_id());
            Some(Found {
                name,
                remote,
                info,
                interface,
            })
        })
        .collect();
    found.sort_by_key(|f| !f.remote);
    Ok(found)
}

/// The device node udev gives a USB device, by which gvfs names a camera it mounted.
fn node(info: &nusb::DeviceInfo) -> String {
    let (bus, address) = (info.bus_id(), info.device_address());
    format!("/dev/bus/usb/{bus:0>3}/{address:03}")
}

/// The Sony devices plugged in from now on, as udev tells of each, so that nothing is asked of the
/// bus or a camera meanwhile.
#[cfg(target_os = "linux")]
pub struct Plugged(nusb::hotplug::HotplugWatch);

#[cfg(target_os = "linux")]
impl Plugged {
    pub fn watch() -> Result<Plugged> {
        nusb::watch_devices().map(Plugged).map_err(usb)
    }

    /// The device node of the next one, a camera or not, which [`find`] tells a moment later, as
    /// its interfaces may still be missing.
    pub async fn next(&mut self) -> Option<String> {
        use futures_core::Stream as _;
        loop {
            let mut watch = std::pin::Pin::new(&mut self.0);
            match std::future::poll_fn(|cx| watch.as_mut().poll_next(cx)).await? {
                nusb::hotplug::HotplugEvent::Connected(info) if info.vendor_id() == SONY => {
                    return Some(node(&info));
                }
                _ => {}
            }
        }
    }
}

impl Found {
    /// The device node udev gives it, by which gvfs names a camera it mounted.
    pub fn device(&self) -> String {
        node(&self.info)
    }

    /// Claim its still-image interface for PTP.
    pub fn open(&self) -> Result<Usb> {
        let device = self.info.open().wait().map_err(usb)?;
        let interface =
            (device.claim_interface(self.interface).wait()).map_err(|e| match e.kind() {
                nusb::ErrorKind::Busy => Error::Busy,
                _ => usb(e),
            })?;
        let pipes = interface
            .descriptor()
            .ok_or(Error::Garbled("no interface"))?;
        let find = |kind: TransferType, direction: Direction| {
            (pipes.endpoints())
                .find(|e| e.transfer_type() == kind && e.direction() == direction)
                .map(|e| e.address())
                .ok_or(Error::Garbled("an interface without its pipes"))
        };
        let (bulk_in, bulk_out) = (
            find(TransferType::Bulk, Direction::In)?,
            find(TransferType::Bulk, Direction::Out)?,
        );
        let events = find(TransferType::Interrupt, Direction::In)?;
        let bulk_in = interface.endpoint::<Bulk, In>(bulk_in).map_err(usb)?;
        Ok(Usb {
            packet: bulk_in.max_packet_size(),
            bulk_in,
            bulk_out: interface.endpoint::<Bulk, Out>(bulk_out).map_err(usb)?,
            events: interface.endpoint::<Interrupt, In>(events).map_err(usb)?,
        })
    }
}

/// A camera's PTP interface on USB.
pub struct Usb {
    bulk_in: nusb::Endpoint<Bulk, In>,
    bulk_out: nusb::Endpoint<Bulk, Out>,
    events: nusb::Endpoint<Interrupt, In>,
    packet: usize,
}

impl Transport for Usb {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let mut buffer = Buffer::new(bytes.len());
        buffer.extend_from_slice(bytes);
        let done = self.bulk_out.transfer_blocking(buffer, TIMEOUT);
        done.status.map_err(transfer)
    }

    fn read(&mut self, max: usize) -> Result<Vec<u8>> {
        let done = self.bulk_in.transfer_blocking(Buffer::new(max), TIMEOUT);
        Ok(done.into_result().map_err(transfer)?.into_vec())
    }

    fn event(&mut self, wait: Duration) -> Result<Option<Vec<u8>>> {
        let max = self.events.max_packet_size();
        match self
            .events
            .transfer_blocking(Buffer::new(max), wait)
            .into_result()
        {
            Ok(buffer) => Ok(Some(buffer.into_vec())),
            // Its wait ran out.
            Err(TransferError::Cancelled) => Ok(None),
            Err(e) => Err(transfer(e)),
        }
    }

    fn packet(&self) -> usize {
        self.packet
    }
}

fn usb(e: nusb::Error) -> Error {
    match e.kind() {
        nusb::ErrorKind::PermissionDenied => Error::Link(format!(
            "{e}, as no rule gives this seat's user the camera (systemd's 70-uaccess.rules does for a still-image interface)"
        )),
        _ => Error::Link(e.to_string()),
    }
}

fn transfer(e: TransferError) -> Error {
    match e {
        TransferError::Disconnected => Error::Link("the camera was unplugged or turned off".into()),
        e => Error::Link(e.to_string()),
    }
}
