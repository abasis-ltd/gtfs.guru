//! Whether a polygon ring crosses itself, found without looking at every pair
//! of its edges.
//!
//! [`edges_cross`] decides about two edges. It computes in `f64`, so rounding has
//! a say where edges touch or lie on one line. A ring gets the answer of
//! [`any_pair_crosses`], which asks about every pair, in those cases as well; the
//! rest of this module picks the pairs that are worth asking about:
//!
//! - [`Ring::nearby_edges_cross`] takes edges whose bounding boxes meet.
//! - [`Ring::aligned_edges_cross`] takes edges on nearly the same line. Only there
//!   can rounding make edges cross that are apart from each other.

use crate::geojson::BoundingBox;
use crate::validation_context::until_cancelled;

type Point = (f64, f64);

/// Shorter rings are cheaper to check pair by pair.
const SMALL_RING: usize = 64;

/// Consecutive edges that share a box.
const EDGES_PER_LEAF: usize = 8;

/// Steps per point that the search among the boxes may take. The outlines of
/// real zones need between one and two.
const STEPS_PER_POINT: usize = 4;

/// How far a box reaches beyond its edges, as a share of the width and the
/// height of the ring.
///
/// The error of `side_of` is below 1e-15 of the numbers it subtracts. So it
/// takes edges whose boxes do not meet for crossing only if their four ends lie
/// on one line but for that error, and then both their slopes and their lines
/// agree to a share of 1e-8.
const BOX_MARGIN: f64 = 1e-7;

/// The share to which the slopes and the lines of aligned edges agree. Leaves a
/// factor of ten for the bound given at [`BOX_MARGIN`].
const ALIGNED: f64 = 1e-7;

/// Whether any two edges of a ring cross. The edges join the points in their
/// order; a ring that is not closed has no edge from its last point to the first.
pub(crate) fn crosses_itself(points: &[Point]) -> bool {
    if points.len() >= SMALL_RING {
        if let Some(ring) = Ring::new(points) {
            if let Some(crosses) = ring.nearby_edges_cross() {
                return crosses || ring.aligned_edges_cross();
            }
        }
    }
    any_pair_crosses(points)
}

fn any_pair_crosses(points: &[Point]) -> bool {
    let edges = points.len().saturating_sub(1);
    (0..edges)
        .take_while(|_| !crate::is_cancelled())
        .any(|i| (i + 2..edges).any(|j| pair_crosses(points, i, j)))
}

/// Whether the edges that begin at the points `i` and `j` cross. Neighbours do
/// not, and the first and the last edge count as neighbours.
fn pair_crosses(points: &[Point], i: usize, j: usize) -> bool {
    let (i, j) = (i.min(j), i.max(j));
    let neighbours = j - i < 2 || (i == 0 && j == points.len() - 2);
    !neighbours && edges_cross(points[i], points[i + 1], points[j], points[j + 1])
}

/// Whether the ends of each edge lie on different sides of the other one.
fn edges_cross(a: Point, b: Point, c: Point, d: Point) -> bool {
    let (d1, d2) = (side_of(c, d, a), side_of(c, d, b));
    let (d3, d4) = (side_of(a, b, c), side_of(a, b, d));
    ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
}

/// The cross product of `p - a` and `b - a`: positive if `p` lies to the right of
/// the line from `a` to `b`, negative if it lies to the left.
fn side_of(a: Point, b: Point, p: Point) -> f64 {
    (p.0 - a.0) * (b.1 - a.1) - (b.0 - a.0) * (p.1 - a.1)
}

/// Overlaps no box and adds nothing to a union.
const EMPTY: BoundingBox = BoundingBox {
    min_x: f64::INFINITY,
    min_y: f64::INFINITY,
    max_x: f64::NEG_INFINITY,
    max_y: f64::NEG_INFINITY,
};

fn union(a: BoundingBox, b: BoundingBox) -> BoundingBox {
    BoundingBox {
        min_x: a.min_x.min(b.min_x),
        min_y: a.min_y.min(b.min_y),
        max_x: a.max_x.max(b.max_x),
        max_y: a.max_y.max(b.max_y),
    }
}

fn bounds_of(points: &[Point]) -> BoundingBox {
    points.iter().fold(EMPTY, |bounds, &(x, y)| {
        let point = BoundingBox {
            min_x: x,
            min_y: y,
            max_x: x,
            max_y: y,
        };
        union(bounds, point)
    })
}

/// A ring whose numbers allow for slopes and shares of its size.
struct Ring<'a> {
    points: &'a [Point],
    width: f64,
    height: f64,
}

impl<'a> Ring<'a> {
    /// `None` if an edge is so long or so short that these could leave the range
    /// of `f64`.
    fn new(points: &'a [Point]) -> Option<Self> {
        let in_range = |length: f64| length == 0.0 || (1e-100..1e100).contains(&length.abs());
        let bounds = bounds_of(points);
        points
            .windows(2)
            .all(|edge| in_range(edge[1].0 - edge[0].0) && in_range(edge[1].1 - edge[0].1))
            .then(|| Self {
                points,
                width: bounds.max_x - bounds.min_x,
                height: bounds.max_y - bounds.min_y,
            })
    }

    /// Whether two edges cross whose bounding boxes meet. `None` if the boxes
    /// overlap too much to find out this way.
    fn nearby_edges_cross(&self) -> Option<bool> {
        // A binary tree of boxes around runs of consecutive edges: the children of
        // box k are 2k and 2k + 1, and the leaves come last.
        let edges = self.points.len() - 1;
        let leaves = edges.div_ceil(EDGES_PER_LEAF).next_power_of_two();
        let (margin_x, margin_y) = (BOX_MARGIN * self.width, BOX_MARGIN * self.height);
        let mut boxes = vec![EMPTY; 2 * leaves];
        for (leaf, start) in (0..edges).step_by(EDGES_PER_LEAF).enumerate() {
            let end = (start + EDGES_PER_LEAF).min(edges);
            let bounds = bounds_of(&self.points[start..=end]);
            boxes[leaves + leaf] = BoundingBox {
                min_x: bounds.min_x - margin_x,
                min_y: bounds.min_y - margin_y,
                max_x: bounds.max_x + margin_x,
                max_y: bounds.max_y + margin_y,
            };
        }
        for parent in (1..leaves).rev() {
            boxes[parent] = union(boxes[2 * parent], boxes[2 * parent + 1]);
        }

        let edges_of = |leaf: usize| {
            let start = (leaf - leaves) * EDGES_PER_LEAF;
            start..(start + EDGES_PER_LEAF).min(edges)
        };
        let mut pairs = vec![(1, 1)];
        for _ in until_cancelled(0..STEPS_PER_POINT * self.points.len()) {
            let Some((a, b)) = pairs.pop() else {
                return Some(false);
            };
            if a != b && !boxes[a].overlaps(&boxes[b]) {
                continue;
            }
            if a < leaves {
                pairs.extend([(2 * a, 2 * b), (2 * a, 2 * b + 1), (2 * a + 1, 2 * b + 1)]);
                if a != b {
                    pairs.push((2 * a + 1, 2 * b));
                }
            } else if edges_of(a)
                .any(|i| edges_of(b).any(|j| i < j && pair_crosses(self.points, i, j)))
            {
                return Some(true);
            }
        }
        None
    }

    /// Whether two edges on nearly the same line cross, wherever they lie on it.
    fn aligned_edges_cross(&self) -> bool {
        struct Edge {
            start: usize,
            slope: f64,
            /// How far above the first point of the ring the line passes.
            height: f64,
        }
        // Edges parallel to an axis are left out: which side of them a point lies
        // on is computed without an error.
        let mut edges: Vec<Edge> = self
            .points
            .windows(2)
            .enumerate()
            .filter(|(_, edge)| edge[0].0 != edge[1].0 && edge[0].1 != edge[1].1)
            .map(|(start, edge)| Edge {
                start,
                slope: (edge[1].1 - edge[0].1) / (edge[1].0 - edge[0].0),
                height: 0.0,
            })
            .collect();
        edges.sort_unstable_by(|a, b| a.slope.total_cmp(&b.slope));
        for run in edges.chunk_by_mut(|a, b| b.slope - a.slope <= ALIGNED * b.slope.abs()) {
            let slope = run[0].slope;
            let range = run[run.len() - 1].slope - slope;
            let tolerance = (range + ALIGNED * slope.abs()) * self.width + 1e-14 * self.height;
            for edge in run.iter_mut() {
                let (from, to) = (self.points[0], self.points[edge.start]);
                edge.height = (to.1 - from.1) - slope * (to.0 - from.0);
            }
            run.sort_unstable_by(|a, b| a.height.total_cmp(&b.height));
            for (index, a) in until_cancelled(run.iter().enumerate()) {
                let on_same_line = run[index + 1..]
                    .iter()
                    .take_while(|b| b.height - a.height <= tolerance);
                if until_cancelled(on_same_line)
                    .any(|b| pair_crosses(self.points, a.start, b.start))
                {
                    return true;
                }
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service_days::tests::Random;

    /// What the answer means: two edges that are not neighbours cross.
    fn some_pair_crosses(points: &[Point]) -> bool {
        let n = points.len();
        for i in 0..n - 1 {
            for j in i + 2..n - 1 {
                if i == 0 && j == n - 2 {
                    continue;
                }
                if segments_intersect(points[i], points[i + 1], points[j], points[j + 1]) {
                    return true;
                }
            }
        }
        false
    }

    fn segments_intersect(p1: Point, p2: Point, p3: Point, p4: Point) -> bool {
        let d1 = direction(p3, p4, p1);
        let d2 = direction(p3, p4, p2);
        let d3 = direction(p1, p2, p3);
        let d4 = direction(p1, p2, p4);
        ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
            && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    }

    fn direction(p1: Point, p2: Point, p3: Point) -> f64 {
        (p3.0 - p1.0) * (p2.1 - p1.1) - (p2.0 - p1.0) * (p3.1 - p1.1)
    }

    /// Long slanted teeth side by side, whose boxes all overlap.
    fn teeth(count: i64) -> Vec<(i64, i64)> {
        let mut points: Vec<_> = (0..count)
            .map(|tooth| 10 * tooth)
            .flat_map(|x| [(x, 0), (x + 5000, 900), (x + 5004, 900), (x + 4, 0)])
            .collect();
        points.extend([(10 * count + 9000, 0), (10 * count + 9000, -50), (0, -50)]);
        points
    }

    fn random_ring(random: &mut Random) -> Vec<Point> {
        let count = 4 + random.below(90) as i64;
        let points: Vec<(i64, i64)> = match random.below(4) {
            // Points of a small grid: edges touch, overlap and share points.
            0 => {
                let size = 2 + random.below(20);
                let mut any = || random.below(size) as i64;
                (0..count).map(|_| (any(), any())).collect()
            }
            // A slanted side cut into many pieces.
            1 => {
                let (dx, dy) = (1 + random.below(9) as i64, 1 + random.below(9) as i64);
                let mut steps = 0;
                let mut side: Vec<_> = (0..count)
                    .map(|_| {
                        steps += 1 + random.below(5) as i64;
                        (dx * steps, dy * steps)
                    })
                    .collect();
                side.push((-1, 10_000));
                side
            }
            2 => teeth(1 + count / 4),
            // An outline around a centre.
            _ => (0..count)
                .map(|index| {
                    let radius = (300 + random.below(700)) as f64;
                    let angle = std::f64::consts::TAU * index as f64 / count as f64;
                    let (sin, cos) = angle.sin_cos();
                    ((radius * cos).round() as i64, (radius * sin).round() as i64)
                })
                .collect(),
        };
        // Whole numbers are exact in binary, decimal fractions are not.
        let unit = [1.0, 10.0, 1000.0][random.below(3) as usize];
        let mut points: Vec<Point> = points
            .into_iter()
            .map(|(x, y)| (x as f64 / unit, y as f64 / unit))
            .collect();

        let mut index = || random.below(points.len() as u64 - 1) as usize;
        let (first, second) = (index(), index());
        match random.below(5) {
            // A point on another point, twice in a row, or next to an edge.
            0 => points[first] = points[second],
            1 => points.insert(first, points[first]),
            2 => {
                let (a, b) = (points[second], points[second + 1]);
                let distance = 10f64.powi(-(random.below(18) as i32));
                points[first] = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0 + distance);
            }
            _ => {}
        }
        if random.below(3) != 0 {
            points.push(points[0]);
        }
        if random.below(4) == 0 {
            points.reverse();
        }
        points
    }

    #[test]
    fn random_rings_get_the_answer_of_all_pairs() {
        let mut random = Random::new(1);
        let (mut nearby, mut aligned) = (0, 0);
        for _ in 0..4000 {
            let points = random_ring(&mut random);
            let expected = some_pair_crosses(&points);
            assert_eq!(any_pair_crosses(&points), expected, "{points:?}");
            assert_eq!(crosses_itself(&points), expected, "{points:?}");
            // Short rings do not go this way, but it holds for them as well.
            let ring = Ring::new(&points).expect("ordinary numbers");
            match ring.nearby_edges_cross() {
                Some(true) => {
                    assert!(expected, "{points:?}");
                    nearby += 1;
                }
                Some(false) => {
                    assert_eq!(ring.aligned_edges_cross(), expected, "{points:?}");
                    aligned += usize::from(expected);
                }
                None => {}
            }
        }
        assert!(nearby > 500 && aligned > 20, "{nearby}, {aligned}");
    }

    #[test]
    fn rounding_lets_edges_on_one_line_cross() {
        // Both on y = 3x, one from x = 0.1 to 0.2 and the other from 0.3 to 1.1.
        let (a, b, c, d) = ((0.2, 0.6), (0.1, 0.3), (1.1, 3.3), (0.3, 0.9));
        assert!(edges_cross(a, b, c, d));

        // A ring in which boxes keep these two apart: up on the left, over the
        // top, down along the line and away to the right.
        let step = |i: usize| i as f64;
        let mut points = vec![a, b];
        points.extend((1..9).map(|i| (0.1 - step(i) / 100.0, 0.3 + step(i * i) / 400.0)));
        points.extend((0..SMALL_RING).map(|i| (step(i) / 32.0, 4.0 + step(i % 2) / 100.0)));
        points.extend([c, d]);
        points.extend((1..9).map(|i| (0.3 + step(i) / 10.0, 0.9 - step(i * i) / 100.0)));
        let ring = Ring::new(&points).expect("ordinary numbers");
        assert_eq!(ring.nearby_edges_cross(), Some(false));
        assert!(some_pair_crosses(&points));
        assert!(crosses_itself(&points));
    }

    #[test]
    fn numbers_out_of_range_are_checked_pair_by_pair() {
        for (scale, expected) in [(1.0, true), (1e120, true), (1e-120, true), (1e200, false)] {
            let points: Vec<Point> = (0..100)
                .map(|i| (i as f64 * scale, (i % 2) as f64 * scale))
                .chain([(50.0 * scale, -scale), (50.0 * scale, 2.0 * scale)])
                .collect();
            assert_eq!(Ring::new(&points).is_some(), scale == 1.0);
            assert_eq!(some_pair_crosses(&points), expected, "{scale}");
            assert_eq!(crosses_itself(&points), expected, "{scale}");
        }
    }

    #[test]
    fn overlapping_boxes_do_not_change_the_answer() {
        let mut points: Vec<Point> = teeth(200)
            .into_iter()
            .map(|(x, y)| (x as f64 / 1000.0, y as f64 / 1000.0))
            .collect();
        points.push(points[0]);
        let ring = Ring::new(&points).expect("ordinary numbers");
        assert_eq!(ring.nearby_edges_cross(), None);
        assert!(!some_pair_crosses(&points));
        assert!(!crosses_itself(&points));

        // One tooth leans over its neighbour.
        points[401].0 += 0.02;
        assert!(some_pair_crosses(&points));
        assert!(crosses_itself(&points));
    }

    #[test]
    fn a_long_outline_is_decided_without_all_pairs() {
        let circle: Vec<Point> = (0..=20_000)
            .map(|i| std::f64::consts::TAU * f64::from(i % 20_000) / 20_000.0)
            .map(|angle| (angle.cos(), angle.sin()))
            .collect();
        let ring = Ring::new(&circle).expect("ordinary numbers");
        assert_eq!(ring.nearby_edges_cross(), Some(false));
        assert!(!crosses_itself(&circle));

        let mut crossed = circle;
        crossed[15_000] = (0.0, 1.5);
        assert!(crosses_itself(&crossed));
    }
}
