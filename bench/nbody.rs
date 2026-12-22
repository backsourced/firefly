// n-body with a Copy Vec3 (twin of nbody.ffx)
use std::ops::{Add, Mul, Sub};
#[derive(Clone, Copy)]
struct Vec3 { x: f64, y: f64, z: f64 }
impl Add for Vec3 { type Output = Vec3; fn add(self, o: Vec3) -> Vec3 { Vec3 { x: self.x + o.x, y: self.y + o.y, z: self.z + o.z } } }
impl Sub for Vec3 { type Output = Vec3; fn sub(self, o: Vec3) -> Vec3 { Vec3 { x: self.x - o.x, y: self.y - o.y, z: self.z - o.z } } }
impl Mul<f64> for Vec3 { type Output = Vec3; fn mul(self, k: f64) -> Vec3 { Vec3 { x: self.x * k, y: self.y * k, z: self.z * k } } }
impl Vec3 { fn dot(self, o: Vec3) -> f64 { self.x * o.x + self.y * o.y + self.z * o.z } fn length(self) -> f64 { self.dot(self).sqrt() } }
fn v(x: f64, y: f64, z: f64) -> Vec3 { Vec3 { x, y, z } }
fn energy(pos: &[Vec3], vel: &[Vec3], mass: &[f64]) -> f64 {
    let n = pos.len();
    let mut e = 0.0;
    for i in 0..n {
        e += 0.5 * mass[i] * vel[i].dot(vel[i]);
        for j in i + 1..n { e -= mass[i] * mass[j] / (pos[i] - pos[j]).length(); }
    }
    e
}
fn advance(pos: &mut [Vec3], vel: &mut [Vec3], mass: &[f64], dt: f64) {
    let n = pos.len();
    for i in 0..n {
        for j in i + 1..n {
            let d = pos[i] - pos[j];
            let d2 = d.dot(d);
            let mag = dt / (d2 * d2.sqrt());
            vel[i] = vel[i] - d * (mass[j] * mag);
            vel[j] = vel[j] + d * (mass[i] * mag);
        }
    }
    for i in 0..n { pos[i] = pos[i] + vel[i] * dt; }
}
fn main() {
    let pi = std::f64::consts::PI;
    let sm = 4.0 * pi * pi;
    let days = 365.24;
    let mut pos = vec![v(0.0, 0.0, 0.0),
        v(4.84143144246472090e+00, -1.16032004402742839e+00, -1.03622044471123109e-01),
        v(8.34336671824457987e+00, 4.12479856412430479e+00, -4.03523417114321381e-01),
        v(1.28943695621391310e+01, -1.51111514016986312e+01, -2.23307578892655734e-01),
        v(1.53796971148509165e+01, -2.59193146099879641e+01, 1.79258772950371181e-01)];
    let mut vel = vec![v(0.0, 0.0, 0.0),
        v(1.66007664274403694e-03, 7.69901118419740425e-03, -6.90460016972063023e-05) * days,
        v(-2.76742510726862411e-03, 4.99852801234917238e-03, 2.30417297573763929e-05) * days,
        v(2.96460137564761618e-03, 2.37847173959480950e-03, -2.96589568540237556e-05) * days,
        v(2.68067772490389322e-03, 1.62824170038242295e-03, -9.51592254519715870e-05) * days];
    let mass = [sm, 9.54791938424326609e-04 * sm, 2.85885980666130812e-04 * sm, 4.36624404335156298e-05 * sm, 5.15138902046611451e-05 * sm];
    let mut p = v(0.0, 0.0, 0.0);
    for i in 0..5 { p = p + vel[i] * mass[i]; }
    vel[0] = p * (-1.0 / sm);
    println!("{:.9}", energy(&pos, &vel, &mass));
    for _ in 0..5000000 { advance(&mut pos, &mut vel, &mass, 0.01); }
    println!("{:.9}", energy(&pos, &vel, &mass));
}
