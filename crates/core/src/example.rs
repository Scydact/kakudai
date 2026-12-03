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

/// Car-body-like thin shell: hull of spheres with a 2 mm wall (same centres,
/// radius minus the wall), open at the bottom; about 600 x 240 x 150 mm.
pub fn car_shell(wall: f64) -> Manifold {
    // (x, y, z, r): hood, cabin, boot, along both sides
    let spheres = [
        (60.0, 70.0, 40.0, 40.0), (60.0, 170.0, 40.0, 40.0),
        (200.0, 60.0, 60.0, 60.0), (200.0, 180.0, 60.0, 60.0),
        (300.0, 70.0, 85.0, 65.0), (300.0, 170.0, 85.0, 65.0),
        (420.0, 60.0, 60.0, 60.0), (420.0, 180.0, 60.0, 60.0),
        (540.0, 70.0, 45.0, 45.0), (540.0, 170.0, 45.0, 45.0),
    ];
    let hull = |grow: f64| {
        let pts: Vec<Vec3> = spheres
            .iter()
            .flat_map(|&(x, y, z, r)| {
                let s = Manifold::sphere(r + grow, 48).translate(Vec3::new(x, y, z));
                let g = s.get_mesh_gl(0);
                g.vert_properties.chunks_exact(g.num_prop as usize).map(|c| Vec3::new(c[0] as f64, c[1] as f64, c[2] as f64)).collect::<Vec<_>>()
            })
            .collect();
        Manifold::hull(&pts)
    };
    let shell = hull(0.0).difference(&hull(-wall));
    // open bottom
    let (lo, hi) = crate::cut::bbox(&shell);
    let cut = Manifold::cube(Vec3::new(hi[0] - lo[0] + 20.0, hi[1] - lo[1] + 20.0, 40.0 - lo[2]), false).translate(Vec3::new(lo[0] - 10.0, lo[1] - 10.0, lo[2] - 1.0));
    let m = shell.difference(&cut);
    let (lo, _) = crate::cut::bbox(&m);
    m.translate(Vec3::new(-lo[0], -lo[1], -lo[2]))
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
    fn car_shell_is_thin() {
        let m = super::car_shell(2.0);
        assert_eq!(m.status(), manifold_rust::types::Error::NoError);
        assert_eq!(m.decompose().len(), 1);
        let s = crate::cut::size_of(&m);
        println!("car shell {s:?}, {} tris, {:.0} cm3", m.num_tri(), m.volume() / 1000.0);
        assert!(s[0] > 550.0 && s[2] > 100.0);
    }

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

#[cfg(test)]
mod write_car {
    /// KAKUDAI_CAR=out.stl cargo test --release -p kakudai-core write_car
    #[test]
    fn write_car() {
        let Ok(p) = std::env::var("KAKUDAI_CAR") else { return };
        std::fs::write(p, crate::cut::from_manifold(&super::car_shell(2.0)).to_stl("car")).unwrap();
    }
}
