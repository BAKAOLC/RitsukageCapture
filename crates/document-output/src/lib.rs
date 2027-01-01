mod image_pdf;
mod layout;
#[cfg(windows)]
#[path = "print_windows.rs"]
mod printing;
#[cfg(target_os = "linux")]
#[path = "print_linux.rs"]
mod printing;
#[cfg(target_os = "macos")]
#[path = "print_macos.rs"]
mod printing;

pub use image_pdf::{
    save_encoded_image_pdf, save_image_pdf, save_images_pdf, write_image_pdf, DocumentOutputInfo,
};
pub use layout::*;

use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::Path;
use thiserror::Error;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DocumentFormat {
    Pdf,
    Table,
    Formula,
    Xlsx,
}

impl DocumentFormat {
    fn label(self) -> &'static str {
        match self {
            Self::Pdf => "PDF",
            Self::Table => tr!(table),
            Self::Formula => tr!(formula),
            Self::Xlsx => "XLSX",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FormulaFormat {
    Text,
    Latex,
    AsciiMath,
    MathMl,
    Typst,
}

/// Converts tab/newline-delimited recognition output using the same stable
/// escaping rules as the original table export path.
pub fn table_to_csv(content: &str) -> Result<String, DocumentError> {
    table_delimited(content, ',')
}

pub fn table_to_tsv(content: &str) -> Result<String, DocumentError> {
    table_delimited(content, '\t')
}

pub fn table_to_html(content: &str) -> Result<String, DocumentError> {
    if content.trim().is_empty() {
        return Err(DocumentError::EmptyContent);
    }
    let mut html = String::from("<table><tbody>");
    for row in content.lines() {
        html.push_str("<tr>");
        for cell in row.split('\t') {
            html.push_str("<td>");
            html.push_str(&escape_html(cell));
            html.push_str("</td>");
        }
        html.push_str("</tr>");
    }
    html.push_str("</tbody></table>");
    Ok(html)
}

pub fn table_to_xlsx(content: &str) -> Result<Vec<u8>, DocumentError> {
    if content.trim().is_empty() {
        return Err(DocumentError::EmptyContent);
    }
    let mut sheet = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    for (row_index, row) in content.lines().enumerate() {
        let row_number = row_index + 1;
        sheet.push_str(&format!("<row r=\"{row_number}\">"));
        for (column, value) in row.split('\t').enumerate() {
            let reference = format!("{}{}", column_name(column), row_number);
            sheet.push_str(&format!(
                "<c r=\"{reference}\" t=\"inlineStr\"><is><t>{}</t></is></c>",
                escape_xml(value)
            ));
        }
        sheet.push_str("</row>");
    }
    sheet.push_str("</sheetData></worksheet>");
    let workbook = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="{}" sheetId="1" r:id="rId1"/></sheets></workbook>"#,
        escape_xml(tr!(table))
    );
    let entries = [
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/></Types>"#,
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
        ),
        ("xl/workbook.xml", workbook.as_str()),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/></Relationships>"#,
        ),
        ("xl/worksheets/sheet1.xml", sheet.as_str()),
    ];
    Ok(zip_store(&entries))
}

fn column_name(mut index: usize) -> String {
    let mut output = String::new();
    loop {
        output.insert(0, (b'A' + (index % 26) as u8) as char);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    output
}

fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn zip_store(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut output = Vec::new();
    let mut central = Vec::new();
    for (name, content) in entries {
        let name_bytes = name.as_bytes();
        let data = content.as_bytes();
        let crc = crc32(data);
        let offset = output.len() as u32;
        output.extend_from_slice(&0x04034b50u32.to_le_bytes());
        output.extend_from_slice(&20u16.to_le_bytes());
        output.extend_from_slice(&0u16.to_le_bytes());
        output.extend_from_slice(&0u16.to_le_bytes());
        output.extend_from_slice(&0u16.to_le_bytes());
        output.extend_from_slice(&0u16.to_le_bytes());
        output.extend_from_slice(&crc.to_le_bytes());
        output.extend_from_slice(&(data.len() as u32).to_le_bytes());
        output.extend_from_slice(&(data.len() as u32).to_le_bytes());
        output.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        output.extend_from_slice(&0u16.to_le_bytes());
        output.extend_from_slice(name_bytes);
        output.extend_from_slice(data);
        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }
    let central_offset = output.len() as u32;
    output.extend_from_slice(&central);
    output.extend_from_slice(&0x06054b50u32.to_le_bytes());
    output.extend_from_slice(&[0; 4]);
    output.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    output.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    output.extend_from_slice(&(central.len() as u32).to_le_bytes());
    output.extend_from_slice(&central_offset.to_le_bytes());
    output.extend_from_slice(&0u16.to_le_bytes());
    output
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb88320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

pub fn formula_to(source: &str, format: FormulaFormat) -> Result<String, DocumentError> {
    if source.trim().is_empty() {
        return Err(DocumentError::EmptyContent);
    }
    let source = source.trim();
    Ok(match format {
        FormulaFormat::Text | FormulaFormat::Latex => source.to_owned(),
        FormulaFormat::AsciiMath => source
            .replace("\\frac", "frac")
            .replace("\\sqrt", "sqrt")
            .replace("\\cdot", "*"),
        FormulaFormat::Typst => source
            .replace("\\frac", "frac")
            .replace("\\sqrt", "sqrt")
            .replace("\\cdot", " dot "),
        FormulaFormat::MathMl => format!("<math><mtext>{}</mtext></math>", escape_html(source)),
    })
}

fn table_delimited(content: &str, separator: char) -> Result<String, DocumentError> {
    if content.trim().is_empty() {
        return Err(DocumentError::EmptyContent);
    }
    let mut output = String::new();
    for row in content.lines() {
        let cells = row.split('\t').map(|cell| {
            if separator == ',' {
                format!("\"{}\"", cell.replace('"', "\"\""))
            } else {
                cell.to_owned()
            }
        });
        output.push_str(&cells.collect::<Vec<_>>().join(&separator.to_string()));
        output.push('\n');
    }
    Ok(output)
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentRequest {
    pub format: DocumentFormat,
    pub content: String,
    pub output_path: String,
}
#[derive(Debug, Error)]
pub enum DocumentError {
    #[error("{} ({})", tr!(invalid_page_settings), .0)]
    Layout(&'static str),
    #[error("{} ({})", tr!(document_image_processing_failed), .0)]
    Image(#[from] image::ImageError),
    #[error("{} ({})", tr!(document_color_conversion_failed), .0)]
    Color(#[from] moxcms::CmsError),
    #[error("{} ({})", tr!(printing_failed), .0)]
    Print(String),
    #[error("{} ({})", tr!(document_export_unavailable), .0)]
    Unavailable(String),
    #[error("{}", tr!(document_empty))]
    EmptyContent,
    #[error("{} ({})", tr!(invalid_output_path), .0)]
    InvalidPath(String),
    #[error("{} ({})", tr!(document_output_exists), .0)]
    AlreadyExists(String),
    #[error("{} ({})", tr!(document_write_failed), .0)]
    Io(#[from] std::io::Error),
    #[error("{} ({})", tr!(document_format_unsupported), .0.label())]
    UnsupportedFormat(DocumentFormat),
}

/// Show a native dialog from an explicit print action. No job is submitted
/// before confirmation. Returns false when the user cancels the dialog.
pub fn print_image(image: &image::RgbaImage, title: &str) -> Result<bool, DocumentError> {
    if image.width() == 0 || image.height() == 0 {
        return Err(DocumentError::EmptyContent);
    }
    if image.len() > 256 * 1024 * 1024 {
        return Err(DocumentError::Layout(tr!(print_image_too_large)));
    }
    printing::show_dialog(image, title)
}

/// Writes formats that have a lossless text representation without requiring a
/// heavyweight office or PDF runtime. The writer uses a sibling temporary file
/// and an atomic rename, so a failed write never replaces an existing output.
pub struct TextDocumentWriter;

impl TextDocumentWriter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for TextDocumentWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl DocumentWriter for TextDocumentWriter {
    fn write(&mut self, request: &DocumentRequest) -> Result<(), DocumentError> {
        if request.content.trim().is_empty() {
            return Err(DocumentError::EmptyContent);
        }
        let format = request.format;
        let path = std::path::Path::new(&request.output_path);
        let extension = match format {
            DocumentFormat::Table => "csv",
            DocumentFormat::Formula => "tex",
            DocumentFormat::Xlsx => "xlsx",
            DocumentFormat::Pdf => return Err(DocumentError::UnsupportedFormat(format)),
        };
        if path.extension().is_none() {
            return Err(DocumentError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                tr!(document_output_extension_required, extension),
            )));
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."));
        std::fs::create_dir_all(parent)?;
        if path.exists() {
            return Err(DocumentError::Io(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                tr!(document_destination_exists),
            )));
        }
        let data = match format {
            DocumentFormat::Xlsx => table_to_xlsx(&request.content)?,
            DocumentFormat::Table => request.content.as_bytes().to_vec(),
            _ => request.content.as_bytes().to_vec(),
        };
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(&data)?;
        temporary.as_file().sync_all()?;
        temporary.persist_noclobber(path).map_err(|error| {
            if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                DocumentError::AlreadyExists(request.output_path.clone())
            } else {
                DocumentError::Io(error.error)
            }
        })?;
        Ok(())
    }
}
pub trait DocumentWriter: Send {
    fn write(&mut self, request: &DocumentRequest) -> Result<(), DocumentError>;
}
pub struct UnavailableDocumentWriter {
    pub reason: String,
}
impl DocumentWriter for UnavailableDocumentWriter {
    fn write(&mut self, request: &DocumentRequest) -> Result<(), DocumentError> {
        if request.content.is_empty() {
            return Err(DocumentError::EmptyContent);
        }
        Err(DocumentError::Unavailable(self.reason.clone()))
    }
}

/// Writes table, formula, and a small self-contained PDF without requiring a
/// heavyweight document runtime. The caller owns the output path and the
/// writer refuses to overwrite an existing file.
#[derive(Debug, Default, Clone, Copy)]
pub struct FileDocumentWriter;

impl FileDocumentWriter {
    pub fn write_request(request: &DocumentRequest) -> Result<(), DocumentError> {
        if request.content.trim().is_empty() {
            return Err(DocumentError::EmptyContent);
        }
        let path = Path::new(&request.output_path);
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .ok_or_else(|| DocumentError::InvalidPath(request.output_path.clone()))?;
        fs::create_dir_all(parent)?;
        let bytes = match request.format {
            DocumentFormat::Table => table_to_csv(&request.content)?.into_bytes(),
            DocumentFormat::Formula => {
                let mut output = String::from("% RitsukageCapture formula export\n");
                output.push_str(&request.content);
                output.push('\n');
                output.into_bytes()
            }
            DocumentFormat::Xlsx => table_to_xlsx(&request.content)?,
            DocumentFormat::Pdf => encode_pdf(&request.content),
        };
        if path.exists() {
            return Err(DocumentError::AlreadyExists(request.output_path.clone()));
        }
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        temporary.persist_noclobber(path).map_err(|error| {
            if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                DocumentError::AlreadyExists(request.output_path.clone())
            } else {
                DocumentError::Io(error.error)
            }
        })?;
        Ok(())
    }
}

impl DocumentWriter for FileDocumentWriter {
    fn write(&mut self, request: &DocumentRequest) -> Result<(), DocumentError> {
        Self::write_request(request)
    }
}

fn encode_pdf(text: &str) -> Vec<u8> {
    let mut commands = String::from("BT\n/F1 12 Tf\n72 720 Td\n");
    for (index, line) in text.lines().enumerate() {
        let escaped = line
            .replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)")
            .replace('\r', "");
        if index > 0 {
            commands.push_str("0 -16 Td\n");
        }
        commands.push_str(&format!("({escaped}) Tj\n"));
    }
    commands.push_str("ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
        &format!("<< /Length {} >>\nstream\n{commands}\nendstream", commands.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    ];
    let mut output = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (index, object) in objects.iter().enumerate() {
        offsets.push(output.len());
        output.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", index + 1, object).as_bytes());
    }
    let xref = output.len();
    output.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
    );
    for offset in offsets {
        output.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    output.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    output
}

#[cfg(test)]
mod text_writer_tests {
    use super::*;

    #[test]
    fn writes_table_and_rejects_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("table.csv");
        let request = DocumentRequest {
            format: DocumentFormat::Table,
            content: "name,value\nalpha,1\n".into(),
            output_path: path.display().to_string(),
        };
        FileDocumentWriter::write_request(&request).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "\"name,value\"\n\"alpha,1\"\n"
        );
        assert!(matches!(
            FileDocumentWriter::write_request(&request),
            Err(DocumentError::AlreadyExists(_))
        ));
    }

    #[test]
    fn writes_valid_pdf_header_and_eof() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("formula.pdf");
        FileDocumentWriter::write_request(&DocumentRequest {
            format: DocumentFormat::Pdf,
            content: "x^2 + y^2".into(),
            output_path: path.display().to_string(),
        })
        .unwrap();
        let data = fs::read(path).unwrap();
        assert!(data.starts_with(b"%PDF-1.4"));
        assert!(data.ends_with(b"%%EOF\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_table_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.csv");
        let mut writer = TextDocumentWriter::new();
        writer
            .write(&DocumentRequest {
                format: DocumentFormat::Table,
                content: "name,value\nalpha,1\n".into(),
                output_path: path.display().to_string(),
            })
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "name,value\nalpha,1\n"
        );
    }

    #[test]
    fn writes_tabular_content_as_escaped_csv_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.csv");
        FileDocumentWriter::write_request(&DocumentRequest {
            format: DocumentFormat::Table,
            content: "name\tvalue\nalpha\t1,2\n".into(),
            output_path: path.display().to_string(),
        })
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "\"name\",\"value\"\n\"alpha\",\"1,2\"\n"
        );
    }

    #[test]
    fn rejects_pdf_without_pdf_backend() {
        let mut writer = TextDocumentWriter::new();
        let error = writer
            .write(&DocumentRequest {
                format: DocumentFormat::Pdf,
                content: "text".into(),
                output_path: "out.pdf".into(),
            })
            .unwrap_err();
        assert!(matches!(
            error,
            DocumentError::UnsupportedFormat(DocumentFormat::Pdf)
        ));
    }

    #[test]
    fn exports_tables_and_formula_formats() {
        assert_eq!(
            table_to_csv("a\tb\n1\t2").unwrap(),
            "\"a\",\"b\"\n\"1\",\"2\"\n"
        );
        assert!(table_to_html("<x>\t&").unwrap().contains("&lt;x&gt;"));
        assert_eq!(
            formula_to("\\frac{x}{y}", FormulaFormat::AsciiMath).unwrap(),
            "frac{x}{y}"
        );
        assert!(formula_to("x^2", FormulaFormat::MathMl)
            .unwrap()
            .starts_with("<math>"));
        let xlsx = table_to_xlsx("a\tb\n1\t2").unwrap();
        assert_eq!(&xlsx[..2], b"PK");
        assert!(xlsx
            .windows(b"xl/worksheets/sheet1.xml".len())
            .any(|window| window == b"xl/worksheets/sheet1.xml"));
    }
}
