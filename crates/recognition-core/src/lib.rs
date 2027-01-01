use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};

use thiserror::Error;

mod speech;
pub use speech::SpeechSession;

const MAX_ENCODED_IMAGE_BYTES: usize = 64 * 1024 * 1024;
const MAX_IMAGE_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_IMAGE_DIMENSION: u32 = 32_768;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecognitionKind {
    Ocr,
    QrCode,
    Barcode,
    Privacy,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecognitionRequest {
    pub kind: RecognitionKind,
    pub encoded_image: Vec<u8>,
    pub language: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecognitionItem {
    pub text: String,
    pub bounds: [f32; 4],
    pub confidence: Option<f32>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecognitionResponse {
    pub kind: RecognitionKind,
    pub items: Vec<RecognitionItem>,
}
#[derive(Debug, Error)]
pub enum RecognitionError {
    #[error("{} ({})", tr!(recognition_engine_unavailable), .0)]
    BackendUnavailable(String),
    #[error("{}", tr!(recognition_empty_image))]
    EmptyImage,
    #[error("{} ({})", tr!(invalid_image_data), .0)]
    InvalidImage(String),
    #[error("{} ({})", tr!(recognition_failed), .0)]
    Process(String),
    #[error("{}", tr!(recognition_canceled))]
    Cancelled,
}
pub trait RecognitionBackend: Send + Sync {
    fn recognize(
        &self,
        request: &RecognitionRequest,
    ) -> Result<RecognitionResponse, RecognitionError>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecognitionCapabilities {
    pub available: bool,
    pub backend: String,
    pub languages: Vec<String>,
    pub reason: Option<String>,
}

#[cfg(windows)]
#[path = "windows_ocr.rs"]
mod native;
#[cfg(windows)]
pub use native::WindowsOcrBackend;
#[cfg(target_os = "macos")]
#[path = "vision.rs"]
mod native;

fn requested_language(request: &RecognitionRequest) -> Option<&str> {
    request
        .language
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Read the installed language list without running a recognition request.
pub fn ocr_capabilities() -> RecognitionCapabilities {
    #[cfg(any(windows, target_os = "macos"))]
    if std::env::var_os("RITSUKAGE_TESSERACT").is_none() {
        return native::capabilities();
    }
    TesseractOcrBackend::from_environment().capabilities()
}

fn ocr(
    image: &image::GrayImage,
    language: Option<&str>,
) -> Result<Vec<RecognitionItem>, RecognitionError> {
    #[cfg(any(windows, target_os = "macos"))]
    if std::env::var_os("RITSUKAGE_TESSERACT").is_none() {
        if language.is_none() {
            let preferred = tr!(en);
            let caps = native::capabilities();
            let tag = caps.languages.iter().find(|tag| {
                tag.split('-')
                    .next()
                    .is_some_and(|base| base.eq_ignore_ascii_case(preferred))
            });
            return native::ocr(image, tag.map(String::as_str));
        }
        return native::ocr(image, language);
    }
    TesseractOcrBackend::from_environment().recognize_gray(image, language)
}

/// Accept screenshot pixels directly. OCR and both code readers share the
/// same alpha-composited grayscale representation, without a PNG round trip.
pub fn recognize_image(
    image: &image::RgbaImage,
    codes: bool,
) -> Result<Vec<RecognitionItem>, RecognitionError> {
    recognize_image_with_language(image, codes, None)
}

pub fn recognize_image_with_language(
    image: &image::RgbaImage,
    codes: bool,
    language: Option<&str>,
) -> Result<Vec<RecognitionItem>, RecognitionError> {
    check_dimensions(image.dimensions())?;
    let gray = grayscale(image);
    if codes {
        scan_codes(gray, true, true, None)
    } else {
        ocr(&gray, language.map(str::trim).filter(|s| !s.is_empty()))
    }
}

fn grayscale(image: &image::RgbaImage) -> image::GrayImage {
    image::GrayImage::from_fn(image.width(), image.height(), |x, y| {
        let [r, g, b, a] = image.get_pixel(x, y).0.map(u32::from);
        let y = (r * 77 + g * 150 + b * 29 + 128) >> 8;
        image::Luma([((y * a + 255 * (255 - a) + 127) / 255) as u8])
    })
}

pub fn decode_image(request: &RecognitionRequest) -> Result<image::DynamicImage, RecognitionError> {
    use image::ImageDecoder;
    let mut decoder = decoder(request)?;
    let orientation = decoder.orientation().map_err(invalid_image)?;
    let mut image = image::DynamicImage::from_decoder(decoder).map_err(invalid_image)?;
    image.apply_orientation(orientation);
    Ok(image)
}

fn decode_luma(request: &RecognitionRequest) -> Result<image::GrayImage, RecognitionError> {
    let image = decode_image(request)?;
    if image.color().has_alpha() {
        Ok(grayscale(&image.into_rgba8()))
    } else {
        Ok(image.into_luma8())
    }
}

fn decoder(
    request: &RecognitionRequest,
) -> Result<impl image::ImageDecoder + '_, RecognitionError> {
    use image::ImageDecoder;
    if request.encoded_image.is_empty() {
        return Err(RecognitionError::EmptyImage);
    }
    if request.encoded_image.len() > MAX_ENCODED_IMAGE_BYTES {
        return Err(RecognitionError::InvalidImage(
            tr!(recognition_image_size_limit).into(),
        ));
    }
    let decoder = image::ImageReader::new(std::io::Cursor::new(&request.encoded_image))
        .with_guessed_format()
        .map_err(invalid_image)?
        .into_decoder()
        .map_err(invalid_image)?;
    check_dimensions(decoder.dimensions())?;
    Ok(decoder)
}

fn invalid_image(e: impl std::fmt::Display) -> RecognitionError {
    RecognitionError::InvalidImage(e.to_string())
}
fn check_dimensions((width, height): (u32, u32)) -> Result<(), RecognitionError> {
    if width == 0 || height == 0 {
        return Err(RecognitionError::EmptyImage);
    }
    if width > MAX_IMAGE_DIMENSION
        || height > MAX_IMAGE_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return Err(RecognitionError::InvalidImage(
            tr!(recognition_dimension_limit).into(),
        ));
    }
    Ok(())
}

// Overlap protects characters crossing a tile edge. Each word is assigned
// to the tile containing its center, so the overlap does not duplicate text.
#[cfg(any(windows, target_os = "macos", test))]
struct Tile {
    rect: [u32; 4],
    core: [u32; 4],
}
#[cfg(any(windows, target_os = "macos", test))]
impl Tile {
    fn owns(&self, [x, y, w, h]: [f32; 4]) -> bool {
        let [l, t, r, b] = self.core.map(|v| v as f32);
        (l..r).contains(&(x + w * 0.5)) && (t..b).contains(&(y + h * 0.5))
    }
}
#[cfg(any(windows, target_os = "macos", test))]
fn tiles(width: u32, height: u32, max: u32) -> Vec<Tile> {
    fn bands(total: u32, max: u32) -> Vec<[u32; 4]> {
        if total <= max {
            return vec![[0, total, 0, total]];
        }
        let edge = (max / 8).min(64);
        let step = max - 2 * edge;
        (0..total)
            .step_by(step as usize)
            .map(|start| {
                let end = (start + step).min(total);
                let first = start.saturating_sub(edge);
                [first, (end + edge).min(total) - first, start, end]
            })
            .collect()
    }
    let mut tiles = Vec::new();
    let columns = bands(width, max);
    for [y, h, top, bottom] in bands(height, max) {
        for &[x, w, left, right] in &columns {
            tiles.push(Tile {
                rect: [x, y, w, h],
                core: [left, top, right, bottom],
            });
        }
    }
    tiles
}

#[derive(Debug, Default, Clone, Copy)]
pub struct QrCodeBackend;
impl RecognitionBackend for QrCodeBackend {
    fn recognize(
        &self,
        request: &RecognitionRequest,
    ) -> Result<RecognitionResponse, RecognitionError> {
        if request.kind != RecognitionKind::QrCode {
            return Err(RecognitionError::BackendUnavailable(
                tr!(recognition_qr_only).into(),
            ));
        }
        Ok(RecognitionResponse {
            kind: request.kind,
            items: scan_codes(decode_luma(request)?, true, false, None)?,
        })
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct BarcodeBackend;
impl RecognitionBackend for BarcodeBackend {
    fn recognize(
        &self,
        request: &RecognitionRequest,
    ) -> Result<RecognitionResponse, RecognitionError> {
        self.recognize_impl(request, None)
    }
}
impl BarcodeBackend {
    pub fn recognize_cancelable(
        &self,
        request: &RecognitionRequest,
        cancelled: &AtomicBool,
    ) -> Result<RecognitionResponse, RecognitionError> {
        self.recognize_impl(request, Some(cancelled))
    }
    fn recognize_impl(
        &self,
        request: &RecognitionRequest,
        cancelled: Option<&AtomicBool>,
    ) -> Result<RecognitionResponse, RecognitionError> {
        check_cancelled(cancelled)?;
        if request.kind != RecognitionKind::Barcode {
            return Err(RecognitionError::BackendUnavailable(
                tr!(recognition_barcode_only).into(),
            ));
        }
        Ok(RecognitionResponse {
            kind: request.kind,
            items: scan_codes(decode_luma(request)?, false, true, cancelled)?,
        })
    }
}

fn check_cancelled(token: Option<&AtomicBool>) -> Result<(), RecognitionError> {
    if token.is_some_and(|v| v.load(Ordering::Acquire)) {
        Err(RecognitionError::Cancelled)
    } else {
        Ok(())
    }
}

fn push_code(
    items: &mut Vec<RecognitionItem>,
    text: String,
    [left, top, right, bottom]: [f32; 4],
    w: u32,
    h: u32,
) {
    let x = left.clamp(0., (w - 1) as f32);
    let y = top.clamp(0., (h - 1) as f32);
    let width = (right.min(w as f32) - x).max(1.);
    let height = (bottom.min(h as f32) - y).max(1.);
    let duplicate = items.iter().any(|item| {
        let [a, b, c, d] = item.bounds;
        item.text == text && (x + width).min(a + c) > x.max(a) && (y + height).min(b + d) > y.max(b)
    });
    if !duplicate {
        items.push(RecognitionItem {
            text,
            bounds: [x, y, width, height],
            confidence: Some(1.),
        });
    }
}

fn detect_barcodes(gray: &image::GrayImage) -> Result<Vec<rxing::RXingResult>, RecognitionError> {
    use rxing::{
        common::HybridBinarizer,
        multi::{GenericMultipleBarcodeReader, MultipleBarcodeReader},
        BinaryBitmap, DecodeHints, Luma8Source, MultiUseMultiFormatReader,
    };
    // Cropped searches borrow the original luma plane even on 4K captures.
    let source = Luma8Source::new_with_slice(gray.as_raw(), gray.width(), gray.height())
        .map_err(invalid_image)?;
    let mut bitmap = BinaryBitmap::new(HybridBinarizer::new(source));
    let hints = DecodeHints {
        TryHarder: Some(true),
        ..Default::default()
    };
    let mut scanner = GenericMultipleBarcodeReader::new(MultiUseMultiFormatReader::default());
    Ok(scanner
        .decode_multiple_with_hints(&mut bitmap, &hints)
        .unwrap_or_default())
}

pub fn recognize_codes(
    gray: image::GrayImage,
    cancelled: &AtomicBool,
) -> Result<Vec<RecognitionItem>, RecognitionError> {
    check_dimensions(gray.dimensions())?;
    scan_codes(gray, true, true, Some(cancelled))
}

fn scan_codes(
    mut gray: image::GrayImage,
    qr: bool,
    barcodes: bool,
    cancelled: Option<&AtomicBool>,
) -> Result<Vec<RecognitionItem>, RecognitionError> {
    let (w, h) = gray.dimensions();
    let mut items = Vec::new();
    for invert in [false, true] {
        check_cancelled(cancelled)?;
        if invert {
            image::imageops::invert(&mut gray);
        }
        if qr && w >= 21 && h >= 21 {
            let mut prepared = rqrr::PreparedImage::prepare(gray.clone());
            for grid in prepared.detect_grids() {
                let Ok((_, text)) = grid.decode() else {
                    continue;
                };
                let bounds =
                    grid.bounds
                        .iter()
                        .fold([w as f32, h as f32, 0., 0.], |[l, t, r, b], p| {
                            [
                                l.min(p.x as f32),
                                t.min(p.y as f32),
                                r.max(p.x as f32),
                                b.max(p.y as f32),
                            ]
                        });
                push_code(&mut items, text, bounds, w, h);
            }
        }
        check_cancelled(cancelled)?;
        if barcodes {
            let mut found = detect_barcodes(&gray)?;
            if found.is_empty() {
                if let Ok(code) = rxing::helpers::detect_in_luma_slice(gray.as_raw(), w, h, None) {
                    found.push(code);
                } else {
                    for row in [h / 2, h / 3, 2 * h / 3] {
                        let off = (row * w) as usize;
                        let pixels = &gray.as_raw()[off..off + w as usize];
                        if let Ok(mut code) =
                            rxing::helpers::detect_in_luma_slice(pixels, w, 1, None)
                        {
                            for point in code.getPointsMut() {
                                point.y += row as f32;
                            }
                            found.push(code);
                            break;
                        }
                    }
                }
            }
            for code in found {
                let (l, t, r, b) = barcode_bounds(&code, w, h);
                push_code(&mut items, code.getText().to_owned(), [l, t, r, b], w, h);
            }
        } else if items.is_empty() {
            if let Ok(code) = rxing::helpers::detect_in_luma_slice(
                gray.as_raw(),
                w,
                h,
                Some(rxing::BarcodeFormat::QR_CODE),
            ) {
                let (l, t, r, b) = barcode_bounds(&code, w, h);
                push_code(&mut items, code.getText().to_owned(), [l, t, r, b], w, h);
            }
        }
    }
    check_cancelled(cancelled)?;
    Ok(items)
}

fn barcode_bounds(decoded: &rxing::RXingResult, width: u32, height: u32) -> (f32, f32, f32, f32) {
    let Some(first) = decoded.getPoints().first() else {
        return (0.0, 0.0, width as f32, height as f32);
    };
    decoded.getPoints().iter().skip(1).fold(
        (first.x, first.y, first.x, first.y),
        |(left, top, right, bottom), point| {
            (
                left.min(point.x),
                top.min(point.y),
                right.max(point.x),
                bottom.max(point.y),
            )
        },
    )
}

#[derive(Debug, Default, Clone, Copy)]
pub struct BuiltinRecognition;

impl RecognitionBackend for BuiltinRecognition {
    fn recognize(
        &self,
        request: &RecognitionRequest,
    ) -> Result<RecognitionResponse, RecognitionError> {
        match request.kind {
            RecognitionKind::QrCode => QrCodeBackend.recognize(request),
            RecognitionKind::Ocr => Ok(RecognitionResponse {
                kind: request.kind,
                items: ocr(&decode_luma(request)?, requested_language(request))?,
            }),
            RecognitionKind::Barcode => BarcodeBackend.recognize(request),
            RecognitionKind::Privacy => {
                PrivacyDetectionBackend::from_environment().recognize(request)
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct TesseractOcrBackend {
    pub executable: PathBuf,
    pub language: String,
}

pub fn tess_language(tag: &str) -> String {
    let tag = tag.split('.').next().unwrap_or(tag);
    let norm = tag.to_ascii_lowercase().replace('_', "-");
    let id = match norm.as_str() {
        "zh-hant-vert" => "chi_tra_vert",
        "zh-hans-vert" => "chi_sim_vert",
        "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant" => "chi_tra",
        "ja-vert" => "jpn_vert",
        "ko-vert" => "kor_vert",
        _ => match norm.split('-').next().unwrap_or_default() {
            "zh" => "chi_sim",
            "en" => "eng",
            "ja" => "jpn",
            "ko" => "kor",
            "fr" => "fra",
            "de" => "deu",
            "es" => "spa",
            "it" => "ita",
            "ru" => "rus",
            "pt" => "por",
            "ar" => "ara",
            "hi" => "hin",
            "nl" => "nld",
            "pl" => "pol",
            "tr" => "tur",
            "uk" => "ukr",
            "vi" => "vie",
            "th" => "tha",
            _ => tag,
        },
    };
    id.to_owned()
}

impl TesseractOcrBackend {
    pub fn from_environment() -> Self {
        Self {
            executable: std::env::var_os("RITSUKAGE_TESSERACT")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("tesseract")),
            language: std::env::var("RITSUKAGE_TESSERACT_LANG").unwrap_or_default(),
        }
    }

    fn command(&self) -> Command {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let mut command = Command::new(&self.executable);
            command.creation_flags(0x08000000);
            command
        }
        #[cfg(not(windows))]
        Command::new(&self.executable)
    }

    pub fn capabilities(&self) -> RecognitionCapabilities {
        let mut caps = RecognitionCapabilities {
            available: false,
            backend: "tesseract".into(),
            languages: Vec::new(),
            reason: None,
        };
        match self.command().arg("--list-langs").output() {
            Ok(out) if out.status.success() => {
                caps.languages = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .map(str::trim)
                    .filter(|id| {
                        !id.is_empty()
                            && *id != "osd"
                            && id
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"_-/".contains(&b))
                    })
                    .map(str::to_owned)
                    .collect();
                caps.available = !caps.languages.is_empty();
                if !caps.available {
                    caps.reason = Some(tr!(tesseract_no_language_packs).into());
                }
            }
            Ok(out) => {
                let reason = String::from_utf8_lossy(&out.stderr);
                caps.reason = Some(tr!(
                    tesseract_list_languages_failed,
                    out.status,
                    reason.trim()
                ));
            }
            Err(e) => caps.reason = Some(tr!(tesseract_install_required, e)),
        }
        caps
    }

    fn language(&self, language: Option<&str>) -> Result<String, RecognitionError> {
        if let Some(tag) = language {
            return Ok(tess_language(tag));
        }
        if !self.language.trim().is_empty() {
            return Ok(tess_language(&self.language));
        }
        let caps = self.capabilities();
        let first = caps
            .languages
            .first()
            .ok_or_else(|| RecognitionError::BackendUnavailable(caps.reason.unwrap_or_default()))?;
        let preferred = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .iter()
            .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
            .map(|v| tess_language(&v))
            .unwrap_or_else(|| "eng".into());
        let id = caps
            .languages
            .iter()
            .find(|id| *id == tr!(eng))
            .or_else(|| caps.languages.iter().find(|id| **id == preferred))
            .or_else(|| caps.languages.iter().find(|id| *id == "eng"))
            .unwrap_or(first);
        if id != "eng" && caps.languages.iter().any(|id| id == "eng") {
            Ok(format!("{id}+eng"))
        } else {
            Ok(id.clone())
        }
    }

    // PGM and TSV use pipes. Screenshots and recognition results never need
    // a temporary file, even when the input was pasted from the clipboard.
    fn recognize_gray(
        &self,
        image: &image::GrayImage,
        language: Option<&str>,
    ) -> Result<Vec<RecognitionItem>, RecognitionError> {
        use std::{io::Write, process::Stdio};
        let (w, h) = image.dimensions();
        let language = self.language(language)?;
        let mut child = self
            .command()
            .args(["stdin", "stdout", "-l", &language, "--psm", "3", "tsv"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| RecognitionError::BackendUnavailable(tr!(tesseract_start_failed, e)))?;
        let mut input = child.stdin.take().unwrap();
        let (output, sent) = std::thread::scope(|scope| {
            let writer = scope.spawn(move || -> std::io::Result<()> {
                write!(input, "P5\n{w} {h}\n255\n")?;
                input.write_all(image.as_raw())
            });
            (child.wait_with_output(), writer.join().unwrap())
        });
        let out = output.map_err(|e| RecognitionError::Process(e.to_string()))?;
        if !out.status.success() {
            let reason = String::from_utf8_lossy(&out.stderr);
            return Err(RecognitionError::Process(tr!(
                tesseract_recognition_failed,
                out.status,
                reason.trim()
            )));
        }
        sent.map_err(|e| RecognitionError::Process(e.to_string()))?;
        Ok(parse_tesseract_tsv(
            &String::from_utf8_lossy(&out.stdout),
            w,
            h,
            RecognitionKind::Ocr,
        )?
        .items)
    }
}
impl RecognitionBackend for TesseractOcrBackend {
    fn recognize(
        &self,
        request: &RecognitionRequest,
    ) -> Result<RecognitionResponse, RecognitionError> {
        if request.kind != RecognitionKind::Ocr {
            return Err(RecognitionError::BackendUnavailable(
                tr!(tesseract_ocr_only).into(),
            ));
        }
        Ok(RecognitionResponse {
            kind: request.kind,
            items: self.recognize_gray(&decode_luma(request)?, requested_language(request))?,
        })
    }
}

#[derive(Debug, Clone)]
pub struct OnnxOcrBackend {
    pub model_path: PathBuf,
}

impl OnnxOcrBackend {
    pub fn from_environment() -> Self {
        Self {
            model_path: std::env::var_os("RITSUKAGE_ONNX_OCR_MODEL")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    directories::ProjectDirs::from("", "Ritsukage", "RitsukageCapture")
                        .map(|directories| {
                            directories
                                .data_dir()
                                .join("components/recognition/text.onnx")
                        })
                        .unwrap_or_else(|| PathBuf::from("components/recognition/text.onnx"))
                }),
        }
    }

    pub fn capabilities(&self) -> RecognitionCapabilities {
        let exists = self.model_path.is_file();
        RecognitionCapabilities {
            available: false,
            backend: "onnx-offline".into(),
            languages: Vec::new(),
            reason: Some(if exists {
                tr!(onnx_runtime_adapter_missing).into()
            } else {
                tr!(onnx_ocr_model_missing, self.model_path.display())
            }),
        }
    }
}

impl RecognitionBackend for OnnxOcrBackend {
    fn recognize(
        &self,
        request: &RecognitionRequest,
    ) -> Result<RecognitionResponse, RecognitionError> {
        validate_image(request)?;
        Err(RecognitionError::BackendUnavailable(
            self.capabilities()
                .reason
                .unwrap_or_else(|| tr!(onnx_ocr_unavailable).into()),
        ))
    }
}

fn parse_tesseract_tsv(
    tsv: &str,
    width: u32,
    height: u32,
    kind: RecognitionKind,
) -> Result<RecognitionResponse, RecognitionError> {
    let mut items = Vec::new();
    for (index, line) in tsv.lines().enumerate() {
        if index == 0 {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() < 12 || fields[0] != "5" {
            continue;
        }
        let text = fields[11].trim();
        if text.is_empty() {
            continue;
        }
        let left = fields[6].parse::<i32>().unwrap_or(0).clamp(0, width as i32) as f32;
        let top = fields[7]
            .parse::<i32>()
            .unwrap_or(0)
            .clamp(0, height as i32) as f32;
        let right =
            (left as i32 + fields[8].parse::<i32>().unwrap_or(0)).clamp(0, width as i32) as f32;
        let bottom =
            (top as i32 + fields[9].parse::<i32>().unwrap_or(0)).clamp(0, height as i32) as f32;
        let confidence = fields[10]
            .parse::<f32>()
            .ok()
            .filter(|value| value.is_finite() && *value >= 0.0)
            .map(|value| value / 100.0);
        items.push(RecognitionItem {
            text: text.into(),
            bounds: [left, top, (right - left).max(0.0), (bottom - top).max(0.0)],
            confidence,
        });
    }
    Ok(RecognitionResponse { kind, items })
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PrivacyDetectionBackend;
impl PrivacyDetectionBackend {
    pub fn from_environment() -> Self {
        Self
    }
}
impl RecognitionBackend for PrivacyDetectionBackend {
    fn recognize(
        &self,
        request: &RecognitionRequest,
    ) -> Result<RecognitionResponse, RecognitionError> {
        if request.kind != RecognitionKind::Privacy {
            return Err(RecognitionError::BackendUnavailable(
                tr!(recognition_privacy_only).into(),
            ));
        }
        let recognized = ocr(&decode_luma(request)?, requested_language(request))?;
        let mut output = Vec::new();
        let mut lines: BTreeMap<i32, Vec<&RecognitionItem>> = BTreeMap::new();
        for item in &recognized {
            lines
                .entry(item.bounds[1].round() as i32)
                .or_default()
                .push(item);
        }
        for words in lines.values_mut() {
            words.sort_by(|a, b| a.bounds[0].total_cmp(&b.bounds[0]));
            let line = words
                .iter()
                .map(|item| item.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            if let Some(kind) = classify_sensitive(&line) {
                let left = words
                    .iter()
                    .map(|item| item.bounds[0])
                    .fold(f32::INFINITY, f32::min);
                let top = words
                    .iter()
                    .map(|item| item.bounds[1])
                    .fold(f32::INFINITY, f32::min);
                let right = words
                    .iter()
                    .map(|item| item.bounds[0] + item.bounds[2])
                    .fold(0.0, f32::max);
                let bottom = words
                    .iter()
                    .map(|item| item.bounds[1] + item.bounds[3])
                    .fold(0.0, f32::max);
                output.push(RecognitionItem {
                    text: format!("{kind}:{line}"),
                    bounds: [left, top, right - left, bottom - top],
                    confidence: words
                        .iter()
                        .filter_map(|item| item.confidence)
                        .reduce(f32::min),
                });
                continue;
            }
            for word in words.iter() {
                if let Some(kind) = classify_sensitive(&word.text) {
                    output.push(RecognitionItem {
                        text: format!("{kind}:{}", word.text),
                        bounds: word.bounds,
                        confidence: word.confidence,
                    });
                }
            }
        }
        Ok(RecognitionResponse {
            kind: request.kind,
            items: output,
        })
    }
}

fn classify_sensitive(value: &str) -> Option<&'static str> {
    let compact: String = value
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    if compact.contains('@')
        && compact.split('@').count() == 2
        && compact.rsplit_once('.').is_some()
    {
        return Some("email");
    }
    let digits: String = compact
        .chars()
        .filter(|character| character.is_ascii_digit())
        .collect();
    let identity = if digits.len() == 17 && compact.ends_with(['X', 'x']) {
        format!("{digits}X")
    } else {
        digits.clone()
    };
    if valid_identity(&identity) {
        return Some("identity");
    }
    if (13..=19).contains(&digits.len()) && valid_card(&digits) {
        return Some("payment-card");
    }
    if digits.len() >= 10
        && (compact.starts_with('+') || digits.starts_with("1") || compact.contains('-'))
    {
        return Some("phone");
    }
    None
}

fn valid_card(digits: &str) -> bool {
    if digits.len() < 13
        || digits
            .chars()
            .all(|character| character == digits.chars().next().unwrap_or('0'))
    {
        return false;
    }
    let mut sum = 0u32;
    let mut twice = false;
    for character in digits.chars().rev() {
        let mut value = character.to_digit(10).unwrap_or(0);
        if twice {
            value *= 2;
            if value > 9 {
                value -= 9;
            }
        }
        sum += value;
        twice = !twice;
    }
    sum % 10 == 0
}

fn valid_identity(digits: &str) -> bool {
    if digits.len() != 18 {
        return false;
    }
    let Some(date) = digits.get(6..14) else {
        return false;
    };
    let year = date[0..4].parse::<u32>().ok();
    let month = date[4..6].parse::<u32>().ok();
    let day = date[6..8].parse::<u32>().ok();
    if year.is_none()
        || month.is_none()
        || day.is_none()
        || !(1800..=2100).contains(&year.unwrap())
        || !(1..=12).contains(&month.unwrap())
        || !(1..=31).contains(&day.unwrap())
    {
        return false;
    }
    let weights = [7u32, 9, 10, 5, 8, 4, 2, 1, 6, 3, 7, 9, 10, 5, 8, 4, 2];
    let checksums = b"10X98765432";
    let sum: u32 = digits.as_bytes()[..17]
        .iter()
        .zip(weights)
        .map(|(digit, weight)| ((*digit - b'0') as u32) * weight)
        .sum();
    digits.as_bytes()[17].to_ascii_uppercase() == checksums[(sum % 11) as usize]
}

pub fn validate_image(request: &RecognitionRequest) -> Result<(u32, u32), RecognitionError> {
    use image::ImageDecoder;
    Ok(decoder(request)?.dimensions())
}
pub struct UnavailableBackend {
    pub reason: String,
}
impl RecognitionBackend for UnavailableBackend {
    fn recognize(
        &self,
        request: &RecognitionRequest,
    ) -> Result<RecognitionResponse, RecognitionError> {
        validate_image(request)?;
        Err(RecognitionError::BackendUnavailable(self.reason.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qr_reads_transparent_and_inverted_symbols() {
        // Version 1-L, 21 modules per row, quiet zone of four modules.
        let rows: [u32; 21] = [
            0x1fd97f, 0x104941, 0x17555d, 0x17525d, 0x175c5d, 0x104041, 0x1fd57f, 0x000c00,
            0x1e549d, 0x0f19b1, 0x0ed9a3, 0x08353b, 0x1cc268, 0x001ed3, 0x1fcc30, 0x10449c,
            0x174056, 0x175d02, 0x1757c8, 0x105ce1, 0x1fd1fc,
        ];
        for inverted in [false, true] {
            let image = image::RgbaImage::from_fn(145, 145, |x, y| {
                let (x, y) = (x / 5, y / 5);
                let mark = (4..25).contains(&x)
                    && (4..25).contains(&y)
                    && rows[y as usize - 4] & (1 << (24 - x)) != 0;
                image::Rgba(match (inverted, mark) {
                    (true, true) => [255, 255, 255, 255],
                    (false, false) => [0, 0, 0, 0],
                    _ => [0, 0, 0, 255],
                })
            });
            let items = recognize_image(&image, true).unwrap();
            assert_eq!(
                items
                    .iter()
                    .filter(|item| item.text == "RitsukageGif")
                    .count(),
                1
            );
        }
    }

    #[test]
    fn long_screenshot_tiles_overlap_but_each_center_is_owned_once() {
        let tiles = tiles(300, 12000, 2600);
        assert!(tiles.iter().all(|tile| tile.rect[3] <= 2600));
        for y in [0., 2460., 2464., 2468., 5600., 11980.] {
            assert_eq!(
                tiles
                    .iter()
                    .filter(|tile| tile.owns([8., y, 48., 16.]))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn tesseract_matches_language_tags_and_accepts_native_ids() {
        assert_eq!(tess_language("zh_CN.UTF-8"), "chi_sim");
        assert_eq!(tess_language("zh-Hant"), "chi_tra");
        assert_eq!(tess_language("ja-vert"), "jpn_vert");
        assert_eq!(tess_language("chi_sim+eng"), "chi_sim+eng");
    }

    #[test]
    fn rejects_empty_and_malformed_images() {
        let backend = UnavailableBackend {
            reason: "未配置 OCR".into(),
        };
        let request = RecognitionRequest {
            kind: RecognitionKind::Ocr,
            encoded_image: Vec::new(),
            language: None,
        };
        assert!(matches!(
            backend.recognize(&request),
            Err(RecognitionError::EmptyImage)
        ));
        let request = RecognitionRequest {
            encoded_image: vec![1, 2, 3],
            ..request
        };
        assert!(matches!(
            backend.recognize(&request),
            Err(RecognitionError::InvalidImage(_))
        ));
    }

    #[test]
    fn validates_png_dimensions_before_backend_error() {
        let image = image::RgbaImage::from_pixel(2, 3, image::Rgba([255, 0, 0, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let dimensions = validate_image(&RecognitionRequest {
            kind: RecognitionKind::Privacy,
            encoded_image: bytes,
            language: None,
        })
        .unwrap();
        assert_eq!(dimensions, (2, 3));
    }

    #[test]
    fn qr_backend_returns_empty_result_for_valid_blank_image() {
        let image = image::GrayImage::from_pixel(32, 32, image::Luma([255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageLuma8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let response = QrCodeBackend
            .recognize(&RecognitionRequest {
                kind: RecognitionKind::QrCode,
                encoded_image: bytes,
                language: None,
            })
            .unwrap();
        assert!(response.items.is_empty());
    }

    #[test]
    fn barcode_backend_returns_empty_result_for_valid_blank_image() {
        let image = image::GrayImage::from_pixel(160, 80, image::Luma([255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageLuma8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let response = BarcodeBackend
            .recognize(&RecognitionRequest {
                kind: RecognitionKind::Barcode,
                encoded_image: bytes,
                language: None,
            })
            .unwrap();
        assert!(response.items.is_empty());
    }

    #[test]
    fn barcode_backend_decodes_real_code128_symbol() {
        // Code 128-B: start B, ABC, checksum 1, stop. Each entry is the
        // alternating black/white module widths from ISO/IEC 15417.
        // Start B, values 33/34/35 (A/B/C), checksum 1, stop.
        let patterns = ["211214", "111323", "131123", "131321", "222122", "2331112"];
        let scale = 3_u32;
        let quiet = 10_u32;
        let modules: u32 = quiet * 2
            + patterns
                .iter()
                .map(|pattern| {
                    pattern
                        .bytes()
                        .map(|byte| u32::from(byte - b'0'))
                        .sum::<u32>()
                })
                .sum::<u32>();
        let mut image = image::GrayImage::from_pixel(modules * scale, 100, image::Luma([255]));
        let mut x = quiet * scale;
        for pattern in patterns {
            let mut black = true;
            for width in pattern.bytes().map(|byte| u32::from(byte - b'0')) {
                if black {
                    for y in 10..90 {
                        for dx in 0..width * scale {
                            image.put_pixel(x + dx, y, image::Luma([0]));
                        }
                    }
                }
                x += width * scale;
                black = !black;
            }
        }
        let mut bytes = Vec::new();
        image::DynamicImage::ImageLuma8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let response = BarcodeBackend
            .recognize(&RecognitionRequest {
                kind: RecognitionKind::Barcode,
                encoded_image: bytes,
                language: None,
            })
            .unwrap();
        assert!(response.items.iter().any(|item| item.text == "ABC"));
    }

    #[test]
    fn barcode_backend_honors_cancellation_before_native_decode() {
        let image = image::GrayImage::from_pixel(32, 32, image::Luma([255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageLuma8(image)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        let cancelled = AtomicBool::new(true);
        let error = BarcodeBackend.recognize_cancelable(
            &RecognitionRequest {
                kind: RecognitionKind::Barcode,
                encoded_image: bytes,
                language: None,
            },
            &cancelled,
        );
        assert!(matches!(error, Err(RecognitionError::Cancelled)));
    }

    #[test]
    fn parses_tesseract_tsv_word_bounds_and_confidence() {
        let tsv = "level\tpage_num\tblock_num\tpar_num\tline_num\tword_num\tleft\ttop\twidth\theight\tconf\ttext\n5\t1\t1\t1\t1\t1\t4\t6\t30\t12\t91.5\tHello\n";
        let response = parse_tesseract_tsv(tsv, 100, 100, RecognitionKind::Ocr).unwrap();
        assert_eq!(response.items.len(), 1);
        assert_eq!(response.items[0].text, "Hello");
        assert_eq!(response.items[0].bounds, [4.0, 6.0, 30.0, 12.0]);
        assert!((response.items[0].confidence.unwrap() - 0.915).abs() < 0.001);
    }

    #[test]
    fn privacy_patterns_match_old_candidate_rules() {
        assert_eq!(classify_sensitive("test@example.com"), Some("email"));
        assert_eq!(
            classify_sensitive("4111 1111 1111 1111"),
            Some("payment-card")
        );
        assert_eq!(classify_sensitive("+86 138 0013 8000"), Some("phone"));
        assert_eq!(classify_sensitive("not-sensitive"), None);
    }

    #[test]
    fn onnx_capability_reports_missing_model_without_claiming_support() {
        let backend = OnnxOcrBackend {
            model_path: PathBuf::from("does-not-exist.onnx"),
        };
        let capabilities = backend.capabilities();
        assert!(!capabilities.available);
        assert!(capabilities.reason.unwrap().contains("does-not-exist.onnx"));
    }
}
