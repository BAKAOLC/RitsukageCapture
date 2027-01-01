use super::{CameraDevice, Latest};
use anyhow::{anyhow, ensure, Context, Result};
use gst::prelude::*;
use gst_video::VideoFrameExt;
use ritsukage_locale::tr;
use std::sync::Arc;

pub(super) fn list_devices() -> Result<Vec<CameraDevice>> {
    gst::init()?;
    ensure!(
        gst::ElementFactory::find("v4l2src").is_some(),
        tr!(gstreamer_v4l2_plugin_missing)
    );
    // Let V4L2 filter out non-video nodes such as UVC metadata devices.
    let monitor = gst::DeviceMonitor::new();
    monitor.add_filter(Some("Video/Source"), None);
    monitor.set_show_all_devices(true);
    monitor.start()?;
    let devices = monitor.devices();
    monitor.stop();
    let mut output = Vec::new();
    for device in devices.iter() {
        let Ok(source) = device.create_element(None) else {
            continue;
        };
        if source.factory().is_none_or(|f| f.name() != "v4l2src") {
            continue;
        }
        if let Some(id) = source.property::<Option<String>>("device") {
            output.push(CameraDevice {
                id,
                name: device.display_name().to_string(),
            });
        }
    }
    Ok(output)
}

fn publish(sample: &gst::Sample, latest: &Latest) -> Result<()> {
    let info = gst_video::VideoInfo::from_caps(
        sample
            .caps()
            .with_context(|| tr!(camera_frame_format_missing))?,
    )?;
    let buffer = sample
        .buffer()
        .with_context(|| tr!(camera_frame_data_missing))?;
    let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &info)?;
    latest.publish(
        frame.plane_data(0)?,
        frame.width(),
        frame.height(),
        frame.plane_stride()[0],
    )
}

pub(super) struct Stream(gst::Pipeline);

impl Stream {
    pub(super) fn open(id: &str, latest: Arc<Latest>) -> Result<Self> {
        gst::init()?;
        ensure!(
            id.strip_prefix("/dev/video")
                .is_some_and(|n| n.parse::<u32>().is_ok()),
            tr!(invalid_v4l2_camera)
        );
        let pipeline = gst::parse::launch(
            "v4l2src name=camera ! decodebin ! videoconvert ! videoscale ! \
             video/x-raw,format=BGRA,width=[1,960],height=[1,720],pixel-aspect-ratio=1/1 ! \
             appsink name=output async=false sync=false max-buffers=1 drop=true enable-last-sample=false"
        )?
        .downcast::<gst::Pipeline>()
        .map_err(|_| anyhow!(tr!(gstreamer_camera_pipeline_failed)))?;
        pipeline
            .by_name("camera")
            .context(tr!(gstreamer_v4l2_source_missing))?
            .set_property("device", id);
        let sink = pipeline
            .by_name("output")
            .and_then(|s| s.downcast::<gst_app::AppSink>().ok())
            .context(tr!(camera_appsink_missing))?;
        let errors = latest.clone();
        pipeline
            .bus()
            .context(tr!(camera_monitor_failed))?
            .set_sync_handler(move |_, message| {
                match message.view() {
                    gst::MessageView::Error(error) => errors.fail(error.error()),
                    gst::MessageView::Eos(_) => errors.fail(tr!(camera_disconnected)),
                    _ => {}
                }
                gst::BusSyncReply::Drop
            });
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    publish(&sample, &latest).map_err(|error| {
                        latest.fail(error);
                        gst::FlowError::Error
                    })?;
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let stream = Self(pipeline);
        stream.0.set_state(gst::State::Playing)?;
        Ok(stream)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
}
