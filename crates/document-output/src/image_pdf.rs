use super::layout::{page_layouts, DocumentOutputOptions, DocumentPageLayout, MAX_PAGES};
use crate::DocumentError;
use flate2::{write::ZlibEncoder, Compression};
use image::{codecs::jpeg::JpegEncoder, GenericImageView, ImageDecoder, Rgb, RgbaImage};
use moxcms::{ColorProfile, DataColorSpace, Layout};
use ritsukage_locale::tr;
use std::{
    fs,
    io::{BufWriter, Seek, Write},
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct DocumentOutputInfo {
    pub path: PathBuf,
    pub bytes: u64,
    pub pages: usize,
}

pub(super) fn flatten(pixel: &[u8], background: [u8; 3]) -> [u8; 3] {
    let alpha = u16::from(pixel[3]);
    if alpha == 255 {
        return [pixel[0], pixel[1], pixel[2]];
    }
    [0, 1, 2].map(|i| {
        ((u16::from(pixel[i]) * alpha + u16::from(background[i]) * (255 - alpha) + 127) / 255) as u8
    })
}

fn encode_image(
    out: &mut impl Write,
    image: &RgbaImage,
    opts: &DocumentOutputOptions,
) -> Result<(), DocumentError> {
    let w = image.width();
    if !opts.lossless {
        // Flatten 8x8 blocks on demand to avoid a second full-size RGB copy.
        struct OnPaper<'a>(&'a RgbaImage, [u8; 3]);
        impl GenericImageView for OnPaper<'_> {
            type Pixel = Rgb<u8>;
            fn dimensions(&self) -> (u32, u32) {
                self.0.dimensions()
            }
            fn get_pixel(&self, x: u32, y: u32) -> Self::Pixel {
                Rgb(flatten(&self.0.get_pixel(x, y).0, self.1))
            }
        }
        JpegEncoder::new_with_quality(out, opts.quality)
            .encode_image(&OnPaper(image, opts.background))?;
        return Ok(());
    }
    // PDF's PNG predictor accepts filtered scanlines directly. Keep only one
    // row in memory and let the stream length be defined after compression.
    let mut encoder = ZlibEncoder::new(out, Compression::fast());
    let mut row = vec![0; 1 + w as usize * 3];
    row[0] = 1; // PNG Sub
    for line in image.rows() {
        let mut left = [0; 3];
        for (pixel, dst) in line.zip(row[1..].chunks_exact_mut(3)) {
            let rgb = flatten(&pixel.0, opts.background);
            for i in 0..3 {
                dst[i] = rgb[i].wrapping_sub(left[i]);
            }
            left = rgb;
        }
        encoder.write_all(&row)?;
    }
    encoder.finish()?;
    Ok(())
}

struct Pdf<'a, W> {
    out: &'a mut W,
    offsets: Vec<u64>,
    pages: Vec<usize>,
}

impl<'a, W: Write + Seek> Pdf<'a, W> {
    fn new(out: &'a mut W) -> Result<Self, DocumentError> {
        out.write_all(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n")?;
        let catalog = out.stream_position()?;
        writeln!(out, "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj")?;
        Ok(Self {
            out,
            offsets: vec![catalog, 0],
            pages: Vec::new(),
        })
    }

    fn object(&mut self) -> Result<usize, DocumentError> {
        self.offsets.push(self.out.stream_position()?);
        let id = self.offsets.len();
        writeln!(self.out, "{id} 0 obj")?;
        Ok(id)
    }

    fn add(
        &mut self,
        image: &RgbaImage,
        opts: &DocumentOutputOptions,
    ) -> Result<(), DocumentError> {
        let (w, h) = image.dimensions();
        let pages = page_layouts(w, h, opts)?;
        if self.pages.len() + pages.len() > MAX_PAGES {
            return Err(DocumentError::Layout(tr!(pdf_page_limit_exceeded)));
        }
        let id = self.object()?;
        write!(self.out, "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /BitsPerComponent 8 /ColorSpace /DeviceRGB ")?;
        if opts.lossless {
            write!(self.out, "/Filter /FlateDecode /DecodeParms << /Predictor 15 /Columns {w} /Colors 3 /BitsPerComponent 8 >> ")?;
        } else {
            write!(self.out, "/Filter /DCTDecode ")?;
        }
        writeln!(self.out, "/Length {} 0 R >>\nstream", id + 1)?;
        let start = self.out.stream_position()?;
        encode_image(self.out, image, opts)?;
        let len = self.out.stream_position()? - start;
        writeln!(self.out, "\nendstream\nendobj")?;
        self.object()?;
        writeln!(self.out, "{len}\nendobj")?;
        for page in pages {
            self.page(id, (w, h), opts.background, page)?;
        }
        Ok(())
    }

    fn page(
        &mut self,
        id: usize,
        (w, h): (u32, u32),
        background: [u8; 3],
        p: DocumentPageLayout,
    ) -> Result<(), DocumentError> {
        let n = self.object()?;
        self.pages.push(n);
        let (pw, ph) = (p.width_points, p.height_points);
        writeln!(self.out, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {pw:.6} {ph:.6}] /Resources << /XObject << /Im {id} 0 R >> >> /Contents {} 0 R >>\nendobj", n+1)?;
        // A single image object is shared by all its slices. Clip in page
        // coordinates before converting the top-left image origin to PDF.
        let (x, y) = (p.destination_x, ph - p.destination_y - p.destination_height);
        let (dw, dh) = (p.destination_width, p.destination_height);
        let scale = dw / p.source_width;
        let (iw, ih) = (w as f64 * scale, h as f64 * scale);
        let tx = x - p.source_x * scale;
        let ty = ph - p.destination_y + p.source_y * scale - ih;
        let [r, g, b] = background.map(|c| c as f64 / 255.);
        let commands = format!(
            "q\n{r:.6} {g:.6} {b:.6} rg\n0 0 {pw:.6} {ph:.6} re f\n{x:.6} {y:.6} {dw:.6} {dh:.6} re W n\n{iw:.6} 0 0 {ih:.6} {tx:.6} {ty:.6} cm\n/Im Do\nQ\n"
        );
        self.object()?;
        writeln!(
            self.out,
            "<< /Length {} >>\nstream\n{commands}endstream\nendobj",
            commands.len()
        )?;
        Ok(())
    }

    fn finish(mut self) -> Result<usize, DocumentError> {
        let count = self.pages.len();
        self.offsets[1] = self.out.stream_position()?;
        write!(self.out, "2 0 obj\n<< /Type /Pages /Count {count} /Kids [")?;
        for id in self.pages {
            write!(self.out, "{id} 0 R ")?;
        }
        writeln!(self.out, "] >>\nendobj")?;
        let xref = self.out.stream_position()?;
        if xref > 9_999_999_999 {
            return Err(DocumentError::Layout(tr!(
                pdf_cross_reference_limit_exceeded
            )));
        }
        let size = self.offsets.len() + 1;
        writeln!(self.out, "xref\n0 {size}\n0000000000 65535 f ")?;
        for offset in self.offsets {
            writeln!(self.out, "{offset:010} 00000 n ")?;
        }
        writeln!(
            self.out,
            "trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
        )?;
        Ok(count)
    }
}

pub fn write_image_pdf(
    out: &mut (impl Write + Seek),
    image: &RgbaImage,
    options: &DocumentOutputOptions,
) -> Result<usize, DocumentError> {
    let mut pdf = Pdf::new(out)?;
    pdf.add(image, options)?;
    pdf.finish()
}

fn save(
    path: &Path,
    options: &DocumentOutputOptions,
    write: impl FnOnce(&mut Pdf<'_, BufWriter<&mut fs::File>>) -> Result<(), DocumentError>,
) -> Result<DocumentOutputInfo, DocumentError> {
    let path = std::path::absolute(path)?;
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("pdf"))
    {
        return Err(DocumentError::InvalidPath(path.display().to_string()));
    }
    let dir = path
        .parent()
        .ok_or_else(|| DocumentError::InvalidPath(path.display().to_string()))?;
    if !options.overwrite && path.try_exists()? {
        return Err(DocumentError::AlreadyExists(path.display().to_string()));
    }
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    let pages = {
        let mut writer = BufWriter::new(file.as_file_mut());
        let mut pdf = Pdf::new(&mut writer)?;
        write(&mut pdf)?;
        let pages = pdf.finish()?;
        writer.flush()?;
        pages
    };
    let bytes = file.as_file().metadata()?.len();
    if options.overwrite {
        file.persist(&path)
    } else {
        file.persist_noclobber(&path)
    }
    .map_err(|error| {
        if error.error.kind() == std::io::ErrorKind::AlreadyExists {
            DocumentError::AlreadyExists(path.display().to_string())
        } else {
            DocumentError::Io(error.error)
        }
    })?;
    Ok(DocumentOutputInfo { path, bytes, pages })
}

pub fn save_image_pdf(
    path: &Path,
    image: &RgbaImage,
    options: &DocumentOutputOptions,
) -> Result<DocumentOutputInfo, DocumentError> {
    save(path, options, |pdf| pdf.add(image, options))
}

/// Decode one source at a time, retaining only PDF offsets across images.
pub fn save_images_pdf(
    path: &Path,
    images: &[impl AsRef<Path>],
    options: &DocumentOutputOptions,
) -> Result<DocumentOutputInfo, DocumentError> {
    if !(1..=256).contains(&images.len()) {
        return Err(DocumentError::Layout(tr!(document_image_count_range)));
    }
    save(path, options, |pdf| {
        for image in images {
            let decoder = image::ImageReader::open(image)?
                .with_guessed_format()?
                .into_decoder()?;
            pdf.add(&decode(decoder)?, options)?;
        }
        Ok(())
    })
}

/// Import a clipboard or script-provided encoded image without a staging file.
pub fn save_encoded_image_pdf(
    path: &Path,
    encoded: &[u8],
    options: &DocumentOutputOptions,
) -> Result<DocumentOutputInfo, DocumentError> {
    save(path, options, |pdf| {
        let reader =
            image::ImageReader::new(std::io::Cursor::new(encoded)).with_guessed_format()?;
        pdf.add(&decode(reader.into_decoder()?)?, options)
    })
}

fn decode(mut decoder: impl ImageDecoder) -> Result<RgbaImage, DocumentError> {
    let (width, height) = decoder.dimensions();
    if u64::from(width) * u64::from(height) > 256 * 1024 * 1024 / 4 {
        return Err(DocumentError::Layout(tr!(document_decoded_image_too_large)));
    }
    let orientation = decoder.orientation()?;
    let icc = decoder.icc_profile()?;
    let mut image = image::DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    let mut rgba = image.into_rgba8();
    if let Some(icc) = icc {
        let profile = ColorProfile::new_from_slice(&icc)?;
        let layout = match profile.color_space {
            DataColorSpace::Rgb => Layout::Rgba,
            DataColorSpace::Gray => Layout::GrayAlpha,
            _ => {
                return Err(DocumentError::Layout(tr!(
                    document_image_color_profile_required
                )))
            }
        };
        let transform = profile.create_transform_8bit(
            layout,
            &ColorProfile::new_srgb(),
            Layout::Rgba,
            Default::default(),
        )?;
        let bytes = rgba.width() as usize * 4;
        let mut source = Vec::with_capacity(bytes);
        for row in rgba.chunks_exact_mut(bytes) {
            source.clear();
            if profile.color_space == DataColorSpace::Gray {
                for pixel in row.chunks_exact(4) {
                    source.extend_from_slice(&[pixel[0], pixel[3]]);
                }
            } else {
                source.extend_from_slice(row);
            }
            transform.transform(&source, row)?;
        }
    }
    Ok(rgba)
}
