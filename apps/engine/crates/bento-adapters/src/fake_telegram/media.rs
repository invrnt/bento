//! Port of `bento/adapters/fake_telegram/media.py`.
//!
//! Tiny valid media files generated at runtime (no binary fixtures). PNG data uses stored (uncompressed) deflate
//! blocks, so the bytes differ from Python's `zlib.compress` output while decoding to the same image.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub type Rgb = (u8, u8, u8);

/// ITU T.81 Annex K.3 luminance DC table; AC coefficients are always zero, so EOB is the only AC symbol.
const DC_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const DC_VALUES: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const AC_BITS: [u8; 16] = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const AC_VALUES: [u8; 1] = [0x00];
const FFMPEG_TIMEOUT: Duration = Duration::from_secs(20);

/// Horizontal stripes of `colors`.
pub fn png_bytes(width: u32, height: u32, colors: &[Rgb]) -> Vec<u8> {
    let mut rows = Vec::with_capacity((height as usize) * (1 + 3 * width as usize));
    for y in 0..height as usize {
        let (red, green, blue) = colors[y * colors.len() / height as usize];
        rows.push(0);
        for _ in 0..width {
            rows.extend_from_slice(&[red, green, blue]);
        }
    }
    let mut header = Vec::with_capacity(13);
    header.extend_from_slice(&width.to_be_bytes());
    header.extend_from_slice(&height.to_be_bytes());
    header.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut output = b"\x89PNG\r\n\x1a\n".to_vec();
    output.extend(png_chunk(b"IHDR", &header));
    output.extend(png_chunk(b"IDAT", &zlib_stored(&rows)));
    output.extend(png_chunk(b"IEND", b""));
    output
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut chunk = Vec::with_capacity(12 + data.len());
    chunk.extend_from_slice(&(data.len() as u32).to_be_bytes());
    chunk.extend_from_slice(kind);
    chunk.extend_from_slice(data);
    let mut crc_input = kind.to_vec();
    crc_input.extend_from_slice(data);
    chunk.extend_from_slice(&crc32(&crc_input).to_be_bytes());
    chunk
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1_u32, 0_u32);
    for byte in data {
        a = (a + u32::from(*byte)) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// A zlib stream made of stored deflate blocks.
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut output = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = if data.is_empty() {
        vec![&[][..]]
    } else {
        data.chunks(65535).collect()
    };
    let count = blocks.len();
    for (index, block) in blocks.into_iter().enumerate() {
        output.push(u8::from(index + 1 == count));
        let length = block.len() as u16;
        output.extend_from_slice(&length.to_le_bytes());
        output.extend_from_slice(&(!length).to_le_bytes());
        output.extend_from_slice(block);
    }
    output.extend_from_slice(&adler32(data).to_be_bytes());
    output
}

/// Baseline JPEG made of flat 8x8 blocks; diagonal bands of `colors`. Dimensions must be multiples of 8.
pub fn jpeg_bytes(width: u32, height: u32, colors: &[Rgb]) -> Result<Vec<u8>, String> {
    if width % 8 != 0 || height % 8 != 0 {
        return Err("JPEG placeholder dimensions must be multiples of 8".to_owned());
    }
    let (blocks_x, blocks_y) = (width as usize / 8, height as usize / 8);
    let mut writer = BitWriter::default();
    let dc_codes = huffman_codes(&DC_BITS, &DC_VALUES);
    let eob_code = huffman_codes(&AC_BITS, &AC_VALUES)[0];
    let mut predictors = [0_i32; 3];
    for block_y in 0..blocks_y {
        for block_x in 0..blocks_x {
            let color = colors[(block_x + block_y) * colors.len() / (blocks_x + blocks_y)];
            for (component, sample) in ycbcr(color).into_iter().enumerate() {
                // With an all-ones quantization table the DC coefficient of a flat block is 8 * (sample - 128).
                let dc = 8 * (sample - 128);
                let diff = dc - predictors[component];
                predictors[component] = dc;
                let category = 32 - diff.unsigned_abs().leading_zeros();
                let (code, length) = dc_codes[category as usize];
                writer.write(code, length);
                if category != 0 {
                    let value = if diff > 0 { diff } else { diff + (1 << category) - 1 };
                    writer.write(value as u32, category);
                }
                writer.write(eob_code.0, eob_code.1);
            }
        }
    }
    let mut output = vec![0xFF, 0xD8];
    output.extend(segment(0xE0, b"JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00"));
    let mut quantization = vec![0_u8];
    quantization.extend_from_slice(&[1_u8; 64]);
    output.extend(segment(0xDB, &quantization));
    let mut frame = vec![8_u8];
    frame.extend_from_slice(&(height as u16).to_be_bytes());
    frame.extend_from_slice(&(width as u16).to_be_bytes());
    frame.push(3);
    frame.extend_from_slice(b"\x01\x11\x00\x02\x11\x00\x03\x11\x00");
    output.extend(segment(0xC0, &frame));
    let mut dc_table = vec![0x00_u8];
    dc_table.extend_from_slice(&DC_BITS);
    dc_table.extend_from_slice(&DC_VALUES);
    output.extend(segment(0xC4, &dc_table));
    let mut ac_table = vec![0x10_u8];
    ac_table.extend_from_slice(&AC_BITS);
    ac_table.extend_from_slice(&AC_VALUES);
    output.extend(segment(0xC4, &ac_table));
    output.extend(segment(0xDA, b"\x03\x01\x00\x02\x00\x03\x00\x00\x3f\x00"));
    output.extend(writer.finish());
    output.extend_from_slice(&[0xFF, 0xD9]);
    Ok(output)
}

/// One A4 page with a line of Helvetica text (ASCII only; other characters become `?`).
pub fn pdf_bytes(text: &str) -> Vec<u8> {
    let ascii: String = text
        .chars()
        .map(|item| if item.is_ascii() { item } else { '?' })
        .collect();
    let escaped = ascii.replace('\\', "\\\\").replace('(', "\\(").replace(')', "\\)");
    let content = format!("BT /F1 24 Tf 72 760 Td ({escaped}) Tj ET").into_bytes();
    let mut stream = format!("<< /Length {} >>\nstream\n", content.len()).into_bytes();
    stream.extend_from_slice(&content);
    stream.extend_from_slice(b"\nendstream");
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_vec(),
        stream,
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    let mut output = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, body) in objects.iter().enumerate() {
        offsets.push(output.len());
        output.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        output.extend_from_slice(body);
        output.extend_from_slice(b"\nendobj\n");
    }
    let xref = output.len();
    output.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        output.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    output.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            objects.len() + 1,
            xref
        )
        .as_bytes(),
    );
    output
}

/// A one-second test pattern via ffmpeg when installed; otherwise a minimal ISO-BMFF container.
pub fn mp4_bytes() -> Vec<u8> {
    if let Some(ffmpeg) = resolve_ffmpeg()
        && let Some(data) = ffmpeg_clip(&ffmpeg)
    {
        return data;
    }
    let mut ftyp = b"isom".to_vec();
    ftyp.extend_from_slice(&0x200_u32.to_be_bytes());
    ftyp.extend_from_slice(b"isomiso2mp41");
    let mut output = mp4_box(b"ftyp", &ftyp);
    output.extend(mp4_box(b"free", b""));
    output.extend(mp4_box(b"mdat", b""));
    output
}

/// `ffmpeg` in an absolute `PATH` directory other than the current one (the `resolve_executable` rule).
fn resolve_ffmpeg() -> Option<PathBuf> {
    let name = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let current = std::env::current_dir().ok().and_then(|path| path.canonicalize().ok());
    let path_value = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path_value) {
        if !directory.is_absolute() {
            continue;
        }
        if let (Some(current), Ok(resolved)) = (&current, directory.canonicalize())
            && &resolved == current
        {
            continue;
        }
        let candidate = directory.join(name);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn ffmpeg_clip(ffmpeg: &Path) -> Option<Vec<u8>> {
    let directory = std::env::temp_dir().join(format!("bento-fake-mp4-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&directory).ok()?;
    let target = directory.join("clip.mp4");
    let result = (|| {
        let mut child = Command::new(ffmpeg)
            .args([
                "-v",
                "error",
                "-nostdin",
                "-f",
                "lavfi",
                "-i",
                "testsrc=duration=1:size=96x64:rate=8",
            ])
            .args(["-c:v", "mpeg4", "-pix_fmt", "yuv420p", "-y"])
            .arg(&target)
            .current_dir(&directory)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return std::fs::read(&target).ok(),
                Ok(Some(_)) | Err(_) => return None,
                Ok(None) if started.elapsed() > FFMPEG_TIMEOUT => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            }
        }
    })();
    let _ = std::fs::remove_dir_all(&directory);
    result
}

fn mp4_box(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut output = ((8 + payload.len()) as u32).to_be_bytes().to_vec();
    output.extend_from_slice(kind);
    output.extend_from_slice(payload);
    output
}

fn segment(marker: u8, payload: &[u8]) -> Vec<u8> {
    let mut output = vec![0xFF, marker];
    output.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
    output.extend_from_slice(payload);
    output
}

fn ycbcr(color: Rgb) -> [i32; 3] {
    let (red, green, blue) = (f64::from(color.0), f64::from(color.1), f64::from(color.2));
    let y = 0.299 * red + 0.587 * green + 0.114 * blue;
    let cb = -0.168736 * red - 0.331264 * green + 0.5 * blue + 128.0;
    let cr = 0.5 * red - 0.418688 * green - 0.081312 * blue + 128.0;
    // Python's `round` rounds half to even.
    [y, cb, cr].map(|value| value.round_ties_even().clamp(0.0, 255.0) as i32)
}

/// Canonical codes (T.81 Annex C): symbol -> (code, length), indexed by symbol.
fn huffman_codes(bits: &[u8; 16], values: &[u8]) -> Vec<(u32, u32)> {
    let size = values.iter().copied().max().map(|item| item as usize + 1).unwrap_or(0);
    let mut codes = vec![(0_u32, 0_u32); size];
    let mut code = 0_u32;
    let mut index = 0;
    for (position, count) in bits.iter().enumerate() {
        let length = position as u32 + 1;
        for _ in 0..*count {
            codes[values[index] as usize] = (code, length);
            code += 1;
            index += 1;
        }
        code <<= 1;
    }
    codes
}

#[derive(Default)]
struct BitWriter {
    buffer: Vec<u8>,
    accumulator: u32,
    count: u32,
}

impl BitWriter {
    fn write(&mut self, value: u32, length: u32) {
        for shift in (0..length).rev() {
            self.accumulator = (self.accumulator << 1) | ((value >> shift) & 1);
            self.count += 1;
            if self.count == 8 {
                self.emit();
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.count != 0 {
            let padding = 8 - self.count;
            self.accumulator = (self.accumulator << padding) | ((1 << padding) - 1);
            self.emit();
        }
        self.buffer
    }

    fn emit(&mut self) {
        let byte = (self.accumulator & 0xFF) as u8;
        self.buffer.push(byte);
        if byte == 0xFF {
            self.buffer.push(0x00);
        }
        self.accumulator = 0;
        self.count = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PALETTE: [Rgb; 3] = [(244, 162, 97), (231, 111, 81), (42, 157, 143)];

    #[test]
    fn png_is_well_formed_and_decodes() {
        let data = png_bytes(80, 48, &PALETTE);
        assert!(data.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(data.ends_with(&png_chunk(b"IEND", b"")));
        let image = image::load_from_memory(&data).unwrap();
        assert_eq!((image.width(), image.height()), (80, 48));
        let rgb = image.to_rgb8();
        assert_eq!(rgb.get_pixel(0, 0).0, [244, 162, 97]);
        assert_eq!(rgb.get_pixel(0, 47).0, [42, 157, 143]);
    }

    #[test]
    fn jpeg_is_well_formed_and_decodes() {
        let data = jpeg_bytes(96, 64, &PALETTE).unwrap();
        assert!(data.starts_with(&[0xFF, 0xD8]));
        assert!(data.ends_with(&[0xFF, 0xD9]));
        let image = image::load_from_memory(&data).unwrap();
        assert_eq!((image.width(), image.height()), (96, 64));
        assert!(jpeg_bytes(10, 8, &PALETTE).is_err());
    }

    #[test]
    fn pdf_and_mp4_are_well_formed() {
        let pdf = pdf_bytes("Recibo de café (12.500)");
        let text = String::from_utf8(pdf).unwrap();
        assert!(text.starts_with("%PDF-1.4\n"));
        assert!(text.ends_with("%%EOF\n"));
        assert!(text.contains("(Recibo de caf? \\(12.500\\)) Tj"));
        let xref = text.find("xref\n").unwrap();
        assert!(text.contains(&format!("startxref\n{xref}\n")));
        let clip = mp4_bytes();
        assert_eq!(&clip[4..8], b"ftyp");
    }

    #[test]
    fn crc_and_adler_match_known_values() {
        assert_eq!(crc32(b"IEND"), 0xAE42_6082);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }
}
