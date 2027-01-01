use super::*;
use windows::{
    core::{Error, HSTRING},
    Globalization::Language,
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED},
};

pub(super) struct Apartment(bool);
impl Apartment {
    pub(super) fn open() -> Result<Self, RecognitionError> {
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Ok(Self(true)),
            // An existing single-threaded apartment belongs to the caller.
            Err(e) if e.code().0 as u32 == 0x80010106 => Ok(Self(false)),
            Err(e) => Err(unavailable(e)),
        }
    }
}
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                RoUninitialize();
            }
        }
    }
}

fn unavailable(error: Error) -> RecognitionError {
    RecognitionError::BackendUnavailable(tr!(windows_ocr_unavailable, error))
}

fn process(error: Error) -> RecognitionError {
    RecognitionError::Process(error.to_string())
}

fn languages() -> Result<Vec<String>, RecognitionError> {
    let _apartment = Apartment::open()?;
    let list = OcrEngine::AvailableRecognizerLanguages().map_err(unavailable)?;
    (0..list.Size().map_err(unavailable)?)
        .map(|index| {
            let language = list.GetAt(index).map_err(unavailable)?;
            language
                .LanguageTag()
                .map(|tag| tag.to_string_lossy())
                .map_err(unavailable)
        })
        .collect()
}

pub(super) fn capabilities() -> RecognitionCapabilities {
    match languages() {
        Ok(languages) => RecognitionCapabilities {
            available: !languages.is_empty(),
            backend: "windows".into(),
            reason: languages
                .is_empty()
                .then(|| tr!(windows_ocr_no_language_packs).into()),
            languages,
        },
        Err(e) => RecognitionCapabilities {
            available: false,
            backend: "windows".into(),
            reason: Some(e.to_string()),
            languages: Vec::new(),
        },
    }
}

fn engine(language: Option<&str>) -> Result<OcrEngine, RecognitionError> {
    if let Some(tag) = language {
        let language = Language::CreateLanguage(&HSTRING::from(tag)).map_err(unavailable)?;
        OcrEngine::TryCreateFromLanguage(&language).map_err(|_| {
            RecognitionError::BackendUnavailable(tr!(windows_ocr_language_pack_missing, tag))
        })
    } else {
        OcrEngine::TryCreateFromUserProfileLanguages()
            .or_else(|_| {
                let list = OcrEngine::AvailableRecognizerLanguages()?;
                OcrEngine::TryCreateFromLanguage(&list.GetAt(0)?)
            })
            .map_err(unavailable)
    }
}

pub(super) fn ocr(
    image: &image::GrayImage,
    language: Option<&str>,
) -> Result<Vec<RecognitionItem>, RecognitionError> {
    let _apartment = Apartment::open()?;
    let engine = engine(language)?;
    let max = OcrEngine::MaxImageDimension().map_err(unavailable)?;
    let mut items = vec![];
    for tile in tiles(image.width(), image.height(), max) {
        let [x, y, w, h] = tile.rect;
        let writer = DataWriter::new().map_err(process)?;
        if w == image.width() {
            let start = (y * w) as usize;
            writer
                .WriteBytes(&image.as_raw()[start..start + (w * h) as usize])
                .map_err(process)?;
        } else {
            for line in y..y + h {
                let start = (line * image.width() + x) as usize;
                writer
                    .WriteBytes(&image.as_raw()[start..start + w as usize])
                    .map_err(process)?;
            }
        }
        let buffer = writer.DetachBuffer().map_err(process)?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
            &buffer,
            BitmapPixelFormat::Gray8,
            w as i32,
            h as i32,
        )
        .map_err(process)?;
        drop(buffer);
        let result = engine
            .RecognizeAsync(&bitmap)
            .map_err(process)?
            .join()
            .map_err(process)?;
        bitmap.Close().map_err(process)?;
        let lines = result.Lines().map_err(process)?;
        for i in 0..lines.Size().map_err(process)? {
            let words = lines.GetAt(i).map_err(process)?.Words().map_err(process)?;
            for j in 0..words.Size().map_err(process)? {
                let word = words.GetAt(j).map_err(process)?;
                let b = word.BoundingRect().map_err(process)?;
                let bounds = [b.X + x as f32, b.Y + y as f32, b.Width, b.Height];
                if tile.owns(bounds) {
                    items.push(RecognitionItem {
                        text: word.Text().map_err(process)?.to_string_lossy(),
                        bounds,
                        confidence: None,
                    });
                }
            }
        }
    }
    Ok(items)
}

#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsOcrBackend;
impl WindowsOcrBackend {
    pub fn capabilities(&self) -> RecognitionCapabilities {
        capabilities()
    }
}
impl RecognitionBackend for WindowsOcrBackend {
    fn recognize(
        &self,
        request: &RecognitionRequest,
    ) -> Result<RecognitionResponse, RecognitionError> {
        let image = decode_luma(request)?;
        if request.kind != RecognitionKind::Ocr {
            return Err(RecognitionError::BackendUnavailable(
                tr!(windows_ocr_text_only).into(),
            ));
        }
        Ok(RecognitionResponse {
            kind: request.kind,
            items: ocr(&image, requested_language(request))?,
        })
    }
}
