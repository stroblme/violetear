// Ported from libgphoto2 (LGPL-2.1-or-later): the containers, datasets and Sony property
// descriptions of camlibs/ptp2/ptp.h, ptp-pack.c and ptp.c, and the live-view frame's header as
// camera_capture_preview of library.c reads it.
//
// Copyright (C) 2001-2004 Mariusz Woloszyn <emsi@ipartners.pl>
// Copyright (C) 2003-2024 Marcus Meissner <marcus@jet.franken.de>
// Copyright (C) 2006-2008 Linus Walleij <triad@df.lth.se>
// Copyright (C) 2007 Tero Saarni <tero.saarni@gmail.com>
// Copyright (C) 2009-2024 Axel Waggershauser <awagger@web.de>
//
// libgphoto2 is licensed "under the terms of the GNU Lesser General Public License as published by
// the Free Software Foundation; either version 2 of the License, or (at your option) any later
// version", and LGPL-2.1 §3 lets this copy be under the GPL-3.0-or-later colibri is under.

//! The PTP codec: containers, the datasets a camera answers with and Sony's descriptions of its
//! properties, every number little-endian as PIMA 15740 lays it out.

/// What a container is.
pub(crate) const COMMAND: u16 = 1;
pub(crate) const DATA: u16 = 2;
pub(crate) const RESPONSE: u16 = 3;
#[cfg(any(test, feature = "fake"))]
pub(crate) const EVENT: u16 = 4;
/// The header every container starts with: its length, its type, its code and its transaction.
pub(crate) const HEADER: usize = 12;

pub(crate) const GET_DEVICE_INFO: u16 = 0x1001;
pub(crate) const OPEN_SESSION: u16 = 0x1002;
pub(crate) const CLOSE_SESSION: u16 = 0x1003;
pub(crate) const GET_OBJECT_INFO: u16 = 0x1008;
pub(crate) const GET_OBJECT: u16 = 0x1009;
/// Sony's remote: the connect phases, its device info, a setting, a button and every setting.
pub(crate) const SDIO_CONNECT: u16 = 0x9201;
pub(crate) const SDIO_GET_EXT_DEVICE_INFO: u16 = 0x9202;
pub(crate) const SDIO_SET_EXT_DEVICE_PROP_VALUE: u16 = 0x9205;
pub(crate) const SDIO_CONTROL_DEVICE: u16 = 0x9207;
pub(crate) const SDIO_GET_ALL_EXT_DEVICE_PROP_INFO: u16 = 0x9209;

pub(crate) const OK: u16 = 0x2001;
/// What the live-view object answers while the camera has no frame for it, as a ZV-1 does for up
/// to a second, and while it is asked again too soon.
pub(crate) const INVALID_OBJECT_HANDLE: u16 = 0x2009;
pub(crate) const ACCESS_DENIED: u16 = 0x200f;
pub(crate) const SESSION_ALREADY_OPEN: u16 = 0x201e;

pub(crate) const VENDOR_SONY: u32 = 0x11;
/// The protocol Sony's bodies from 2020 on speak, asked for first.
pub(crate) const SONY_PROTOCOL_3: u16 = 0x12c;

/// The camera's focus indication, which [`crate::Camera::shoot`] holds the shutter for.
pub const FOCUS_FOUND: u16 = 0xd213;
/// How many files wait in the camera's memory, 0x8000 and up once they can be read.
pub(crate) const OBJECT_IN_MEMORY: u16 = 0xd215;
/// Whether the camera's dials or the computer win, 1 for the computer.
pub(crate) const PRIORITY_MODE: u16 = 0xd25a;
/// The shutter button pressed halfway and fully, 2 pressed and 1 let go.
pub(crate) const HALF_PRESS: u16 = 0xd2c1;
pub(crate) const FULL_PRESS: u16 = 0xd2c2;
/// The one handle the files in the camera's memory are read from, each in turn.
pub(crate) const SHOT_HANDLE: u32 = 0xffff_c001;
/// The live view's frame, a JPEG behind a header.
pub(crate) const LIVE_VIEW: u32 = 0xffff_c002;
/// The formats of a shot.
#[cfg(any(test, feature = "fake"))]
pub(crate) const JPEG: u16 = 0x3801;
pub(crate) const SONY_RAW: u16 = 0xb101;

const STRING: u16 = 0xffff;
/// An array type is its element's type with this bit.
const ARRAY: u16 = 0x4000;

/// `value` laid out as the PTP data type `kind` lays it out, `None` for one that is no number.
pub(crate) fn pack(kind: u16, value: &Value) -> Option<Vec<u8>> {
    let Value::Int(v) = *value else {
        return None;
    };
    let bytes = v.to_le_bytes();
    let width = match kind {
        1 | 2 => 1,
        3 | 4 => 2,
        5 | 6 => 4,
        7 | 8 => 8,
        9 | 10 => 16,
        _ => return None,
    };
    Some(bytes[..width].to_vec())
}

/// The JPEG of a live-view frame, which the frame's header places: its offset in the first 32
/// bits and its length in the next. libgphoto2 found a header holding `FF D8` itself, so the JPEG
/// has to start where the offset says.
pub(crate) fn live_view_jpeg(frame: &[u8]) -> Option<&[u8]> {
    let mut r = Reader::new(frame);
    let (offset, len) = (r.u32()? as usize, r.u32()? as usize);
    let jpeg = frame.get(offset..offset.checked_add(len)?)?;
    jpeg.starts_with(&[0xff, 0xd8]).then_some(jpeg)
}

/// One container as it came: a command, data, a response or an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Container {
    pub kind: u16,
    pub code: u16,
    pub tid: u32,
    pub payload: Vec<u8>,
}

impl Container {
    /// `bytes` as a container, which has to be as long as its header says.
    pub fn parse(bytes: &[u8]) -> Option<Container> {
        let mut r = Reader::new(bytes);
        let len = r.u32()? as usize;
        let (kind, code, tid) = (r.u16()?, r.u16()?, r.u32()?);
        (len == bytes.len()).then(|| Container {
            kind,
            code,
            tid,
            payload: bytes[HEADER..].to_vec(),
        })
    }

    /// A command's or response's parameters.
    pub fn params(&self) -> Vec<u32> {
        let mut r = Reader::new(&self.payload);
        std::iter::from_fn(|| r.u32()).collect()
    }
}

/// A command or a response of `code` in transaction `tid` with `params`.
pub(crate) fn operation(kind: u16, code: u16, tid: u32, params: &[u32]) -> Vec<u8> {
    let payload: Vec<u8> = params.iter().flat_map(|p| p.to_le_bytes()).collect();
    container(kind, code, tid, &payload)
}

/// The data phase of operation `code` in transaction `tid`.
pub(crate) fn data(code: u16, tid: u32, payload: &[u8]) -> Vec<u8> {
    container(DATA, code, tid, payload)
}

pub(crate) fn container(kind: u16, code: u16, tid: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER + payload.len());
    out.extend(((HEADER + payload.len()) as u32).to_le_bytes());
    out.extend(kind.to_le_bytes());
    out.extend(code.to_le_bytes());
    out.extend(tid.to_le_bytes());
    out.extend(payload);
    out
}

/// A dataset read from its start, each read answering `None` past its end.
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    pub at: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Reader { data, at: 0 }
    }

    pub fn left(&self) -> usize {
        self.data.len() - self.at
    }

    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let bytes = self.data.get(self.at..self.at + N)?.try_into().ok()?;
        self.at += N;
        Some(bytes)
    }

    pub fn u8(&mut self) -> Option<u8> {
        self.take().map(u8::from_le_bytes)
    }

    pub fn u16(&mut self) -> Option<u16> {
        self.take().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_le_bytes)
    }

    /// A string: its length in UTF-16 units with the closing NUL, then the units.
    pub fn string(&mut self) -> Option<String> {
        let n = self.u8()?;
        let units: Option<Vec<u16>> = (0..n).map(|_| self.u16()).collect();
        let units = units?;
        let text = units.split(|&u| u == 0).next().unwrap_or_default();
        Some(String::from_utf16_lossy(text))
    }

    /// An array of 16-bit codes: their count in 32 bits, then the codes.
    pub fn u16s(&mut self) -> Option<Vec<u16>> {
        let n = self.u32()?;
        // Never more than the data holds, whatever a broken count says.
        (n as usize <= self.left() / 2).then_some(())?;
        (0..n).map(|_| self.u16()).collect()
    }

    /// A value of the PTP data type `kind`, `None` for one it does not lay out.
    pub fn value(&mut self, kind: u16) -> Option<Value> {
        if kind == STRING {
            return self.string().map(Value::Text);
        }
        if kind & ARRAY != 0 {
            let n = self.u32()?;
            let one = kind & !ARRAY;
            (n as usize <= self.left()).then_some(())?;
            return (0..n)
                .map(|_| self.int(one))
                .collect::<Option<_>>()
                .map(Value::Array);
        }
        self.int(kind).map(Value::Int)
    }

    fn int(&mut self, kind: u16) -> Option<i128> {
        Some(match kind {
            1 => i8::from_le_bytes(self.take()?).into(),
            2 => u8::from_le_bytes(self.take()?).into(),
            3 => i16::from_le_bytes(self.take()?).into(),
            4 => u16::from_le_bytes(self.take()?).into(),
            5 => i32::from_le_bytes(self.take()?).into(),
            6 => u32::from_le_bytes(self.take()?).into(),
            7 => i64::from_le_bytes(self.take()?).into(),
            8 => u64::from_le_bytes(self.take()?).into(),
            9 => i128::from_le_bytes(self.take()?),
            // Its top bit is lost, which no setting reaches.
            10 => u128::from_le_bytes(self.take()?) as i128,
            _ => return None,
        })
    }
}

/// A property's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Int(i128),
    Text(String),
    Array(Vec<i128>),
}

/// Who the camera is and what it does, as `GetDeviceInfo` answers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceInfo {
    /// The vendor extension, 0x11 for Sony's.
    pub vendor: u32,
    pub operations: Vec<u16>,
    pub manufacturer: String,
    pub model: String,
    /// The firmware, as "2.00".
    pub version: String,
    pub serial: String,
}

impl DeviceInfo {
    pub(crate) fn parse(data: &[u8]) -> Option<DeviceInfo> {
        let mut r = Reader::new(data);
        let _standard = r.u16()?;
        let vendor = r.u32()?;
        let _vendor_version = r.u16()?;
        let _vendor_description = r.string()?;
        let _functional_mode = r.u16()?;
        let operations = r.u16s()?;
        let _events = r.u16s()?;
        let _properties = r.u16s()?;
        let _capture_formats = r.u16s()?;
        let _image_formats = r.u16s()?;
        Some(DeviceInfo {
            vendor,
            operations,
            manufacturer: r.string()?,
            model: r.string()?,
            version: r.string()?,
            serial: r.string()?,
        })
    }
}

/// What `GetObjectInfo` says of a file: its format, its size and its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ObjectInfo {
    pub format: u16,
    pub size: u32,
    pub name: String,
}

impl ObjectInfo {
    pub fn parse(data: &[u8]) -> Option<ObjectInfo> {
        let mut r = Reader::new(data);
        let _storage = r.u32()?;
        let format = r.u16()?;
        let _protection = r.u16()?;
        let size = r.u32()?;
        // The thumbnail's format, size, width and height, the image's width, height and depth,
        // its parent, its association's type and description and its sequence number.
        r.take::<40>()?;
        Some(ObjectInfo {
            format,
            size,
            name: r.string()?,
        })
    }

    /// The dataset as a camera sends it, with no dates or keywords.
    #[cfg(any(test, feature = "fake"))]
    pub fn pack(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend(0x0001_0000u32.to_le_bytes());
        out.extend(self.format.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(self.size.to_le_bytes());
        out.extend([0; 40]);
        let units: Vec<u16> = self.name.encode_utf16().chain([0]).collect();
        out.push(units.len() as u8);
        out.extend(units.iter().flat_map(|u| u.to_le_bytes()));
        out.extend([0; 3]);
        out
    }
}

/// The protocol a Sony body speaks, 0x12c for 3.00, and the vendor codes it adds, as
/// `SDIO_GetExtDeviceInfo` answers. A body that sends nothing speaks protocol 2.
pub(crate) fn sony_extension(data: &[u8]) -> Option<(u16, Vec<u16>)> {
    let mut r = Reader::new(data);
    let version = r.u16()?;
    let mut codes = r.u16s()?;
    codes.extend(r.u16s()?);
    Some((version, codes))
}

/// One of a Sony body's properties, as `SDIO_GetAllExtDevicePropInfo` describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prop {
    pub code: u16,
    /// Its PTP data type.
    pub kind: u16,
    /// Whether it can be set, as the camera says it.
    pub get_set: u8,
    /// 1 enabled, 0 greyed out and 2 shown only.
    pub enabled: u8,
    pub current: Value,
    pub form: Form,
}

/// What a property may be set to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Form {
    None,
    Range { min: Value, max: Value, step: Value },
    Choices(Vec<Value>),
}

/// The property at the start of `data` and how many bytes it takes, after
/// `ptp_unpack_Sony_DPD`: code, type, whether it is settable and enabled, its default, its value
/// and its form.
pub(crate) fn sony_prop(data: &[u8]) -> Option<(Prop, usize)> {
    let mut r = Reader::new(data);
    let (code, kind, get_set, enabled) = (r.u16()?, r.u16()?, r.u8()?, r.u8()?);
    let _default = r.value(kind)?;
    let current = match r.left() {
        0 if kind == STRING => Value::Text(String::new()),
        _ => r.value(kind)?,
    };
    let mut prop = Prop {
        code,
        kind,
        get_set,
        enabled,
        current,
        form: Form::None,
    };
    if r.left() == 0 {
        return Some((prop, r.at));
    }
    prop.form = match r.u8()? {
        1 => Form::Range {
            min: r.value(kind)?,
            max: r.value(kind)?,
            step: r.value(kind)?,
        },
        2 => Form::Choices(choices(&mut r, kind)?),
        _ => Form::None,
    };
    // Bodies from 2024 follow the choices with a second list, which libgphoto2 takes in their
    // place, its count below 0x200 where the next property's code (0x5xxx or 0xDxxx) would be.
    let mut peek = Reader::new(&data[r.at..]);
    if matches!(prop.form, Form::Choices(_)) && peek.u16().is_some_and(|n| n < 0x200) {
        prop.form = Form::Choices(choices(&mut r, kind)?);
    }
    Some((prop, r.at))
}

/// A list of choices: their count in 16 bits, then each, as many as read where the count is
/// wrong, as libgphoto2 reads an HP PhotoSmart's.
fn choices(r: &mut Reader, kind: u16) -> Option<Vec<Value>> {
    let n = r.u16()?;
    let mut out = Vec::new();
    for _ in 0..n {
        match r.value(kind) {
            Some(v) => out.push(v),
            None if out.is_empty() => return None,
            None => break,
        }
    }
    Some(out)
}

/// Every property of `SDIO_GetAllExtDevicePropInfo`'s blob, which starts with their count in 64
/// bits, as far as they read.
pub(crate) fn sony_props(blob: &[u8]) -> Vec<Prop> {
    let mut props = Vec::new();
    let mut at = 8;
    while let Some((prop, n)) = blob.get(at..).and_then(sony_prop) {
        props.push(prop);
        at += n;
    }
    props
}

/// The current value of property `code` among `props`, where it is a number.
pub(crate) fn number(props: &[Prop], code: u16) -> Option<i128> {
    match props.iter().find(|p| p.code == code)?.current {
        Value::Int(n) => Some(n),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE_INFO: &[u8] = include_bytes!("../tests/fixtures/sony-ilce-7cm2-deviceinfo.bin");
    const EXTENSION: &[u8] = include_bytes!("../tests/fixtures/sony-ilce-7cm2-extdeviceinfo.bin");
    const PROPS: &[u8] = include_bytes!("../tests/fixtures/sony-ilce-7cm2-props.bin");
    /// What libgphoto2 2.5.34 logged of each property in that blob: code, type, enabled, settable.
    const LOGGED: &str = include_str!("../tests/fixtures/sony-ilce-7cm2-props.txt");

    #[test]
    fn the_a7c_iis_recorded_datasets_read_as_libgphoto2_read_them() {
        let info = DeviceInfo::parse(DEVICE_INFO).unwrap();
        assert_eq!(
            (info.vendor, info.manufacturer.as_str(), info.model.as_str()),
            (VENDOR_SONY, "Sony Corporation", "ILCE-7CM2")
        );
        assert_eq!(info.version, "2.00");
        assert!(info.operations.contains(&SDIO_GET_EXT_DEVICE_INFO));

        let (version, codes) = sony_extension(EXTENSION).unwrap();
        assert_eq!(version, SONY_PROTOCOL_3);
        // 418 properties and 59 controls.
        assert_eq!(codes.len(), 418 + 59);

        let props = sony_props(PROPS);
        let read: Vec<String> = (props.iter())
            .map(|p| format!("{:04x} {:04x} {} {}", p.code, p.kind, p.enabled, p.get_set))
            .collect();
        assert_eq!(read, LOGGED.lines().collect::<Vec<_>>());
        // As gphoto2 --summary showed them.
        assert_eq!(number(&props, crate::settings::FOCUS_MODE), Some(0x8005));
        assert_eq!(number(&props, OBJECT_IN_MEMORY), Some(0));
        assert_eq!(number(&props, 0xd21e), Some(0x1000_0040));
        let iso = props.iter().find(|p| p.code == 0xd21e).unwrap();
        let Form::Choices(iso) = &iso.form else {
            panic!("ISO has no choices");
        };
        assert_eq!(iso.len(), 38);
        assert_eq!(iso[4], Value::Int(100));
        let shutter = props.iter().find(|p| p.code == 0xd20d).unwrap();
        assert!(matches!(&shutter.form, Form::Choices(c) if c.len() == 52));
    }

    #[test]
    fn a_shots_info_and_a_container_read_back() {
        let info = ObjectInfo {
            format: JPEG,
            size: 136_845,
            name: "DSC00001.JPG".into(),
        };
        assert_eq!(ObjectInfo::parse(&info.pack()), Some(info));
        let bytes = operation(COMMAND, SDIO_CONNECT, 2, &[1, 0, 0]);
        // As libgphoto2 sent it to the a7C II.
        assert_eq!(
            bytes,
            [
                0x18, 0, 0, 0, 1, 0, 0x01, 0x92, 2, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0
            ]
        );
        let back = Container::parse(&bytes).unwrap();
        assert_eq!((back.kind, back.code, back.tid), (COMMAND, SDIO_CONNECT, 2));
        assert_eq!(back.params(), [1, 0, 0]);
        assert_eq!(Container::parse(&bytes[..20]), None);
    }
}
