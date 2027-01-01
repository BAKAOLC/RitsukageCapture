use crate::{
    write_image_pdf, DocumentError, DocumentMargins, DocumentOrientation, DocumentOutputOptions,
    DocumentPaperSize,
};
use ashpd::desktop::{
    print::{Orientation, OutputFileFormat, PreparePrintOptions, PrintOptions, PrintProxy},
    ResponseError,
};
use image::RgbaImage;
use ritsukage_locale::tr;
use std::io::Seek;

fn error(error: ashpd::Error) -> DocumentError {
    DocumentError::Print(error.to_string())
}

fn response<T>(result: ashpd::Result<T>) -> Result<Option<T>, DocumentError> {
    match result {
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(None),
        other => other.map(Some).map_err(error),
    }
}

pub(super) fn show_dialog(image: &RgbaImage, title: &str) -> Result<bool, DocumentError> {
    pollster::block_on(async {
        let proxy = PrintProxy::new().await.map_err(error)?;
        let request = proxy
            .prepare_print(
                None,
                title,
                Default::default(),
                Default::default(),
                PreparePrintOptions::default()
                    .set_modal(true)
                    .set_supported_output_file_formats([OutputFileFormat::Pdf]),
            )
            .await
            .map_err(error)?;
        let Some(prepared) = response(request.response())? else {
            return Ok(false);
        };
        let setup = prepared.page_setup;
        let (Some(width), Some(height)) = (setup.width, setup.height) else {
            return Err(DocumentError::Print(tr!(print_paper_size_missing).into()));
        };
        let options = DocumentOutputOptions {
            paper_size: DocumentPaperSize::Custom,
            width_millimeters: width,
            height_millimeters: height,
            orientation: match setup.orientation {
                Some(Orientation::Landscape | Orientation::ReverseLandscape) => {
                    DocumentOrientation::Landscape
                }
                _ => DocumentOrientation::Portrait,
            },
            margins: DocumentMargins {
                left: setup.margin_left.unwrap_or_default(),
                top: setup.margin_top.unwrap_or_default(),
                right: setup.margin_right.unwrap_or_default(),
                bottom: setup.margin_bottom.unwrap_or_default(),
            },
            ..Default::default()
        };
        // Use an anonymous file descriptor. The portal only gets it after
        // PreparePrint has returned the user's confirmed settings and token.
        let mut file = tempfile::tempfile()?;
        write_image_pdf(&mut file, image, &options)?;
        file.rewind()?;
        let submitted = proxy
            .print(
                None,
                title,
                &file,
                PrintOptions::default()
                    .set_token(prepared.token)
                    .set_modal(true)
                    .set_supported_output_file_formats([OutputFileFormat::Pdf]),
            )
            .await
            .map_err(error)?;
        Ok(response(submitted.response())?.is_some())
    })
}
