struct P {
    key: i64,
    #[allow(dead_code)]
    name: String,
}
fn main() {
    let mut a = vec![];
    let mut b = vec![];
    let mut x: i64 = 12345;
    for _ in 0..2000000 {
        x = (x * 1103515245 + 12345) & 0x7fffffff;
        a.push(x);
    }
    for i in 0..500000 {
        b.push(Box::new(P {
            key: a[i],
            name: "n".into(),
        }));
    }
    a.sort();
    b.sort_by(|p, q| p.key.cmp(&q.key));
    println!("{} {} {} {}", a[0], a[1000000], b[0].key, b[250000].key);
}
