//! 以程式產生的樣本圖片，以及可控制完成順序的來源替身。

use image::{
    ExtendedColorType, ImageEncoder,
    codecs::{jpeg::JpegEncoder, png::PngEncoder, webp::WebPEncoder},
};

pub const RED: [u8; 4] = [255, 0, 0, 255];
pub const GREEN: [u8; 4] = [0, 255, 0, 255];
pub const BLUE: [u8; 4] = [0, 0, 255, 255];
pub const WHITE: [u8; 4] = [255, 255, 255, 255];
pub const CLEAR: [u8; 4] = [0, 0, 0, 0];

/// 紅、綠、藍、白依序在左上、右上、左下、右下。
pub const CORNERS: [[u8; 4]; 4] = [RED, GREEN, BLUE, WHITE];

/// 以 image 0.25 使用的有損編碼器產生，32×16，左半紅、右半藍。
pub const LOSSY_WEBP: [u8; 104] = [
    82, 73, 70, 70, 96, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 32, 83, 0, 0, 0, 16, 1, 0, 157, 1, 42,
    32, 0, 16, 0, 15, 248, 14, 0, 0, 15, 4, 0, 254, 251, 225, 123, 255, 254, 239, 55, 255, 246,
    243, 127, 255, 111, 55, 252, 52, 127, 255, 245, 116, 95, 255, 213, 209, 127, 255, 87, 69, 255,
    171, 162, 255, 165, 237, 255, 255, 202, 221, 255, 255, 202, 221, 255, 242, 183, 127, 252, 173,
    223, 255, 251, 234, 79, 255, 247, 212, 159, 253, 245, 39, 255, 124, 176, 0, 0,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Jpeg,
    Png,
    WebP,
}

impl Kind {
    pub const ALL: [Self; 3] = [Self::Jpeg, Self::Png, Self::WebP];

    /// 四個角落各一色的圖片。JPEG 沒有透明度。
    pub fn encode(self, width: u32, height: u32, corners: [[u8; 4]; 4], exif: u16) -> Vec<u8> {
        let pixels = |channels: usize| {
            (0..height)
                .flat_map(move |y| (0..width).map(move |x| (x, y)))
                .flat_map(|(x, y)| {
                    let corner = usize::from(x * 2 >= width) + 2 * usize::from(y * 2 >= height);
                    corners[corner][..channels].to_vec()
                })
                .collect::<Vec<u8>>()
        };
        let mut output = Vec::new();
        // 只含方向標記的 TIFF 結構。
        let mut chunk = b"II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
        chunk.extend(exif.to_le_bytes());
        chunk.extend([0; 6]);
        match self {
            Self::Jpeg => {
                let mut encoder = JpegEncoder::new_with_quality(&mut output, 100);
                encoder.set_exif_metadata(chunk).unwrap();
                encoder
                    .write_image(&pixels(3), width, height, ExtendedColorType::Rgb8)
                    .unwrap();
            }
            Self::Png => {
                let mut encoder = PngEncoder::new(&mut output);
                encoder.set_exif_metadata(chunk).unwrap();
                encoder
                    .write_image(&pixels(4), width, height, ExtendedColorType::Rgba8)
                    .unwrap();
            }
            Self::WebP => {
                let mut encoder = WebPEncoder::new_lossless(&mut output);
                encoder.set_exif_metadata(chunk).unwrap();
                encoder
                    .write_image(&pixels(4), width, height, ExtendedColorType::Rgba8)
                    .unwrap();
            }
        }
        output
    }
}

pub fn solid(kind: Kind, width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
    kind.encode(width, height, [color; 4], 1)
}

fn png_chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let body: Vec<u8> = kind.iter().chain(data).copied().collect();
    let crc = !body.iter().fold(!0u32, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc, _| {
            (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg())
        })
    });
    let length = data.len() as u32;
    [&length.to_be_bytes()[..], &body, &crc.to_be_bytes()].concat()
}

/// 兩格的動態 PNG；`data` 是一般 PNG。
pub fn apng(data: &[u8]) -> Vec<u8> {
    let control = png_chunk(b"acTL", &[0, 0, 0, 2, 0, 0, 0, 0]);
    [&data[..33], &control, &data[33..]].concat()
}

/// 只有檔頭、宣告為任意尺寸的 PNG。
pub fn png_header(width: u32, height: u32) -> Vec<u8> {
    let mut data = [width.to_be_bytes(), height.to_be_bytes()].concat();
    data.extend([8, 6, 0, 0, 0]);
    [b"\x89PNG\r\n\x1a\n", &png_chunk(b"IHDR", &data)[..]].concat()
}

pub fn webp(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
    let mut body = b"WEBP".to_vec();
    for (kind, data) in chunks {
        body.extend(*kind);
        body.extend((data.len() as u32).to_le_bytes());
        body.extend(*data);
        body.extend(vec![0; data.len() % 2]);
    }
    let length = body.len() as u32;
    [b"RIFF", &length.to_le_bytes()[..], &body].concat()
}

/// 擴充格式的畫布檔頭。
pub fn webp_canvas(flags: u8, width: u32, height: u32) -> [u8; 10] {
    let (width, height) = ((width - 1).to_le_bytes(), (height - 1).to_le_bytes());
    [
        flags, 0, 0, 0, width[0], width[1], width[2], height[0], height[1], height[2],
    ]
}

/// 等到檔案系統的時間前進，之後的寫入才會有不同的變更時間。
///
/// 時間的刻度可能超過十毫秒，緊接著的兩次寫入會記錄成同一刻。
pub fn wait_for_file_clock(folder: &std::path::Path) {
    let probe = folder.join("時刻.tmp");
    let now = || {
        std::fs::write(&probe, b"now").unwrap();
        std::fs::metadata(&probe).unwrap().modified().unwrap()
    };
    let start = now();
    let waited = std::time::Instant::now();
    while now() <= start {
        assert!(waited.elapsed().as_secs() < 5, "檔案系統的時間沒有前進");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    std::fs::remove_file(&probe).unwrap();
}
