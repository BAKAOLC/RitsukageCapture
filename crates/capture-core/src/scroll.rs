use ritsukage_locale::tr;
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAxis {
    Vertical,
    Horizontal,
}

#[derive(Debug, Clone)]
pub struct ScrollOptions {
    pub axis: ScrollAxis,
    pub leading_inset: usize,
    pub trailing_inset: usize,
    pub minimum_overlap_percent: u8,
    pub maximum_length: usize,
    pub maximum_bytes: usize,
    pub auto_crop_on_reverse: bool,
}

impl Default for ScrollOptions {
    fn default() -> Self {
        Self {
            axis: ScrollAxis::Vertical,
            leading_inset: 0,
            trailing_inset: 0,
            minimum_overlap_percent: 35,
            maximum_length: 32_768,
            maximum_bytes: 512 * 1024 * 1024,
            auto_crop_on_reverse: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollStatus {
    Started,
    Appended,
    AlreadyCovered,
    Unmatched,
    LimitReached,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollCaptureResult {
    pub status: ScrollStatus,
    pub offset: usize,
    pub added: usize,
    pub confidence: f32,
    pub width: usize,
    pub height: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScrollImage {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Error)]
pub enum ScrollCaptureError {
    #[error("{}", tr!(scroll_capture_invalid_dimensions))]
    InvalidGeometry,
    #[error("{}", tr!(scroll_capture_frame_size_mismatch))]
    InvalidFrame,
    #[error("{}", tr!(scroll_capture_invalid_buffer_length))]
    InvalidPixels,
    #[error("{}", tr!(scroll_capture_invalid_options))]
    InvalidOptions,
    #[error("{}", tr!(scroll_capture_no_frames))]
    Empty,
}

// Lines are stored along the scroll axis. Extending either end moves only
// pointers, so appending or undoing never copies the entire document.
enum Line {
    Resident(Box<[u8]>),
    Cached {
        block: Arc<dyn AsRef<[u8]> + Send + Sync>,
        bytes: std::ops::Range<usize>,
    },
}

impl std::ops::Deref for Line {
    type Target = [u8];
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Resident(bytes) => bytes,
            Self::Cached { block, bytes } => &block.as_ref().as_ref()[bytes.clone()],
        }
    }
}
struct Edit {
    start: isize,
    current: isize,
    direction: i8,
    length: usize,
    removed: Vec<Line>,
}

struct CursorPixel {
    x: isize,
    rgba: [u8; 4],
    linear: [u8; 6],
}

pub struct ScrollCapture {
    width: usize,
    height: usize,
    axis_len: usize,
    cross_len: usize,
    // Each line begins with the RGBA8 matching/preview pixels. An optional
    // scRGB half-float RGB plane follows, sharing the same cache and edits.
    stride: usize,
    options: ScrollOptions,
    start: isize,
    current: isize,
    capture_direction: i8,
    lines: std::collections::VecDeque<Line>,
    cursor: std::collections::BTreeMap<isize, Vec<CursorPixel>>,
    undo: Option<Edit>,
    pending_bytes: usize,
}

impl ScrollCapture {
    pub fn new(
        width: usize,
        height: usize,
        options: ScrollOptions,
    ) -> Result<Self, ScrollCaptureError> {
        if !(20..=80).contains(&options.minimum_overlap_percent) {
            return Err(ScrollCaptureError::InvalidOptions);
        }
        let (total, cross_len) = match options.axis {
            ScrollAxis::Vertical => (height, width),
            ScrollAxis::Horizontal => (width, height),
        };
        let axis_len = total
            .checked_sub(options.leading_inset)
            .and_then(|n| n.checked_sub(options.trailing_inset))
            .ok_or(ScrollCaptureError::InvalidGeometry)?;
        if axis_len < 16
            || cross_len < 8
            || axis_len > options.maximum_length
            || axis_len > options.maximum_bytes / 4 / cross_len
        {
            return Err(ScrollCaptureError::InvalidGeometry);
        }
        Ok(Self {
            width,
            height,
            axis_len,
            cross_len,
            stride: cross_len * 4,
            options,
            start: 0,
            current: 0,
            capture_direction: 0,
            lines: Default::default(),
            cursor: Default::default(),
            undo: None,
            pending_bytes: 0,
        })
    }
    fn end(&self) -> isize {
        self.start + self.lines.len() as isize
    }
    pub fn width(&self) -> usize {
        match self.options.axis {
            ScrollAxis::Vertical => self.cross_len,
            ScrollAxis::Horizontal => self.lines.len(),
        }
    }
    pub fn height(&self) -> usize {
        match self.options.axis {
            ScrollAxis::Vertical => self.lines.len(),
            ScrollAxis::Horizontal => self.cross_len,
        }
    }
    pub fn can_undo(&self) -> bool {
        self.undo.is_some()
    }
    pub fn position(&self) -> isize {
        self.current
    }
    /// Offset and length of the visible page in the stitched image.
    pub fn viewport(&self) -> (usize, usize) {
        ((self.current - self.start) as usize, self.axis_len)
    }

    pub fn can_crop(&self, leading: bool) -> bool {
        if leading {
            self.current > self.start
        } else {
            self.current + (self.axis_len as isize) < self.end()
        }
    }

    /// Trim up to the matching edge of the visible page, retaining the other
    /// side and the original coordinate system for subsequent captures.
    pub fn crop_to_viewport(&mut self, leading: bool) -> bool {
        if !self.can_crop(leading) {
            return false;
        }
        self.crop_at(self.current, leading);
        true
    }

    fn crop_at(&mut self, position: isize, leading: bool) {
        let offset = (position - self.start) as usize;
        let mut edit = self.edit();
        if leading {
            edit.removed = self.lines.drain(..offset).collect();
            self.start = position;
        } else {
            edit.removed = self.lines.drain(offset + self.axis_len..).collect();
        }
        self.undo = Some(edit);
    }

    fn edit(&self) -> Edit {
        Edit {
            start: self.start,
            current: self.current,
            direction: self.capture_direction,
            length: self.lines.len(),
            removed: Vec::new(),
        }
    }
    pub fn set_auto_crop(&mut self, enabled: bool) {
        if self.options.auto_crop_on_reverse != enabled {
            self.options.auto_crop_on_reverse = enabled;
            self.capture_direction = 0;
        }
    }

    /// Pack the newly appended rows into an immutable block. After a crop or
    /// undo the last row referencing a block automatically releases it.
    pub fn cache_pixels<B: AsRef<[u8]> + Send + Sync + 'static>(
        &mut self,
        threshold: usize,
        store: impl FnOnce(&[&[u8]]) -> std::io::Result<B>,
    ) -> std::io::Result<()> {
        if self.pending_bytes < threshold {
            return Ok(());
        }
        let stride = self.stride;
        let resident = self
            .lines
            .iter()
            .chain(self.undo.iter().flat_map(|edit| &edit.removed))
            .filter_map(|line| match line {
                Line::Resident(bytes) => Some(bytes.as_ref()),
                Line::Cached { .. } => None,
            })
            .collect::<Vec<_>>();
        if resident.is_empty() {
            self.pending_bytes = 0;
            return Ok(());
        }
        let block = store(&resident)?;
        if block.as_ref().len() != resident.len() * stride {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                tr!(scroll_capture_invalid_cache_length),
            ));
        }
        let block: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(block);
        let mut start = 0;
        for line in self
            .lines
            .iter_mut()
            .chain(self.undo.iter_mut().flat_map(|edit| &mut edit.removed))
        {
            if matches!(line, Line::Resident(_)) {
                *line = Line::Cached {
                    block: Arc::clone(&block),
                    bytes: start..start + stride,
                };
                start += stride;
            }
        }
        self.pending_bytes = 0;
        Ok(())
    }
    fn minimum_overlap(&self) -> usize {
        (self.axis_len * self.options.minimum_overlap_percent as usize).div_ceil(100)
    }

    // Work directly on the source rows for vertical scroll. Horizontal
    // captures transpose once so both matching and storage use the same axis.
    fn normalize<'a>(
        &self,
        frame: &'a [u8],
    ) -> Result<std::borrow::Cow<'a, [u8]>, ScrollCaptureError> {
        if frame.len() != self.width * self.height * 4 {
            return Err(ScrollCaptureError::InvalidPixels);
        }
        let inset = self.options.leading_inset;
        let row = self.width * 4;
        match self.options.axis {
            ScrollAxis::Vertical => Ok(std::borrow::Cow::Borrowed(
                &frame[inset * row..(inset + self.axis_len) * row],
            )),
            ScrollAxis::Horizontal => {
                let mut output = vec![0; self.axis_len * self.cross_len * 4];
                for (y, source) in frame.chunks_exact(row).enumerate() {
                    for (x, pixel) in source[inset * 4..]
                        .chunks_exact(4)
                        .take(self.axis_len)
                        .enumerate()
                    {
                        let i = (x * self.cross_len + y) * 4;
                        output[i..i + 4].copy_from_slice(pixel);
                    }
                }
                Ok(std::borrow::Cow::Owned(output))
            }
        }
    }
    fn line<'a>(&self, view: &'a [u8], index: usize) -> &'a [u8] {
        let stride = self.cross_len * 4;
        &view[index * stride..(index + 1) * stride]
    }
    fn reference(&self, offset: isize) -> &[u8] {
        &self.lines[(offset - self.start) as usize][..self.cross_len * 4]
    }
    fn identical(&self, view: &[u8]) -> bool {
        view.chunks_exact(self.cross_len * 4)
            .enumerate()
            .all(|(i, line)| self.reference(self.current + i as isize) == line)
    }

    /// Derive movement from the picture. Both directions are considered, but
    /// repeated patterns without a unique join never extend the document.
    pub fn append_auto(&mut self, frame: &[u8]) -> Result<ScrollCaptureResult, ScrollCaptureError> {
        self.append_sample(frame, None, None)
    }

    pub fn append(
        &mut self,
        frame: &[u8],
        offset: isize,
    ) -> Result<ScrollCaptureResult, ScrollCaptureError> {
        self.append_sample(frame, None, Some(offset))
    }

    /// Match the SDR preview and retain the corresponding original RGB16F
    /// samples. Once started, a capture cannot switch between SDR and HDR.
    pub fn append_sample(
        &mut self,
        frame: &[u8],
        hdr: Option<&[u8]>,
        offset: Option<isize>,
    ) -> Result<ScrollCaptureResult, ScrollCaptureError> {
        let view = self.normalize(frame)?;
        let stride = self.cross_len * if hdr.is_some() { 10 } else { 4 };
        if hdr.is_some_and(|raw| raw.len() != self.width * self.height * 6)
            || (!self.lines.is_empty() && self.stride != stride)
        {
            return Err(ScrollCaptureError::InvalidPixels);
        }
        if self.lines.is_empty() {
            if self.axis_len > self.options.maximum_bytes / stride {
                return Err(ScrollCaptureError::InvalidGeometry);
            }
            self.stride = stride;
            return Ok(self.join(&view, hdr, offset.unwrap_or(0), 1.0));
        }
        if let Some(offset) = offset {
            let overlap = self.end().min(offset + self.axis_len as isize) - self.start.max(offset);
            if overlap < self.minimum_overlap() as isize {
                return Ok(self.result(ScrollStatus::Unmatched, offset, 0, 0.0));
            }
            let confidence = 1.0 - self.score(&view, offset, self.axis_len, 128) / 255.0;
            if confidence < 0.80 {
                return Ok(self.result(ScrollStatus::Unmatched, offset, 0, confidence));
            }
            return Ok(self.join(&view, hdr, offset, confidence));
        }
        if self.identical(&view) {
            return Ok(self.result(ScrollStatus::AlreadyCovered, self.current, 0, 1.0));
        }
        let Some((offset, error)) = self.find_join(&view) else {
            return Ok(self.result(ScrollStatus::Unmatched, self.current, 0, 0.0));
        };
        Ok(self.join(&view, hdr, offset, 1.0 - error / 255.0))
    }

    // Use votes from distinctive scan lines, ignoring scrollbar pixels. A
    // small set of the most likely offsets is then checked against the image.
    fn find_join(&self, view: &[u8]) -> Option<(isize, f32)> {
        let trim = (self.cross_len / 24).min(32) * 4;
        let signature = |line: &[u8]| {
            let line = &line[trim..line.len() - trim];
            let step = (line.len() / 4 / 128).max(1);
            line.chunks_exact(4).step_by(step).fold(0u64, |s, p| {
                s.rotate_left(7)
                    .wrapping_add(u32::from_le_bytes([p[0], p[1], p[2], 0]) as u64)
                    .wrapping_mul(0x100000001b3)
            })
        };
        let mut incoming = std::collections::HashMap::with_capacity(self.axis_len);
        for (i, line) in view.chunks_exact(self.cross_len * 4).enumerate() {
            incoming
                .entry(signature(line))
                .and_modify(|index| *index = None)
                .or_insert(Some(i as isize));
        }
        let extent = (self.axis_len - self.minimum_overlap()) as isize;
        let mut votes = vec![0usize; 2 * extent as usize + 1];
        for i in 0..self.axis_len as isize {
            if let Some(Some(index)) = incoming.get(&signature(self.reference(self.current + i))) {
                let delta = i - *index;
                if delta.abs() <= extent {
                    votes[(extent + delta) as usize] += 1;
                }
            }
        }
        let mut choices = votes
            .into_iter()
            .enumerate()
            .filter(|(_, count)| *count >= 3)
            .collect::<Vec<_>>();
        choices.sort_unstable_by_key(|(_, count)| std::cmp::Reverse(*count));
        if choices.is_empty() {
            // Few distinctive lines: e.g. short lists, near-identical text
            // rows or compression noise. Keep only the best sparse matches.
            let mut candidates = Vec::new();
            for delta in -extent..=extent {
                let offset = self.current + delta;
                let score = self.score(view, offset, 12, 16);
                if score <= 8.0 {
                    candidates.push((delta, score));
                }
            }
            candidates.sort_unstable_by(|a, b| a.1.total_cmp(&b.1));
            choices.extend(
                candidates
                    .into_iter()
                    .take(10)
                    .map(|(delta, _)| ((delta + extent) as usize, 0)),
            );
        }
        // A changing caret, clock or hovered button need not move the image.
        let mut best = (
            self.current,
            self.score(view, self.current, self.axis_len, 128),
        );
        let mut next = f32::INFINITY;
        for (index, _) in choices.into_iter().take(10) {
            let offset = self.current + index as isize - extent;
            if offset == self.current {
                continue;
            }
            let score = self.score(view, offset, self.axis_len, 128);
            if score < best.1 {
                next = best.1;
                best = (offset, score);
            } else {
                next = next.min(score);
            }
        }
        if best.1 > 4.0 || (best.0 != self.current && next <= best.1 * 1.25 + 0.05) {
            return None;
        }
        Some(best)
    }

    fn score(&self, view: &[u8], offset: isize, rows: usize, columns: usize) -> f32 {
        let first = self.start.max(offset);
        let last = self.end().min(offset + self.axis_len as isize);
        let margin = (self.cross_len / 24).min(32);
        let mut total = 0u64;
        let mut count = 0u64;
        let step = ((last - first) as usize / rows).max(1);
        for pos in (first..last).step_by(step) {
            let a = self.reference(pos);
            let b = self.line(view, (pos - offset) as usize);
            for x in (margin..self.cross_len - margin).step_by((self.cross_len / columns).max(1)) {
                let i = x * 4;
                total += a[i].abs_diff(b[i]) as u64
                    + a[i + 1].abs_diff(b[i + 1]) as u64
                    + a[i + 2].abs_diff(b[i + 2]) as u64;
                count += 3;
            }
        }
        total as f32 / count as f32
    }

    fn stored_line(&self, view: &[u8], hdr: Option<&[u8]>, index: usize) -> Line {
        let mut pixels = Vec::with_capacity(self.stride);
        pixels.extend_from_slice(self.line(view, index));
        if let Some(raw) = hdr {
            let at = (index + self.options.leading_inset) * 6;
            match self.options.axis {
                ScrollAxis::Vertical => {
                    let start = at * self.width;
                    pixels.extend_from_slice(&raw[start..start + self.width * 6]);
                }
                ScrollAxis::Horizontal => {
                    // Only transpose newly added columns, never the whole HDR frame.
                    for row in raw.chunks_exact(self.width * 6) {
                        pixels.extend_from_slice(&row[at..at + 6]);
                    }
                }
            }
        }
        Line::Resident(pixels.into_boxed_slice())
    }

    fn join(
        &mut self,
        view: &[u8],
        hdr: Option<&[u8]>,
        offset: isize,
        confidence: f32,
    ) -> ScrollCaptureResult {
        if self.lines.is_empty() {
            self.start = offset;
            self.current = offset;
            self.pending_bytes = self.axis_len * self.stride;
            self.lines.reserve(self.axis_len);
            for i in 0..self.axis_len {
                self.lines.push_back(self.stored_line(view, hdr, i));
            }
            return self.result(ScrollStatus::Started, offset, self.axis_len, 1.0);
        }
        let end = offset + self.axis_len as isize;
        let added = (self.end().max(end) - self.start.min(offset)) as usize - self.lines.len();
        let movement = (offset - self.current).signum() as i8;
        if added == 0 {
            if self.options.auto_crop_on_reverse
                && movement != 0
                && self.capture_direction == -movement
            {
                self.crop_at(offset, movement > 0);
            }
            self.current = offset;
            return self.result(ScrollStatus::AlreadyCovered, offset, 0, confidence);
        }
        let length = self.lines.len() + added;
        if length > self.options.maximum_length || length > self.options.maximum_bytes / self.stride
        {
            return self.result(ScrollStatus::LimitReached, offset, 0, confidence);
        }
        self.undo = Some(self.edit());
        self.pending_bytes += added * self.stride;
        if offset < self.start {
            for i in (0..added).rev() {
                self.lines.push_front(self.stored_line(view, hdr, i));
            }
            self.start = offset;
        } else {
            for i in self.axis_len - added..self.axis_len {
                self.lines.push_back(self.stored_line(view, hdr, i));
            }
        }
        self.capture_direction = movement;
        self.current = offset;
        self.result(ScrollStatus::Appended, offset, added, confidence)
    }
    pub fn undo(&mut self) -> bool {
        let Some(edit) = self.undo.take() else {
            return false;
        };
        if self.start < edit.start {
            self.lines.drain(..(edit.start - self.start) as usize);
        } else if self.start > edit.start {
            for line in edit.removed.into_iter().rev() {
                self.lines.push_front(line);
            }
        } else {
            self.lines.truncate(edit.length);
            self.lines.extend(edit.removed);
        }
        self.start = edit.start;
        self.current = edit.current;
        self.capture_direction = edit.direction;
        true
    }
    pub fn write_rows(&self, out: &mut impl std::io::Write) -> std::io::Result<()> {
        self.visit_sdr_rows(|row| out.write_all(row))
    }

    /// Anchor the frozen pointer to the first viewport, without introducing
    /// a duplicate pointer or false features into subsequent frame matches.
    pub fn set_cursor(&mut self, pixels: impl IntoIterator<Item = ([i32; 2], [u8; 4], [u8; 6])>) {
        self.cursor.clear();
        let vertical = self.options.axis == ScrollAxis::Vertical;
        let inset = self.options.leading_inset as isize;
        for ([x, y], rgba, linear) in pixels {
            let (x, y) = (x as isize, y as isize);
            let (along, cross) = if vertical { (y, x) } else { (x, y) };
            if !(inset..inset + self.axis_len as isize).contains(&along)
                || !(0..self.cross_len as isize).contains(&cross)
            {
                continue;
            }
            let offset = self.current - inset;
            let (x, y) = if vertical {
                (x, y + offset)
            } else {
                (x + offset, y)
            };
            self.cursor
                .entry(y)
                .or_default()
                .push(CursorPixel { x, rgba, linear });
        }
    }
    pub fn visit_sdr_rows(
        &self,
        row: impl FnMut(&[u8]) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        self.visit_rows::<4>(0, row)
    }
    pub fn has_hdr(&self) -> bool {
        self.stride == self.cross_len * 10
    }
    /// Window opacity is shared by the display preview and native HDR plane.
    pub fn alpha_at(&self, x: usize, y: usize) -> u8 {
        let (axis, cross) = match self.options.axis {
            ScrollAxis::Vertical => (y, x),
            ScrollAxis::Horizontal => (x, y),
        };
        self.lines[axis][cross * 4 + 3]
    }
    pub fn visit_hdr_rows(
        &self,
        row: impl FnMut(&[u8]) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        if !self.has_hdr() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                tr!(scroll_capture_no_hdr_pixels),
            ));
        }
        self.visit_rows::<6>(self.cross_len * 4, row)
    }
    fn visit_rows<const PIXEL: usize>(
        &self,
        start: usize,
        mut write: impl FnMut(&[u8]) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let (left, mut y) = match self.options.axis {
            ScrollAxis::Vertical => (0, self.start),
            ScrollAxis::Horizontal => (self.start, 0),
        };
        let mut painted = Vec::new();
        let mut send = |raw: &[u8]| {
            if self.cursor.is_empty() {
                return write(raw);
            }
            let stamp = self.cursor.get(&y);
            y += 1;
            let Some(stamp) = stamp else {
                return write(raw);
            };
            painted.clear();
            painted.extend_from_slice(raw);
            for pixel in stamp {
                let x = pixel.x - left;
                if !(0..self.width() as isize).contains(&x) {
                    continue;
                }
                let at = x as usize * PIXEL;
                let bytes: &[u8] = if PIXEL == 4 {
                    &pixel.rgba
                } else {
                    &pixel.linear
                };
                painted[at..at + PIXEL].copy_from_slice(bytes);
            }
            write(&painted)
        };
        match self.options.axis {
            ScrollAxis::Vertical => {
                for line in &self.lines {
                    send(&line[start..start + self.cross_len * PIXEL])?;
                }
            }
            ScrollAxis::Horizontal => {
                // Transpose a band at a time. A row-at-a-time scan would touch
                // a new page of the disk cache for nearly every pixel.
                let stride = self.width() * PIXEL;
                if stride == 0 {
                    return Ok(());
                }
                let batch = (16 * 1024 * 1024 / stride).clamp(1, 128).min(self.height());
                let mut rows = vec![0; batch * stride];
                for top in (0..self.height()).step_by(batch) {
                    let bottom = (top + batch).min(self.height());
                    for (x, line) in self.lines.iter().enumerate() {
                        let column = &line[start + top * PIXEL..start + bottom * PIXEL];
                        for (pixel, row) in column
                            .chunks_exact(PIXEL)
                            .zip(rows.chunks_exact_mut(stride))
                        {
                            row[x * PIXEL..(x + 1) * PIXEL].copy_from_slice(pixel);
                        }
                    }
                    for row in rows.chunks_exact(stride).take(bottom - top) {
                        send(row)?;
                    }
                }
            }
        }
        Ok(())
    }
    pub fn export(&self) -> Result<ScrollImage, ScrollCaptureError> {
        if self.lines.is_empty() {
            return Err(ScrollCaptureError::Empty);
        }
        let mut pixels = Vec::with_capacity(self.width() * self.height() * 4);
        self.write_rows(&mut pixels)
            .expect(tr!(memory_buffer_write_infallible));
        Ok(ScrollImage {
            width: self.width(),
            height: self.height(),
            pixels,
        })
    }
    /// Read a rectangular tile for recognition without expanding the full
    /// document or its disk-backed strips.
    pub fn tile(
        &self,
        x: usize,
        y: usize,
        width: usize,
        height: usize,
    ) -> Result<ScrollImage, ScrollCaptureError> {
        if width == 0
            || height == 0
            || width > self.width().saturating_sub(x)
            || height > self.height().saturating_sub(y)
        {
            return Err(ScrollCaptureError::InvalidGeometry);
        }
        let mut pixels = Vec::with_capacity(width * height * 4);
        match self.options.axis {
            ScrollAxis::Vertical => {
                for line in self.lines.range(y..y + height) {
                    pixels.extend_from_slice(&line[x * 4..(x + width) * 4]);
                }
            }
            ScrollAxis::Horizontal => {
                pixels.resize(width * height * 4, 0);
                for (column, line) in self.lines.range(x..x + width).enumerate() {
                    for (target, source) in pixels
                        .chunks_exact_mut(width * 4)
                        .zip(line[y * 4..(y + height) * 4].chunks_exact(4))
                    {
                        target[column * 4..column * 4 + 4].copy_from_slice(source);
                    }
                }
            }
        }
        Ok(ScrollImage {
            width,
            height,
            pixels,
        })
    }
    /// Read a bounded preview without materializing a full second image.
    pub fn preview(
        &self,
        max_width: usize,
        max_height: usize,
    ) -> Result<ScrollImage, ScrollCaptureError> {
        if self.lines.is_empty() {
            return Err(ScrollCaptureError::Empty);
        }
        self.preview_tile([0, 0, self.width(), self.height()], [max_width, max_height])
    }

    /// Sample just the visible rectangle. The work and the resulting buffer
    /// stay bounded by the preview window, even for disk-backed captures.
    pub fn preview_tile(
        &self,
        [x, y, w, h]: [usize; 4],
        [max_width, max_height]: [usize; 2],
    ) -> Result<ScrollImage, ScrollCaptureError> {
        if w == 0
            || h == 0
            || w > self.width().saturating_sub(x)
            || h > self.height().saturating_sub(y)
        {
            return Err(ScrollCaptureError::InvalidGeometry);
        }
        let scale = w
            .div_ceil(max_width.max(1))
            .max(h.div_ceil(max_height.max(1)));
        let width = w.div_ceil(scale);
        let height = h.div_ceil(scale);
        let mut pixels = vec![0; width * height * 4];
        let (first, extent, from, span) = match self.options.axis {
            ScrollAxis::Vertical => (y, h, x, w),
            ScrollAxis::Horizontal => (x, w, y, h),
        };
        for (i, line) in self
            .lines
            .range(first..first + extent)
            .step_by(scale)
            .enumerate()
        {
            let sample = &line[from * 4..(from + span) * 4];
            for (j, pixel) in sample.chunks_exact(4).step_by(scale).enumerate() {
                let index = match self.options.axis {
                    ScrollAxis::Vertical => (i * width + j) * 4,
                    ScrollAxis::Horizontal => (j * width + i) * 4,
                };
                pixels[index..index + 4].copy_from_slice(pixel);
            }
        }
        Ok(ScrollImage {
            width,
            height,
            pixels,
        })
    }

    fn result(
        &self,
        status: ScrollStatus,
        offset: isize,
        added: usize,
        confidence: f32,
    ) -> ScrollCaptureResult {
        ScrollCaptureResult {
            status,
            offset: offset.max(0) as usize,
            added,
            confidence,
            width: self.width(),
            height: self.height(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn picture(x: usize, y: usize, w: usize, h: usize) -> Vec<u8> {
        (y..y + h)
            .flat_map(|row| {
                (x..x + w).flat_map(move |column| {
                    [
                        (column * 67) as u8,
                        (row * 47) as u8,
                        (row * column * 43) as u8,
                        255,
                    ]
                })
            })
            .collect()
    }

    #[test]
    fn auto_join_both_axes_and_reverse_crop_preserve_pixels() {
        for axis in [ScrollAxis::Vertical, ScrollAxis::Horizontal] {
            let mut capture = ScrollCapture::new(
                48,
                48,
                ScrollOptions {
                    axis,
                    leading_inset: 2,
                    trailing_inset: 3,
                    auto_crop_on_reverse: true,
                    ..Default::default()
                },
            )
            .unwrap();
            let view = |pos| match axis {
                ScrollAxis::Vertical => picture(0, pos, 48, 48),
                ScrollAxis::Horizontal => picture(pos, 0, 48, 48),
            };
            let reference = |pos: usize, len: usize| match axis {
                ScrollAxis::Vertical => picture(0, pos + 2, 48, len),
                ScrollAxis::Horizontal => picture(pos + 2, 0, len, 48),
            };
            capture.append_auto(&view(20)).unwrap();
            capture.cache_pixels(1, |rows| Ok(rows.concat())).unwrap();
            assert_eq!(capture.append_auto(&view(3)).unwrap().added, 17);
            assert_eq!(capture.position(), -17);
            assert_eq!(capture.export().unwrap().pixels, reference(3, 60));
            capture.append_auto(&view(11)).unwrap();
            capture.cache_pixels(1, |rows| Ok(rows.concat())).unwrap();
            assert_eq!(capture.export().unwrap().pixels, reference(11, 52));
            assert!(capture.undo());
            assert_eq!(capture.export().unwrap().pixels, reference(3, 60));
            capture.append_auto(&view(28)).unwrap();
            assert_eq!(capture.export().unwrap().pixels, reference(3, 68));
            let origin: (usize, usize) = if axis == ScrollAxis::Vertical {
                (0, 5)
            } else {
                (5, 0)
            };
            assert_eq!(
                capture.tile(3, 4, 12, 16).unwrap().pixels,
                picture(origin.0 + 3, origin.1 + 4, 12, 16)
            );
            let tile = capture.preview_tile([3, 4, 12, 16], [6, 8]).unwrap();
            assert_eq!((tile.width, tile.height), (6, 8));
            assert_eq!(
                &tile.pixels[28..32],
                picture(origin.0 + 5, origin.1 + 6, 1, 1)
            );
            capture.append_auto(&view(24)).unwrap();
            assert_eq!(capture.export().unwrap().pixels, reference(3, 64));
            assert!(capture.undo());
            assert_eq!(capture.export().unwrap().pixels, reference(3, 68));
            let thumbnail = capture.preview(15, 15).unwrap();
            assert!(thumbnail.width <= 15 && thumbnail.height <= 15);
            assert_eq!(
                thumbnail.pixels.len(),
                thumbnail.width * thumbnail.height * 4
            );
        }
    }

    #[test]
    fn hdr_samples_follow_sdr_matches_cache_crops_and_undo() {
        let hdr = |rgba: &[u8]| {
            rgba.chunks_exact(4)
                .flat_map(|p| [p[0], 0x3c, p[1], 0x44, p[2], 0xc0])
                .collect::<Vec<_>>()
        };
        for axis in [ScrollAxis::Vertical, ScrollAxis::Horizontal] {
            let mut capture = ScrollCapture::new(
                32,
                32,
                ScrollOptions {
                    axis,
                    leading_inset: 2,
                    trailing_inset: 1,
                    ..Default::default()
                },
            )
            .unwrap();
            for (position, offset) in [(10, None), (0, None), (5, Some(-5))] {
                let view = match axis {
                    ScrollAxis::Vertical => picture(0, position, 32, 32),
                    ScrollAxis::Horizontal => picture(position, 0, 32, 32),
                };
                capture
                    .append_sample(&view, Some(&hdr(&view)), offset)
                    .unwrap();
                capture.cache_pixels(1, |rows| Ok(rows.concat())).unwrap();
                assert!(capture.append_auto(&view).is_err());
            }
            assert!(capture.crop_to_viewport(true));
            for (start, length) in [(7, 34), (2, 39)] {
                let expected = match axis {
                    ScrollAxis::Vertical => picture(0, start, 32, length),
                    ScrollAxis::Horizontal => picture(start, 0, length, 32),
                };
                let mut raw = Vec::new();
                capture
                    .visit_hdr_rows(|row| {
                        raw.extend_from_slice(row);
                        Ok(())
                    })
                    .unwrap();
                assert_eq!(capture.export().unwrap().pixels, expected);
                assert_eq!(raw, hdr(&expected));
                if start == 7 {
                    assert!(capture.undo());
                }
            }
        }
    }

    #[test]
    fn frozen_cursor_tracks_the_first_frame_after_prepend_crop_and_undo() {
        for axis in [ScrollAxis::Vertical, ScrollAxis::Horizontal] {
            let mut capture = ScrollCapture::new(
                32,
                32,
                ScrollOptions {
                    axis,
                    ..Default::default()
                },
            )
            .unwrap();
            let first = match axis {
                ScrollAxis::Vertical => picture(0, 8, 32, 32),
                ScrollAxis::Horizontal => picture(8, 0, 32, 32),
            };
            let raw = vec![0; 32 * 32 * 6];
            let stamp = ([26, 26], [3, 2, 1, 255], [1, 2, 3, 4, 5, 6]);
            capture.append_sample(&first, Some(&raw), None).unwrap();
            capture.set_cursor([stamp]);
            let origin = picture(0, 0, 32, 32);
            assert_eq!(
                capture
                    .append_sample(&origin, Some(&raw), None)
                    .unwrap()
                    .added,
                8
            );
            assert!(capture.crop_to_viewport(false));
            assert_eq!(capture.export().unwrap().pixels, origin);
            assert!(capture.undo());
            let (x, y) = match axis {
                ScrollAxis::Vertical => (26, 34),
                ScrollAxis::Horizontal => (34, 26),
            };
            let at = y * capture.width() + x;
            let mut sdr = picture(0, 0, capture.width(), capture.height());
            sdr[at * 4..at * 4 + 4].copy_from_slice(&stamp.1);
            assert_eq!(capture.export().unwrap().pixels, sdr);
            let mut hdr = Vec::new();
            capture
                .visit_hdr_rows(|row| {
                    hdr.extend_from_slice(row);
                    Ok(())
                })
                .unwrap();
            assert_eq!(&hdr[at * 6..at * 6 + 6], &stamp.2);
        }
    }

    #[test]
    fn crop_both_edges_of_cached_content_and_undo() {
        let mut capture = ScrollCapture::new(24, 32, ScrollOptions::default()).unwrap();
        for offset in [16, 0, 8] {
            capture
                .append(&picture(0, offset, 24, 32), offset as isize - 16)
                .unwrap();
        }
        capture.cache_pixels(1, |rows| Ok(rows.concat())).unwrap();
        assert_eq!(capture.viewport(), (8, 32));
        for (leading, first) in [(true, 8), (false, 0)] {
            assert!(capture.crop_to_viewport(leading));
            assert!(!capture.crop_to_viewport(leading));
            assert_eq!(capture.export().unwrap().pixels, picture(0, first, 24, 40));
            assert!(capture.undo());
            assert_eq!(capture.viewport(), (8, 32));
            assert_eq!(capture.export().unwrap().pixels, picture(0, 0, 24, 48));
        }
    }

    #[test]
    fn auto_join_never_advances_after_a_bad_match_or_limit() {
        let mut capture = ScrollCapture::new(
            32,
            64,
            ScrollOptions {
                maximum_bytes: 32 * 84 * 4,
                ..Default::default()
            },
        )
        .unwrap();
        let frame = |y| picture(0, y, 32, 64);
        capture.append_auto(&frame(0)).unwrap();
        assert_eq!(
            capture.append_auto(&frame(0)).unwrap().status,
            ScrollStatus::AlreadyCovered
        );
        assert_eq!(capture.append_auto(&frame(12)).unwrap().added, 12);
        assert_eq!(
            capture.append_auto(&frame(90)).unwrap().status,
            ScrollStatus::Unmatched
        );
        assert_eq!(
            capture.append_auto(&frame(32)).unwrap().status,
            ScrollStatus::LimitReached
        );
        assert_eq!(capture.position(), 12);
        assert_eq!(capture.export().unwrap().pixels, picture(0, 0, 32, 76));
        assert!(capture.undo());
        assert_eq!(capture.export().unwrap().pixels, frame(0));
    }

    #[test]
    fn stitches_vertical_viewports_and_undoes() {
        let mut capture = ScrollCapture::new(
            8,
            16,
            ScrollOptions {
                leading_inset: 0,
                trailing_inset: 0,
                ..Default::default()
            },
        )
        .unwrap();
        let first = vec![1; 8 * 16 * 4];
        assert_eq!(
            capture.append(&first, 0).unwrap().status,
            ScrollStatus::Started
        );
        let second = vec![1; 8 * 16 * 4];
        assert_eq!(
            capture.append(&second, 8).unwrap().status,
            ScrollStatus::Appended
        );
        assert_eq!(capture.export().unwrap().height, 24);
        assert!(capture.undo());
        assert_eq!(capture.export().unwrap().height, 16);
    }

    #[test]
    fn stitches_horizontal_viewports() {
        let mut capture = ScrollCapture::new(
            16,
            8,
            ScrollOptions {
                axis: ScrollAxis::Horizontal,
                ..Default::default()
            },
        )
        .unwrap();
        let first = vec![7; 16 * 8 * 4];
        assert_eq!(
            capture.append(&first, 0).unwrap().status,
            ScrollStatus::Started
        );
        let second = vec![7; 16 * 8 * 4];
        assert_eq!(
            capture.append(&second, 8).unwrap().status,
            ScrollStatus::Appended
        );
        let image = capture.export().unwrap();
        assert_eq!(
            (image.width, image.height, image.pixels.len()),
            (24, 8, 24 * 8 * 4)
        );
    }
}

/// Automatic scrolling state mirrored from the desktop scrolling session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomaticScrollState {
    Manual,
    Running,
    Paused,
    AtEnd,
    NoChange,
    Unmatched,
    Unavailable,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomaticScrollInputResult {
    Sent,
    PointerOutside,
    AtEnd,
    Unavailable,
    Failed,
}

/// Platform-independent automatic scroll controller.
///
/// The platform crate supplies an input implementation that sends one wheel or
/// accessibility scroll operation. The controller owns timing, back-pressure,
/// no-change detection and state transitions so capture code never presses the
/// scroll input while a viewport is unstable.
pub trait AutomaticScrollInput {
    fn scroll(&mut self, axis: ScrollAxis, offset: usize) -> AutomaticScrollInputResult;
}

pub struct AutomaticScrollController<I> {
    input: I,
    state: AutomaticScrollState,
    has_observation: bool,
    last_matched: bool,
    last_offset: usize,
    offset_before_input: usize,
    pending_input: bool,
    pointer_outside: bool,
    stable_since_ms: u64,
    last_input_ms: u64,
    unchanged_inputs: u8,
}

impl<I: AutomaticScrollInput> AutomaticScrollController<I> {
    pub fn new(input: I) -> Self {
        Self {
            input,
            state: AutomaticScrollState::Manual,
            has_observation: false,
            last_matched: false,
            last_offset: 0,
            offset_before_input: 0,
            pending_input: false,
            pointer_outside: false,
            stable_since_ms: 0,
            last_input_ms: 0,
            unchanged_inputs: 0,
        }
    }

    pub fn state(&self) -> AutomaticScrollState {
        self.state
    }
    pub fn input_mut(&mut self) -> &mut I {
        &mut self.input
    }
    pub fn configure(&mut self, enabled: bool, paused: bool) {
        self.state = if enabled {
            if paused {
                AutomaticScrollState::Paused
            } else {
                AutomaticScrollState::Running
            }
        } else {
            AutomaticScrollState::Manual
        };
        self.pointer_outside = false;
        self.reset_viewport();
    }
    pub fn reset_viewport(&mut self) {
        self.has_observation = false;
        self.last_input_ms = 0;
        self.stable_since_ms = 0;
        self.pending_input = false;
        self.unchanged_inputs = 0;
    }
    pub fn wants_observation(&self) -> bool {
        matches!(self.state, AutomaticScrollState::Running)
            || (matches!(self.state, AutomaticScrollState::Unmatched) && self.pointer_outside)
    }
    pub fn observe(&mut self, result: ScrollStatus, offset: usize, now_ms: u64, axis: ScrollAxis) {
        if !self.wants_observation() {
            return;
        }
        if matches!(result, ScrollStatus::Unmatched | ScrollStatus::LimitReached) {
            self.pointer_outside = false;
            self.state = AutomaticScrollState::Unmatched;
            return;
        }
        let matched = matches!(
            result,
            ScrollStatus::Started | ScrollStatus::Appended | ScrollStatus::AlreadyCovered
        );
        if !self.has_observation
            || matched != self.last_matched
            || (matched && offset != self.last_offset)
        {
            self.has_observation = true;
            self.last_matched = matched;
            self.last_offset = offset;
            self.stable_since_ms = now_ms;
            return;
        }
        if now_ms.saturating_sub(self.stable_since_ms) < 150
            || now_ms.saturating_sub(self.last_input_ms) < 250
        {
            return;
        }
        if !matched {
            self.state = AutomaticScrollState::Unmatched;
            return;
        }
        if self.pending_input {
            if offset < self.offset_before_input {
                self.state = AutomaticScrollState::Paused;
                return;
            }
            self.unchanged_inputs = if offset == self.offset_before_input {
                self.unchanged_inputs.saturating_add(1)
            } else {
                0
            };
            self.pending_input = false;
            if self.unchanged_inputs >= 4 {
                self.state = AutomaticScrollState::NoChange;
                return;
            }
        }
        let delivered = self.input.scroll(axis, offset);
        self.pointer_outside = matches!(delivered, AutomaticScrollInputResult::PointerOutside);
        self.state = match delivered {
            AutomaticScrollInputResult::Sent | AutomaticScrollInputResult::PointerOutside => {
                AutomaticScrollState::Running
            }
            AutomaticScrollInputResult::AtEnd => AutomaticScrollState::AtEnd,
            AutomaticScrollInputResult::Unavailable => AutomaticScrollState::Unavailable,
            AutomaticScrollInputResult::Failed => AutomaticScrollState::Failed,
        };
        if matches!(delivered, AutomaticScrollInputResult::Sent) {
            self.last_input_ms = now_ms;
            self.offset_before_input = offset;
            self.pending_input = true;
        }
    }
}

#[cfg(test)]
mod automatic_tests {
    use super::*;
    struct MockInput {
        calls: usize,
        result: AutomaticScrollInputResult,
    }
    impl AutomaticScrollInput for MockInput {
        fn scroll(&mut self, _axis: ScrollAxis, _offset: usize) -> AutomaticScrollInputResult {
            self.calls += 1;
            self.result
        }
    }
    #[test]
    fn automatic_controller_waits_for_stable_viewport_and_sends_input() {
        let mut controller = AutomaticScrollController::new(MockInput {
            calls: 0,
            result: AutomaticScrollInputResult::Sent,
        });
        controller.configure(true, false);
        controller.observe(ScrollStatus::Started, 0, 0, ScrollAxis::Vertical);
        controller.observe(ScrollStatus::Started, 0, 149, ScrollAxis::Vertical);
        assert_eq!(controller.input_mut().calls, 0);
        controller.observe(ScrollStatus::Started, 0, 251, ScrollAxis::Vertical);
        assert_eq!(controller.input_mut().calls, 1);
        assert_eq!(controller.state(), AutomaticScrollState::Running);
    }
    #[test]
    fn automatic_controller_detects_no_change_after_four_inputs() {
        let mut controller = AutomaticScrollController::new(MockInput {
            calls: 0,
            result: AutomaticScrollInputResult::Sent,
        });
        controller.configure(true, false);
        controller.observe(ScrollStatus::Started, 0, 0, ScrollAxis::Vertical);
        controller.observe(ScrollStatus::Started, 0, 200, ScrollAxis::Vertical);
        let mut t = 500;
        for _ in 0..8 {
            controller.observe(ScrollStatus::AlreadyCovered, 0, t, ScrollAxis::Vertical);
            t += 300;
            if controller.state() == AutomaticScrollState::NoChange {
                break;
            }
        }
        assert_eq!(controller.state(), AutomaticScrollState::NoChange);
    }
}
