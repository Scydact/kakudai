//! Built-in example model: a seated figure made of spheres and cylinders,
//! about 520 mm tall, so the app can be tried without a file.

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

/// The example as binary STL.
pub fn example_stl() -> Vec<u8> {
    crate::cut::from_manifold(&example()).to_stl("kakudai example")
}

#[cfg(test)]
mod tests {
    #[test]
    fn example_is_one_solid() {
        let m = super::example();
        assert_eq!(m.decompose().len(), 1);
        let s = crate::cut::size_of(&m);
        assert!(s[2] > 500.0 && s[2] < 700.0, "{s:?}");
    }
}
