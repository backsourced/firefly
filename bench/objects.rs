struct E {
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
    h: i64,
}
impl E {
    fn step(&mut self, dt: f64) {
        self.x += self.vx * dt;
        self.y += self.vy * dt;
        if self.x < 0.0 || self.x > 100.0 {
            self.vx = -self.vx;
            self.h += 1;
        }
        if self.y < 0.0 || self.y > 100.0 {
            self.vy = -self.vy;
            self.h += 1;
        }
    }
}
fn main() {
    let mut v: Vec<Box<E>> = vec![];
    for i in 0..10000i64 {
        v.push(Box::new(E {
            x: (i % 100) as f64,
            y: (i % 77) as f64,
            vx: (i % 13) as f64 - 6.0,
            vy: (i % 9) as f64 - 4.0,
            h: 0,
        }));
    }
    for _ in 0..5000 {
        for e in v.iter_mut() {
            e.step(0.016);
        }
    }
    println!("{}", v.iter().map(|e| e.h).sum::<i64>());
}
