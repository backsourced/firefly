struct N {
    l: Option<Box<N>>,
    r: Option<Box<N>>,
}
fn make(d: i32) -> Box<N> {
    if d > 0 {
        Box::new(N {
            l: Some(make(d - 1)),
            r: Some(make(d - 1)),
        })
    } else {
        Box::new(N { l: None, r: None })
    }
}
fn count(n: &N) -> i64 {
    1 + n.l.as_ref().map_or(0, |x| count(x)) + n.r.as_ref().map_or(0, |x| count(x))
}
fn main() {
    let long = make(18);
    let mut t = 0;
    for _ in 0..200 {
        t += count(&make(14));
    }
    println!("{} {}", t, count(&long));
}
