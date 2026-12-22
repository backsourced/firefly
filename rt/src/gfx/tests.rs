//! Unit tests of the engine's CPU parts (no GPU needed).
use super::input::{key_code, parse_script, KeySel, Step};
use super::math;
use super::mesh;

#[test]
fn script_parses_all_steps() {
    let s = parse_script("frames:2; key:Space,A; hold:Right=3; click:10,20,right; wheel:1.5; type:hi; pad:A; axis:LeftX=0.5; resize:100,50; quit").unwrap();
    assert!(matches!(s[0], Step::Wait(2)));
    assert_eq!(s.iter().filter(|x| matches!(x, Step::KeyDown(_))).count(), 3);
    assert!(s.iter().any(|x| matches!(x, Step::MouseDown(1))));
    assert!(s.iter().any(|x| matches!(x, Step::PadAxis(0, v) if (*v - 0.5).abs() < 1e-6)));
    assert!(matches!(s.last(), Some(Step::Quit)));
    assert!(parse_script("bogus:1").is_err());
    assert!(parse_script("key:NoSuchKey").is_err());
}

#[test]
fn key_names() {
    assert!(matches!(key_code("w"), Some(KeySel::One(22))));
    assert!(matches!(key_code("Shift"), Some(KeySel::Either(_, _))));
    assert!(key_code("F12").is_some() && key_code("Num5").is_some());
    assert!(key_code("Nope").is_none());
}

#[test]
fn triangulates_concave_polygons() {
    let pts = [(0.0, 0.0), (4.0, 0.0), (2.0, 1.0), (4.0, 3.0), (0.0, 3.0)];
    let t = super::triangulate(&pts);
    assert_eq!(t.len(), 9);
    let area: f32 = t.chunks(3).map(|c| {
        let (a, b, d) = (pts[c[0]], pts[c[1]], pts[c[2]]);
        ((b.0 - a.0) * (d.1 - a.1) - (b.1 - a.1) * (d.0 - a.0)).abs() / 2.0
    }).sum();
    assert!((area - 9.0).abs() < 1e-4, "area {area}");
}

#[test]
fn matrices() {
    let m = math::trs([1.0, 2.0, 3.0], [0.0, (std::f32::consts::FRAC_PI_4).sin(), 0.0, (std::f32::consts::FRAC_PI_4).cos()], [2.0, 2.0, 2.0]);
    let p = math::transform_point(&m, [1.0, 0.0, 0.0]);
    assert!((p[0] - 1.0).abs() < 1e-5 && (p[2] - 1.0).abs() < 1e-5, "{p:?}"); // +x rotated 90° about y -> -z, *2, + (1,2,3)
    let inv = math::inverse(&m);
    let id = math::mul(&m, &inv);
    for i in 0..16 {
        assert!((id[i] - math::IDENTITY[i]).abs() < 1e-5);
    }
    let vp = math::mul(&math::perspective(1.0, 1.0, 0.1, 100.0), &math::look_at([0.0, 0.0, 5.0], [0.0; 3], [0.0, 1.0, 0.0]));
    let c = math::transform_point(&vp, [0.0, 0.0, 0.0]);
    assert!(c[0].abs() < 1e-5 && c[1].abs() < 1e-5 && c[2] / c[3] > 0.0 && c[2] / c[3] < 1.0);
}

#[test]
fn primitives_are_closed_and_sized() {
    for m in [mesh::cube(), mesh::sphere(16, 8), mesh::cylinder(12), mesh::plane(3)] {
        assert_eq!(m.indices.len() % 3, 0);
        assert!(m.indices.iter().all(|&i| (i as usize) < m.verts.len()));
        assert!(m.bounds_radius() <= 0.8661);
        assert!(!m.edges().is_empty());
    }
    assert_eq!(mesh::cube().edges().len() / 2, 18); // 12 cube edges + 6 face diagonals
}
