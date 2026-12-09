//! Text detection (RapidOCR `ch_ppocr_det`): DBNet input preparation and the `DBPostProcess` that turns the
//! probability map into text-line quadrilaterals, then `sorted_boxes` (reading order).

use crate::geometry::{Point, mini_box, order_points_clockwise, polygon_contains, unclip};
use crate::image_ops::BgrImage;

/// `Det.limit_side_len` with `limit_type: min`.
pub const LIMIT_SIDE_LEN: usize = 736;
pub const THRESH: f32 = 0.3;
pub const BOX_THRESH: f64 = 0.5;
pub const MAX_CANDIDATES: usize = 1000;
pub const UNCLIP_RATIO: f64 = 1.6;
const MIN_SIZE: f64 = 3.0;
/// `_BOX_SORT_Y_THRESHOLD`: boxes whose top-left corners are closer than this vertically share a line.
const BOX_SORT_Y_THRESHOLD: f64 = 10.0;

/// `round(value / 32) * 32` as an integer, rounding half to even.
pub fn round_to_32(value: usize) -> usize {
    ((value as f64 / 32.0).round_ties_even() * 32.0) as usize
}

/// `DetPreProcess.resize` target `(height, width)` for `limit_type: min`; `None` when a side rounds to zero.
pub fn det_resize_dims(height: usize, width: usize) -> Option<(usize, usize)> {
    let limit = LIMIT_SIDE_LEN as f64;
    let ratio = if height.min(width) < LIMIT_SIDE_LEN {
        if height < width {
            limit / height as f64
        } else {
            limit / width as f64
        }
    } else {
        1.0
    };
    let resize_h = round_to_32((height as f64 * ratio) as usize);
    let resize_w = round_to_32((width as f64 * ratio) as usize);
    (resize_h > 0 && resize_w > 0).then_some((resize_h, resize_w))
}

/// The detector's NCHW input for `image`, with its height and width; `None` when the image is too small.
pub fn preprocess(image: &BgrImage) -> Option<(Vec<f32>, usize, usize)> {
    let (height, width) = det_resize_dims(image.height, image.width)?;
    let resized = image.resize_linear(width, height);
    let mut tensor = vec![0f32; 3 * height * width];
    resized.write_normalized_chw(&mut tensor, width);
    Some((tensor, height, width))
}

/// A detected text line in detector-input coordinates (integers, as RapidOCR's `int32` boxes), clockwise from
/// the top-left corner, with its mean probability.
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedBox {
    pub points: [Point; 4],
    pub score: f64,
}

/// `DBPostProcess.__call__`: `pred` is the `height × width` probability map; boxes are mapped to a
/// `dest_height × dest_width` image (the detector input before resizing).
pub fn postprocess(
    pred: &[f32],
    height: usize,
    width: usize,
    dest_height: usize,
    dest_width: usize,
) -> Vec<DetectedBox> {
    let mask = dilate(&threshold(pred, THRESH), height, width);
    let mut boxes = Vec::new();
    for component in components(&mask, height, width).into_iter().take(MAX_CANDIDATES) {
        let (points, short_side) = mini_box(&component);
        if short_side < MIN_SIZE {
            continue;
        }
        let score = box_score_fast(pred, height, width, &points);
        if BOX_THRESH > score {
            continue;
        }
        let expanded = unclip(&points, UNCLIP_RATIO);
        let (corners, short_side) = mini_box(&expanded);
        if short_side < MIN_SIZE + 2.0 {
            continue;
        }
        let scale = |value: f64, from: usize, to: usize| {
            (value / from as f64 * to as f64)
                .round_ties_even()
                .clamp(0.0, to as f64)
        };
        let mapped = corners.map(|(x, y)| (scale(x, width, dest_width), scale(y, height, dest_height)));
        boxes.push(DetectedBox { points: mapped, score });
    }
    filter_boxes(boxes, dest_height, dest_width)
}

fn threshold(pred: &[f32], thresh: f32) -> Vec<bool> {
    pred.iter().map(|&p| p > thresh).collect()
}

/// `cv2.dilate` with the 2×2 kernel of ones (anchor at its centre): a pixel is set when it or its left, upper or
/// upper-left neighbour is.
pub fn dilate(mask: &[bool], height: usize, width: usize) -> Vec<bool> {
    let mut out = vec![false; mask.len()];
    for y in 0..height {
        for x in 0..width {
            let at = |dx: usize, dy: usize| x >= dx && y >= dy && mask[(y - dy) * width + (x - dx)];
            out[y * width + x] = at(0, 0) || at(1, 0) || at(0, 1) || at(1, 1);
        }
    }
    out
}

/// The 8-connected foreground regions of `mask` (what `cv2.findContours` outlines), each as the leftmost and
/// rightmost pixel of every row: enough for the convex hull and so for `minAreaRect`. Holes inside a region are
/// not reported (OpenCV's `RETR_LIST` also lists hole contours, which the box score almost always rejects).
pub fn components(mask: &[bool], height: usize, width: usize) -> Vec<Vec<Point>> {
    let mut label = vec![usize::MAX; mask.len()];
    let mut regions = Vec::new();
    let mut stack = Vec::new();
    for start in 0..mask.len() {
        if !mask[start] || label[start] != usize::MAX {
            continue;
        }
        let id = regions.len();
        // Per row: (min x, max x).
        let mut rows: std::collections::BTreeMap<usize, (usize, usize)> = std::collections::BTreeMap::new();
        label[start] = id;
        stack.push(start);
        while let Some(index) = stack.pop() {
            let (x, y) = (index % width, index / width);
            let row = rows.entry(y).or_insert((x, x));
            row.0 = row.0.min(x);
            row.1 = row.1.max(x);
            for dy in -1i64..=1 {
                for dx in -1i64..=1 {
                    let (nx, ny) = (x as i64 + dx, y as i64 + dy);
                    if nx < 0 || ny < 0 || nx >= width as i64 || ny >= height as i64 {
                        continue;
                    }
                    let neighbour = ny as usize * width + nx as usize;
                    if mask[neighbour] && label[neighbour] == usize::MAX {
                        label[neighbour] = id;
                        stack.push(neighbour);
                    }
                }
            }
        }
        let points = rows
            .into_iter()
            .flat_map(|(y, (min_x, max_x))| [(min_x as f64, y as f64), (max_x as f64, y as f64)])
            .collect();
        regions.push(points);
    }
    regions
}

/// `box_score_fast`: mean probability inside the (integer-truncated) box.
pub fn box_score_fast(pred: &[f32], height: usize, width: usize, points: &[Point; 4]) -> f64 {
    let clip = |v: f64, max: usize| (v as i64).clamp(0, max as i64 - 1);
    let min_x = points.iter().map(|p| p.0).fold(f64::MAX, f64::min);
    let max_x = points.iter().map(|p| p.0).fold(f64::MIN, f64::max);
    let min_y = points.iter().map(|p| p.1).fold(f64::MAX, f64::min);
    let max_y = points.iter().map(|p| p.1).fold(f64::MIN, f64::max);
    let (xmin, xmax) = (clip(min_x.floor(), width), clip(max_x.ceil(), width));
    let (ymin, ymax) = (clip(min_y.floor(), height), clip(max_y.ceil(), height));
    // fillPoly gets `(box - (xmin, ymin)).astype(int32)`: truncation toward zero.
    let polygon: Vec<Point> = points
        .iter()
        .map(|&(x, y)| ((x - xmin as f64).trunc(), (y - ymin as f64).trunc()))
        .collect();
    let mut sum = 0f64;
    let mut count = 0u64;
    for y in ymin..=ymax {
        for x in xmin..=xmax {
            if polygon_contains(&polygon, ((x - xmin) as f64, (y - ymin) as f64)) {
                sum += f64::from(pred[y as usize * width + x as usize]);
                count += 1;
            }
        }
    }
    if count == 0 { 0.0 } else { sum / count as f64 }
}

/// `filter_det_res`: clockwise order, clip to the image, drop boxes 3 px or thinner.
fn filter_boxes(boxes: Vec<DetectedBox>, height: usize, width: usize) -> Vec<DetectedBox> {
    boxes
        .into_iter()
        .filter_map(|detected| {
            let ordered = order_points_clockwise(detected.points);
            let clipped = ordered.map(|(x, y)| {
                (
                    x.max(0.0).min(width as f64 - 1.0).trunc(),
                    y.max(0.0).min(height as f64 - 1.0).trunc(),
                )
            });
            let rect_width = crate::geometry::distance(clipped[0], clipped[1]) as i64;
            let rect_height = crate::geometry::distance(clipped[0], clipped[3]) as i64;
            (rect_width > 3 && rect_height > 3).then_some(DetectedBox {
                points: clipped,
                score: detected.score,
            })
        })
        .collect()
}

/// `TextDetector.sorted_boxes`: stable sort by the top-left y, split into lines where consecutive y values differ
/// by `BOX_SORT_Y_THRESHOLD` or more, then left to right within each line.
pub fn sorted_boxes(mut boxes: Vec<DetectedBox>) -> Vec<DetectedBox> {
    boxes.sort_by(|a, b| a.points[0].1.total_cmp(&b.points[0].1));
    let mut line = 0usize;
    let mut keyed: Vec<(usize, DetectedBox)> = Vec::with_capacity(boxes.len());
    for (index, detected) in boxes.into_iter().enumerate() {
        if index > 0 && detected.points[0].1 - keyed[index - 1].1.points[0].1 >= BOX_SORT_Y_THRESHOLD {
            line += 1;
        }
        keyed.push((line, detected));
    }
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.points[0].0.total_cmp(&b.1.points[0].0)));
    keyed.into_iter().map(|(_, detected)| detected).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resize_targets_follow_limit_type_min() {
        // 110 px high: scaled so the short side is 736, then both sides rounded to multiples of 32.
        assert_eq!(det_resize_dims(110, 540), Some((736, 3616)));
        // Already large enough: only rounded.
        assert_eq!(det_resize_dims(800, 1000), Some((800, 992)));
        // Rounding is half-to-even: 784 / 32 = 24.5 → 24.
        assert_eq!(round_to_32(784), 768);
        assert_eq!(round_to_32(816), 832);
    }

    #[test]
    fn dilation_grows_right_and_down() {
        let mut mask = vec![false; 9];
        mask[4] = true;
        let out = dilate(&mask, 3, 3);
        let set: Vec<usize> = (0..9).filter(|&i| out[i]).collect();
        assert_eq!(set, vec![4, 5, 7, 8]);
    }

    #[test]
    fn components_are_eight_connected() {
        // Two diagonal pixels touch; a third pixel is separate.
        let (w, h) = (5, 3);
        let mut mask = vec![false; w * h];
        mask[0] = true;
        mask[w + 1] = true;
        mask[w + 4] = true;
        let regions = components(&mask, h, w);
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].len(), 4);
    }

    fn probability_map(width: usize, height: usize, rects: &[(usize, usize, usize, usize)]) -> Vec<f32> {
        let mut pred = vec![0.0f32; width * height];
        for &(x0, y0, x1, y1) in rects {
            for y in y0..y1 {
                for x in x0..x1 {
                    pred[y * width + x] = 0.9;
                }
            }
        }
        pred
    }

    #[test]
    fn postprocess_finds_expanded_line_boxes() {
        let (w, h) = (200, 64);
        let pred = probability_map(w, h, &[(20, 20, 120, 32)]);
        let boxes = postprocess(&pred, h, w, h * 2, w * 2);
        assert_eq!(boxes.len(), 1);
        let detected = &boxes[0];
        // The dilated region is one pixel wider and taller than the 0.9 block, as in RapidOCR.
        assert!(detected.score > 0.8 && detected.score < 0.9, "{}", detected.score);
        let [tl, tr, br, bl] = detected.points;
        // Expanded beyond the 100×12 core, then scaled ×2.
        assert!(tl.0 < 40.0 && tl.1 < 40.0, "{tl:?}");
        assert!(br.0 > 238.0 && br.1 > 62.0, "{br:?}");
        assert!((tl.1 - tr.1).abs() <= 1.0 && (bl.0 - tl.0).abs() <= 1.0);
    }

    #[test]
    fn postprocess_rejects_faint_and_tiny_regions() {
        let (w, h) = (100, 40);
        let mut pred = probability_map(w, h, &[(10, 10, 12, 12)]);
        // A large but faint region: above THRESH, below BOX_THRESH.
        for y in 20..30 {
            for x in 10..90 {
                pred[y * w + x] = 0.35;
            }
        }
        assert!(postprocess(&pred, h, w, h, w).is_empty());
    }

    #[test]
    fn boxes_are_sorted_in_reading_order() {
        let at = |x: f64, y: f64| DetectedBox {
            points: [(x, y), (x + 10.0, y), (x + 10.0, y + 5.0), (x, y + 5.0)],
            score: 1.0,
        };
        // Second line first, then two boxes of the first line (y within 10 px) out of order.
        let sorted = sorted_boxes(vec![at(0.0, 50.0), at(80.0, 12.0), at(5.0, 10.0)]);
        let order: Vec<(f64, f64)> = sorted.iter().map(|b| b.points[0]).collect();
        assert_eq!(order, vec![(5.0, 10.0), (80.0, 12.0), (0.0, 50.0)]);
    }
}
