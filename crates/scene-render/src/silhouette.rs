//! Coverage of one object's projected solid faces, indexed by scanline.
use std::collections::BTreeMap;

/// Sorted, disjoint half-open spans of covered pixel centres per row.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Silhouette {
    rows: BTreeMap<usize, Vec<(usize, usize)>>,
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
impl Silhouette {
    /// Union a convex projected face with the existing object coverage.
    pub fn add_face(&mut self, points: &[[f64; 3]], width: usize, height: usize) {
        let bounds = points
            .iter()
            .fold([f64::INFINITY, f64::NEG_INFINITY], |[min, max], p| {
                [min.min(p[1]), max.max(p[1])]
            });
        let pixel = |v: f64, limit: usize| (v - 0.5).ceil().clamp(0.0, limit as f64) as usize;
        for row in pixel(bounds[0], height)..pixel(bounds[1], height) {
            let y = row as f64 + 0.5;
            let (mut left, mut right) = (f64::INFINITY, f64::NEG_INFINITY);
            for (a, b) in points.iter().zip(points.iter().cycle().skip(1)) {
                if (a[1] > y) != (b[1] > y) {
                    let x = a[0] + (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]);
                    left = left.min(x);
                    right = right.max(x);
                }
            }
            let (left, right) = (pixel(left, width), pixel(right, width));
            if left >= right {
                continue;
            }
            let spans = self.rows.entry(row).or_default();
            let start = spans.partition_point(|&(_, end)| end < left);
            let stop = start + spans[start..].partition_point(|&(begin, _)| begin <= right);
            if start == stop {
                spans.insert(start, (left, right));
            } else {
                spans[start] = (left.min(spans[start].0), right.max(spans[stop - 1].1));
                spans.drain(start + 1..stop);
            }
        }
    }

    /// Keep a full-strength border of the requested radius around holes and the silhouette.
    #[must_use]
    pub fn interior(&self, x: usize, y: usize, radius: usize) -> bool {
        if x < radius || y < radius {
            return false;
        }
        (y - radius..=y + radius).all(|row| {
            self.rows.get(&row).is_some_and(|spans| {
                let index = spans.partition_point(|&(_, end)| end <= x - radius);
                spans
                    .get(index)
                    .is_some_and(|&(start, end)| start <= x - radius && end > x + radius)
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Silhouette;

    #[test]
    fn adjoining_solids_hide_their_seam_but_keep_the_hole_and_border() {
        let mut mask = Silhouette::default();
        for [left, top, right, bottom] in [
            [0., 0., 5., 4.],
            [5., 0., 10., 4.],
            [0., 4., 3., 10.],
            [7., 4., 10., 10.],
        ] {
            let face = [
                [left, top, 0.],
                [right, top, 0.],
                [right, bottom, 0.],
                [left, bottom, 0.],
            ];
            mask.add_face(&face, 10, 10);
        }
        assert!(mask.interior(5, 2, 1));
        assert!(!mask.interior(5, 3, 1));
        assert!(!mask.interior(0, 2, 1));
        assert!(!mask.interior(5, 6, 1));
    }
}
