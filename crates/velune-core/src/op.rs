//! The node vocabulary. This enum is the single source for evaluation, the agent API schema and the UI forms:
//! doc comments here are what agents and humans read.
use crate::select::Select;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub type V2 = [f64; 2];
pub type V3 = [f64; 3];

macro_rules! defaults {
    ($($name:ident: $t:ty = $v:expr;)*) => { $(fn $name() -> $t { $v })* };
}
defaults! {
    one: f64 = 1.0;
    half: f64 = 0.5;
    tenth: f64 = 0.1;
    yes: bool = true;
    ones: V3 = [1.0; 3];
    one1: u32 = 1;
    seg3: [u32; 3] = [1; 3];
    seg2: [u32; 2] = [1; 2];
    n6: u32 = 6;
    n12: u32 = 12;
    n16: u32 = 16;
    n32: u32 = 32;
    n48: u32 = 48;
    n64: u32 = 64;
    n5: u32 = 5;
    full: f64 = 360.0;
    up: V3 = [0.0, 0.0, 1.0];
    unit: V2 = [1.0, 1.0];
    weld: f64 = 1e-5;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    X,
    Y,
    Z,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum BoolMode {
    Union,
    Difference,
    Intersection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Keep {
    #[default]
    Both,
    Above,
    Below,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Deform {
    Bend,
    Twist,
    Taper,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Space {
    /// Where the other object really is in the scene.
    #[default]
    World,
    /// The other object's geometry at this object's origin (linked instance).
    Local,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Brush {
    Grab,
    Inflate,
    Smooth,
    Flatten,
    Pinch,
}

/// One brush dab in object space.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Stroke {
    pub brush: Brush,
    pub center: V3,
    pub radius: f64,
    /// inflate: distance along normals (negative carves). smooth/flatten/pinch: 0..1.
    #[serde(default = "half")]
    pub strength: f64,
    /// grab: how far the centre moves.
    #[serde(default)]
    pub offset: V3,
    /// Splits edges under the brush until they are this short, so that any shape can be worked like clay. radius/6 is good; 0 splits nothing.
    #[serde(default)]
    pub detail: f64,
}

/// A volume in a blob.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "shape", rename_all = "lowercase", deny_unknown_fields)]
pub enum Blob {
    Ellipsoid {
        center: V3,
        radii: V3,
        #[serde(default)]
        rotate: V3,
        #[serde(default)]
        subtract: bool,
    },
    /// Tapered limb from a to b.
    Capsule {
        a: V3,
        b: V3,
        ra: f64,
        rb: f64,
        #[serde(default)]
        subtract: bool,
    },
    Box {
        center: V3,
        size: V3,
        #[serde(default)]
        round: f64,
        #[serde(default)]
        rotate: V3,
        #[serde(default)]
        subtract: bool,
    },
}

/// Shapes are centred on the origin, Z is up, units are metres, angles are degrees.
#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    // ---- generators -------------------------------------------------------------------------
    /// Box. Tags: top bottom left right front back.
    Box {
        size: V3,
        #[serde(default = "seg3")]
        segments: [u32; 3],
    },
    /// UV sphere.
    Sphere {
        radius: f64,
        #[serde(default = "n32")]
        segments: u32,
        #[serde(default = "n16")]
        rings: u32,
    },
    /// Cylinder along Z; top_radius 0 makes a cone. Tags: top bottom side.
    Cylinder {
        radius: f64,
        height: f64,
        top_radius: Option<f64>,
        #[serde(default = "n32")]
        segments: u32,
    },
    /// Ring around Z.
    Torus {
        radius: f64,
        tube: f64,
        #[serde(default = "n48")]
        segments: u32,
        #[serde(default = "n16")]
        tube_segments: u32,
    },
    /// Flat open grid facing +Z.
    Plane {
        size: V2,
        #[serde(default = "seg2")]
        segments: [u32; 2],
    },
    /// Closed XY outline raised along Z from z=0. Tags: top bottom side hole.
    ExtrudeProfile {
        points: Vec<V2>,
        #[serde(default)]
        holes: Vec<Vec<V2>>,
        height: f64,
        /// Degrees of rotation from bottom to top.
        #[serde(default)]
        twist: f64,
        /// Scale of the top outline.
        #[serde(default = "one")]
        taper: f64,
        /// Slices along the height; raise it when twisting.
        #[serde(default = "one1")]
        segments: u32,
    },
    /// Spin an [radius, z] outline around Z: vases, wheels, turned parts. Closed solid when it starts and ends at radius 0 or `closed` joins the ends.
    Revolve {
        points: Vec<V2>,
        #[serde(default = "full")]
        angle: f64,
        #[serde(default = "n32")]
        segments: u32,
        /// Join the last point to the first (rings such as tyres).
        #[serde(default)]
        closed: bool,
    },
    /// Move a cross-section along a 3D path: pipes, cables, rails, branches. Tags: start end side.
    Sweep {
        path: Vec<V3>,
        /// Round section of this radius, unless `profile` is given.
        #[serde(default = "half")]
        radius: f64,
        profile: Option<Vec<V2>>,
        /// Section scale at each path point, interpolated.
        #[serde(default)]
        scales: Vec<f64>,
        /// Extra points per path segment for a smooth curve through the path; 1 keeps corners.
        #[serde(default = "one1")]
        smooth: u32,
        #[serde(default)]
        closed: bool,
        #[serde(default = "n16")]
        segments: u32,
    },
    /// Skin through cross-sections with equal point counts, each counter-clockwise seen from the last section looking back: hulls, fuselages, bodies. Tags: start end side.
    Loft {
        sections: Vec<Vec<V3>>,
        /// Extra sections between given ones for a smooth skin.
        #[serde(default = "one1")]
        smooth: u32,
    },
    /// Organic solid from volumes that melt together: characters, animals, plants, rocks.
    Blob {
        shapes: Vec<Blob>,
        /// Blend distance between volumes.
        #[serde(default)]
        blend: f64,
        /// Cells along the longest side, 8..256.
        #[serde(default = "n48")]
        resolution: u32,
    },
    /// Noise landscape. Open surface unless `base` > 0 makes it a solid block.
    Terrain {
        size: V2,
        height: f64,
        /// Size of the largest hills.
        feature: f64,
        #[serde(default = "n64")]
        segments: u32,
        #[serde(default = "n5")]
        octaves: u32,
        #[serde(default)]
        ridged: bool,
        #[serde(default)]
        seed: u32,
        #[serde(default)]
        base: f64,
    },
    /// Solid letters standing on the XZ plane, readable from the front (-Y), centred. Tags: front back side.
    Text {
        text: String,
        /// Height of capital letters in metres.
        #[serde(default = "one")]
        size: f64,
        #[serde(default = "tenth")]
        depth: f64,
        /// Extra space between letters, as a share of `size`.
        #[serde(default)]
        spacing: f64,
        /// Share of the letters that show, 0..1; the others keep their room. Animate it to write the text.
        #[serde(default = "one")]
        reveal: f64,
    },
    /// Coil around Z starting at z=0: springs, screw threads, cables, handrails of spiral stairs. Tags: start end side.
    Helix {
        radius: f64,
        /// Rise per turn.
        pitch: f64,
        turns: f64,
        /// Radius of the round section.
        tube: f64,
        /// Radius at the top end; default: same as `radius`.
        top_radius: Option<f64>,
        /// Steps per turn.
        #[serde(default = "n32")]
        segments: u32,
        #[serde(default = "n12")]
        tube_segments: u32,
    },
    /// Convex hull of points.
    Hull { points: Vec<V3> },
    /// Raw polygons.
    Mesh {
        positions: Vec<V3>,
        faces: Vec<Vec<u32>>,
        /// Tag name -> face indices.
        #[serde(default)]
        tags: std::collections::BTreeMap<String, Vec<u32>>,
        /// Material id -> face indices.
        #[serde(default)]
        materials: std::collections::BTreeMap<String, Vec<u32>>,
    },
    /// Live geometry of another object: cutters, linked copies.
    Object {
        object: String,
        #[serde(default)]
        space: Space,
    },
    /// Baked or imported geometry kept in the project file (created by bake and import).
    Stored { mesh: String },
    // ---- modifiers --------------------------------------------------------------------------
    /// Move, rotate (XYZ degrees) and scale the geometry or part of it, about `pivot` (default: centre of the selection).
    Transform {
        #[serde(default)]
        select: Select,
        #[serde(default)]
        translate: V3,
        #[serde(default)]
        rotate: V3,
        #[serde(default = "ones")]
        scale: V3,
        pivot: Option<V3>,
    },
    /// Pull faces out (or in, if negative). Tags: cap side.
    Extrude {
        select: Select,
        distance: f64,
        /// Default: the average normal of each region.
        direction: Option<V3>,
        /// Extrude each face separately instead of as one region.
        #[serde(default)]
        individual: bool,
        /// Scale of the moved faces about their centre.
        #[serde(default = "one")]
        taper: f64,
    },
    /// Shrink each face inside itself, leaving a border; `depth` sinks it. Tags: inner border.
    Inset {
        select: Select,
        width: f64,
        #[serde(default)]
        depth: f64,
    },
    /// Round or chamfer edges. Width is limited to what fits. Tag: bevel.
    Bevel {
        #[serde(default)]
        select: Select,
        width: f64,
        /// 1 = chamfer, more = rounder.
        #[serde(default = "one1")]
        segments: u32,
    },
    /// Catmull-Clark smoothing (`smooth` false only splits faces). `crease` keeps those edges sharp.
    Subdivide {
        #[serde(default = "one1")]
        levels: u32,
        #[serde(default = "yes")]
        smooth: bool,
        crease: Option<Select>,
    },
    /// Slice by a plane. keep both adds an edge loop; above/below removes the other side and closes the cut. Tag: cut.
    Cut {
        origin: V3,
        #[serde(default = "up")]
        normal: V3,
        #[serde(default)]
        keep: Keep,
    },
    /// Remove faces, leaving a hole.
    Delete { select: Select },
    /// Connect two facing faces (or regions) with equal outlines by a tunnel. Tag: bridge.
    Bridge { from: Select, to: Select },
    /// Give an open surface thickness. Tags: outer inner rim.
    Solidify { thickness: f64 },
    /// Add the mirrored half across a plane through the origin.
    Mirror {
        axis: Axis,
        #[serde(default)]
        offset: f64,
        /// Join vertices lying on the mirror plane.
        #[serde(default = "yes")]
        merge: bool,
    },
    /// Copies in a row. With `rotate` and `scale` each copy also turns and grows relative to the one before: spirals, fans, spiral stairs.
    Array {
        count: u32,
        offset: V3,
        /// Degrees about X, Y, Z added per copy, about the origin.
        #[serde(default)]
        rotate: V3,
        /// Size factor per copy.
        #[serde(default = "one")]
        scale: f64,
    },
    /// Copies along a 3D path, following its direction: fence posts, chain links, beads, lamps along a road.
    PathArray {
        path: Vec<V3>,
        /// How many copies, spread evenly over the path.
        count: u32,
        /// Extra points per path segment for a smooth curve; 1 keeps corners.
        #[serde(default = "one1")]
        smooth: u32,
        #[serde(default)]
        closed: bool,
        /// Turn copies so that their +X looks along the path.
        #[serde(default = "yes")]
        align: bool,
    },
    /// Copies around an axis through `center`.
    RadialArray {
        count: u32,
        #[serde(default = "up")]
        axis: V3,
        #[serde(default)]
        center: V3,
        #[serde(default = "full")]
        angle: f64,
    },
    /// Copies of the second input spread over the faces of the first. Outputs only the copies.
    Scatter {
        #[serde(default)]
        select: Select,
        count: u32,
        #[serde(default)]
        seed: u32,
        /// Random scale range.
        #[serde(default = "unit")]
        scale: V2,
        /// Tilt copies to the surface normal instead of keeping them upright.
        #[serde(default)]
        align: bool,
    },
    /// Relax the surface.
    Smooth {
        #[serde(default)]
        select: Select,
        #[serde(default = "n5")]
        iterations: u32,
        #[serde(default = "half")]
        strength: f64,
    },
    /// Noise relief along the normals; subdivide first for detail.
    Displace {
        #[serde(default)]
        select: Select,
        strength: f64,
        feature: f64,
        #[serde(default = "n5")]
        octaves: u32,
        #[serde(default)]
        seed: u32,
    },
    /// Bend / twist (degrees) or taper (end scale) along an axis over the whole shape; needs segments along it.
    Deform { kind: Deform, axis: Axis, amount: f64 },
    /// Brush dabs, applied in order.
    Sculpt { strokes: Vec<Stroke> },
    /// Fewer triangles within `tolerance` metres. Closed meshes only.
    Simplify { tolerance: f64 },
    /// Weld, drop broken faces, make winding consistent and outward, close holes.
    Repair {
        #[serde(default = "weld")]
        weld: f64,
        #[serde(default = "yes")]
        fill_holes: bool,
    },
    /// Replace the surface by struts along its edges: cages, trusses, wire models, railings.
    Lattice {
        #[serde(default)]
        select: Select,
        /// Strut radius.
        radius: f64,
        #[serde(default = "n6")]
        sides: u32,
    },
    /// Rebuild a closed solid with even quads of about `size` metres, melting overlapping parts together. Good before sculpting. Loses tags.
    Remesh { size: f64 },
    /// Turn all polygons into triangles.
    Triangulate {},
    /// Name faces so later nodes and agents can find them.
    Tag { select: Select, name: String },
    /// Assign a material to some faces.
    Paint { select: Select, material: String },
    // ---- combiners --------------------------------------------------------------------------
    /// Solid boolean: first input against all others. Inputs must be closed. A union with a single input fuses its overlapping parts.
    Boolean { mode: BoolMode },
    /// Put all inputs in one mesh without merging.
    Join {},
}

impl Op {
    /// (min, max) number of inputs.
    pub fn arity(&self) -> (usize, usize) {
        use Op::*;
        match self {
            Box { .. } | Sphere { .. } | Cylinder { .. } | Torus { .. } | Plane { .. } | ExtrudeProfile { .. }
            | Revolve { .. } | Sweep { .. } | Loft { .. } | Blob { .. } | Terrain { .. } | Hull { .. } | Text { .. } | Helix { .. }
            | Mesh { .. } | Object { .. } | Stored { .. } => (0, 0),
            Scatter { .. } => (2, 2),
            Boolean { mode: BoolMode::Union } => (1, usize::MAX),
            Boolean { .. } => (2, usize::MAX),
            Join {} => (1, usize::MAX),
            _ => (1, 1),
        }
    }
}
