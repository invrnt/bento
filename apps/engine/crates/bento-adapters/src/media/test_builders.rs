//! Small media files built on the fly for tests: JPEGs with an Exif
//! APP1 segment (IFD0, Exif and GPS IFDs), PNGs, XMP motion photos and `ftyp` headers. Nothing is checked in.

use std::path::{Path, PathBuf};

/// A tiny MP4 (`ftyp` + `free` boxes), what motion photos carry after the still.
pub(crate) const FAKE_MP4: &[u8] = &{
    let mut out = [0u8; 24 + 8 + 64];
    let head: &[u8] = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom\x00\x00\x00\x08free";
    let mut index = 0;
    while index < head.len() {
        out[index] = head[index];
        index += 1;
    }
    out
};

/// One Exif value.
#[derive(Debug, Clone)]
pub(crate) enum ExifValue {
    Ascii(String),
    Short(u16),
    Long(u32),
    /// Unsigned rationals (`num/den` pairs).
    Rationals(Vec<(u32, u32)>),
}

impl ExifValue {
    /// Floats become reduced rationals over 10^6.
    pub(crate) fn floats(values: &[f64]) -> Self {
        ExifValue::Rationals(values.iter().map(|value| rational(*value)).collect())
    }

    fn type_and_bytes(&self) -> (u16, u32, Vec<u8>) {
        match self {
            ExifValue::Ascii(text) => {
                let mut bytes = text.as_bytes().to_vec();
                bytes.push(0);
                (2, bytes.len() as u32, bytes)
            }
            ExifValue::Short(value) => (3, 1, value.to_be_bytes().to_vec()),
            ExifValue::Long(value) => (4, 1, value.to_be_bytes().to_vec()),
            ExifValue::Rationals(values) => {
                let mut bytes = Vec::new();
                for (num, den) in values {
                    bytes.extend_from_slice(&num.to_be_bytes());
                    bytes.extend_from_slice(&den.to_be_bytes());
                }
                (5, values.len() as u32, bytes)
            }
        }
    }
}

fn rational(value: f64) -> (u32, u32) {
    let mut num = (value * 1_000_000.0).round() as u64;
    let mut den = 1_000_000u64;
    let divisor = gcd(num, den);
    if divisor > 1 {
        num /= divisor;
        den /= divisor;
    }
    (num as u32, den as u32)
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

pub(crate) mod tags {
    pub const MAKE: u16 = 0x010F;
    pub const MODEL: u16 = 0x0110;
    pub const ORIENTATION: u16 = 0x0112;
    pub const DATE_TIME: u16 = 0x0132;
    pub const EXPOSURE_TIME: u16 = 0x829A;
    pub const F_NUMBER: u16 = 0x829D;
    pub const DATE_TIME_ORIGINAL: u16 = 0x9003;
    pub const OFFSET_TIME_ORIGINAL: u16 = 0x9011;
    pub const SUBSEC_TIME_ORIGINAL: u16 = 0x9291;
    pub const GPS_LATITUDE_REF: u16 = 1;
    pub const GPS_LATITUDE: u16 = 2;
    pub const GPS_LONGITUDE_REF: u16 = 3;
    pub const GPS_LONGITUDE: u16 = 4;
    pub const GPS_TIME_STAMP: u16 = 7;
    pub const GPS_DATE_STAMP: u16 = 0x1D;
}

/// Raw Exif content: the three IFDs.
#[derive(Debug, Clone, Default)]
pub(crate) struct Exif {
    pub ifd0: Vec<(u16, ExifValue)>,
    pub exif: Vec<(u16, ExifValue)>,
    pub gps: Vec<(u16, ExifValue)>,
}

impl Exif {
    /// Big-endian TIFF bytes (`MM\0*`), sub-IFDs linked from IFD0 by `ExifOffset`/`GPSInfo`.
    pub(crate) fn tiff(&self) -> Vec<u8> {
        let mut ifd0 = self.ifd0.clone();
        let size = |entries: usize| 2 + 12 * entries as u32 + 4;
        let pointers = usize::from(!self.exif.is_empty()) + usize::from(!self.gps.is_empty());
        let ifd0_offset = 8u32;
        let exif_offset = ifd0_offset + size(ifd0.len() + pointers);
        let gps_offset = exif_offset + if self.exif.is_empty() { 0 } else { size(self.exif.len()) };
        let data_offset = gps_offset + if self.gps.is_empty() { 0 } else { size(self.gps.len()) };
        if !self.exif.is_empty() {
            ifd0.push((0x8769, ExifValue::Long(exif_offset)));
        }
        if !self.gps.is_empty() {
            ifd0.push((0x8825, ExifValue::Long(gps_offset)));
        }
        let mut out = b"MM\0*".to_vec();
        out.extend_from_slice(&ifd0_offset.to_be_bytes());
        let mut data = Vec::new();
        for entries in [&ifd0, &self.exif, &self.gps] {
            if entries.is_empty() {
                continue;
            }
            let mut sorted = entries.clone();
            sorted.sort_by_key(|(tag, _)| *tag);
            out.extend_from_slice(&(sorted.len() as u16).to_be_bytes());
            for (tag, value) in &sorted {
                let (kind, count, bytes) = value.type_and_bytes();
                out.extend_from_slice(&tag.to_be_bytes());
                out.extend_from_slice(&kind.to_be_bytes());
                out.extend_from_slice(&count.to_be_bytes());
                if bytes.len() <= 4 {
                    let mut inline = bytes.clone();
                    inline.resize(4, 0);
                    out.extend_from_slice(&inline);
                } else {
                    if data.len() % 2 == 1 {
                        data.push(0);
                    }
                    out.extend_from_slice(&(data_offset + data.len() as u32).to_be_bytes());
                    data.extend_from_slice(&bytes);
                }
            }
            out.extend_from_slice(&0u32.to_be_bytes());
        }
        debug_assert_eq!(out.len() as u32, data_offset);
        out.extend_from_slice(&data);
        out
    }
}

/// Exif content of a test JPEG.
#[derive(Debug, Clone)]
pub(crate) struct ExifSpec {
    pub make: Option<String>,
    pub model: Option<String>,
    pub orientation: Option<u16>,
    pub datetime_original: Option<String>,
    pub offset_original: Option<String>,
    pub subsec_original: Option<String>,
    pub gps_lat: Option<[f64; 3]>,
    pub gps_lat_ref: String,
    pub gps_lon: Option<[f64; 3]>,
    pub gps_lon_ref: String,
    pub gps_date: Option<String>,
    pub gps_time: Option<[f64; 3]>,
}

impl Default for ExifSpec {
    fn default() -> Self {
        Self {
            make: None,
            model: None,
            orientation: None,
            datetime_original: None,
            offset_original: None,
            subsec_original: None,
            gps_lat: None,
            gps_lat_ref: "N".into(),
            gps_lon: None,
            gps_lon_ref: "E".into(),
            gps_date: None,
            gps_time: None,
        }
    }
}

impl ExifSpec {
    pub(crate) fn build(&self) -> Exif {
        use tags::*;
        let ascii = |text: &String| ExifValue::Ascii(text.clone());
        let mut exif = Exif::default();
        if let Some(make) = &self.make {
            exif.ifd0.push((MAKE, ascii(make)));
        }
        if let Some(model) = &self.model {
            exif.ifd0.push((MODEL, ascii(model)));
        }
        if let Some(orientation) = self.orientation {
            exif.ifd0.push((ORIENTATION, ExifValue::Short(orientation)));
        }
        if let Some(value) = &self.datetime_original {
            exif.exif.push((DATE_TIME_ORIGINAL, ascii(value)));
        }
        if let Some(value) = &self.offset_original {
            exif.exif.push((OFFSET_TIME_ORIGINAL, ascii(value)));
        }
        if let Some(value) = &self.subsec_original {
            exif.exif.push((SUBSEC_TIME_ORIGINAL, ascii(value)));
        }
        if let (Some(lat), Some(lon)) = (self.gps_lat, self.gps_lon) {
            exif.gps.push((GPS_LATITUDE_REF, ascii(&self.gps_lat_ref)));
            exif.gps.push((GPS_LATITUDE, ExifValue::floats(&lat)));
            exif.gps.push((GPS_LONGITUDE_REF, ascii(&self.gps_lon_ref)));
            exif.gps.push((GPS_LONGITUDE, ExifValue::floats(&lon)));
        }
        if let Some(value) = &self.gps_date {
            exif.gps.push((GPS_DATE_STAMP, ascii(value)));
        }
        if let Some(value) = self.gps_time {
            exif.gps.push((GPS_TIME_STAMP, ExifValue::floats(&value)));
        }
        exif
    }
}

/// A plain JPEG of `size` (filled with RGB `(200, 120, 40)`).
pub(crate) fn jpeg_bytes(size: (u32, u32)) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(size.0, size.1, image::Rgb([200, 120, 40]));
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 90)
        .encode_image(&image)
        .unwrap();
    jpeg
}

/// `jpeg` with an APP1 segment (`marker` + payload) right after SOI.
pub(crate) fn insert_app1(jpeg: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut out = jpeg[..2].to_vec();
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out.extend_from_slice(&jpeg[2..]);
    out
}

pub(crate) fn with_exif(jpeg: &[u8], exif: &Exif) -> Vec<u8> {
    let mut payload = b"Exif\0\0".to_vec();
    payload.extend_from_slice(&exif.tiff());
    insert_app1(jpeg, &payload)
}

pub(crate) fn write_jpeg(path: &Path, size: (u32, u32), exif: Option<&ExifSpec>) -> PathBuf {
    let jpeg = jpeg_bytes(size);
    let bytes = match exif {
        Some(spec) => with_exif(&jpeg, &spec.build()),
        None => jpeg,
    };
    std::fs::write(path, bytes).unwrap();
    path.to_path_buf()
}

pub(crate) fn write_png(path: &Path, size: (u32, u32)) -> PathBuf {
    image::RgbImage::from_pixel(size.0, size.1, image::Rgb([10, 20, 30]))
        .save_with_format(path, image::ImageFormat::Png)
        .unwrap();
    path.to_path_buf()
}

pub(crate) fn xmp_packet(body: &str) -> Vec<u8> {
    format!(
        "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
         {body}</rdf:RDF></x:xmpmeta>"
    )
    .into_bytes()
}

pub(crate) fn google_motion_xmp(video_length: usize) -> Vec<u8> {
    xmp_packet(&format!(
        "<rdf:Description xmlns:GCamera=\"http://ns.google.com/photos/1.0/camera/\" \
         xmlns:Container=\"http://ns.google.com/photos/1.0/container/\" \
         xmlns:Item=\"http://ns.google.com/photos/1.0/container/item/\" \
         GCamera:MotionPhoto=\"1\" GCamera:MotionPhotoVersion=\"1\" GCamera:MotionPhotoPresentationTimestampUs=\"0\">\
         <Container:Directory><rdf:Seq>\
         <rdf:li rdf:parseType=\"Resource\"><Container:Item Item:Mime=\"image/jpeg\" Item:Semantic=\"Primary\" \
         Item:Length=\"0\" Item:Padding=\"0\"/></rdf:li>\
         <rdf:li rdf:parseType=\"Resource\"><Container:Item Item:Mime=\"video/mp4\" Item:Semantic=\"MotionPhoto\" \
         Item:Length=\"{video_length}\" Item:Padding=\"0\"/></rdf:li>\
         </rdf:Seq></Container:Directory></rdf:Description>"
    ))
}

pub(crate) fn micro_video_xmp(offset: usize) -> Vec<u8> {
    xmp_packet(&format!(
        "<rdf:Description xmlns:GCamera=\"http://ns.google.com/photos/1.0/camera/\" \
         GCamera:MicroVideo=\"1\" GCamera:MicroVideoVersion=\"1\" GCamera:MicroVideoOffset=\"{offset}\"/>"
    ))
}

/// JPEG with an XMP APP1 segment right after SOI.
pub(crate) fn insert_xmp(jpeg: &[u8], xmp: &[u8]) -> Vec<u8> {
    let mut payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
    payload.extend_from_slice(xmp);
    insert_app1(jpeg, &payload)
}

/// `layout`: `container` (GCamera:MotionPhoto), `microvideo` (MVIMG) or `samsung` (MotionPhoto_Data).
pub(crate) fn write_motion_photo(path: &Path, layout: &str) -> PathBuf {
    let jpeg = jpeg_bytes((64, 48));
    let data = match layout {
        "container" => [insert_xmp(&jpeg, &google_motion_xmp(FAKE_MP4.len())), FAKE_MP4.to_vec()].concat(),
        "microvideo" => [insert_xmp(&jpeg, &micro_video_xmp(FAKE_MP4.len())), FAKE_MP4.to_vec()].concat(),
        "samsung" => [
            jpeg,
            b"MotionPhoto_Data".to_vec(),
            FAKE_MP4.to_vec(),
            b"SEFT\0\0\0\0".to_vec(),
        ]
        .concat(),
        other => panic!("unknown layout {other}"),
    };
    std::fs::write(path, data).unwrap();
    path.to_path_buf()
}

pub(crate) fn ftyp_header(major: &[u8; 4], compatible: &[&[u8; 4]]) -> Vec<u8> {
    let mut body = major.to_vec();
    body.extend_from_slice(&[0, 0, 0, 0]);
    for brand in compatible {
        body.extend_from_slice(*brand);
    }
    let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    out.extend_from_slice(b"ftyp");
    out.extend_from_slice(&body);
    out.extend_from_slice(&[0u8; 32]);
    out
}
