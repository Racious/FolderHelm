//! 由檔案內容解碼並縮小。所有上限都在配置完整影像之前檢查。

use std::io::Cursor;

use image::{
    DynamicImage, ImageDecoder, Limits, RgbaImage,
    codecs::{jpeg::JpegDecoder, png::PngDecoder, webp::WebPDecoder},
    metadata::Orientation,
};

use super::{Failure, MAX_PIXELS, MAX_SIDE};

/// PNG 描述資料解壓縮後的上限。
const PNG_METADATA: u64 = 16 << 20;
/// 無損 WebP 最多 65,536 組、每組 5 棵霍夫曼樹；每棵樹的表約 2 KiB。
const WEBP_TABLES: u64 = 65_536 * 5 * 2304;
/// 一個位元組的無損 WebP 資料，最多展開成多少位元組的表。
const WEBP_TABLE_GROWTH: u64 = 256;

/// 縮小後的影像，位元組依序為藍、綠、紅與未預乘的透明度。
#[derive(Debug, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Format {
    Jpeg,
    Png,
    WebP,
}

/// 只看檔頭得到的格式、尺寸與解碼所需的暫存。
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub format: Format,
    pub size: (u32, u32),
    /// 解碼器與輸出最多需要的位元組，不含讀入的檔案內容。
    pub buffers: u64,
}

pub fn check_size(width: u32, height: u32) -> Result<(), Failure> {
    if width == 0 || height == 0 {
        Err(Failure::Invalid)
    } else if width > MAX_SIDE
        || height > MAX_SIDE
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        Err(Failure::TooLarge)
    } else {
        Ok(())
    }
}

/// 等比例放進邊長 `frame` 的方框，長邊與方框相同，短邊至少 1。
pub fn fit(width: u32, height: u32, frame: u32) -> (u32, u32) {
    let long = u64::from(width.max(height)).max(1);
    let side = |side: u32| {
        let scaled = (u64::from(side) * u64::from(frame) * 2 + long) / (long * 2);
        scaled.max(1) as u32
    };
    (side(width), side(height))
}

/// 由內容辨識格式，不看副檔名，也不使用其他解碼器。
pub(super) fn plan(bytes: &[u8]) -> Result<Plan, Failure> {
    let plan = if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        plan_jpeg(bytes)
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        plan_png(bytes)
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        plan_webp(bytes)?
    } else {
        None
    }
    .ok_or(Failure::Invalid)?;
    check_size(plan.size.0, plan.size.1)?;
    Ok(plan)
}

fn area((width, height): (u32, u32)) -> u64 {
    // 檔頭宣告的尺寸尚未檢查，遠超過上限時不必精確，避免後續計算溢位。
    (u64::from(width) * u64::from(height)).min(1 << 40)
}

fn u16_be(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_be(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn u24_le(bytes: &[u8], at: usize) -> Option<u32> {
    let part = bytes.get(at..at + 3)?;
    Some(u32::from_le_bytes([part[0], part[1], part[2], 0]))
}

fn plan_jpeg(bytes: &[u8]) -> Option<Plan> {
    let mut at = 2;
    let mut frame = None;
    loop {
        if *bytes.get(at)? != 0xff {
            return None;
        }
        let marker = *bytes.get(at + 1)?;
        at += match marker {
            // 補位，以及沒有長度的標記。
            0xff => 1,
            0x01 | 0xd0..=0xd8 => 2,
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                let size = (u16_be(bytes, at + 7)?, u16_be(bytes, at + 5)?);
                let components = u64::from(*bytes.get(at + 9)?);
                let progressive = marker & 0b11 == 2;
                frame.get_or_insert((size, components, progressive));
                2 + usize::from(u16_be(bytes, at + 2)?)
            }
            0xda => break,
            _ => 2 + usize::from(u16_be(bytes, at + 2)?),
        };
    }
    let ((width, height), components, progressive) = frame?;
    let scanned = u64::from(*bytes.get(at + 4)?);
    // 壓縮資料中不會出現結束標記；找不到代表檔案不完整。
    let end = bytes[at..]
        .windows(2)
        .rev()
        .any(|pair| pair == [0xff, 0xd9]);
    if !end {
        return None;
    }
    let size = (width.into(), height.into());
    // 需要多次掃描時，解碼器會保留整張圖的係數。
    let coefficients = match (progressive, scanned < components) {
        (true, _) => components * 2 + 1,
        (false, true) => components * 4,
        (false, false) => 0,
    };
    // 解碼器自己持有一份內容，並可能另外複製其中的描述資料。
    let copies = bytes.len() as u64 * 2;
    Some(Plan {
        format: Format::Jpeg,
        size,
        buffers: copies + area(size) * (4 + coefficients),
    })
}

fn plan_png(bytes: &[u8]) -> Option<Plan> {
    if bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    let size = (u32_be(bytes, 16)?, u32_be(bytes, 20)?);
    let pixel = if *bytes.get(24)? == 16 { 8 } else { 4 };
    Some(Plan {
        format: Format::Png,
        size,
        buffers: PNG_METADATA + area(size) * pixel,
    })
}

/// 解碼器會依區塊宣告的長度與尺寸直接配置記憶體，因此先逐一核對。
fn plan_webp(bytes: &[u8]) -> Result<Option<Plan>, Failure> {
    let mut at = 12;
    let (mut canvas, mut image) = (None, None);
    let mut buffers = 0u64;
    while at + 8 <= bytes.len() {
        let length = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap_or_default());
        let start = at + 8;
        let Some(data) = bytes.get(start..start.saturating_add(length as usize)) else {
            return Ok(None);
        };
        let mut needed = 0;
        let tables = (u64::from(length) * WEBP_TABLE_GROWTH).min(WEBP_TABLES);
        let size = match &bytes[at..at + 4] {
            b"ANIM" | b"ANMF" => return Err(Failure::Animated),
            b"VP8X" => {
                if data.first().is_some_and(|flags| flags & 0b10 != 0) {
                    return Err(Failure::Animated);
                }
                canvas = u24_le(data, 4).zip(u24_le(data, 7));
                canvas = canvas.map(|(width, height)| (width + 1, height + 1));
                canvas
            }
            b"VP8 " => {
                let side = |at| {
                    Some(u32::from(
                        u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]) & 0x3fff,
                    ))
                };
                let size = side(6).zip(side(8));
                // 輸出 4、亮度與彩度 1.5，內容可能分段複製兩次。
                needed = size.map_or(0, area) * 6 + u64::from(length) * 2;
                image = size;
                size
            }
            b"VP8L" => {
                let Some(header) = data.get(1..5) else {
                    return Ok(None);
                };
                let header = u32::from_le_bytes(header.try_into().unwrap_or_default());
                let size = ((header & 0x3fff) + 1, ((header >> 14) & 0x3fff) + 1);
                // 輸出 3 或 4、不透明時的暫存 4，另有縮小的預測資料。
                needed = area(size) * 8 + tables;
                image = Some(size);
                image
            }
            b"ALPH" => {
                needed = canvas.map_or(0, area) * 6 + tables;
                canvas
            }
            _ => canvas.or(image),
        };
        // 內層影像與畫布不同時，解碼器會先依內層尺寸配置。
        if size.is_none() || canvas.is_some_and(|canvas| size != Some(canvas)) {
            return Ok(None);
        }
        // 同一種區塊可能重複上百萬次。
        buffers = buffers.saturating_add(needed);
        at = start + length as usize + (length % 2) as usize;
    }
    Ok(image.map(|size| Plan {
        format: Format::WebP,
        size,
        buffers,
    }))
}

pub(super) fn decode(bytes: &[u8], plan: &Plan, frame: u32) -> Result<Pixels, Failure> {
    let reader = Cursor::new(bytes);
    let invalid = |_| Failure::Invalid;
    match plan.format {
        Format::Jpeg => shrink(JpegDecoder::new(reader).map_err(invalid)?, plan, frame),
        Format::Png => {
            let mut limits = Limits::default();
            limits.max_image_width = Some(MAX_SIDE);
            limits.max_image_height = Some(MAX_SIDE);
            limits.max_alloc = Some(PNG_METADATA);
            let decoder = PngDecoder::with_limits(reader, limits).map_err(invalid)?;
            if decoder.is_apng().map_err(invalid)? {
                return Err(Failure::Animated);
            }
            shrink(decoder, plan, frame)
        }
        Format::WebP => {
            let decoder = WebPDecoder::new(reader).map_err(invalid)?;
            if decoder.has_animation() {
                return Err(Failure::Animated);
            }
            shrink(decoder, plan, frame)
        }
    }
}

fn shrink(mut decoder: impl ImageDecoder, plan: &Plan, frame: u32) -> Result<Pixels, Failure> {
    let (width, height) = decoder.dimensions();
    if (width, height) != plan.size {
        return Err(Failure::Invalid);
    }
    let color = decoder.color_type();
    // 方向標記損壞時照原樣顯示。
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut full = vec![0; decoder.total_bytes() as usize];
    decoder
        .read_image(&mut full)
        .map_err(|_| Failure::Invalid)?;

    // 長寬互換不影響長邊，因此先縮小再轉正，只需要小的暫存。
    let (to_width, to_height) = fit(width, height, frame);
    let source = Source {
        bytes: &full,
        width: width as usize,
        columns: spans(width, to_width),
        rows: spans(height, to_height),
    };
    let channels = usize::from(color.channel_count());
    let small = match (channels, usize::from(color.bytes_per_pixel()) / channels) {
        (1, 1) => source.scale::<1, 1>(),
        (2, 1) => source.scale::<2, 1>(),
        (3, 1) => source.scale::<3, 1>(),
        (4, 1) => source.scale::<4, 1>(),
        (1, 2) => source.scale::<1, 2>(),
        (2, 2) => source.scale::<2, 2>(),
        (3, 2) => source.scale::<3, 2>(),
        (4, 2) => source.scale::<4, 2>(),
        _ => return Err(Failure::Invalid),
    };
    drop(full);
    let small = RgbaImage::from_raw(to_width, to_height, small).ok_or(Failure::Invalid)?;
    let mut small = DynamicImage::ImageRgba8(small);
    small.apply_orientation(orientation);
    let mut bgra = small.into_rgba8();
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Ok(Pixels {
        width: bgra.width(),
        height: bgra.height(),
        bgra: bgra.into_raw(),
    })
}

/// 一個目標像素取用的來源範圍起點，以及各自的權重；權重合計為 1。
type Span = (usize, Vec<f32>);

/// 縮小時依涵蓋的面積平均，放大時在相鄰兩點之間內插。
fn spans(from: u32, to: u32) -> Vec<Span> {
    let ratio = f64::from(from) / f64::from(to);
    (0..to)
        .map(|index| {
            let index = f64::from(index);
            if ratio >= 1. {
                let (start, end) = (index * ratio, (index + 1.) * ratio);
                let first = start.floor();
                let last = (end - 1e-6).floor().min(f64::from(from - 1));
                let weights = (first as u32..=last as u32)
                    .map(|at| {
                        let at = f64::from(at);
                        ((end.min(at + 1.) - start.max(at)) / ratio) as f32
                    })
                    .collect();
                (first as usize, weights)
            } else {
                let center = ((index + 0.5) * ratio - 0.5).clamp(0., f64::from(from - 1));
                let part = center.fract() as f32;
                let weights = if part > 0. {
                    vec![1. - part, part]
                } else {
                    vec![1.]
                };
                (center as usize, weights)
            }
        })
        .collect()
}

struct Source<'a> {
    bytes: &'a [u8],
    width: usize,
    columns: Vec<Span>,
    rows: Vec<Span>,
}

impl Source<'_> {
    /// 每個像素有 `C` 個通道、每個通道 `B` 個位元組。輸出為紅、綠、藍與透明度。
    fn scale<const C: usize, const B: usize>(&self) -> Vec<u8> {
        let mut output = Vec::with_capacity(self.rows.len() * self.columns.len() * 4);
        let mut sums = vec![[0f32; 4]; self.columns.len()];
        for (top, weights) in &self.rows {
            sums.fill([0.; 4]);
            for (offset, down) in weights.iter().enumerate() {
                let start = (top + offset) * self.width * C * B;
                let row = &self.bytes[start..start + self.width * C * B];
                for (sum, (left, across)) in sums.iter_mut().zip(&self.columns) {
                    let pixels = row[left * C * B..].chunks_exact(C * B);
                    for (pixel, across) in pixels.zip(across) {
                        let [red, green, blue, alpha] = channels::<C, B>(pixel);
                        let weight = down * across;
                        // 透明的部分不能把底下的顏色混進邊緣。
                        let color = weight * alpha / 255.;
                        sum[0] += red * color;
                        sum[1] += green * color;
                        sum[2] += blue * color;
                        sum[3] += alpha * weight;
                    }
                }
            }
            for [red, green, blue, alpha] in &sums {
                let byte = |value: f32| value.round().clamp(0., 255.) as u8;
                if byte(*alpha) == 0 {
                    output.extend([0; 4]);
                } else {
                    let color = |value: f32| byte(value * 255. / alpha);
                    output.extend([color(*red), color(*green), color(*blue), byte(*alpha)]);
                }
            }
        }
        output
    }
}

fn channels<const C: usize, const B: usize>(pixel: &[u8]) -> [f32; 4] {
    let value = |channel: usize| {
        if B == 1 {
            f32::from(pixel[channel])
        } else {
            let bytes = [pixel[channel * 2], pixel[channel * 2 + 1]];
            f32::from(u16::from_ne_bytes(bytes)) / 257.
        }
    };
    match C {
        1 => [value(0), value(0), value(0), 255.],
        2 => [value(0), value(0), value(0), value(1)],
        3 => [value(0), value(1), value(2), 255.],
        _ => [value(0), value(1), value(2), value(3)],
    }
}
