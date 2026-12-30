//! 由檔案內容解碼並縮小。所有上限都在配置完整影像之前檢查。

use std::{io::Cursor, mem};

use image::{
    DynamicImage, ImageDecoder, Limits, RgbaImage,
    codecs::{jpeg::JpegDecoder, png::PngDecoder, webp::WebPDecoder},
    metadata::Orientation,
};

use super::{Failure, MAX_PIXELS, MAX_SIDE};

/// PNG 描述資料解壓縮後的上限。
const PNG_METADATA: u64 = 16 << 20;
/// JPEG 內容的副本，以及由其中取出的描述資料，合計最多是檔案的幾倍。
const JPEG_COPIES: u64 = 4;
/// 估計的暫存超過這個大小就不解碼。
const MAX_BUFFERS: u64 = 1 << 30;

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
    /// 解碼器與輸出預計需要的位元組，不含讀入的檔案內容。
    ///
    /// 依鎖定版本的解碼器如何配置緩衝區推算；配置器的額外空間與零星的小配置不在內，
    /// 因此不是實際用量的絕對上限。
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
    if plan.buffers > MAX_BUFFERS {
        return Err(Failure::TooLarge);
    }
    Ok(plan)
}

/// 寬與高各自補滿到 `unit` 的倍數之後的像素數。細長的圖片補滿後會大很多。
fn area((width, height): (u32, u32), unit: u32) -> u64 {
    let side = |side: u32| u64::from(side).next_multiple_of(unit.into());
    // 檔頭宣告的尺寸尚未檢查，遠超過上限時不必精確，避免後續計算溢位。
    side(width).saturating_mul(side(height)).min(1 << 40)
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

/// 只接受解碼器也會照同樣方式解讀的檔頭，否則估計的可能是另一個影像。
fn plan_jpeg(bytes: &[u8]) -> Option<Plan> {
    let mut at = 2;
    let mut frame = None;
    let scanned = loop {
        if *bytes.get(at)? != 0xff {
            return None;
        }
        let marker = *bytes.get(at + 1)?;
        if marker == 0xff {
            // 標記之前可以補位。
            at += 1;
            continue;
        }
        let length = usize::from(u16_be(bytes, at + 2)?);
        let data = bytes.get(at + 4..at + 2 + length)?;
        match marker {
            0xc0..=0xc3 => {
                let count = *data.get(5)?;
                let samples = data.get(6..)?;
                if frame.is_some()
                    || !(1..=4).contains(&count)
                    || samples.len() != usize::from(count) * 3
                {
                    return None;
                }
                let samples = samples.chunks_exact(3).map(|part| {
                    let (across, down) = (u32::from(part[1] >> 4), u32::from(part[1] & 15));
                    let valid = matches!(across, 1 | 2 | 4) && (1..=4).contains(&down);
                    valid.then_some((across, down))
                });
                let samples: Vec<_> = samples.collect::<Option<_>>()?;
                let size = (u16_be(data, 3)?.into(), u16_be(data, 1)?.into());
                frame = Some((size, samples, marker == 0xc2));
            }
            0xda => {
                let count = usize::from(*data.first()?);
                if count == 0 || data.len() != 4 + count * 2 {
                    return None;
                }
                break count;
            }
            // 解碼器不支援的影像，以及在檔頭中意義不明的標記。
            0x00 | 0x01 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xd9 => return None,
            _ => {}
        }
        at += 2 + length;
    };
    let (size, samples, progressive) = frame?;
    if scanned > samples.len() {
        return None;
    }
    // 壓縮資料中不會出現結束標記；找不到代表檔案不完整。
    let end = bytes[at..]
        .windows(2)
        .rev()
        .any(|pair| pair == [0xff, 0xd9]);
    if !end {
        return None;
    }
    let (across, down) =
        (samples.iter()).fold((1, 1), |most, one| (most.0.max(one.0), most.1.max(one.1)));
    // 每個方塊 64 個係數。漸進式各 2 位元組，另有 8 位元組的遮罩；
    // 分多次掃描時各 4 位元組；一次掃描完就不保留整張圖的係數。
    let block = match (progressive, scanned < samples.len()) {
        (true, _) => 64 * 2 + 8,
        (false, true) => 64 * 4,
        (false, false) => 0,
    };
    let (width, height): (u32, u32) = size;
    let groups = u64::from(width.div_ceil(across * 8)) * u64::from(height.div_ceil(down * 8));
    let blocks: u64 = samples.iter().map(|one| u64::from(one.0 * one.1)).sum();
    // 逐列轉換的暫存只與寬度有關。
    let rows = u64::from(width.next_multiple_of(32)) * 1024;
    // 解碼器自己持有一份內容，並可能另外複製其中的描述資料。
    let copies = bytes.len() as u64 * JPEG_COPIES;
    Some(Plan {
        format: Format::Jpeg,
        size,
        buffers: copies + rows + area(size, 1) * 4 + groups * blocks * block,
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
        buffers: PNG_METADATA + area(size, 1) * pixel,
    })
}

/// 解碼器會依區塊宣告的長度與尺寸直接配置記憶體，因此先逐一核對。
fn plan_webp(bytes: &[u8]) -> Result<Option<Plan>, Failure> {
    let mut at = 12;
    let (mut canvas, mut image, mut alpha) = (None, None, None);
    let mut buffers = 0;
    while at + 8 <= bytes.len() {
        let length = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap_or_default());
        let start = at + 8;
        let Some(data) = bytes.get(start..start.saturating_add(length as usize)) else {
            return Ok(None);
        };
        let size = match &bytes[at..at + 4] {
            b"ANIM" | b"ANMF" => return Err(Failure::Animated),
            b"VP8X" => {
                if data.first().is_some_and(|flags| flags & 0b10 != 0) {
                    return Err(Failure::Animated);
                }
                // 只能是第一個區塊，否則解碼器會忽略它。
                if at != 12 {
                    return Ok(None);
                }
                canvas = u24_le(data, 4).zip(u24_le(data, 7));
                canvas = canvas.map(|(width, height)| (width + 1, height + 1));
                canvas
            }
            kind @ (b"VP8 " | b"VP8L") => {
                let side = |at| {
                    Some(u32::from(
                        u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]) & 0x3fff,
                    ))
                };
                let size = if kind == b"VP8 " {
                    side(6).zip(side(8))
                } else {
                    lossless_size(data)
                };
                // 影像只能有一份；重複的區塊解碼器只取其中之一。
                let (Some(size), None) = (size, image) else {
                    return Ok(None);
                };
                check_size(size.0, size.1)?;
                buffers += if kind == b"VP8 " {
                    // 輸出 4、亮度與彩度 1.5。內容會分段複製，分段宣告的長度最多 16 MiB。
                    area(size, 16) * 6 + u64::from(length) * 3 + (16 << 20)
                } else {
                    let Some(tables) = lossless_tables(&data[5..], size) else {
                        return Ok(None);
                    };
                    // 輸出 3 或 4、不透明時的暫存 4，另有縮小的預測資料。
                    area(size, 4) * 9 + tables
                };
                image = Some(size);
                image
            }
            b"ALPH" => {
                let (Some(size), Some(&mode), None) = (canvas, data.first(), alpha) else {
                    return Ok(None);
                };
                check_size(size.0, size.1)?;
                buffers += area(size, 4) * 6;
                if mode & 0b11 != 0 {
                    let Some(tables) = lossless_tables(&data[1..], size) else {
                        return Ok(None);
                    };
                    buffers += tables;
                }
                alpha = Some(());
                canvas
            }
            _ => canvas.or(image),
        };
        // 內層影像與畫布不同時，解碼器會先依內層尺寸配置。
        if size.is_none() || canvas.is_some_and(|canvas| size != Some(canvas)) {
            return Ok(None);
        }
        at = start + length as usize + (length % 2) as usize;
    }
    // 描述資料讀出後另佔一份，不會超過整個檔案。
    buffers += bytes.len() as u64;
    Ok(image.map(|size| Plan {
        format: Format::WebP,
        size,
        buffers,
    }))
}

fn lossless_size(data: &[u8]) -> Option<(u32, u32)> {
    let header = u32::from_le_bytes(data.get(1..5)?.try_into().ok()?);
    Some(((header & 0x3fff) + 1, ((header >> 14) & 0x3fff) + 1))
}

/// 無損 WebP 的霍夫曼表需要的位元組。
///
/// 表的組數寫在壓縮資料裡，最多 65,536 組，與影像尺寸及檔案大小都不成比例，
/// 因此照格式讀到得知組數為止。不產生影像，也不保留讀過的像素。
fn lossless_tables(data: &[u8], (mut width, height): (u32, u32)) -> Option<u64> {
    let mut bits = Bits { data, at: 0 };
    let mut transforms = [false; 4];
    while bits.take(1)? == 1 {
        let kind = bits.take(2)? as usize;
        if mem::replace(&mut transforms[kind], true) {
            return None;
        }
        match kind {
            0 | 1 => {
                bits.skip_reduced(width, height)?;
            }
            2 => {}
            _ => {
                let colors = bits.take(8)? + 1;
                bits.skip_image(colors)?;
                // 顏色少時，一個像素存放多個索引。
                width = width.div_ceil(match colors {
                    0..=2 => 8,
                    3..=4 => 4,
                    5..=16 => 2,
                    _ => 1,
                });
            }
        }
    }
    let cache = bits.cache()?;
    let groups = if bits.take(1)? == 1 {
        bits.skip_reduced(width, height)? + 1
    } else {
        1
    };
    // 每組五棵樹，每筆 2 位元組。主表各最多 1024 筆。相同長度的編碼連續排列，
    // 因此次級表的筆數不超過符號數，再加上長度交界處每棵樹最多 160 筆；
    // 成長時可能多配置一倍。最後的 1024 是樹本身與容器成長的空間。
    let symbols = u64::from(280 + 3 * 256 + 40 + cache);
    let secondary = (symbols + 5 * 160) * 4;
    Some(u64::from(groups) * (5 * 2048 + secondary + 1024))
}

/// 由低位元開始讀取。
struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

/// 霍夫曼編碼：各長度的符號數，以及依編碼順序排列的符號。只有一個符號時不佔位元。
struct Code {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Code {
    fn new(lengths: &[u8]) -> Option<Self> {
        let mut counts = [0; 16];
        let mut symbols = Vec::new();
        for length in 1..16 {
            let same = (0..).zip(lengths).filter(|&(_, &one)| one == length);
            let before = symbols.len();
            symbols.extend(same.map(|(symbol, _)| symbol));
            counts[usize::from(length)] = (symbols.len() - before) as u16;
        }
        // 編碼必須剛好用完。
        let used: u32 = (1..16).map(|at| u32::from(counts[at]) << (15 - at)).sum();
        (symbols.len() == 1 || used == 1 << 15).then_some(Self { counts, symbols })
    }
}

impl Bits<'_> {
    /// 一次最多 18 個位元。
    fn take(&mut self, count: u32) -> Option<u32> {
        let from = self.at / 8;
        let end = self.at + count as usize;
        if end > self.data.len() * 8 {
            return None;
        }
        let near = &self.data[from.min(self.data.len())..self.data.len().min(from + 4)];
        let value = (near.iter().rev()).fold(0, |value, &byte| value << 8 | u32::from(byte));
        let value = value >> (self.at % 8) & ((1 << count) - 1);
        self.at = end;
        Some(value)
    }

    fn symbol(&mut self, code: &Code) -> Option<u16> {
        if let [only] = code.symbols[..] {
            return Some(only);
        }
        let (mut value, mut first, mut index) = (0, 0, 0);
        for &count in &code.counts[1..] {
            let count = u32::from(count);
            value |= self.take(1)?;
            if value < first + count {
                return code.symbols.get((index + value - first) as usize).copied();
            }
            index += count;
            first = (first + count) << 1;
            value <<= 1;
        }
        None
    }

    /// 顏色快取的筆數。
    fn cache(&mut self) -> Option<u32> {
        if self.take(1)? == 0 {
            return Some(0);
        }
        let bits = self.take(4)?;
        (1..=11).contains(&bits).then_some(1 << bits)
    }

    fn code(&mut self, symbols: u32) -> Option<Code> {
        const ORDER: [usize; 19] = [
            17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
        ];
        if self.take(1)? == 1 {
            let two = self.take(1)? == 1;
            let wide = self.take(1)?;
            let mut list = vec![self.take(1 + 7 * wide)? as u16];
            if two {
                list.push(self.take(8)? as u16);
            }
            let mut counts = [0; 16];
            counts[1] = list.len() as u16;
            let valid = list.iter().all(|&one| u32::from(one) < symbols);
            return valid.then_some(Code {
                counts,
                symbols: list,
            });
        }
        let mut lengths = [0; 19];
        for &at in &ORDER[..4 + self.take(4)? as usize] {
            lengths[at] = self.take(3)? as u8;
        }
        let code = Code::new(&lengths)?;
        let mut left = symbols;
        if self.take(1)? == 1 {
            let count = 2 + 2 * self.take(3)?;
            left = 2 + self.take(count)?;
            if left > symbols {
                return None;
            }
        }
        let mut lengths = Vec::with_capacity(symbols as usize);
        let mut last = 8;
        while lengths.len() < symbols as usize && left > 0 {
            left -= 1;
            let (value, times) = match self.symbol(&code)? {
                16 => (last, 3 + self.take(2)?),
                17 => (0, 3 + self.take(3)?),
                18 => (0, 11 + self.take(7)?),
                length => {
                    if length > 0 {
                        last = length as u8;
                    }
                    (length as u8, 1)
                }
            };
            lengths.extend(std::iter::repeat_n(value, times as usize));
        }
        (lengths.len() <= symbols as usize).then(|| Code::new(&lengths))?
    }

    /// 略過縮小的影像；先讀出縮小的倍率。
    fn skip_reduced(&mut self, width: u32, height: u32) -> Option<u32> {
        let side = 4 << self.take(3)?;
        self.skip_image(width.div_ceil(side) * height.div_ceil(side))
    }

    /// 略過影像，回傳其中紅、綠合成的最大值，也就是最大的組別。
    ///
    /// 其他像素都是重複先前出現過的，所以只需要看直接寫出的像素。
    fn skip_image(&mut self, pixels: u32) -> Option<u32> {
        let cache = self.cache()?;
        let green = self.code(280 + cache)?;
        let [red, blue, alpha] = [self.code(256)?, self.code(256)?, self.code(256)?];
        let distance = self.code(40)?;
        let (mut done, mut most) = (0, 0);
        while done < pixels {
            done += match self.symbol(&green)? {
                value @ ..256 => {
                    let red = u32::from(self.symbol(&red)?);
                    self.symbol(&blue)?;
                    self.symbol(&alpha)?;
                    most = most.max(red << 8 | u32::from(value));
                    1
                }
                value @ ..280 => {
                    let length = self.length(value - 256)?;
                    let symbol = self.symbol(&distance)?;
                    self.length(symbol)?;
                    length
                }
                _ => 1,
            };
        }
        (done == pixels).then_some(most)
    }

    fn length(&mut self, symbol: u16) -> Option<u32> {
        let symbol = u32::from(symbol);
        if symbol < 4 {
            return Some(symbol + 1);
        }
        let extra = (symbol - 2) >> 1;
        Some(((2 + (symbol & 1)) << extra) + self.take(extra)? + 1)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Target {
    Square(u32),
    Preview([(u32, u32); 2]),
}

/// 在游標兩側與上下的候選區中，選出能呈現最多實體像素的尺寸。
pub(crate) fn preview_fit(
    (width, height): (u32, u32),
    frames: [(u32, u32); 2],
) -> Result<(u32, u32), Failure> {
    frames
        .into_iter()
        .filter(|&(w, h)| w > 0 && h > 0)
        .map(|(w, h)| {
            let ratio = (w as f64 / width as f64)
                .min(h as f64 / height as f64)
                .min(1.);
            let scaled = |side: u32| ((side as f64 * ratio).round() as u32).max(1);
            (scaled(width), scaled(height))
        })
        .max_by_key(|&(w, h)| u64::from(w) * u64::from(h))
        .ok_or(Failure::TooLarge)
}

pub(super) fn decode(bytes: &[u8], plan: &Plan, frame: u32) -> Result<Pixels, Failure> {
    render(bytes, plan, Target::Square(frame)).map(|(pixels, _)| pixels)
}

pub(super) fn render(
    bytes: &[u8],
    plan: &Plan,
    frame: Target,
) -> Result<(Pixels, (u32, u32)), Failure> {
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

fn shrink(
    mut decoder: impl ImageDecoder,
    plan: &Plan,
    frame: Target,
) -> Result<(Pixels, (u32, u32)), Failure> {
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

    // 先用轉正後的尺寸選框，再回到原始座標縮小，最後才旋轉像素。
    let swap = matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    );
    let orient = |(w, h)| if swap { (h, w) } else { (w, h) };
    let original = orient((width, height));
    let (to_width, to_height) = match frame {
        Target::Square(side) => fit(width, height, side),
        Target::Preview(frames) => orient(preview_fit(original, frames)?),
    };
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
    Ok((
        Pixels {
            width: bgra.width(),
            height: bgra.height(),
            bgra: bgra.into_raw(),
        },
        original,
    ))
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
