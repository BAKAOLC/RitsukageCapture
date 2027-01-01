//! Exact indexing for flat UI artwork, weighted median cut for photographs.
//! A 5:5:5 histogram bounds the cost of splitting colours regardless of frame size.
//! Transparent pixels get one reserved slot and never participate in quantization.
use crate::DiffRect;
use gif::Frame;
use std::borrow::Cow;

#[derive(Default, Clone, Copy)]
struct Bin {
    count: u32,
    sums: [u64; 3],
}

#[derive(Default)]
pub(super) struct Palette {
    bins: Vec<Bin>,
    lookup: Vec<u8>,
    used: Vec<u16>,
    indices: Vec<u8>,
}

impl Palette {
    pub fn frame(&mut self, rect: DiffRect, rgba: &[u8], quality: u8) -> Frame<'_> {
        self.indices.clear();
        self.indices.reserve(rgba.len() / 4);
        let mut colours = Vec::with_capacity(768);
        let transparent = if let Some(index) = self.exact(rgba, &mut colours) {
            index
        } else {
            self.indices.clear();
            colours.clear();
            self.quantize(rgba, &mut colours, quality)
        };
        Frame {
            width: rect.width as u16,
            height: rect.height as u16,
            top: rect.top as u16,
            left: rect.left as u16,
            palette: Some(colours),
            transparent,
            buffer: Cow::Borrowed(&self.indices),
            ..Frame::default()
        }
    }

    // A local table with at most 256 occupied slots. The outer Option is None
    // when the next colour would exceed the GIF palette limit.
    fn exact(&mut self, rgba: &[u8], colours: &mut Vec<u8>) -> Option<Option<u8>> {
        let mut keys = [u32::MAX; 1024];
        let mut values = [0u8; 1024];
        let mut transparent = None;
        for pixel in rgba.chunks_exact(4) {
            let key = if pixel[3] == 0 {
                0x1000000
            } else {
                u32::from_le_bytes([pixel[0], pixel[1], pixel[2], 0])
            };
            let mut slot = (key.wrapping_mul(0x9e3779b1) >> 22) as usize;
            while keys[slot] != key {
                if keys[slot] == u32::MAX {
                    if colours.len() == 768 {
                        return None;
                    }
                    keys[slot] = key;
                    values[slot] = (colours.len() / 3) as u8;
                    if pixel[3] == 0 {
                        transparent = Some(values[slot]);
                    }
                    colours.extend_from_slice(&pixel[..3]);
                    break;
                }
                slot = (slot + 1) & 1023;
            }
            self.indices.push(values[slot]);
        }
        Some(transparent)
    }

    fn quantize(&mut self, rgba: &[u8], colours: &mut Vec<u8>, quality: u8) -> Option<u8> {
        self.bins.resize(1 << 15, Bin::default());
        self.lookup.resize(1 << 15, 0);
        let mut transparent = None;
        for p in rgba.chunks_exact(4) {
            if p[3] == 0 {
                transparent = Some(0);
                continue;
            }
            let key = bin_key(p);
            let bin = &mut self.bins[key];
            if bin.count == 0 {
                self.used.push(key as u16);
            }
            bin.count += 1;
            for (sum, &c) in bin.sums.iter_mut().zip(p) {
                *sum += u64::from(c);
            }
        }
        if transparent.is_some() {
            colours.extend_from_slice(&[0; 3]);
        }
        // Lower settings reduce both splitting work and the LZW code width.
        let limit = match quality {
            0..=24 => 64,
            25..=49 => 128,
            _ => 256,
        };
        let mut groups = Vec::with_capacity(limit);
        groups.push(Group::new(&self.used, 0, &self.bins));
        while groups.len() + colours.len() / 3 < limit {
            let Some((idx, _)) = groups
                .iter()
                .enumerate()
                .filter(|(_, g)| g.end - g.start > 1)
                .max_by_key(|(_, g)| g.score)
            else {
                break;
            };
            let group = groups.swap_remove(idx);
            let slice = &mut self.used[group.start..group.end];
            let mid = group.partition(slice, &self.bins);
            let (left, right) = slice.split_at(mid);
            groups.push(Group::new(left, group.start, &self.bins));
            groups.push(Group::new(right, group.start + mid, &self.bins));
        }
        for group in groups {
            let index = (colours.len() / 3) as u8;
            let mut sums = [0u64; 3];
            for &key in &self.used[group.start..group.end] {
                self.lookup[key as usize] = index;
                let bin = std::mem::take(&mut self.bins[key as usize]);
                for (total, n) in sums.iter_mut().zip(bin.sums) {
                    *total += n;
                }
            }
            colours.extend(sums.map(|n| ((n + group.count / 2) / group.count) as u8));
        }
        self.used.clear();
        self.indices.extend(rgba.chunks_exact(4).map(|p| {
            if p[3] == 0 {
                0
            } else {
                self.lookup[bin_key(p)]
            }
        }));
        transparent
    }
}

#[inline]
fn bin_key(p: &[u8]) -> usize {
    ((p[0] as usize >> 3) << 10) | ((p[1] as usize >> 3) << 5) | (p[2] as usize >> 3)
}

struct Group {
    start: usize,
    end: usize,
    count: u64,
    score: u64,
    shift: u32,
}

impl Group {
    fn new(keys: &[u16], start: usize, bins: &[Bin]) -> Self {
        let mut count = 0;
        let mut min = [31u16; 3];
        let mut max = [0u16; 3];
        for &key in keys {
            count += u64::from(bins[key as usize].count);
            for i in 0..3 {
                let value = (key >> (i * 5)) & 31;
                min[i] = min[i].min(value);
                max[i] = max[i].max(value);
            }
        }
        let channel = (0..3).max_by_key(|&i| max[i] - min[i]).unwrap();
        let range = u64::from(max[channel] - min[channel]);
        Self {
            start,
            end: start + keys.len(),
            count,
            score: count * range * range,
            shift: channel as u32 * 5,
        }
    }

    fn partition(&self, keys: &mut [u16], bins: &[Bin]) -> usize {
        // Split only between different values on the widest channel. Histogram
        // selection avoids sorting a large colour list once for every split.
        let channel = |key: u16| ((key >> self.shift) & 31) as usize;
        let mut counts = [0u64; 32];
        for &key in keys.iter() {
            counts[channel(key)] += u64::from(bins[key as usize].count);
        }
        let mut cumulative = 0;
        let mut distance = self.count;
        let mut cutoff = 0;
        for (i, n) in counts.into_iter().enumerate() {
            cumulative += n;
            let d = (2 * cumulative).abs_diff(self.count);
            if d < distance {
                distance = d;
                cutoff = i;
            }
        }
        let mut mid = 0;
        for i in 0..keys.len() {
            if channel(keys[i]) <= cutoff {
                keys.swap(mid, i);
                mid += 1;
            }
        }
        mid
    }
}
