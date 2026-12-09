//! Plane geometry behind DBNet post-processing and text-line cropping: convex hull, `cv2.minAreaRect` +
//! `cv2.boxPoints`, RapidOCR's `get_mini_boxes`, the `pyclipper` round-join unclip, polygon fill tests and
//! `cv2.getPerspectiveTransform`.

pub type Point = (f64, f64);

/// Convex hull (Andrew's monotone chain), counter-clockwise in image coordinates, without collinear points.
pub fn convex_hull(points: &[Point]) -> Vec<Point> {
    let mut sorted: Vec<Point> = points.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    sorted.dedup();
    if sorted.len() < 3 {
        return sorted;
    }
    let cross = |o: Point, a: Point, b: Point| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
    let mut hull: Vec<Point> = Vec::with_capacity(sorted.len() * 2);
    for &p in &sorted {
        while hull.len() >= 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
            hull.pop();
        }
        hull.push(p);
    }
    let lower_len = hull.len() + 1;
    for &p in sorted.iter().rev().skip(1) {
        while hull.len() >= lower_len && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
            hull.pop();
        }
        hull.push(p);
    }
    hull.pop();
    hull
}

/// A rotated rectangle: its four corners (in order around it) and its side lengths.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RotatedRect {
    pub corners: [Point; 4],
    pub width: f64,
    pub height: f64,
}

/// `cv2.minAreaRect` followed by `cv2.boxPoints`: the minimum-area enclosing rectangle (rotating calipers over the
/// hull edges).
pub fn min_area_rect(points: &[Point]) -> RotatedRect {
    let hull = convex_hull(points);
    match hull.len() {
        0 => RotatedRect {
            corners: [(0.0, 0.0); 4],
            width: 0.0,
            height: 0.0,
        },
        1 => RotatedRect {
            corners: [hull[0]; 4],
            width: 0.0,
            height: 0.0,
        },
        2 => {
            let (a, b) = (hull[0], hull[1]);
            RotatedRect {
                corners: [a, b, b, a],
                width: ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt(),
                height: 0.0,
            }
        }
        n => {
            let mut best: Option<(f64, RotatedRect)> = None;
            for i in 0..n {
                let (p, q) = (hull[i], hull[(i + 1) % n]);
                let length = ((q.0 - p.0).powi(2) + (q.1 - p.1).powi(2)).sqrt();
                if length == 0.0 {
                    continue;
                }
                let u = ((q.0 - p.0) / length, (q.1 - p.1) / length);
                let v = (-u.1, u.0);
                let (mut min_u, mut max_u, mut min_v, mut max_v) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
                for &h in &hull {
                    let du = (h.0 - p.0) * u.0 + (h.1 - p.1) * u.1;
                    let dv = (h.0 - p.0) * v.0 + (h.1 - p.1) * v.1;
                    min_u = min_u.min(du);
                    max_u = max_u.max(du);
                    min_v = min_v.min(dv);
                    max_v = max_v.max(dv);
                }
                let area = (max_u - min_u) * (max_v - min_v);
                if best.as_ref().is_none_or(|(best_area, _)| area < *best_area) {
                    let at = |a: f64, b: f64| (p.0 + u.0 * a + v.0 * b, p.1 + u.1 * a + v.1 * b);
                    let rect = RotatedRect {
                        corners: [at(min_u, min_v), at(max_u, min_v), at(max_u, max_v), at(min_u, max_v)],
                        width: max_u - min_u,
                        height: max_v - min_v,
                    };
                    best = Some((area, rect));
                }
            }
            best.map(|(_, rect)| rect).unwrap_or(RotatedRect {
                corners: [hull[0]; 4],
                width: 0.0,
                height: 0.0,
            })
        }
    }
}

/// RapidOCR's `get_mini_boxes`: the min-area rectangle's corners ordered top-left, top-right, bottom-right,
/// bottom-left (by the same x-sort and y comparisons), and its shorter side.
pub fn mini_box(points: &[Point]) -> ([Point; 4], f64) {
    let rect = min_area_rect(points);
    // OpenCV reports corners as float32.
    let mut corners = rect.corners.map(|(x, y)| (f64::from(x as f32), f64::from(y as f32)));
    corners.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (i1, i4) = if corners[1].1 > corners[0].1 { (0, 1) } else { (1, 0) };
    let (i2, i3) = if corners[3].1 > corners[2].1 { (2, 3) } else { (3, 2) };
    (
        [corners[i1], corners[i2], corners[i3], corners[i4]],
        f64::from(rect.width.min(rect.height) as f32),
    )
}

/// Shoelace area (absolute) and perimeter of a closed polygon (`shapely.Polygon.area` / `.length`).
pub fn area_and_perimeter(polygon: &[Point]) -> (f64, f64) {
    let n = polygon.len();
    let mut twice_area = 0.0;
    let mut perimeter = 0.0;
    for i in 0..n {
        let (a, b) = (polygon[i], polygon[(i + 1) % n]);
        twice_area += a.0 * b.1 - b.0 * a.1;
        perimeter += ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
    }
    (twice_area.abs() / 2.0, perimeter)
}

/// RapidOCR's `unclip`: offsets the box outwards by `area * ratio / perimeter` with round joins the way
/// `pyclipper` does (integer input coordinates, arcs within a 0.25 px tolerance, integer output). The result is
/// the convex outline of the offset polygon, which is all `get_mini_boxes` looks at.
pub fn unclip(polygon: &[Point], unclip_ratio: f64) -> Vec<Point> {
    let (area, perimeter) = area_and_perimeter(polygon);
    if perimeter == 0.0 {
        return Vec::new();
    }
    let distance = area * unclip_ratio / perimeter;
    // pyclipper truncates float coordinates to integers.
    let vertices: Vec<Point> = polygon.iter().map(|&(x, y)| (x.trunc(), y.trunc())).collect();
    if distance <= 0.0 {
        return vertices;
    }
    // ClipperOffset: steps per full circle for ArcTolerance 0.25.
    const ARC_TOLERANCE: f64 = 0.25;
    let mut steps = std::f64::consts::PI / (1.0 - (ARC_TOLERANCE / distance).min(1.0)).acos();
    if !steps.is_finite() || steps > distance * std::f64::consts::PI {
        steps = distance * std::f64::consts::PI;
    }
    let steps = (steps.round() as usize).max(4);
    let mut points = Vec::with_capacity(vertices.len() * steps);
    for &(x, y) in &vertices {
        for k in 0..steps {
            let angle = 2.0 * std::f64::consts::PI * k as f64 / steps as f64;
            points.push((
                (x + distance * angle.cos()).round(),
                (y + distance * angle.sin()).round(),
            ));
        }
    }
    convex_hull(&points)
}

/// Whether `p` is inside the polygon or on its boundary (the pixels `cv2.fillPoly` paints).
pub fn polygon_contains(polygon: &[Point], p: Point) -> bool {
    let n = polygon.len();
    let mut inside = false;
    for i in 0..n {
        let (a, b) = (polygon[i], polygon[(i + 1) % n]);
        // On the edge.
        let cross = (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
        if cross.abs() < 1e-9
            && p.0 >= a.0.min(b.0) - 1e-9
            && p.0 <= a.0.max(b.0) + 1e-9
            && p.1 >= a.1.min(b.1) - 1e-9
            && p.1 <= a.1.max(b.1) + 1e-9
        {
            return true;
        }
        if (a.1 > p.1) != (b.1 > p.1) {
            let x = a.0 + (p.1 - a.1) * (b.0 - a.0) / (b.1 - a.1);
            if p.0 < x {
                inside = !inside;
            }
        }
    }
    inside
}

/// RapidOCR's `order_points_clockwise`: top-left, top-right, bottom-right, bottom-left.
pub fn order_points_clockwise(points: [Point; 4]) -> [Point; 4] {
    let mut by_x = points;
    by_x.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut left = [by_x[0], by_x[1]];
    let mut right = [by_x[2], by_x[3]];
    left.sort_by(|a, b| a.1.total_cmp(&b.1));
    right.sort_by(|a, b| a.1.total_cmp(&b.1));
    [left[0], right[0], right[1], left[1]]
}

pub fn distance(a: Point, b: Point) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}

/// `cv2.getPerspectiveTransform(src, dst)` as a row-major 3×3 matrix (`None` when the points are degenerate).
pub fn perspective_transform(src: &[Point; 4], dst: &[Point; 4]) -> Option<[f64; 9]> {
    let mut a = [[0f64; 9]; 8];
    for i in 0..4 {
        let ((x, y), (u, v)) = (src[i], dst[i]);
        a[i] = [x, y, 1.0, 0.0, 0.0, 0.0, -x * u, -y * u, u];
        a[i + 4] = [0.0, 0.0, 0.0, x, y, 1.0, -x * v, -y * v, v];
    }
    // Gaussian elimination with partial pivoting on the 8×8 system (last column is the right-hand side).
    for col in 0..8 {
        let pivot = (col..8).max_by(|&r, &s| a[r][col].abs().total_cmp(&a[s][col].abs()))?;
        if a[pivot][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, pivot);
        let pivot_row = a[col];
        for (row, values) in a.iter_mut().enumerate() {
            let factor = values[col] / pivot_row[col];
            if row != col && factor != 0.0 {
                for (value, pivot_value) in values.iter_mut().zip(pivot_row.iter()).skip(col) {
                    *value -= factor * pivot_value;
                }
            }
        }
    }
    let h: Vec<f64> = (0..8).map(|i| a[i][8] / a[i][i]).collect();
    Some([h[0], h[1], h[2], h[3], h[4], h[5], h[6], h[7], 1.0])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn hull_drops_interior_points() {
        let hull = convex_hull(&[(0.0, 0.0), (2.0, 0.0), (1.0, 1.0), (2.0, 2.0), (0.0, 2.0), (1.0, 0.0)]);
        assert_eq!(hull.len(), 4);
        assert!(!hull.contains(&(1.0, 1.0)));
    }

    #[test]
    fn min_area_rect_of_an_axis_aligned_block() {
        let points: Vec<Point> = (0..=10)
            .flat_map(|x| [(f64::from(x), 0.0), (f64::from(x), 4.0)])
            .collect();
        let rect = min_area_rect(&points);
        assert!(close(rect.width * rect.height, 40.0));
        let (corners, short_side) = mini_box(&points);
        assert_eq!(corners, [(0.0, 0.0), (10.0, 0.0), (10.0, 4.0), (0.0, 4.0)]);
        assert!(close(short_side, 4.0));
    }

    #[test]
    fn min_area_rect_follows_a_rotated_block() {
        // A 10×2 bar rotated 45 degrees.
        let (c, s) = (std::f64::consts::FRAC_1_SQRT_2, std::f64::consts::FRAC_1_SQRT_2);
        let raw = [(0.0, 0.0), (10.0, 0.0), (10.0, 2.0), (0.0, 2.0)];
        let points: Vec<Point> = raw
            .iter()
            .map(|&(x, y)| (x * c - y * s + 20.0, x * s + y * c))
            .collect();
        let rect = min_area_rect(&points);
        assert!(close(rect.width.max(rect.height), 10.0));
        assert!(close(rect.width.min(rect.height), 2.0));
    }

    #[test]
    fn degenerate_inputs_have_a_zero_short_side() {
        assert_eq!(mini_box(&[(3.0, 3.0)]).1, 0.0);
        assert_eq!(mini_box(&[(0.0, 0.0), (5.0, 0.0)]).1, 0.0);
        assert_eq!(mini_box(&[]).1, 0.0);
    }

    #[test]
    fn unclip_expands_each_side_by_the_db_distance() {
        // 100×10 box: area 1000, perimeter 220, ratio 1.6 → distance ≈ 7.27 on every side.
        let box_ = [(0.0, 0.0), (100.0, 0.0), (100.0, 10.0), (0.0, 10.0)];
        let expanded = unclip(&box_, 1.6);
        let (corners, short_side) = mini_box(&expanded);
        let d = 1000.0 * 1.6 / 220.0;
        assert!((short_side - (10.0 + 2.0 * d)).abs() <= 1.0, "{short_side}");
        assert!((distance(corners[0], corners[1]) - (100.0 + 2.0 * d)).abs() <= 1.0);
        assert!(corners[0].0 <= -d + 1.0 && corners[0].1 <= -d + 1.0);
    }

    #[test]
    fn polygon_fill_includes_the_boundary() {
        let square = [(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)];
        assert!(polygon_contains(&square, (0.0, 0.0)));
        assert!(polygon_contains(&square, (4.0, 2.0)));
        assert!(polygon_contains(&square, (2.0, 2.0)));
        assert!(!polygon_contains(&square, (5.0, 2.0)));
        let triangle = [(0.0, 0.0), (4.0, 0.0), (0.0, 4.0)];
        assert!(!polygon_contains(&triangle, (3.0, 3.0)));
    }

    #[test]
    fn clockwise_order_starts_top_left() {
        let ordered = order_points_clockwise([(10.0, 5.0), (0.0, 0.0), (0.0, 5.0), (10.0, 0.0)]);
        assert_eq!(ordered, [(0.0, 0.0), (10.0, 0.0), (10.0, 5.0), (0.0, 5.0)]);
    }

    #[test]
    fn perspective_transform_maps_the_four_points() {
        let src = [(10.0, 20.0), (110.0, 25.0), (108.0, 60.0), (8.0, 55.0)];
        let dst = [(0.0, 0.0), (100.0, 0.0), (100.0, 35.0), (0.0, 35.0)];
        let m = perspective_transform(&src, &dst).unwrap();
        for (s, d) in src.iter().zip(dst.iter()) {
            let w = m[6] * s.0 + m[7] * s.1 + m[8];
            let x = (m[0] * s.0 + m[1] * s.1 + m[2]) / w;
            let y = (m[3] * s.0 + m[4] * s.1 + m[5]) / w;
            assert!((x - d.0).abs() < 1e-6 && (y - d.1).abs() < 1e-6);
        }
        let flat = [(0.0, 0.0); 4];
        assert!(perspective_transform(&flat, &dst).is_none());
    }
}
