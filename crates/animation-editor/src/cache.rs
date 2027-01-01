//! Spill immutable frame buffers to short-lived files. A frame, its undo
//! entries and a running export can all refer to the same bytes.
use crate::AnimationError;
use flate2::{read::DeflateDecoder, write::DeflateEncoder, Compression};
use std::{
    borrow::Cow,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex, Weak,
    },
};

const RESIDENT: usize = 96 * 1024 * 1024;
const SEGMENT: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct Cache {
    resident: Arc<AtomicUsize>,
    segment: Weak<Mutex<File>>,
    end: u64,
}

#[derive(Debug)]
pub struct CachedPixels(Backing);

#[derive(Debug)]
enum Backing {
    Memory {
        bytes: Vec<u8>,
        resident: Arc<AtomicUsize>,
    },
    File {
        segment: Arc<Mutex<File>>,
        offset: u64,
        compressed: u64,
        length: usize,
    },
}
impl Drop for CachedPixels {
    fn drop(&mut self) {
        if let Backing::Memory { bytes, resident } = &self.0 {
            resident.fetch_sub(bytes.capacity(), Ordering::Relaxed);
        }
    }
}

pub trait PixelSource: Sized {
    fn store(cache: &mut Cache, bytes: Vec<u8>) -> Result<Arc<Self>, AnimationError>;
    fn read(&self) -> io::Result<Cow<'_, [u8]>>;
    fn history_bytes(&self) -> usize;
    fn validate_size(bytes: usize, count: usize) -> Result<(), AnimationError>;
}

// Existing scripting and pin callers expose Arc<Vec<u8>> directly.
impl PixelSource for Vec<u8> {
    fn store(_: &mut Cache, bytes: Vec<u8>) -> Result<Arc<Self>, AnimationError> {
        Ok(Arc::new(bytes))
    }
    fn read(&self) -> io::Result<Cow<'_, [u8]>> {
        Ok(Cow::Borrowed(self))
    }
    fn history_bytes(&self) -> usize {
        self.capacity()
    }
    fn validate_size(bytes: usize, count: usize) -> Result<(), AnimationError> {
        if count > 768 * 1024 * 1024 / bytes {
            return Err(AnimationError::TooLarge);
        }
        Ok(())
    }
}

impl PixelSource for CachedPixels {
    fn store(cache: &mut Cache, bytes: Vec<u8>) -> Result<Arc<Self>, AnimationError> {
        let length = bytes.len();
        if cache
            .resident
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                let used = n + bytes.capacity();
                (used <= RESIDENT).then_some(used)
            })
            .is_ok()
        {
            return Ok(Arc::new(Self(Backing::Memory {
                bytes,
                resident: Arc::clone(&cache.resident),
            })));
        }
        // A weak writer reference lets a segment disappear immediately once
        // the last history entry, current frame or export releases it.
        let segment = match cache.segment.upgrade().filter(|_| cache.end < SEGMENT) {
            Some(segment) => segment,
            None => {
                let file = Arc::new(Mutex::new(tempfile::tempfile()?));
                cache.segment = Arc::downgrade(&file);
                file
            }
        };
        let mut file = segment.lock().unwrap();
        let offset = file.seek(SeekFrom::End(0))?;
        let mut encoder = DeflateEncoder::new(&mut *file, Compression::fast());
        encoder.write_all(&bytes)?;
        cache.end = encoder.finish()?.stream_position()?;
        drop(file);
        Ok(Arc::new(Self(Backing::File {
            segment,
            offset,
            compressed: cache.end - offset,
            length,
        })))
    }
    fn read(&self) -> io::Result<Cow<'_, [u8]>> {
        match &self.0 {
            Backing::Memory { bytes, .. } => Ok(Cow::Borrowed(bytes)),
            Backing::File {
                segment,
                offset,
                compressed,
                length,
            } => {
                let mut file = segment.lock().unwrap();
                file.seek(SeekFrom::Start(*offset))?;
                let mut output = vec![0; *length];
                DeflateDecoder::new((&mut *file).take(*compressed)).read_exact(&mut output)?;
                Ok(Cow::Owned(output))
            }
        }
    }
    fn history_bytes(&self) -> usize {
        match &self.0 {
            Backing::Memory { bytes, .. } => bytes.capacity(),
            Backing::File { compressed, .. } => *compressed as usize,
        }
    }
    fn validate_size(bytes: usize, count: usize) -> Result<(), AnimationError> {
        // Cap both a full traversal and metadata for animations of tiny frames.
        if count > 250_000 || count as u64 * bytes as u64 > 64 * 1024 * 1024 * 1024 {
            return Err(AnimationError::CacheLimit);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AnimationDocument, CachedAnimationDocument, PixelEffect, PixelEffectKind};
    use image::{Rgba, RgbaImage};
    use ritsukage_image_codecs::AnimationFormat;

    #[test]
    fn shared_spilled_frames_survive_edits_undo_and_export() {
        // Reserve the memory budget without allocating a large test fixture.
        let cache = Cache::default();
        cache.resident.store(RESIDENT, Ordering::Relaxed);
        let first = RgbaImage::from_pixel(3, 2, Rgba([10, 20, 30, 255]));
        let mut doc = CachedAnimationDocument::from_image(first, cache).unwrap();
        let segment = doc.cache.segment.clone();
        doc.duplicate(&[0]).unwrap();
        let saved = doc.revision();
        doc.apply_effects(
            &[0, 1],
            &[PixelEffect {
                kind: PixelEffectKind::Invert,
                ..Default::default()
            }],
        )
        .unwrap();
        assert!(Arc::ptr_eq(&doc.frames[0].pixels, &doc.frames[1].pixels));
        let export = doc.frames[1].clone();
        let edited = doc.revision();
        assert!(doc.undo());
        assert_eq!(doc.revision(), saved);
        let bytes = doc.export(AnimationFormat::Apng).unwrap();
        let roundtrip = AnimationDocument::decode(&bytes).unwrap();
        assert_eq!(&roundtrip.frames[0].pixels[..4], &[10, 20, 30, 255]);
        assert_eq!(roundtrip.frames.len(), 2);
        assert!(matches!(
            CachedAnimationDocument::decode_reader(
                io::Cursor::new(&bytes),
                doc.cache.clone(),
                |count| count < 2
            ),
            Err(AnimationError::Cancelled)
        ));
        doc.set_delay(&[0], 50).unwrap();
        assert_ne!(doc.revision(), edited);
        drop(doc);
        assert_eq!(&export.pixels.read().unwrap()[..4], &[245, 235, 225, 255]);
        drop(export);
        assert!(segment.upgrade().is_none());
    }
}
