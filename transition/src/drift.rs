// How the weapon moves on the picture from one recorded frame to the next one. It has no camera of its own to
// calculate that from, so the two pictures are laid over each other.

/// pixels of a 720p picture in one cell
pub const CELL: usize = 4;
/// farthest move in cells
const REACH: i32 = 16;
/// cost of a weapon cell that falls on something else (brightness is 0 to 255)
const MISS: f32 = 50.0;

/// brightness of the weapon in cells, None = something else
pub struct Shape {
    pub w: usize,
    pub h: usize,
    pub cells: Vec<Option<f32>>,
}

/// the shift that brings `a` onto `b`, as a share of the width and height of the picture
pub fn between(a: &Shape, b: &Shape) -> [f32; 2] {
    let own: Vec<(i32, i32, f32)> =
        a.cells.iter().enumerate().filter_map(|(i, c)| c.map(|v| ((i % a.w) as i32, (i / a.w) as i32, v))).collect();
    if own.len() < 60 || b.cells.iter().flatten().count() < 60 {
        return [0.0; 2];
    }
    let cost = |dx: i32, dy: i32, every: usize| -> f32 {
        let (mut sum, mut n) = (0.0, 0);
        for (x, y, v) in own.iter().step_by(every) {
            let (x, y) = (x + dx, y + dy);
            // what goes over the border of the picture says nothing
            if x < 0 || y < 0 || x >= b.w as i32 || y >= b.h as i32 {
                continue;
            }
            sum += b.cells[y as usize * b.w + x as usize].map_or(MISS, |q| (q - v).abs().min(MISS));
            n += 1
        }
        if n * every * 2 < own.len() { MISS } else { sum / n as f32 }
    };
    let rough = (-REACH..=REACH).step_by(2).flat_map(|y| (-REACH..=REACH).step_by(2).map(move |x| (x, y)));
    let best = |v: &mut dyn Iterator<Item = (i32, i32)>, every: usize| {
        v.map(|(x, y)| (cost(x, y, every) + 0.02 * (x as f32).hypot(y as f32), x, y)).min_by(|a, b| a.0.total_cmp(&b.0))
    };
    let Some((_, x, y)) = best(&mut rough.into_iter(), 3) else { return [0.0; 2] };
    let Some((least, x, y)) = best(&mut (-2..=2).flat_map(|b| (-2..=2).map(move |a| (x + a, y + b))), 1) else { return [0.0; 2] };
    // not clearly better than lying still: another animation, not a move
    if least >= 0.9 * cost(0, 0, 1) {
        return [0.0; 2];
    }
    // between the cells: the lowest point of a parabola
    let fine = |a: f32, m: f32, b: f32| {
        if a + b - 2.0 * m > 1e-3 { ((a - b) / (2.0 * (a + b - 2.0 * m))).clamp(-0.5, 0.5) } else { 0.0 }
    };
    let m = cost(x, y, 1);
    let dx = x as f32 + fine(cost(x - 1, y, 1), m, cost(x + 1, y, 1));
    let dy = y as f32 + fine(cost(x, y - 1, 1), m, cost(x, y + 1, 1));
    [dx / a.w as f32, dy / a.h as f32]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(dx: f32, dy: f32) -> Shape {
        let (w, h) = (160, 120);
        let at = |i: usize| {
            let (x, y) = ((i % w) as f32 - dx, (i / w) as f32 - dy);
            (x > 70.0 && x < 130.0 && y > 60.0 && y < 100.0).then(|| 120.0 + 60.0 * (x * 0.35).sin() * (y * 0.27).cos())
        };
        Shape { w, h, cells: (0..w * h).map(at).collect() }
    }

    #[test]
    fn moves() {
        let d = between(&shape(0.0, 0.0), &shape(5.4, -3.0));
        assert!((d[0] * 160.0 - 5.4).abs() < 0.4 && (d[1] * 120.0 + 3.0).abs() < 0.4, "{d:?}");
        assert_eq!(between(&shape(0.0, 0.0), &shape(0.0, 0.0)), [0.0; 2]);
    }
}
