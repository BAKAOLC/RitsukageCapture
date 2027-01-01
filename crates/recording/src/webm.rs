//! In-process WebM writer for machines without a native VP9 encoder. Every
//! changed RGB image becomes a VP8 keyframe, with explicit block durations.
//! The audio packet clock also advances when no video frames are submitted.
use crate::audio::{CHANNELS, RATE};
use anyhow::Result;
use image_webp::{ColorType, EncoderParams, WebPEncoder};
use opus::{Application, Bitrate, Channels, Encoder};
use ritsukage_frame_core::FrameGeometry;
use std::collections::VecDeque;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use tempfile::NamedTempFile;

const PACKET_MS: u64 = 20;
const FRAMES: usize = (RATE * PACKET_MS / 1000) as usize;
const SAMPLES: usize = FRAMES * CHANNELS;

fn samples_ns(samples: usize) -> u64 {
    (samples as u64 * 1_000_000_000 + RATE / 2) / RATE
}

fn id_and_size(out: &mut Vec<u8>, id: u32, size: usize) {
    let id_bytes = id.to_be_bytes();
    out.extend_from_slice(&id_bytes[id.leading_zeros() as usize / 8..]);
    let size = size as u64;
    let mut n = 1;
    while size >= (1u64 << (7 * n)) - 1 {
        n += 1;
    }
    let value = size | (1u64 << (7 * n));
    out.extend_from_slice(&value.to_be_bytes()[8 - n..]);
}

fn element(out: &mut Vec<u8>, id: u32, value: &[u8]) {
    id_and_size(out, id, value.len());
    out.extend_from_slice(value);
}

fn number(out: &mut Vec<u8>, id: u32, value: u64) {
    let offset = (value.leading_zeros() as usize / 8).min(7);
    element(out, id, &value.to_be_bytes()[offset..]);
}

fn seek_head(cues_position: u64) -> Vec<u8> {
    let mut target = vec![];
    element(&mut target, 0x53ab, &0x1c53bb6bu32.to_be_bytes());
    element(&mut target, 0x53ac, &cues_position.to_be_bytes());
    let mut seek = vec![];
    element(&mut seek, 0x4dbb, &target);
    let mut head = vec![];
    element(&mut head, 0x114d9b74, &seek);
    head
}

struct AudioTrack {
    encoder: Encoder,
    samples: Vec<f32>,
    delay: usize,
}

impl AudioTrack {
    fn new(index: usize, tracks: &mut Vec<u8>) -> Result<Self> {
        let mut encoder = Encoder::new(RATE as u32, Channels::Stereo, Application::Audio)?;
        encoder.set_bitrate(Bitrate::Bits(160_000))?;
        encoder.set_complexity(5)?;
        let delay = encoder.get_lookahead()? as u16;
        let mut head = b"OpusHead".to_vec();
        head.extend_from_slice(&[1, CHANNELS as u8]);
        head.extend_from_slice(&delay.to_le_bytes());
        head.extend_from_slice(&(RATE as u32).to_le_bytes());
        head.extend_from_slice(&[0, 0, 0]); // Zero gain, stereo mapping family.

        let mut audio = Vec::new();
        element(&mut audio, 0xb5, &(RATE as f64).to_be_bytes());
        number(&mut audio, 0x9f, CHANNELS as u64);
        let mut track = Vec::new();
        number(&mut track, 0xd7, index as u64 + 2);
        number(&mut track, 0x73c5, index as u64 + 2);
        number(&mut track, 0x83, 2);
        number(&mut track, 0x88, u64::from(index == 0));
        number(&mut track, 0x9c, 0);
        element(&mut track, 0x86, b"A_OPUS");
        element(&mut track, 0x63a2, &head);
        number(&mut track, 0x56aa, samples_ns(delay as usize));
        number(&mut track, 0x56bb, 80_000_000); // Opus seek pre-roll.
        element(&mut track, 0xe1, &audio);
        element(tracks, 0xae, &track);
        Ok(Self {
            encoder,
            samples: Vec::new(),
            delay: delay as usize,
        })
    }
}

struct VideoBlock {
    start: u64,
    end: u64,
    encoded: Vec<u8>,
}

pub(super) struct Writer {
    mux: Muxer,
    geometry: FrameGeometry,
    params: EncoderParams,
    rgb: Vec<u8>,
    encoded: Vec<u8>,
    start: u64,
    video: VecDeque<VideoBlock>,
    spare: Vec<u8>,
    audio: Vec<AudioTrack>,
    audio_ms: u64,
    cluster: Vec<u8>,
}

struct Muxer {
    output: BufWriter<NamedTempFile>,
    segment: u64,
    position: u64,
    duration_position: u64,
    cues: Vec<u8>,
    next_cue: u64,
    pending_duration: Option<u64>,
}

impl Writer {
    pub fn new(
        file: NamedTempFile,
        geometry: FrameGeometry,
        quality: u8,
        track_count: usize,
    ) -> Result<Self> {
        let mut header = Vec::new();
        let mut ebml = Vec::new();
        for (id, value) in [(0x4286, 1), (0x42f7, 1), (0x42f2, 4), (0x42f3, 8)] {
            number(&mut ebml, id, value);
        }
        element(&mut ebml, 0x4282, b"webm");
        number(&mut ebml, 0x4287, 4);
        number(&mut ebml, 0x4285, 2);
        element(&mut header, 0x1a45dfa3, &ebml);
        header.extend_from_slice(&0x18538067u32.to_be_bytes());
        header.extend_from_slice(&0x01ff_ffff_ffff_ffffu64.to_be_bytes());
        let segment = header.len() as u64;
        header.extend_from_slice(&seek_head(0));
        let mut info = Vec::new();
        number(&mut info, 0x2ad7b1, 1_000_000); // Millisecond timecodes.
        element(&mut info, 0x4d80, b"RitsukageCapture");
        element(&mut info, 0x5741, b"RitsukageCapture");
        element(&mut info, 0x4489, &0f64.to_be_bytes());
        element(&mut header, 0x1549a966, &info);
        let duration_position = header.len() as u64 - 8;
        let mut video = Vec::new();
        number(&mut video, 0xb0, u64::from(geometry.width));
        number(&mut video, 0xba, u64::from(geometry.height));
        let mut track = Vec::new();
        number(&mut track, 0xd7, 1);
        number(&mut track, 0x73c5, 1);
        number(&mut track, 0x83, 1);
        number(&mut track, 0x9c, 0);
        element(&mut track, 0x86, b"V_VP8");
        element(&mut track, 0xe0, &video);
        let mut tracks = Vec::new();
        element(&mut tracks, 0xae, &track);
        let audio = (0..track_count)
            .map(|index| AudioTrack::new(index, &mut tracks))
            .collect::<Result<_>>()?;
        element(&mut header, 0x1654ae6b, &tracks);
        let mut output = BufWriter::with_capacity(64 * 1024, file);
        output.write_all(&header)?;
        let mut params = EncoderParams::default();
        params.use_lossy = true;
        params.lossy_quality = quality;
        Ok(Self {
            mux: Muxer {
                output,
                segment,
                position: header.len() as u64 - segment,
                duration_position,
                cues: Vec::new(),
                next_cue: 0,
                pending_duration: None,
            },
            geometry,
            params,
            rgb: vec![0; geometry.byte_len()? / 4 * 3],
            encoded: Vec::new(),
            start: 0,
            video: VecDeque::new(),
            spare: Vec::new(),
            audio,
            audio_ms: 0,
            cluster: Vec::new(),
        })
    }

    pub fn write(&mut self, pixels: &[u8], start_ms: u64) -> Result<()> {
        let mut changed = self.encoded.is_empty();
        for (src, dst) in pixels.chunks_exact(4).zip(self.rgb.chunks_exact_mut(3)) {
            changed |= src[..3] != dst[..];
            dst.copy_from_slice(&src[..3]);
        }
        if !changed {
            return Ok(());
        }
        if !self.encoded.is_empty() {
            self.close_video(start_ms)?;
        }
        self.start = start_ms;
        let mut encoder = WebPEncoder::new(&mut self.encoded);
        encoder.set_params(self.params.clone());
        encoder.encode(
            &self.rgb,
            self.geometry.width,
            self.geometry.height,
            ColorType::Rgb8,
        )?;
        Ok(())
    }

    fn close_video(&mut self, end_ms: u64) -> Result<()> {
        if let Some(offset) = self.mux.pending_duration.take() {
            // Audio continued while this picture was held. Only the final
            // duration was unknown when its video block went to disk.
            self.mux.output.seek(SeekFrom::Start(offset))?;
            self.mux
                .output
                .write_all(&(end_ms - self.start).to_be_bytes())?;
            self.mux
                .output
                .seek(SeekFrom::Start(self.mux.segment + self.mux.position))?;
        } else if self.audio.is_empty() {
            self.mux.video(&self.encoded, self.start, Some(end_ms))?;
        } else {
            // Only compressed pictures within the device latency plus one
            // Opus packet wait here. Raw frames stay in the bounded pool.
            std::mem::swap(&mut self.encoded, &mut self.spare);
            self.video.push_back(VideoBlock {
                start: self.start,
                end: end_ms,
                encoded: std::mem::take(&mut self.spare),
            });
        }
        self.encoded.clear();
        Ok(())
    }

    fn video_before(&mut self, timestamp: u64) -> Result<()> {
        while self
            .video
            .front()
            .is_some_and(|frame| frame.start < timestamp)
        {
            let frame = self.video.pop_front().unwrap();
            self.mux
                .video(&frame.encoded, frame.start, Some(frame.end))?;
            self.spare = frame.encoded;
        }
        if self.start < timestamp && !self.encoded.is_empty() && self.mux.pending_duration.is_none()
        {
            self.mux.video(&self.encoded, self.start, None)?;
        }
        Ok(())
    }

    pub fn write_audio(&mut self, index: usize, samples: &[f32]) -> Result<()> {
        self.audio[index].samples.extend_from_slice(samples);
        // Audio::write_with delivers the same sample range for every track.
        if index + 1 == self.audio.len() {
            self.encode_audio(false)?;
        }
        Ok(())
    }

    fn encode_audio(&mut self, finish: bool) -> Result<()> {
        let first = &self.audio[0];
        let mut frames = first.samples.len() / CHANNELS;
        let mut discard_ns = 0;
        if finish {
            // The decoder removes CodecDelay from the start. Flush the same
            // number of samples at the end and trim only the packet padding.
            frames += first.delay;
            let rounded = frames.next_multiple_of(FRAMES);
            discard_ns = samples_ns(rounded - frames);
            frames = rounded;
            for track in &mut self.audio {
                track.samples.resize(frames * CHANNELS, 0.);
            }
        }
        let packets = frames / FRAMES;
        for i in 0..packets {
            self.video_before(self.audio_ms)?;
            self.cluster.clear();
            number(&mut self.cluster, 0xe7, self.audio_ms);
            let trim = discard_ns > 0 && i + 1 == packets;
            for (index, track) in self.audio.iter_mut().enumerate() {
                let mut packet = [0_u8; 1500];
                packet[0] = 0x82 + index as u8;
                let samples = &track.samples[i * SAMPLES..(i + 1) * SAMPLES];
                let len = track.encoder.encode_float(samples, &mut packet[4..])? + 4;
                if trim {
                    let mut group = Vec::with_capacity(len + 16);
                    element(&mut group, 0xa1, &packet[..len]);
                    // DiscardPadding is a signed nanosecond count.
                    element(&mut group, 0x75a2, &discard_ns.to_be_bytes());
                    element(&mut self.cluster, 0xa0, &group);
                } else {
                    packet[3] = 0x80;
                    element(&mut self.cluster, 0xa3, &packet[..len]);
                }
            }
            self.mux.audio(&self.cluster)?;
            self.audio_ms += PACKET_MS;
        }
        if packets != 0 {
            for track in &mut self.audio {
                track.samples.drain(..packets * SAMPLES);
            }
        }
        Ok(())
    }

    pub fn finish(mut self, end_ms: u64) -> Result<NamedTempFile> {
        self.close_video(end_ms)?;
        if !self.audio.is_empty() {
            self.encode_audio(true)?;
            self.video_before(u64::MAX)?;
        }
        self.mux.finish(end_ms)
    }
}

impl Muxer {
    fn audio(&mut self, cluster: &[u8]) -> Result<()> {
        // Up to eight bounded 1500-byte Opus packets fit a two-byte EBML size.
        self.output.write_all(&0x1f43b675u32.to_be_bytes())?;
        self.output
            .write_all(&(0x4000 | cluster.len() as u16).to_be_bytes())?;
        self.output.write_all(cluster)?;
        self.position += 6 + cluster.len() as u64;
        Ok(())
    }

    fn video(&mut self, encoded: &[u8], start: u64, end_ms: Option<u64>) -> Result<()> {
        if start >= self.next_cue {
            let mut location = Vec::new();
            number(&mut location, 0xf7, 1);
            number(&mut location, 0xf1, self.position);
            let mut point = Vec::new();
            number(&mut point, 0xb3, start);
            element(&mut point, 0xb7, &location);
            element(&mut self.cues, 0xbb, &point);
            self.next_cue = start + 1000;
        }
        // RGB without metadata uses the simple RIFF/WEBP/VP8 wrapper. Exclude
        // the RIFF pad byte when the VP8 packet has an odd length.
        let size = u32::from_le_bytes(encoded[16..20].try_into().unwrap()) as usize;
        let packet = &encoded[20..20 + size];
        let mut block = Vec::with_capacity(16);
        id_and_size(&mut block, 0xa1, 4 + packet.len());
        block.extend_from_slice(&[0x81, 0, 0, 0]);
        let mut duration = Vec::with_capacity(10);
        if let Some(end) = end_ms {
            number(&mut duration, 0x9b, end - start);
        } else {
            element(&mut duration, 0x9b, &0u64.to_be_bytes());
        }
        let mut cluster = Vec::with_capacity(24);
        number(&mut cluster, 0xe7, start);
        id_and_size(
            &mut cluster,
            0xa0,
            block.len() + packet.len() + duration.len(),
        );
        let mut header = Vec::with_capacity(48);
        id_and_size(
            &mut header,
            0x1f43b675,
            cluster.len() + block.len() + packet.len() + duration.len(),
        );
        header.extend_from_slice(&cluster);
        header.extend_from_slice(&block);
        self.output.write_all(&header)?;
        self.output.write_all(packet)?;
        self.output.write_all(&duration)?;
        self.position += (header.len() + packet.len() + duration.len()) as u64;
        if end_ms.is_none() {
            self.pending_duration = Some(self.segment + self.position - 8);
        }
        Ok(())
    }

    fn finish(mut self, end_ms: u64) -> Result<NamedTempFile> {
        let mut header = Vec::new();
        id_and_size(&mut header, 0x1c53bb6b, self.cues.len());
        self.output.write_all(&header)?;
        self.output.write_all(&self.cues)?;
        let total = self.position + (header.len() + self.cues.len()) as u64;
        self.output.seek(SeekFrom::Start(self.segment - 8))?;
        self.output.write_all(&(total | (1 << 56)).to_be_bytes())?;
        self.output.write_all(&seek_head(self.position))?;
        self.output.seek(SeekFrom::Start(self.duration_position))?;
        self.output.write_all(&(end_ms as f64).to_be_bytes())?;
        Ok(self.output.into_inner()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ritsukage_frame_core::PixelFormat;

    #[test]
    fn dual_opus_tracks_continue_across_static_frames_and_trim_the_tail() {
        let geometry = FrameGeometry {
            width: 32,
            height: 24,
            format: PixelFormat::Rgba8,
        };
        let mut writer = Writer::new(NamedTempFile::new().unwrap(), geometry, 75, 2).unwrap();
        let mut pixels = [0, 0, 0, 255].repeat(32 * 24);
        for (start, value) in [(0, 0), (10, 128), (30, 255)] {
            pixels[0] = value;
            writer.write(&pixels, start).unwrap();
        }
        let feed = |writer: &mut Writer, ms: usize| {
            let mut samples = vec![0.; ms * 48 * CHANNELS];
            writer.write_audio(0, &samples).unwrap();
            samples[0] = 0.5;
            writer.write_audio(1, &samples).unwrap();
        };
        // End of this tick is 127 ms. Device latency holds back 40 ms.
        feed(&mut writer, 37);
        feed(&mut writer, 50);
        assert_eq!(writer.audio_ms, 80);
        assert!(writer.video.is_empty());
        assert!(writer.mux.pending_duration.is_some());
        pixels[0] = 0;
        writer.write(&pixels, 127).unwrap();
        feed(&mut writer, 50);
        let delay = writer.audio[0].delay;
        let file = writer.finish(137).unwrap();
        let data = std::fs::read(file.path()).unwrap();
        assert_eq!(data.windows(8).filter(|s| *s == b"OpusHead").count(), 2);
        let mut duration = Vec::new();
        element(&mut duration, 0x9b, &97u64.to_be_bytes());
        assert!(data.windows(duration.len()).any(|s| s == duration));
        let padding = samples_ns(8 * FRAMES - 137 * 48 - delay);
        let mut trim = Vec::new();
        element(&mut trim, 0x75a2, &padding.to_be_bytes());
        assert_eq!(data.windows(trim.len()).filter(|s| *s == trim).count(), 2);
    }

    #[test]
    fn webm_uses_decodable_vp8_and_coalesces_static_frames() {
        let g = FrameGeometry {
            width: 32,
            height: 24,
            format: PixelFormat::Rgba8,
        };
        let mut writer = Writer::new(NamedTempFile::new().unwrap(), g, 75, 0).unwrap();
        let mut pixels = [255, 64, 0, 255].repeat(32 * 24);
        writer.write(&pixels, 0).unwrap();
        writer.write(&pixels, 15).unwrap();
        pixels.fill(0);
        writer.write(&pixels, 40).unwrap();
        let file = writer.finish(70).unwrap();
        let data = std::fs::read(file.path()).unwrap();
        assert_eq!(
            data.windows(4)
                .filter(|s| *s == [0x1f, 0x43, 0xb6, 0x75])
                .count(),
            2
        );
        let pos = data.windows(4).position(|s| s == [0x81, 0, 0, 0]).unwrap() + 4;
        let frame = image_webp::vp8::Vp8Decoder::decode_frame(&data[pos..]).unwrap();
        assert_eq!((frame.width, frame.height), (32, 24));
        let pos = data
            .windows(3)
            .position(|s| s == [0x44, 0x89, 0x88])
            .unwrap()
            + 3;
        assert_eq!(
            f64::from_be_bytes(data[pos..pos + 8].try_into().unwrap()),
            70.
        );
    }
}
