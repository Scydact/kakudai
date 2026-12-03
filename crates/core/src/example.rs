//! Built-in example models, so the app can be tried without a file:
//! - Spot the cow by Keenan Crane, released into the public domain (CC0);
//!   `assets/spot/README.txt`. Smoothed and refined here for more detail.
//! - a seated figure made of spheres, generated here.

use manifold_rust::linalg::Vec3;
use manifold_rust::manifold::Manifold;
use manifold_rust::types::OpType;

pub fn example() -> Manifold {
    let s = |r: f64, x: f64, y: f64, z: f64, sx: f64, sy: f64, sz: f64| Manifold::sphere(r, 96).scale(Vec3::new(sx, sy, sz)).translate(Vec3::new(x, y, z));
    let parts = vec![
        // body, head, muzzle
        s(150.0, 0.0, 0.0, 160.0, 1.0, 0.85, 1.05),
        s(95.0, 0.0, -20.0, 390.0, 1.0, 1.0, 0.95),
        s(40.0, 0.0, -100.0, 370.0, 1.0, 0.8, 0.7),
        // ears: long thin ellipsoids, tilted out
        s(28.0, 0.0, 0.0, 0.0, 0.8, 0.45, 3.2).rotate(0.0, -18.0, 0.0).translate(Vec3::new(-45.0, -5.0, 520.0)),
        s(28.0, 0.0, 0.0, 0.0, 0.8, 0.45, 3.2).rotate(0.0, 18.0, 0.0).translate(Vec3::new(45.0, -5.0, 520.0)),
        // feet and a tail
        s(55.0, -75.0, -110.0, 30.0, 1.0, 1.6, 0.6),
        s(55.0, 75.0, -110.0, 30.0, 1.0, 1.6, 0.6),
        s(45.0, 0.0, 135.0, 90.0, 1.0, 1.0, 1.0),
    ];
    let m = Manifold::batch_boolean(&parts, OpType::Add);
    let (lo, _) = crate::cut::bbox(&m);
    m.translate(Vec3::new(-lo[0], -lo[1], -lo[2]))
}

/// The generated figure as binary STL.
pub fn example_stl() -> Vec<u8> {
    crate::cut::from_manifold(&example()).to_stl("kakudai example")
}

const SPOT_OBJ: &[u8] = include_bytes!("../assets/spot/spot_triangulated.obj");

/// Spot the cow (Keenan Crane, public domain), Z up, smoothed (Manifold
/// smooth_out, sharp edges above 60 degrees kept) and refined `n` times per
/// edge (n = 3: 5,856 to 52,704 triangles). Units: the file's (about 1.7 long).
pub fn spot(n: i32) -> Manifold {
    let mut m = crate::load::load_obj(SPOT_OBJ).expect("spot.obj");
    m.set_up("y").expect("up");
    let man = Manifold::from_mesh_gl(&crate::cut::to_meshgl(&m));
    let man = if n > 1 { man.smooth_out(60.0, 0.0).refine(n) } else { man };
    let (lo, _) = crate::cut::bbox(&man);
    man.translate(Vec3::new(-lo[0], -lo[1], -lo[2]))
}

/// Spot as binary STL.
pub fn spot_stl() -> Vec<u8> {
    crate::cut::from_manifold(&spot(3)).to_stl("Spot by Keenan Crane (public domain), via kakudai")
}

#[cfg(test)]
mod tests {
    #[test]
    fn spot_is_closed_and_upright() {
        let t = std::time::Instant::now();
        let m = super::spot(3);
        let dt = t.elapsed();
        assert_eq!(m.status(), manifold_rust::types::Error::NoError);
        assert_eq!(m.decompose().len(), 1);
        let s = crate::cut::size_of(&m);
        // a cow: longer (y) than tall (z) than wide (x)
        assert!(s[1] > s[2] && s[2] > s[0], "{s:?}");
        assert!(m.num_tri() > 40_000, "{}", m.num_tri());
        println!("spot: {} tris, {s:?}, {dt:?}", m.num_tri());
    }

    #[test]
    fn example_is_one_solid() {
        let m = super::example();
        assert_eq!(m.decompose().len(), 1);
        let s = crate::cut::size_of(&m);
        assert!(s[2] > 500.0 && s[2] < 700.0, "{s:?}");
    }
}
