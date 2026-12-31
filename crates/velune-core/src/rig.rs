//! Bones: a mesh bound to joints (any objects, usually groups) bends when they move.
//! Weights come from the distance to each bone, so there is nothing to paint.
use crate::doc::{Bone, Document};
use crate::eval::{Evaluator, Pass};
use crate::mesh::Mesh;
use anyhow::{Result, bail};
use glam::{DAffine3, DVec3};
use std::sync::Arc;

/// Up to four bones per vertex and their shares, which add up to 255.
pub type Weight = [[u8; 4]; 2];
pub type Skin = Arc<Vec<Weight>>;

pub const MAX_BONES: usize = 64;

pub fn matrix(m: &[f64; 12]) -> DAffine3 {
    DAffine3::from_cols_array(m)
}

/// Binds a mesh to joints as they stand now; no joints frees it.
pub fn bind(doc: &mut Document, ev: &Evaluator, id: &str, joints: &[String]) -> Result<()> {
    crate::eval::nodes(doc.object(id)?)?;
    if joints.len() > MAX_BONES {
        bail!("a rig takes at most {MAX_BONES} bones");
    }
    let pass = ev.pass(doc)?;
    let inverse = pass.world(id)?.inverse();
    let place = joints.iter().map(|j| Ok(inverse * pass.world(j)?)).collect::<Result<Vec<_>>>()?;
    // The nearest joint above each one, skipping objects that are not bones.
    let above = |j: &String| {
        let mut at = doc.objects[j].parent.as_ref();
        while let Some(p) = at {
            if let Some(i) = joints.iter().position(|x| x == p) {
                return Some(i);
            }
            at = doc.objects[p].parent.as_ref();
        }
        None
    };
    let parents: Vec<Option<usize>> = joints.iter().map(above).collect();
    let mut bones = vec![];
    for (i, j) in joints.iter().enumerate() {
        if j == id || joints[..i].contains(j) {
            bail!("'{j}' cannot be a bone here twice or of itself");
        }
        let head = place[i].translation;
        let mut tails: Vec<DVec3> = (0..joints.len()).filter(|&k| parents[k] == Some(i)).map(|k| place[k].translation).collect();
        // The last joint of a chain reaches as far again as the bone before it: hands, feet, heads.
        if tails.is_empty() {
            tails.push(parents[i].map_or(head, |p| head * 2.0 - place[p].translation));
        }
        bones.push(Bone { id: j.clone(), bind: place[i].to_cols_array(), tails: tails.iter().map(|t| t.to_array()).collect() });
    }
    doc.object_mut(id)?.rig = bones;
    Ok(())
}

/// shortcut: straight-line distance, so parts that nearly touch at rest pull on each other; model them apart, or measure along the surface.
pub fn weights(mesh: &Mesh, bones: &[Bone]) -> Vec<Weight> {
    let lines: Vec<(usize, DVec3, DVec3)> = bones
        .iter()
        .enumerate()
        .flat_map(|(i, b)| b.tails.iter().map(move |t| (i, matrix(&b.bind).translation, DVec3::from(*t))))
        .collect();
    let one = |p: &DVec3| {
        let mut near = vec![f64::INFINITY; bones.len()];
        for (i, a, b) in &lines {
            let d = *b - *a;
            let k = ((*p - *a).dot(d) / d.length_squared().max(1e-18)).clamp(0.0, 1.0);
            near[*i] = near[*i].min(p.distance_squared(*a + d * k));
        }
        let mut order: Vec<usize> = (0..bones.len()).collect();
        order.sort_by(|a, b| near[*a].total_cmp(&near[*b]));
        order.truncate(4);
        let least = near[order[0]].max(1e-12);
        let share: Vec<f64> = order.iter().map(|&i| (least / near[i].max(1e-12)).powi(3)).collect();
        let sum: f64 = share.iter().sum();
        let mut out: Weight = [[0; 4]; 2];
        for (k, &i) in order.iter().enumerate() {
            out[0][k] = i as u8;
            out[1][k] = (share[k] / sum * 255.0).round() as u8;
        }
        let rest: i32 = 255 - out[1].iter().map(|&x| x as i32).sum::<i32>();
        out[1][0] = (out[1][0] as i32 + rest).clamp(0, 255) as u8;
        out
    };
    mesh.pos.iter().map(one).collect()
}

impl Pass<'_> {
    /// Whether bones move its parts: those of a rig, or the shards of something broken.
    pub fn bends(&self, id: &str) -> Result<bool> {
        Ok(!self.doc.object(id)?.rig.is_empty() || self.doc.moment.as_ref().is_some_and(|m| m.shards(id).is_some()))
    }

    /// For each bone the matrix from the mesh at rest to the world now. Empty without a rig.
    pub fn bones(&self, id: &str) -> Result<Vec<DAffine3>> {
        if let Some(shards) = self.doc.moment.as_ref().and_then(|m| m.bones(id)) {
            return Ok(shards);
        }
        self.doc.object(id)?.rig.iter().map(|b| Ok(self.world(&b.id)? * matrix(&b.bind).inverse())).collect()
    }

    /// World positions of the vertices, bent by the rig.
    pub fn posed(&self, id: &str) -> Result<Vec<DVec3>> {
        let (key, mesh) = self.object(id)?;
        let Some((_, skin)) = self.skin(id, key, &mesh)? else {
            let m = self.world(id)?;
            return Ok(mesh.pos.iter().map(|p| m.transform_point3(*p)).collect());
        };
        let bones = self.bones(id)?;
        let bend = |(p, w): (&DVec3, &Weight)| -> DVec3 {
            (0..4).filter(|&k| w[1][k] > 0).map(|k| bones[w[0][k] as usize].transform_point3(*p) * (w[1][k] as f64 / 255.0)).sum()
        };
        Ok(mesh.pos.iter().zip(skin.iter()).map(bend).collect())
    }
}
