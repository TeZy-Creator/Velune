//! Solid lettering: glyph outlines unioned in 2D (nonzero winding), then extruded.
use super::*;
use crate::mesh::triangulate_2d;
use damascene_fonts_roboto::ROBOTO_BOLD;
use manifold_rust::cross_section::CrossSection;
use manifold_rust::linalg::Vec2;
use ttf_parser::{Face, OutlineBuilder};

/// Flattens curves into segments that stay within `tol` font units of the outline.
struct Flatten {
    rings: Vec<Vec<DVec2>>,
    ring: Vec<DVec2>,
    shift: DVec2,
    tol: f64,
}

impl Flatten {
    fn at(&self, x: f32, y: f32) -> DVec2 {
        DVec2::new(x as f64, y as f64) + self.shift
    }
    fn last(&self) -> DVec2 {
        self.ring.last().copied().unwrap_or(self.shift)
    }
}

impl OutlineBuilder for Flatten {
    fn move_to(&mut self, x: f32, y: f32) {
        self.close();
        self.ring.push(self.at(x, y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.ring.push(self.at(x, y));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (a, b, c) = (self.last(), self.at(x1, y1), self.at(x, y));
        let n = ((a - 2.0 * b + c).length() / (4.0 * self.tol)).sqrt().ceil().max(1.0) as usize;
        for i in 1..=n {
            let t = i as f64 / n as f64;
            self.ring.push(a.lerp(b, t).lerp(b.lerp(c, t), t));
        }
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (a, b, c, d) = (self.last(), self.at(x1, y1), self.at(x2, y2), self.at(x, y));
        let dev = (a - 2.0 * b + c).length().max((b - 2.0 * c + d).length());
        let n = (3.0 * dev / (4.0 * self.tol)).sqrt().ceil().max(1.0) as usize;
        for i in 1..=n {
            let t = i as f64 / n as f64;
            let (ab, bc, cd) = (a.lerp(b, t), b.lerp(c, t), c.lerp(d, t));
            self.ring.push(ab.lerp(bc, t).lerp(bc.lerp(cd, t), t));
        }
    }
    fn close(&mut self) {
        let mut ring = std::mem::take(&mut self.ring);
        ring.dedup();
        if ring.len() > 1 && ring.first() == ring.last() {
            ring.pop();
        }
        if ring.len() > 2 {
            self.rings.push(ring);
        }
    }
}

pub fn text(node: &str, text: &str, size: f64, depth: f64, spacing: f64, reveal: f64) -> Result<Mesh> {
    positive(size, "size")?;
    positive(depth, "depth")?;
    finite(spacing, "spacing")?;
    finite(reveal, "reveal")?;
    if text.chars().count() > 500 {
        bail!("text takes at most 500 characters");
    }
    let face = Face::parse(ROBOTO_BOLD, 0)?;
    let cap_height = f64::from(face.capital_height().unwrap_or(1456));
    let mut unknown: Vec<char> =
        text.chars().filter(|&c| c != '\n' && c != '\r' && face.glyph_index(c).is_none()).collect();
    if !unknown.is_empty() {
        unknown.sort_unstable();
        unknown.dedup();
        bail!("the font has no glyph for: {}", unknown.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>().join(" "));
    }
    let mut out = Flatten { rings: vec![], ring: vec![], shift: DVec2::ZERO, tol: cap_height / 400.0 };
    let mut left = (text.chars().filter(|c| !c.is_whitespace()).count() as f64 * reveal).round() as usize;
    let mut shown = None;
    for (row, line) in text.lines().enumerate() {
        let glyphs: Vec<_> = line.chars().filter(|&c| c != '\r').filter_map(|c| Some((c, face.glyph_index(c)?))).collect();
        let step = |g| f64::from(face.glyph_hor_advance(g).unwrap_or(0)) + spacing * cap_height;
        let width: f64 = glyphs.iter().map(|g| step(g.1)).sum::<f64>() - spacing * cap_height;
        out.shift = DVec2::new(-width / 2.0, -1.4 * cap_height * row as f64);
        for (c, g) in glyphs {
            if !c.is_whitespace() {
                if left == 0 {
                    out.close();
                    shown.get_or_insert(out.rings.len());
                }
                left = left.saturating_sub(1);
            }
            out.close();
            face.outline_glyph(g, &mut out);
            out.close();
            out.shift.x += step(g);
        }
    }
    if out.rings.is_empty() {
        bail!("text has no visible characters");
    }
    // Centred as a whole, so that letters do not move while others appear.
    let all = || out.rings.iter().flatten();
    let lo = all().fold(DVec2::MAX, |a, &p| a.min(p));
    let hi = all().fold(DVec2::MIN, |a, &p| a.max(p));
    out.rings.truncate(shown.unwrap_or(usize::MAX));
    if out.rings.is_empty() {
        return Ok(Mesh::default());
    }
    // TrueType outlines run clockwise; reversed, the positive fill rule is the nonzero rule.
    let polygons = out.rings.iter().map(|r| r.iter().rev().map(|p| Vec2::new(p.x, p.y)).collect()).collect();
    let pieces: Vec<Vec<Vec<DVec2>>> = CrossSection::new(polygons)
        .decompose()
        .iter()
        .map(|piece| {
            let mut rings: Vec<Vec<DVec2>> = piece
                .to_polygons()
                .iter()
                .map(|r| r.iter().map(|p| DVec2::new(p.x, p.y)).collect())
                .collect();
            rings.sort_by_key(|r| signed_area(r) < 0.0); // outline first, holes after
            rings
        })
        .filter(|rings| !rings.is_empty())
        .collect();
    let (mid, scale) = ((lo + hi) / 2.0, size / cap_height);
    cap(pieces.iter().flatten().flatten().count() as f64 * 3.0)?;
    let (front, back, side) = (tag(node, "front"), tag(node, "back"), tag(node, "side"));
    let mut m = Mesh::default();
    for rings in &pieces {
        let flat: Vec<DVec2> = rings.concat();
        let n = flat.len() as u32;
        let base = m.pos.len() as u32;
        for y in [-depth / 2.0, depth / 2.0] {
            for &p in &flat {
                let p = (p - mid) * scale;
                m.vert(DVec3::new(p.x, y, p.y));
            }
        }
        let mut start = 0;
        let mut starts = vec![];
        for ring in rings {
            let len = ring.len() as u32;
            for i in 0..len {
                let (a, b) = (base + start + i, base + start + (i + 1) % len);
                m.face([b, a, a + n, b + n], &side);
            }
            starts.push(start);
            start += len;
        }
        if rings.len() == 1 {
            m.face((base..base + n).collect::<Vec<_>>(), &front);
            m.face((base + n..base + 2 * n).rev().collect::<Vec<_>>(), &back);
        } else {
            let tris = triangulate_2d(&flat, &starts[1..]);
            if tris.len() != flat.len() + 2 * rings.len() - 4 {
                bail!("could not triangulate the lettering; change spacing slightly");
            }
            for t in tris {
                let [a, b, c] = t.map(|i| base + i);
                m.face([a, b, c], &front);
                m.face([c + n, b + n, a + n], &back);
            }
        }
    }
    Ok(m)
}
