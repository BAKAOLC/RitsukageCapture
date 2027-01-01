use super::*;
use egui::Context;
use image::RgbaImage;

type Options = (TranslationSettings, NetworkSettings);

pub(crate) fn pin_settings(
    ctx: &Context,
    translation: &TranslationSettings,
    network: &NetworkSettings,
) {
    ctx.data_mut(|data| {
        let options = data.get_temp_mut_or_default::<Options>(egui::Id::unique("pin-translation"));
        if &options.0 != translation {
            options.0.clone_from(translation);
        }
        if &options.1 != network {
            options.1.clone_from(network);
        }
    });
}

#[derive(Default)]
pub(crate) struct PinTranslation {
    pending: Option<Receiver<Result<RgbaImage, String>>>,
    stop: Option<Arc<AtomicBool>>,
}

impl Drop for PinTranslation {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl PinTranslation {
    pub(crate) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn cancel(&mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::Release);
        }
        self.pending = None;
    }

    pub(crate) fn start(&mut self, ctx: &Context, image: RgbaImage) {
        self.cancel();
        let options = ctx
            .data(|data| data.get_temp::<Options>(egui::Id::unique("pin-translation")))
            .unwrap_or_default();
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let (tx, rx) = mpsc::channel();
        let wake = ctx.clone();
        let _ = std::thread::Builder::new()
            .name("pin-translation".into())
            .spawn(move || {
                let result = translate(image, options, &cancel);
                if tx.send(result).is_ok() {
                    wake.request_repaint_of(egui::ViewportId::ROOT);
                }
            });
        self.pending = Some(rx);
        self.stop = Some(stop);
        ctx.request_repaint();
    }

    pub(crate) fn poll(&mut self, ctx: &Context) -> Option<Result<RgbaImage, String>> {
        let result = match self.pending.as_ref()?.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Disconnected) => Err(tr!(translation_stopped).into()),
            Err(TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(80));
                return None;
            }
        };
        self.pending = None;
        self.stop = None;
        Some(result)
    }
}

fn translate(
    image: RgbaImage,
    (mut settings, network): Options,
    cancel: &AtomicBool,
) -> Result<RgbaImage, String> {
    if settings.endpoint.trim().is_empty() {
        return Err(tr!(translation_setup_required).into());
    }
    settings.image_to_image = true;
    let mut options = service_from(&settings);
    let proxy = connect(&settings, &mut options, &network)?;
    let source = scan_image(Arc::new(image), &settings)?;
    let request = TranslationRequest {
        source_language: settings.source_language,
        target_language: settings.target_language,
        text: source.text,
    };
    let response = picture::translate_lines(&request, &options, cancel, proxy.as_ref())?;
    source
        .picture
        .unwrap()
        .render(&response.translated_text, cancel)
}
