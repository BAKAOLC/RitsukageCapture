use egui::Rect;
use image::{Rgba, RgbaImage};
use std::collections::VecDeque;

fn distance(pixel: Rgba<u8>, edge: Rgba<u8>) -> usize {
    (0..3)
        .map(|c| pixel[c].abs_diff(edge[c]) as usize)
        .sum::<usize>()
        / 3
}

fn threshold(histogram: &[u32; 256]) -> usize {
    let total = histogram.iter().sum::<u32>();
    let sum: f64 = histogram
        .iter()
        .enumerate()
        .map(|(i, &n)| i as f64 * n as f64)
        .sum();
    let mut count = 0;
    let mut left = 0.;
    let mut maximum = 0.;
    let mut threshold = 2;
    for (i, &n) in histogram.iter().enumerate() {
        count += n;
        left += i as f64 * n as f64;
        if count == 0 || count == total {
            continue;
        }
        let a = count as f64;
        let b = (total - count) as f64;
        let variance = a * b * (left / a - (sum - left) / b).powi(2);
        if variance > maximum {
            maximum = variance;
            threshold = i.max(2);
        }
    }
    threshold
}

fn border(bitmap: &RgbaImage, x: u32, y: u32, w: u32, h: u32) -> Rgba<u8> {
    let mut samples: [Vec<u8>; 4] =
        std::array::from_fn(|_| Vec::with_capacity((w + h) as usize * 4));
    let mut add = |x, y| {
        for (channel, &value) in samples.iter_mut().zip(bitmap.get_pixel(x, y).0.iter()) {
            channel.push(value);
        }
    };
    for row in 0..h {
        if row < 2 || row + 2 >= h {
            for col in 0..w {
                add(x + col, y + row);
            }
        } else {
            for col in 0..2.min(w) {
                add(x + col, y + row);
                add(x + w - 1 - col, y + row);
            }
        }
    }
    Rgba(samples.map(|mut channel| {
        let mid = channel.len() / 2;
        *channel.select_nth_unstable(mid).1
    }))
}

// Use one mask for the current text line. Restore from the ink boundary
// inward so gradients, separators and the gaps between words remain visible.
pub(super) fn restore(bitmap: &mut RgbaImage, rect: Rect, words: &[Rect]) -> [u8; 4] {
    let x = (rect.left() as u32).saturating_sub(6);
    let y = (rect.top() as u32).saturating_sub(6);
    let w = (rect.right() as u32 + 6).min(bitmap.width()) - x;
    let h = (rect.bottom() as u32 + 6).min(bitmap.height()) - y;
    let bg = border(bitmap, x, y, w, h);
    let mut mask = vec![0u8; (w * h) as usize];
    let mut histogram = [0u32; 256];
    let boxes = if words.is_empty() {
        std::slice::from_ref(&rect)
    } else {
        words
    };
    for bounds in boxes {
        let word = bounds.intersect(rect);
        if !word.is_positive() {
            continue;
        }
        for row in word.top().floor() as u32..word.bottom().ceil() as u32 {
            for col in word.left().floor() as u32..word.right().ceil() as u32 {
                let difference = distance(*bitmap.get_pixel(col, row), bg);
                histogram[difference] += 1;
                mask[((row - y) * w + col - x) as usize] = difference as u8;
            }
        }
    }
    let cut = threshold(&histogram);
    let strong = (cut + histogram.iter().rposition(|&n| n > 0).unwrap_or(0)) / 2;
    let mut sum = [0u64; 3];
    let mut count = 0;
    let mut ink = Vec::new();
    for (index, sample) in mask.iter_mut().enumerate() {
        let d = *sample as usize;
        *sample = 0;
        if d <= cut {
            continue;
        }
        let index = index as u32;
        ink.push(index);
        if d >= strong {
            let pixel = bitmap.get_pixel(x + index % w, y + index / w);
            for c in 0..3 {
                sum[c] += pixel[c] as u64;
            }
            count += 1;
        }
    }
    if count == 0 {
        return if bg[0] as u32 * 77 + bg[1] as u32 * 150 + bg[2] as u32 * 29 > 128 * 256 {
            [22, 22, 22, 255]
        } else {
            [248, 248, 248, 255]
        };
    }
    let neighbors = |index: u32| {
        let col = index % w;
        let row = index / w;
        (row.saturating_sub(1)..=(row + 1).min(h - 1)).flat_map(move |r| {
            (col.saturating_sub(1)..=(col + 1).min(w - 1)).map(move |c| (r * w + c) as usize)
        })
    };
    for index in ink {
        for i in neighbors(index) {
            mask[i] = 1;
        }
    }
    let mut queue = VecDeque::new();
    for index in 0..(w * h) {
        if mask[index as usize] == 1 && neighbors(index).any(|i| mask[i] == 0) {
            queue.push_back(index);
            mask[index as usize] = 2;
        }
    }
    while let Some(index) = queue.pop_front() {
        let mut sum = [0u32; 4];
        let mut n = 0;
        for i in neighbors(index) {
            if mask[i] == 1 {
                queue.push_back(i as u32);
                mask[i] = 2;
            } else if mask[i] == 0 {
                let sample = bitmap.get_pixel(x + i as u32 % w, y + i as u32 / w);
                for c in 0..4 {
                    sum[c] += sample[c] as u32;
                }
                n += 1;
            }
        }
        let value = Rgba(sum.map(|v| (v / n) as u8));
        bitmap.put_pixel(x + index % w, y + index / w, value);
        mask[index as usize] = 0;
    }
    let [r, g, b] = sum.map(|v| (v / count) as u8);
    [r, g, b, 255]
}
