//! Binary STL out, binary and ASCII in. Millimetres, as slicers expect.
use super::{Imported, ImportedNode};
use crate::eval::Pass;
use crate::mesh::Mesh;
use anyhow::{Context, Result, bail};
use glam::{DAffine3, DVec3, Vec3};

pub fn export(pass: &Pass, ids: &[&String]) -> Result<Vec<u8>> {
    let mut out = vec![0u8; 84];
    let mut n = 0u32;
    for id in ids {
        let mut m = (*pass.object(id)?.1).clone();
        m.transform(&(DAffine3::from_scale(DVec3::splat(1000.0)) * pass.world(id)?));
        for (t, _) in m.triangles() {
            let p = t.map(|i| m.pos[i as usize]);
            let normal = (p[1] - p[0]).cross(p[2] - p[0]).normalize_or_zero();
            for v in [normal, p[0], p[1], p[2]] {
                v.as_vec3().to_array().iter().for_each(|x| out.extend(x.to_le_bytes()));
            }
            out.extend([0, 0]);
            n += 1;
        }
    }
    out[..6].copy_from_slice(b"Velune");
    out[80..84].copy_from_slice(&n.to_le_bytes());
    Ok(out)
}

pub fn import(b: &[u8]) -> Result<Imported> {
    let count = b.get(80..84).map_or(0, |c| u32::from_le_bytes(c.try_into().unwrap()) as usize);
    let mut pts: Vec<Vec3> = vec![];
    // The length check, not the word "solid", tells the variants apart: binary files start with it too.
    if count > 0 && b.len() >= 84 + count.saturating_mul(50) {
        for t in b[84..84 + count * 50].as_chunks::<50>().0 {
            for v in t[12..48].as_chunks::<12>().0 {
                let f = |i: usize| f32::from_le_bytes(v[i..i + 4].try_into().unwrap());
                pts.push(Vec3::new(f(0), f(4), f(8)));
            }
        }
    } else {
        let text = std::str::from_utf8(b).ok().filter(|t| t.trim_start().starts_with("solid")).context("not an STL file")?;
        for l in text.lines().filter_map(|l| l.trim().strip_prefix("vertex")) {
            let v: Vec<f32> = l.split_whitespace().map(str::parse).collect::<Result<_, _>>()?;
            pts.push(Vec3::from_slice(v.get(..3).context("a vertex needs three numbers")?));
        }
    }
    if pts.is_empty() {
        bail!("the STL file has no triangles");
    }
    let attr = Default::default();
    let mut m = Mesh { pos: pts.iter().map(|p| p.as_dvec3() / 1000.0).collect(), ..Default::default() };
    for i in 0..pts.len() as u32 / 3 {
        m.face([3 * i, 3 * i + 1, 3 * i + 2], &attr);
    }
    // STL stores loose triangles; without welding nothing would be connected.
    let size = m.bounds().map_or(1.0, |(a, b)| (b - a).length());
    m.weld(size * 1e-6);
    Ok(Imported {
        nodes: vec![ImportedNode { name: "mesh".into(), parent: None, local: DAffine3::IDENTITY, mesh: Some(m) }],
        ..Default::default()
    })
}
