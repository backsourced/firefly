trait S {
    fn area(&self) -> f64;
}
struct C {
    r: f64,
}
struct R {
    w: f64,
    h: f64,
}
impl S for C {
    fn area(&self) -> f64 {
        3.14159 * self.r * self.r
    }
}
impl S for R {
    fn area(&self) -> f64 {
        self.w * self.h
    }
}
fn main() {
    let mut v: Vec<Box<dyn S>> = vec![];
    for i in 0..1000000 {
        if i % 3 == 0 {
            v.push(Box::new(C { r: (i % 10) as f64 }))
        } else {
            v.push(Box::new(R {
                w: (i % 7) as f64,
                h: 2.0,
            }))
        }
    }
    let mut t = 0.0;
    for _ in 0..50 {
        for s in &v {
            t += s.area();
        }
    }
    println!("{:.1}", t);
}
